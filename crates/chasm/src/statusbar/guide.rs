//! What `chasm skill statusbar` shows works as it shows it: every example
//! reads without a warning, and every program runs.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use chasm_model::status_bar::{Asked, Color, Focus, ICONS, Picture, ThemeColor, read, words};

use super::drawn::{described, ids};

const GUIDE: &str = chasm_core::skill::STATUSBAR;

/// The picture in `line`, which reads without a warning.
fn picture(line: &str) -> Picture {
    let svg = |name: &str| match name.ends_with(".svg") {
        true => Ok("<svg viewBox='0 0 13 13'/>".to_owned()),
        false => Err("no such file".to_owned()),
    };
    let reading = read(line, &svg).unwrap_or_else(|e| panic!("{line}: {e}"));
    assert_eq!(reading.warnings, Vec::<String>::new(), "{line}");
    reading.picture
}

/// The code blocks of `text`: each its language and its lines.
fn blocks(text: &str) -> Vec<(&str, String)> {
    let mut out = Vec::new();
    let mut open: Option<(&str, String)> = None;
    for line in text.lines() {
        match (line.strip_prefix("```"), &mut open) {
            (Some(_), Some(_)) => out.extend(open.take()),
            (Some(language), None) => open = Some((language, String::new())),
            (None, Some((_, block))) => {
                block.push_str(line);
                block.push('\n');
            }
            (None, None) => {}
        }
    }
    assert!(open.is_none(), "unclosed code block");
    out
}

/// The code between single backticks outside the blocks of `text`.
fn spans(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    // Every other part between fences is a block.
    for prose in text.split("```").step_by(2) {
        out.extend(prose.split('`').skip(1).step_by(2));
    }
    out
}

/// The paragraph of the guide that starts with `start`.
fn paragraph(start: &str) -> &'static str {
    let mut paragraphs = GUIDE.split("\n\n");
    paragraphs
        .find(|p| p.starts_with(start))
        .unwrap_or_else(|| panic!("no paragraph starts with {start}"))
}

#[test]
fn it_names_every_icon_and_colour_there_is() {
    assert_eq!(spans(paragraph("**Icons:**")), ICONS);
    let mut colours = spans(paragraph("**Colours:**"));
    let examples = colours.split_off(ThemeColor::ALL.len());
    colours.sort_unstable();
    let mut all = ThemeColor::ALL.map(ThemeColor::name);
    all.sort_unstable();
    assert_eq!(colours, all);
    for example in examples {
        let parsed: serde_json::Value = serde_json::from_str(example).unwrap();
        let one = std::slice::from_ref(&parsed);
        for color in parsed.as_array().map_or(one, Vec::as_slice) {
            color.as_str().unwrap().parse::<Color>().unwrap();
        }
    }
}

#[test]
fn every_example_reads_without_a_warning() {
    let mut lines = 0;
    for (_, block) in blocks(GUIDE).iter().filter(|(lang, _)| *lang == "json") {
        for line in block.lines() {
            picture(line);
            lines += 1;
        }
    }
    assert!(lines > 0, "the guide shows no whole line");
    let mut pieces = 0;
    for span in spans(GUIDE) {
        if span.starts_with("\"bar\"") {
            picture(&format!("{{{span}}}"));
        } else if span.starts_with("{\"") && !span.starts_with("{\"click\"") {
            let shown = picture(&format!("{{\"bar\": [{span}]}}"));
            assert!(!described(&shown.bar).is_empty(), "{span}");
            pieces += 1;
        }
    }
    assert!(pieces >= 11, "the guide shows {pieces} pieces");
}

/// A program of the guide in a folder of its own, where `fakes` stand in for
/// the programs it runs.
struct Program {
    child: Child,
    lines: mpsc::Receiver<String>,
    dir: tempfile::TempDir,
}

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl Program {
    /// Starts the guide's one program that has `mark` in it.
    fn start(mark: &str, fakes: &[(&str, &str)]) -> Self {
        let programs = blocks(GUIDE).into_iter().map(|(_, block)| block);
        let mut programs = programs.filter(|b| b.starts_with("#!") && b.contains(mark));
        let program = programs.next().unwrap_or_else(|| panic!("no {mark}"));
        assert!(programs.next().is_none(), "two programs have {mark}");
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        for (name, text) in fakes {
            script(&bin.join(name), text);
        }
        let path = dir.path().join("item");
        script(&path, &program);
        let usual = std::env::var("PATH").unwrap();
        let mut child = Command::new(&path)
            .current_dir(dir.path())
            .env("PATH", format!("{}:{usual}", bin.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in out.lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { child, lines, dir }
    }

    fn next(&self) -> Picture {
        let line = self.lines.recv_timeout(Duration::from_secs(20));
        picture(&line.expect("a line within 20 s"))
    }

    /// The first picture whose card has `text`.
    fn until(&self, text: &str) -> Picture {
        loop {
            let picture = self.next();
            if words(&picture.card).contains(text) {
                return picture;
            }
        }
    }

    fn tell(&mut self, line: &str) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{line}").unwrap();
    }

    /// Closes stdin, as chasmd does to end it, and waits until it quits.
    fn quits(mut self) {
        drop(self.child.stdin.take());
        let end = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "still runs after stdin closed");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_server_shows_its_light_and_cpu() {
    let ssh = "#!/bin/sh\ncat > sent\necho up\necho 12\necho 85\nexec sleep 60\n";
    let program = Program::start("HOST =", &[("ssh", ssh)]);
    let first = program.next();
    assert_eq!(words(&first.bar), "connecting buildbox");
    assert_eq!(first.values["up"], false);
    let up = loop {
        let picture = program.next();
        if picture.values.get("cpu").is_some_and(|cpu| *cpu == 85) {
            break picture;
        }
    };
    assert_eq!(words(&up.bar), "up buildbox 85%");
    assert!(described(&up.bar).contains("graph of 2 points, now 85 of 100 in orange"));
    assert_eq!(up.values["up"], true);
    assert_eq!(ids(&up), Vec::<&str>::new());
    program.quits();
}

/// What the server runs prints what the program reads.
#[cfg(target_os = "linux")]
#[test]
fn the_server_s_part_counts_the_cpu() {
    let program = Program::start("HOST =", &[("ssh", "#!/bin/sh\nexec sh\n")]);
    let cpu = loop {
        if let Some(cpu) = program.next().values.get("cpu") {
            break cpu.as_u64().unwrap();
        }
    };
    assert!(cpu <= 100, "{cpu}");
    program.quits();
}

#[test]
fn a_server_that_does_not_answer_says_why_and_can_be_woken() {
    let ssh =
        "#!/bin/sh\necho 'ssh: connect to host buildbox port 22: Host is down' >&2\nexit 255\n";
    let program = Program::start("HOST =", &[("ssh", ssh)]);
    let down = program.until("Not answering since");
    assert!(words(&down.card).contains("Host is down"));
    assert_eq!(ids(&down), ["wake"]);
    assert_eq!(down.values["up"], false);
    program.quits();
}

#[test]
fn disk_space_shows_only_while_it_runs_low() {
    for (gb, bar) in [
        (200, ""),
        (20, "disk icon in orange, \"20 GB\" in orange"),
        (5, "disk icon in red, \"5 GB\" in red"),
    ] {
        let df = format!(
            "#!/bin/sh\necho 'Filesystem 1024-blocks Used Available Capacity Mounted on'\n\
             echo '/dev/disk1 900000000 1 {} 50% /'\n",
            gb * 1024 * 1024 + 7
        );
        let mut program = Program::start("df -Pk", &[("df", &df)]);
        let shown = program.next();
        assert_eq!(described(&shown.bar), bar);
        assert_eq!(shown.values["free_gb"], gb);
        assert!(program.child.wait().unwrap().success());
    }
}

#[test]
fn the_clock_draws_its_hands() {
    let program = Program::start("Asia/Tokyo", &[]);
    let shown = program.next();
    assert!(words(&shown.bar).starts_with("Tokyo "));
    assert!(described(&shown.bar).starts_with("SVG drawing, read out as \"Tokyo\", \""));
    program.quits();
}

#[test]
fn ci_is_kept_by_project_and_asked_for_where_the_user_stays() {
    let gh = "#!/bin/sh\necho \"$4\" >> \"${0%/*}/asked\"\n\
              [ \"$4\" = red ] && end=failure || end=success\n\
              echo \"[{\\\"conclusion\\\": \\\"$end\\\"}]\"\n";
    let mut program = Program::start("\"gh\", \"run\"", &[("gh", gh)]);
    let path = program.dir.path().to_owned();
    let at = |branch: &str| Focus {
        path: Some(path.display().to_string()),
        branch: Some(branch.to_owned()),
        ..Focus::default()
    };
    let told = |at: &Focus| serde_json::json!({ "focus": at }).to_string();
    let next = |program: &Program| {
        let line = program.lines.recv_timeout(Duration::from_secs(20)).unwrap();
        let shown = read(&line, &|_| Err("no files".to_owned())).unwrap();
        (words(&shown.picture.bar), shown.focus.unwrap())
    };
    let about = |at: Focus| Asked::About(at);
    assert_eq!(next(&program), (String::new(), Asked::Plainly));
    program.tell(&told(&at("main")));
    assert_eq!(next(&program), (String::new(), about(at("main"))));
    let main = ("passing CI".to_owned(), about(at("main")));
    assert_eq!(next(&program), main);
    // Through one on the way to another, and back to what is known.
    program.tell(&told(&at("passed-by")));
    program.tell(&told(&at("red")));
    assert_eq!(next(&program), (String::new(), about(at("passed-by"))));
    assert_eq!(next(&program), (String::new(), about(at("red"))));
    let red = ("failing CI".to_owned(), about(at("red")));
    assert_eq!(next(&program), red);
    program.tell(r#"{"later": 1}"#);
    program.tell(&told(&at("main")));
    assert_eq!(next(&program), main);
    program.tell(&told(&Focus::default()));
    let nowhere = (String::new(), about(Focus::default()));
    assert_eq!(next(&program), nowhere);
    let asked = std::fs::read_to_string(path.join("bin/asked")).unwrap();
    assert_eq!(asked, "main\nred\n");
    program.quits();
}
