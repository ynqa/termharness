//! Discover and execute scenario files for the CLI.

use std::{
    collections::{BTreeSet, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
};

use crate::{
    report::{
        ReportOptions,
        suite::{CaseReport, SuiteError, SuiteReport},
    },
    scenario,
};

/// Progress for a step about to execute.
pub struct StepStarted<'a> {
    pub source: &'a Path,
    /// Zero-based index within the scenario.
    pub index: usize,
    pub label: &'a str,
}

/// Run scenarios sequentially in sorted source path order.
///
/// Explicit files may have any extension. Directory searches find `.th` files
/// and skip symlinked directories. A filter selects paths containing the given
/// case-sensitive substring. Sources with the same canonical path run once.
/// Scenario commands inherit the runner's working directory.
pub fn run(
    paths: &[PathBuf],
    filter: Option<&str>,
    step_started: impl FnMut(StepStarted<'_>),
) -> SuiteReport {
    run_with_options(
        paths,
        filter,
        ReportOptions {
            trace: Some(Default::default()),
        },
        step_started,
    )
}

/// Run scenarios with the given report collection options and a step progress callback.
pub fn run_with_options(
    paths: &[PathBuf],
    filter: Option<&str>,
    options: ReportOptions,
    mut step_started: impl FnMut(StepStarted<'_>),
) -> SuiteReport {
    let working_dir = match env::current_dir() {
        Ok(dir) => dir,
        Err(error) => {
            return SuiteReport {
                errors: vec![SuiteError::WorkingDirectory(error)],
                ..SuiteReport::default()
            };
        }
    };
    let (sources, mut errors) = discover(paths);
    let mut cases = Vec::new();
    let mut seen = HashSet::new();
    for path in sources {
        if filter.is_some_and(|filter| !path.to_string_lossy().contains(filter)) {
            continue;
        }
        let Some(document) = load(&path, &mut seen) else {
            continue;
        };
        let result = document.map(|document| {
            scenario::run_document_report_for_cli(
                &document,
                &path,
                &working_dir,
                options,
                &mut |index, label| {
                    step_started(StepStarted {
                        source: &path,
                        index,
                        label,
                    });
                },
            )
        });
        cases.push(CaseReport {
            source_path: path,
            result,
        });
    }
    if cases.is_empty() && errors.is_empty() {
        errors.push(SuiteError::NoTargets);
    }
    SuiteReport { cases, errors }
}

fn discover(paths: &[PathBuf]) -> (BTreeSet<PathBuf>, Vec<SuiteError>) {
    let mut sources = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    let mut errors = Vec::new();
    for path in paths {
        if fs::symlink_metadata(path.components().as_path()).is_ok_and(|entry| entry.is_dir()) {
            dirs.insert(path.clone());
        } else {
            sources.insert(path.clone());
        }
    }

    while let Some(dir) = dirs.pop_first() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                errors.push(SuiteError::Discovery { path: dir, error });
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    errors.push(SuiteError::Discovery {
                        path: dir.clone(),
                        error,
                    });
                    continue;
                }
            };
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    dirs.insert(path);
                }
                Ok(_) if path.extension().is_some_and(|extension| extension == "th") => {
                    sources.insert(path);
                }
                Ok(_) => {}
                Err(error) => errors.push(SuiteError::Discovery { path, error }),
            }
        }
    }
    (sources, errors)
}

fn load(path: &Path, seen: &mut HashSet<PathBuf>) -> Option<io::Result<String>> {
    let resolved = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) => return Some(Err(error)),
    };
    if !seen.insert(resolved.clone()) {
        return None;
    }
    let metadata = match fs::metadata(&resolved) {
        Ok(metadata) => metadata,
        Err(error) => return Some(Err(error)),
    };
    if metadata.is_dir() {
        return None;
    }
    if !metadata.is_file() {
        return Some(Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source is not a regular file",
        )));
    }
    Some(fs::read_to_string(resolved))
}
