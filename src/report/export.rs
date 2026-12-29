//! Save a suite as a versioned JSON document and a self-contained HTML report.

mod data;

use std::{
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

use tempfile::TempDir;

use super::suite::{SuiteError, SuiteReport};

/// A prepared destination for a new report directory.
pub struct ReportDestination {
    path: PathBuf,
    staging: TempDir,
}

impl ReportDestination {
    /// Check the destination and prepare temporary storage before running scenarios.
    ///
    /// The output directory must not exist. Missing parent directories are created.
    pub fn prepare(path: &Path) -> Result<Self, SuiteError> {
        let path = path.components().as_path();
        let prepare = || {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            // Creating a missing component can make `missing/../report` resolve.
            fs::create_dir_all(parent)?;
            match path.symlink_metadata() {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "destination already exists; choose a new --report-dir",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let staging = tempfile::Builder::new()
                .prefix(".termharness-")
                .tempdir_in(parent)?;
            Ok(Self {
                path: path.to_owned(),
                staging,
            })
        };
        prepare().map_err(|error| save_error(path.to_owned(), error))
    }

    /// Publish complete report files at the prepared destination without replacing output.
    pub fn save(self, suite: &SuiteReport) -> Result<(), SuiteError> {
        let result = self.save_files(suite);
        result.map_err(|error| save_error(self.path, error))
    }

    fn save_files(&self, suite: &SuiteReport) -> io::Result<()> {
        let data = serde_json::to_vec(&data::Report::new(suite))?;
        let json_path = self.staging.path().join("report.json");
        let html_path = self.staging.path().join("report.html");
        fs::write(&json_path, &data)?;
        let mut html = BufWriter::new(fs::File::create(&html_path)?);
        write_html(&mut html, &data)?;
        html.into_inner()?;

        fs::create_dir(&self.path)?;
        fs::hard_link(&json_path, self.path.join("report.json"))?;
        fs::hard_link(&html_path, self.path.join("report.html"))?;
        Ok(())
    }
}

fn save_error(path: PathBuf, error: io::Error) -> SuiteError {
    SuiteError::Save { path, error }
}

fn write_html(mut html: impl Write, data: &[u8]) -> io::Result<()> {
    let template = include_str!("export/report.html");
    let (before_data, after_data) = template
        .split_once("<!--REPORT_DATA-->")
        .expect("report data slot");
    let (after_data, after_script) = after_data
        .split_once("<!--REPORT_SCRIPT-->")
        .expect("report script slot");
    let (before_style, after_style) = before_data
        .split_once("<!--REPORT_STYLE-->")
        .expect("report style slot");
    html.write_all(before_style.as_bytes())?;
    html.write_all(include_bytes!("export/report.css"))?;
    html.write_all(after_style.as_bytes())?;
    let mut parts = data.split(|&byte| byte == b'<');
    html.write_all(parts.next().unwrap_or_default())?;
    for part in parts {
        html.write_all(b"\\u003c")?;
        html.write_all(part)?;
    }
    html.write_all(after_data.as_bytes())?;
    html.write_all(include_bytes!("export/report.js"))?;
    html.write_all(after_script.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, time::Duration};

    use serde_json::json;

    use super::*;
    use crate::{
        error::Error,
        report::{Completion, ScenarioReport, suite::CaseReport},
    };

    #[test]
    fn html_script_data_round_trips_hostile_text() {
        let data = json!({
            "text": "日🙂e\u{301}</sCrIpT><img src=x onerror=alert(1)><script>alert(2)</script>\x1b[2J",
        });
        let mut html = Vec::new();
        write_html(&mut html, &serde_json::to_vec(&data).unwrap()).unwrap();
        let html = String::from_utf8(html).unwrap();
        let embedded = html
            .split_once(r#"<script id="report-data" type="application/json">"#)
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        assert_eq!(
            data,
            serde_json::from_str::<serde_json::Value>(embedded).unwrap()
        );
        assert!(!embedded.contains('<'));
        assert!(!html.contains("<img"));
        assert!(!html.contains('\x1b'));
    }

    #[test]
    fn cleanup_and_save_diagnostics_keep_original_case_counts() {
        let suite = SuiteReport {
            cases: vec![CaseReport {
                source_path: PathBuf::from("cleanup.th"),
                result: Ok(ScenarioReport {
                    source_path: None,
                    scenario: None,
                    steps: Vec::new(),
                    elapsed: Duration::ZERO,
                    completion: Completion {
                        execution: Ok(()),
                        cleanup: Err(Error::ReaderThreadPanicked),
                    },
                    trace: None,
                }),
            }],
            errors: vec![save_error(
                PathBuf::from("report"),
                io::Error::other("disk full"),
            )],
        };
        let report = serde_json::to_value(data::Report::new(&suite)).unwrap();
        assert_eq!(report["status"], "error");
        assert_eq!(report["cases"][0]["diagnostics"][0]["phase"], "cleanup");
        assert_eq!(report["diagnostics"][0]["phase"], "save");
        assert_eq!(report["diagnostics"][0]["path"], "report");
        assert_eq!(
            report["counts"]["cases"]["errors"],
            suite.counts().cases.errors
        );
        assert_eq!(report["exit_code"], suite.exit_code());
    }

    #[test]
    fn an_empty_selection_serializes_suite_errors_and_no_frames() {
        let suite = SuiteReport {
            cases: Vec::new(),
            errors: vec![SuiteError::NoTargets],
        };
        let report = serde_json::to_value(data::Report::new(&suite)).unwrap();
        assert_eq!(report["status"], "error");
        assert_eq!(report["cases"], json!([]));
        assert_eq!(report["diagnostics"][0]["phase"], "discovery");
        assert_eq!(report["screen_rows"], json!([]));
    }
}
