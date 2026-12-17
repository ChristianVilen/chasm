use std::{
    env,
    io::{self, IsTerminal, Write},
    process::ExitCode,
};

use chasm_doctor::{Cancellation, Reason, SafeFinding, SafeReport, Severity};

#[derive(clap::Args)]
pub struct Args {
    /// Disable terminal colors
    #[arg(long, conflicts_with = "json")]
    plain: bool,
    /// Print the shareable report as one JSON object
    #[arg(long)]
    json: bool,
}

pub fn internal_error() -> ExitCode {
    let _ = writeln!(io::stderr(), "chasm doctor: could not produce report");
    ExitCode::from(2)
}

pub fn run(args: Args) -> anyhow::Result<ExitCode> {
    let report = chasm_doctor::run(None, &Cancellation::default(), |_| {}).safe();
    let Some(severity) = report.severity else {
        return Ok(internal_error());
    };
    // Unavailable services are ordinary findings. Only the engine's worker
    // failure has this value, shared by spawn failures and caught panics.
    let internal = report
        .findings
        .iter()
        .any(|f| f.reason == Some(Reason::Unavailable) && f.value == "Check unavailable");
    let mut out = io::stdout().lock();
    if args.json {
        serde_json::to_writer(&mut out, &report).map_err(io::Error::from)?;
        writeln!(out)?;
    } else {
        let color = use_color(
            args.plain,
            out.is_terminal(),
            env::var_os("NO_COLOR").is_some(),
            env::var_os("TERM").as_deref(),
        );
        render(&mut out, &report, severity, color, internal)?;
    }
    out.flush()?;
    Ok(if internal {
        ExitCode::from(2)
    } else {
        crate::exit_code(severity != Severity::Error)
    })
}

fn use_color(plain: bool, terminal: bool, no_color: bool, term: Option<&std::ffi::OsStr>) -> bool {
    terminal && !plain && !no_color && term.is_none_or(|t| t != "dumb")
}

fn label(f: &SafeFinding) -> String {
    match f.profile {
        Some(n) => format!("Profile {n} · {}", f.label),
        None => f.label.to_owned(),
    }
}

fn render(
    out: &mut impl Write,
    report: &SafeReport,
    severity: Severity,
    color: bool,
    internal: bool,
) -> io::Result<()> {
    let paint = |code: &str, text: &str| {
        if color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    };
    writeln!(
        out,
        "{} {} · {} · protocol {}",
        paint("1", "Chasm"),
        report.version,
        report.os,
        report.protocol
    )?;
    let rows: Vec<_> = report.findings.iter().map(|f| (label(f), f)).collect();
    let width = rows
        .iter()
        .map(|(l, _)| l.chars().count())
        .max()
        .unwrap_or(0);
    let mut section = None;
    for (label, f) in rows {
        if section != Some(f.section) {
            section = Some(f.section);
            writeln!(out, "\n{}", paint("1", f.section.title()))?;
        }
        let marker = match f.severity {
            Severity::Pass => paint("32", "[ OK ]"),
            Severity::Info => paint("36", "[INFO]"),
            Severity::Warning => paint("33", "[WARN]"),
            Severity::Error => paint("31", "[FAIL]"),
            Severity::Skipped => paint("2", "[SKIP]"),
        };
        write!(out, "{marker}  {label:width$}  {}", f.value)?;
        if let Some(n) = f.count {
            write!(out, " · {n}")?;
        }
        if let Some(n) = f.line {
            write!(out, " · line {n}")?;
        }
        writeln!(out)?;
        for line in [f.effect, f.remedy].into_iter().flatten() {
            writeln!(out, "        {line}")?;
        }
    }
    let result = match severity {
        _ if internal => paint("1;31", "Internal error"),
        Severity::Error => paint("1;31", "Failed"),
        Severity::Warning => paint("1;33", "Passed with warnings"),
        _ => paint("1;32", "Passed"),
    };
    writeln!(out, "\nResult: {result}")
}

#[test]
fn color_requires_a_capable_terminal_and_no_opt_out() {
    let term = Some(std::ffi::OsStr::new("xterm"));
    assert!(use_color(false, true, false, term));
    assert!(!use_color(true, true, false, term));
    assert!(!use_color(false, false, false, term));
    assert!(!use_color(false, true, true, term));
    assert!(!use_color(false, true, false, Some("dumb".as_ref())));
}
