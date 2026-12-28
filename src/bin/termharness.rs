use std::{
    env,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::{Parser, Subcommand, ValueEnum};
use termharness::{
    report::{console, export::ReportDestination, suite::SuiteReport},
    runner,
};

#[derive(Parser)]
#[command(
    bin_name = "termharness",
    version,
    about = "Run tests for terminal applications"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run scenario files or recursively search directories for .th files
    Run {
        /// Scenario files or directories to search
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Only run paths containing this case-sensitive substring
        #[arg(long)]
        filter: Option<String>,
        /// Color the verdicts
        #[arg(long, value_enum, default_value = "auto")]
        color: Color,
        /// Save report.html and report.json to a new directory (default: termharness-report)
        #[arg(long, value_name = "DIR", conflicts_with = "no_report")]
        report_dir: Option<PathBuf>,
        /// Skip HTML and JSON report files
        #[arg(long)]
        no_report: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Color {
    Auto,
    Always,
    Never,
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) if !error.use_stderr() => {
            return match error.print() {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => output_error(error),
            };
        }
        Err(error) => {
            if args.iter().any(|arg| {
                matches!(
                    console::escaped(&arg.to_string_lossy()),
                    std::borrow::Cow::Owned(_)
                )
            }) {
                let _ = writeln!(
                    io::stderr().lock(),
                    "{}",
                    console::escaped(error.to_string().trim_end())
                );
            } else if let Err(error) = error.print() {
                return output_error(error);
            }
            return ExitCode::from(2);
        }
    };
    match cli.command {
        Command::Run {
            paths,
            filter,
            color,
            report_dir,
            no_report,
        } => {
            let directory = (!no_report)
                .then(|| report_dir.unwrap_or_else(|| PathBuf::from("termharness-report")));
            run(&paths, filter.as_deref(), color, directory)
        }
    }
}

fn run(
    paths: &[PathBuf],
    filter: Option<&str>,
    color: Color,
    report_dir: Option<PathBuf>,
) -> ExitCode {
    let stdout = io::stdout();
    let terminal = stdout.is_terminal();
    let color = match color {
        Color::Auto => terminal,
        Color::Always => true,
        Color::Never => false,
    };
    let mut output = stdout.lock();
    let mut progress = Ok(());
    let destination = report_dir
        .as_deref()
        .map(ReportDestination::prepare)
        .transpose();
    let suite = match destination {
        Err(error) => SuiteReport {
            errors: vec![error],
            ..SuiteReport::default()
        },
        Ok(destination) => {
            let mut suite = runner::run(paths, filter, |step| {
                if terminal && progress.is_ok() {
                    progress = console::write_progress(&mut output, step);
                }
            });
            if let Some(destination) = destination
                && let Err(error) = destination.save(&suite)
            {
                suite.errors.push(error);
            }
            suite
        }
    };
    let written = progress
        .and_then(|()| console::write_report(&mut output, &suite, color))
        .and_then(|()| output.flush());
    match written {
        Ok(()) => ExitCode::from(suite.exit_code()),
        Err(error) => output_error(error),
    }
}

fn output_error(error: io::Error) -> ExitCode {
    let _ = writeln!(
        io::stderr().lock(),
        "ERROR could not write output: {}",
        console::escaped(&error.to_string())
    );
    ExitCode::from(2)
}
