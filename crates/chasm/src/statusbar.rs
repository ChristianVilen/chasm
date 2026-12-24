//! `chasm statusbar`: what stands in the status bar, and the user's own
//! items in it, each a program in the `statusbar` folder beside the config
//! file. chasmd runs those the config lists for the bar while a client
//! follows them, as the app does and as these commands do for as long as
//! they take.

use std::collections::BTreeMap;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use chasm_client::{TopicHandle, View};
use chasm_config::{BarEntry, BarLayout, BarMove, BarPart, BarSide};
use chasm_core::channel::ChannelPaths;
use chasm_core::clock::now_ms;
use chasm_model::status_bar::{MAX_LINE, MAX_SVG, Picture, read, words};
use chasm_protocol::{
    ActResult, Action, StatusItemAct, StatusItemRow, StatusItemState, Topic, item_name,
};
use serde_json::{Value, json};

use crate::agent::digest::age;
use crate::chasmd::Chasmd;

pub mod drawn;
#[cfg(all(test, unix))]
mod guide;

/// How long `check` waits for a program's first line.
const FIRST_LINE: Duration = Duration::from_secs(15);
/// How long a program that printed must keep going before `check` calls it
/// drawn: a mistake after the first line shows at once.
const STAYS_UP: Duration = Duration::from_secs(1);
/// How long chasmd may take to notice a saved file, end the program and start
/// it again. One that failed before still says so for a second of that.
const NOTICED_MS: i64 = 3000;
/// How long `list` and `show` wait for programs that have just been started
/// to print.
const STARTED: Duration = Duration::from_secs(3);

#[derive(clap::Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Statusbar {
    #[command(subcommand)]
    command: Option<Command>,
    /// Print each item as a JSON object, one per line
    #[arg(long)]
    json: bool,
}

#[derive(clap::Subcommand)]
enum Command {
    /// List what is in the status bar, in its order, then what isn't: side,
    /// name, state, and what an item shows and how old that is
    List {
        /// Print each item as a JSON object, one per line
        #[arg(long)]
        json: bool,
    },
    /// Show one item: its state, what went wrong, what it draws and its
    /// values
    Show {
        /// The item: its program's file name, with or without the extension
        item: String,
        /// Print one JSON object, with values, bar and card as the program
        /// prints them
        #[arg(long)]
        json: bool,
    },
    /// After saving a program: wait for its first line, then say what it
    /// draws and what is wrong with it. Exits 1 if it failed or printed
    /// nothing within 15 seconds
    Check {
        /// The item, or - to check one line from stdin without running
        /// anything
        item: String,
    },
    /// End an item's program and start it again
    Restart { item: String },
    /// Put an item in the status bar, and check it as `check` does. Or one
    /// of Chasm's own: connection, agents, memory, pull_request, update or
    /// usage
    On {
        item: String,
        /// At the right of the bar rather than the left
        #[arg(long)]
        right: bool,
    },
    /// Take an item, or one of Chasm's own, out of the status bar. An
    /// item's program stops
    Off { item: String },
    /// Take an item out of the status bar and move its program to the trash
    Remove { item: String },
    /// Click a piece of an item as in the bar, by the id its program gave it
    Click { item: String, id: String },
    /// Print the folder the programs go in, making it if it isn't there
    Path,
}

pub fn run(paths: &ChannelPaths, args: Statusbar) -> Result<ExitCode> {
    let command = args.command.unwrap_or(Command::List { json: args.json });
    match command {
        Command::List { json } => list(paths, json)?,
        Command::Show { item, json } => show(paths, &item, json)?,
        Command::Check { item } => {
            let drawn = match item.as_str() {
                "-" => check_line()?,
                item => {
                    let mut items = Items::open(paths)?;
                    let row = items.find(item)?;
                    check(&mut items, row.file)?
                }
            };
            return Ok(crate::exit_code(drawn));
        }
        Command::Restart { item } => act(paths, &item, StatusItemAct::Restart {}, "restarted")?,
        Command::On { item, right } => {
            let side = right.then_some(BarSide::Right);
            return Ok(crate::exit_code(turn_on(paths, &item, side)?));
        }
        Command::Off { item } => turn_off(paths, &item)?,
        Command::Remove { item } => {
            act(paths, &item, StatusItemAct::Remove {}, "moved to the trash")?;
        }
        Command::Click { item, id } => click(paths, &item, id)?,
        Command::Path => {
            let folder = folder()?;
            std::fs::create_dir_all(&folder)
                .with_context(|| format!("can't make {}", folder.display()))?;
            println!("{}", folder.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The folder the programs are in, which may not exist.
fn folder() -> Result<PathBuf> {
    let config = chasm_config::path_from_process().context("there is no home directory")?;
    let config = std::path::absolute(config)?;
    Ok(config.with_file_name("statusbar"))
}

/// What the config lists for the bar.
fn layout(paths: &ChannelPaths) -> Result<BarLayout> {
    let path = chasm_config::path_from_process().context("there is no home directory")?;
    let home = chasm_core::os::home_dir().context("there is no home directory")?;
    let parsed = chasm_config::load(&path, paths.channel.as_str(), Path::new(&home));
    let config = parsed.config.context("the config file doesn't read")?;
    Ok(config.status_bar.layout())
}

type Rows = BTreeMap<String, StatusItemRow>;

/// The items as chasmd publishes them. Their programs run while this lives.
struct Items<'a> {
    chasmd: Chasmd<'a>,
    topic: TopicHandle,
}

impl<'a> Items<'a> {
    fn open(paths: &'a ChannelPaths) -> Result<Self> {
        let mut chasmd = Chasmd::connect(paths)?;
        let topic = chasmd.follow(Topic::StatusBar {});
        let mut items = Self { chasmd, topic };
        let end = Instant::now() + Duration::from_secs(30);
        if !items.wait(end, |_| true)? {
            bail!("chasmd didn't say which status bar items there are");
        }
        Ok(items)
    }

    /// The items by file name; none while the connection is being restored.
    fn rows(&self) -> Option<&Rows> {
        match self.chasmd.view(self.topic) {
            Some(View::StatusBar(rows)) => Some(rows),
            _ => None,
        }
    }

    /// Waits until `done` holds of the items; `false` if it doesn't by `end`.
    fn wait(&mut self, end: Instant, done: impl Fn(&Rows) -> bool) -> Result<bool> {
        loop {
            if self.rows().is_some_and(&done) {
                return Ok(true);
            }
            if !self.chasmd.changed(Some(end))? {
                return Ok(self.rows().is_some_and(&done));
            }
        }
    }

    /// The item called `name`. One whose file was saved a moment ago is
    /// waited for.
    fn find(&mut self, name: &str) -> Result<StatusItemRow> {
        let folder = folder()?;
        let name = inside(&folder, name);
        // As the config has one without an extension.
        let name = name.strip_prefix("./").unwrap_or(name);
        let saved = file_called(&folder, name);
        if let Some(file) = &saved {
            let end = Instant::now() + STARTED;
            self.wait(end, |rows| rows.contains_key(file))?;
        }
        let rows = self.rows().context("lost the connection to chasmd")?;
        match pick(rows, name)? {
            Some(row) => Ok(row.clone()),
            None => {
                if let Some(file) = saved {
                    bail!(
                        "{} is no status bar item: it must be a program that can be run, \
                         with a #! line, and chmod +x",
                        folder.join(file).display()
                    );
                }
                bail!("no status bar item called {name:?}; {}", there_are(rows))
            }
        }
    }

    fn act(&mut self, file: &str, act: StatusItemAct) -> Result<()> {
        let action = Action::StatusItem {
            file: file.to_owned(),
            act,
        };
        self.ask(file, action)
    }

    fn arrange(&mut self, entry: &BarEntry, to: BarMove) -> Result<()> {
        let action = Action::ArrangeStatusBar {
            entry: entry.clone(),
            to,
        };
        self.ask(&entry.to_string(), action)
    }

    fn ask(&mut self, about: &str, action: Action) -> Result<()> {
        match self.chasmd.act(action)? {
            ActResult::Rejected { reason } => bail!("{about}: {}", crate::fmt::rejection(&reason)),
            _ => Ok(()),
        }
    }
}

/// The part of Chasm's own that `name` is, as in the config.
fn part(name: &str) -> Option<BarEntry> {
    let part = BarPart::ALL.into_iter().find(|p| p.as_str() == name);
    part.map(BarEntry::Part)
}

/// Puts what `name` names in the bar; `false` if it is an item that doesn't
/// work.
fn turn_on(paths: &ChannelPaths, name: &str, side: Option<BarSide>) -> Result<bool> {
    let mut items = Items::open(paths)?;
    let show = BarMove::Show { side };
    if let Some(part) = part(name) {
        items.arrange(&part, show)?;
        println!("{part}: on");
        return Ok(true);
    }
    let file = items.find(name)?.file;
    items.arrange(&BarEntry::Program(file.clone()), show)?;
    let end = Instant::now() + STARTED;
    items.wait(end, |rows| {
        (rows.get(&file)).is_none_or(|row| row.state != StatusItemState::Off {})
    })?;
    check(&mut items, file)
}

fn turn_off(paths: &ChannelPaths, name: &str) -> Result<()> {
    let mut items = Items::open(paths)?;
    let entry = match part(name) {
        Some(part) => part,
        None => match items.find(name) {
            Ok(row) => BarEntry::Program(row.file),
            // The bar may list one whose program is gone.
            Err(e) => match name.parse() {
                Ok(entry) if layout(paths)?.has(&entry) => entry,
                _ => return Err(e),
            },
        },
    };
    items.arrange(&entry, BarMove::Hide {})?;
    println!("{entry}: off");
    Ok(())
}

/// `name`, or the file's name alone where it is a path into `folder`.
fn inside<'a>(folder: &Path, name: &'a str) -> &'a str {
    let path = Path::new(name);
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let there = parent.and_then(|p| chasm_core::os::canonicalize(p).ok());
    match there.is_some() && there == chasm_core::os::canonicalize(folder).ok() {
        true => path.file_name().and_then(|n| n.to_str()).unwrap_or(name),
        false => name,
    }
}

fn there_are(rows: &Rows) -> String {
    match rows.is_empty() {
        true => "there are none yet".to_owned(),
        false => {
            let files: Vec<_> = rows.keys().map(String::as_str).collect();
            format!("there are {}", files.join(", "))
        }
    }
}

/// The item `name` names: its whole file name, else the one without its
/// extension. Fails when that fits two.
fn pick<'a>(rows: &'a Rows, name: &str) -> Result<Option<&'a StatusItemRow>> {
    if let Some(row) = rows.get(name) {
        return Ok(Some(row));
    }
    let fits: Vec<_> = rows.values().filter(|row| row.name() == name).collect();
    match fits.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(row)),
        several => {
            let files: Vec<_> = several.iter().map(|row| row.file.as_str()).collect();
            bail!("{name:?} fits {}; give the whole name", files.join(" and "))
        }
    }
}

/// The names of the files in `folder` that can be items.
fn files(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<_> = (entries.flatten())
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && !name.ends_with('~'))
        .collect();
    files.sort();
    files
}

/// The files that can be items, each with no description, for completions.
pub fn programs() -> Option<Vec<(String, String)>> {
    let files = files(&folder().ok()?).into_iter();
    let programs = files.filter(|file| !file.to_ascii_lowercase().ends_with(".svg"));
    Some(programs.map(|file| (file, String::new())).collect())
}

/// The one file in `folder` that `name` names, whether it is an item or not.
fn file_called(folder: &Path, name: &str) -> Option<String> {
    let mut files = files(folder);
    if let Some(exact) = files.iter().position(|file| file == name) {
        return Some(files.swap_remove(exact));
    }
    files.retain(|file| file.rsplit_once('.').is_some_and(|(stem, _)| stem == name));
    match files.len() {
        1 => files.pop(),
        _ => None,
    }
}

/// Whether the item has said what it will: programs started for this command
/// alone need a moment.
fn has_answered(row: &StatusItemRow) -> bool {
    row.picture.is_some()
        || !row.warnings.is_empty()
        || !matches!(row.state, StatusItemState::Running { .. })
}

fn list(paths: &ChannelPaths, json: bool) -> Result<()> {
    let layout = layout(paths)?;
    let mut items = Items::open(paths)?;
    let end = Instant::now() + STARTED;
    items.wait(end, |rows| rows.values().all(has_answered))?;
    let rows = items.rows().context("lost the connection to chasmd")?;
    if rows.is_empty() && !json {
        eprintln!("no items of your own yet; `chasm skill statusbar` says how to make one");
    }
    let now = now_ms();
    for (side, entry) in listed(&layout, rows) {
        let row = entry.program().and_then(|file| rows.get(file));
        match json {
            true => println!("{}", listed_json(side, &entry, row)),
            false => println!("{}", summary(side, &entry, row, now)),
        }
    }
    Ok(())
}

/// What is in the bar from left to right, then what could be.
fn listed(layout: &BarLayout, rows: &Rows) -> Vec<(Option<BarSide>, BarEntry)> {
    let side = |side| {
        layout
            .side(side)
            .iter()
            .map(move |e| (Some(side), e.clone()))
    };
    let parts = BarPart::ALL.into_iter().map(BarEntry::Part);
    let programs = rows.keys().map(|file| BarEntry::Program(file.clone()));
    side(BarSide::Left)
        .chain(side(BarSide::Right))
        .chain(
            (parts.chain(programs))
                .filter(|entry| !layout.has(entry))
                .map(|entry| (None, entry)),
        )
        .collect()
}

fn side_name(side: Option<BarSide>) -> Option<&'static str> {
    side.map(|side| match side {
        BarSide::Left => "left",
        BarSide::Right => "right",
    })
}

/// What `entry` is or does, with the `row` of a program that is there.
fn entry_state(entry: &BarEntry, row: Option<&StatusItemRow>) -> &'static str {
    match (entry, row) {
        (BarEntry::Part(_), _) => "built-in",
        (_, Some(row)) => state_name(&row.state),
        (_, None) => "missing",
    }
}

/// One line of `list`: side, name, state, what it shows and its age, apart
/// by tabs.
fn summary(
    side: Option<BarSide>,
    entry: &BarEntry,
    row: Option<&StatusItemRow>,
    now: i64,
) -> String {
    let shows = match row.and_then(|row| row.picture.as_deref()) {
        None => "-".to_owned(),
        Some(picture) if picture.bar.is_empty() => "hidden".to_owned(),
        Some(picture) => match words(&picture.bar) {
            words if words.is_empty() => drawn::described(&picture.bar),
            words => words,
        },
    };
    let printed = row.and_then(|row| row.printed_ms);
    let printed = printed.map_or("-".to_owned(), |ms| age(now - ms));
    let side = side_name(side).unwrap_or("-");
    let state = entry_state(entry, row);
    format!("{side}\t{entry}\t{state}\t{shows}\t{printed}")
}

/// One line of `list --json`.
fn listed_json(side: Option<BarSide>, entry: &BarEntry, row: Option<&StatusItemRow>) -> Value {
    let mut out = match (row, entry) {
        (Some(row), _) => to_json(row),
        (None, BarEntry::Part(part)) => json!({ "name": part.as_str() }),
        (None, BarEntry::Program(file)) => json!({ "name": item_name(file), "file": file }),
    };
    out["state"] = json!(entry_state(entry, row));
    out["side"] = json!(side_name(side));
    out
}

fn state_name(state: &StatusItemState) -> &'static str {
    match state {
        StatusItemState::Running { .. } => "running",
        StatusItemState::Waiting { .. } => "waiting",
        StatusItemState::Failed { .. } => "failed",
        StatusItemState::Off {} => "off",
    }
}

fn show(paths: &ChannelPaths, name: &str, json: bool) -> Result<()> {
    let mut items = Items::open(paths)?;
    let file = items.find(name)?.file;
    let end = Instant::now() + STARTED;
    items.wait(end, |rows| rows.get(&file).is_none_or(has_answered))?;
    let row = (items.rows().and_then(|rows| rows.get(&file)))
        .with_context(|| format!("{file} is gone"))?;
    if json {
        println!("{}", to_json(row));
        return Ok(());
    }
    let now = now_ms();
    let state = match &row.state {
        StatusItemState::Running { since_ms } => format!("running for {}", age(now - since_ms)),
        StatusItemState::Waiting { again_ms } => {
            format!("waiting, runs again in {}", age(again_ms - now))
        }
        StatusItemState::Failed {
            again_ms: Some(again_ms),
            ..
        } if *again_ms > now => format!("failed, tried again in {}", age(again_ms - now)),
        StatusItemState::Failed {
            again_ms: Some(_), ..
        } => "failed, being tried again".to_owned(),
        StatusItemState::Failed { .. } => "failed, tried again once the file changes".to_owned(),
        StatusItemState::Off {} => "off, as it isn't in the status bar".to_owned(),
    };
    println!("{}: {state}", row.file);
    println!("program: {}", row.path);
    if let Some(ms) = row.printed_ms {
        println!("printed: {} ago", age(now - ms));
    }
    print!("{}", report(row));
    Ok(())
}

/// An item as `--json` prints it: about its program, then the picture as the
/// program would print it.
fn to_json(row: &StatusItemRow) -> Value {
    let mut out = drawn::line(row.picture.as_deref().unwrap_or(&Picture::default()));
    out.insert("name".into(), json!(row.name()));
    out.insert("file".into(), json!(row.file));
    out.insert("path".into(), json!(row.path));
    out.insert("state".into(), json!(state_name(&row.state)));
    out.insert("warnings".into(), json!(row.warnings));
    if let Some(ms) = row.printed_ms {
        out.insert("printed_ms".into(), json!(ms));
    }
    match &row.state {
        StatusItemState::Running { since_ms } => {
            out.insert("since_ms".into(), json!(since_ms));
        }
        StatusItemState::Waiting { again_ms } => {
            out.insert("again_ms".into(), json!(again_ms));
        }
        StatusItemState::Failed {
            error,
            stderr,
            again_ms,
        } => {
            out.insert("error".into(), json!(error));
            if let Some(stderr) = stderr {
                out.insert("stderr".into(), json!(stderr));
            }
            if let Some(ms) = again_ms {
                out.insert("again_ms".into(), json!(ms));
            }
        }
        StatusItemState::Off {} => {}
    }
    Value::Object(out)
}

/// What went wrong, what is drawn and every warning, a line each.
fn report(row: &StatusItemRow) -> String {
    let mut out = String::new();
    if let StatusItemState::Failed { error, stderr, .. } = &row.state {
        out += &format!("error: {error}\n");
        if let Some(stderr) = stderr.as_deref().filter(|text| !text.trim().is_empty()) {
            out += "stderr:\n";
            crate::fmt::indent(&mut out, stderr);
        }
    }
    if let Some(picture) = row.picture.as_deref() {
        out += &pictured(picture);
    }
    out + &warned(&row.warnings)
}

fn pictured(picture: &Picture) -> String {
    let mut out = match picture.bar.is_empty() {
        true => "bar: empty, so the item is hidden\n".to_owned(),
        false => format!("bar: {}\n", drawn::described(&picture.bar)),
    };
    if !picture.card.is_empty() {
        out += "card:\n";
        for piece in &picture.card {
            let piece = drawn::described(std::slice::from_ref(piece));
            out += &format!("  {piece}\n");
        }
    }
    if !picture.values.is_empty() {
        let values = picture.values.iter().map(|(k, v)| format!("{k}={v}"));
        out += &format!("values: {}\n", values.collect::<Vec<_>>().join(", "));
    }
    out
}

fn warned(warnings: &[String]) -> String {
    let mut out = String::new();
    if !warnings.is_empty() {
        out += "warnings:\n";
        crate::fmt::indent(&mut out, &warnings.join("\n"));
    }
    out
}

/// What `check` says first, which the app looks for in an agent's output to
/// show the item's card.
fn verdict_line(file: &str, drawn: bool) -> String {
    let verdict = if drawn { "drawn" } else { "failed" };
    format!("status bar item {file}: {verdict}")
}

#[derive(Debug, PartialEq, Eq)]
enum Look {
    Drawn,
    Failed,
    /// Its program printed and may still break off.
    Printed,
    /// Nothing yet of the program as it was saved.
    Nothing,
}

/// What `row` says of its program, whose file was saved at `saved_ms`.
fn look(row: &StatusItemRow, saved_ms: i64, now: i64) -> Look {
    let printed = row.picture.as_ref().and(row.printed_ms);
    // Until chasmd noticed the save, the row may be about the old file.
    let noticed = now >= saved_ms + NOTICED_MS;
    match &row.state {
        StatusItemState::Off {} => Look::Failed,
        StatusItemState::Failed { .. } if noticed => Look::Failed,
        StatusItemState::Waiting { .. } if noticed || printed >= Some(saved_ms) => Look::Drawn,
        StatusItemState::Running { since_ms }
            if (noticed || *since_ms >= saved_ms) && printed >= Some(*since_ms) =>
        {
            Look::Printed
        }
        _ => Look::Nothing,
    }
}

/// Waits for what the program `file` prints and says how it looks; `false`
/// if it doesn't work.
fn check(items: &mut Items, file: String) -> Result<bool> {
    let end = Instant::now() + FIRST_LINE;
    let mut printed: Option<Instant> = None;
    let drawn = loop {
        let now = Instant::now();
        if let Some(rows) = items.rows() {
            let row = rows.get(&file).with_context(|| format!("{file} is gone"))?;
            match look(row, saved_ms(Path::new(&row.path)), now_ms()) {
                Look::Drawn => break true,
                Look::Failed => break false,
                Look::Printed => {
                    if now >= *printed.get_or_insert(now) + STAYS_UP {
                        break true;
                    }
                }
                Look::Nothing => printed = None,
            }
        }
        if now >= end && printed.is_none() {
            break false;
        }
        // Not only on a change: what a row means depends on the time too.
        let step = now + Duration::from_millis(200);
        items.chasmd.changed(Some(step))?;
    };
    let row = (items.rows().and_then(|rows| rows.get(&file)))
        .with_context(|| format!("{file} is gone"))?;
    println!("{}", verdict_line(&file, drawn));
    match (&row.state, drawn) {
        (StatusItemState::Off {}, _) => {
            println!(
                "it isn't in the status bar, so its program doesn't run: `chasm statusbar on \
                 {file}` puts it there"
            );
        }
        (StatusItemState::Running { .. }, false) => {
            println!(
                "it runs, but printed no line that could be drawn in {} s: print one as soon as \
                 it starts, and flush it",
                FIRST_LINE.as_secs()
            );
            print!("{}", warned(&row.warnings));
        }
        _ => print!("{}", report(row)),
    }
    Ok(drawn)
}

/// When the file last changed, following a link to it: what is in it, or
/// whether it can be run. 0 if nobody knows.
fn saved_ms(path: &Path) -> i64 {
    let Ok(meta) = std::fs::metadata(path) else {
        return 0;
    };
    let written = (meta.modified().ok())
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis() as i64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        written.max(meta.ctime() * 1000 + meta.ctime_nsec() / 1_000_000)
    }
    #[cfg(not(unix))]
    written
}

/// Checks the first line of stdin as a program's.
fn check_line() -> Result<bool> {
    let mut line = Vec::new();
    // One byte more than fits, so that a longer line is told so.
    let limit = MAX_LINE as u64 + 2;
    std::io::Read::take(std::io::stdin().lock(), limit).read_until(b'\n', &mut line)?;
    let line = String::from_utf8_lossy(&line);
    let folder = folder()?;
    let file = |name: &str| beside(&folder, name);
    match read(line.trim_end_matches(['\n', '\r']), &file) {
        Ok(reading) => {
            println!("line: drawn");
            print!(
                "{}{}",
                pictured(&reading.picture),
                warned(&reading.warnings)
            );
            Ok(true)
        }
        Err(error) => {
            println!("line: failed\nerror: {error}");
            Ok(false)
        }
    }
}

/// The text of the SVG file `name` in the folder.
fn beside(folder: &Path, name: &str) -> Result<String, String> {
    let path = folder.join(name);
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".to_owned());
    }
    if meta.len() > MAX_SVG as u64 {
        return Err(format!("it is over {} KB", MAX_SVG / 1024));
    }
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

fn act(paths: &ChannelPaths, name: &str, act: StatusItemAct, done: &str) -> Result<()> {
    let mut items = Items::open(paths)?;
    let file = items.find(name)?.file;
    items.act(&file, act)?;
    println!("{file}: {done}");
    Ok(())
}

fn click(paths: &ChannelPaths, name: &str, id: String) -> Result<()> {
    let mut items = Items::open(paths)?;
    let file = items.find(name)?.file;
    // A program started for this command draws its buttons first.
    let end = Instant::now() + STARTED;
    let has = |row: &StatusItemRow| {
        (row.picture.as_deref()).is_some_and(|p| drawn::ids(p).contains(&id.as_str()))
    };
    if !items.wait(end, |rows| rows.get(&file).is_none_or(has))? {
        let row = items.rows().and_then(|rows| rows.get(&file));
        let ids = row.and_then(|row| row.picture.as_deref().map(drawn::ids));
        match ids.filter(|ids| !ids.is_empty()) {
            Some(ids) => bail!(
                "{file} shows nothing with the id {id:?}; there are {}",
                ids.join(", ")
            ),
            None => bail!("{file} shows nothing that can be clicked"),
        }
    }
    items.act(&file, StatusItemAct::Click { id: id.clone() })?;
    println!("{file}: clicked {id}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(file: &str, state: StatusItemState, line: Option<(&str, i64)>) -> StatusItemRow {
        let reading = line.map(|(line, _)| read(line, &|_| Err("none".into())).unwrap());
        StatusItemRow {
            file: file.to_owned(),
            path: format!("/Users/me/.config/chasm/statusbar/{file}"),
            state,
            warnings: reading.iter().flat_map(|r| r.warnings.clone()).collect(),
            picture: reading.map(|r| Box::new(r.picture)),
            printed_ms: line.map(|(_, ms)| ms),
        }
    }

    fn running(file: &str) -> StatusItemRow {
        row(file, StatusItemState::Running { since_ms: 0 }, None)
    }

    #[test]
    fn an_item_goes_by_its_file_with_or_without_the_extension() {
        let rows: Rows = ["buildbox.py", "disk", "disk.sh", "load.py", "load.sh"]
            .map(|file| (file.to_owned(), running(file)))
            .into();
        let file = |name| pick(&rows, name).unwrap().map(|row| row.file.as_str());
        assert_eq!(file("buildbox"), Some("buildbox.py"));
        assert_eq!(file("buildbox.py"), Some("buildbox.py"));
        assert_eq!(file("disk"), Some("disk"), "a whole name goes first");
        assert_eq!(file("cpu"), None);
        let error = pick(&rows, "load").unwrap_err().to_string();
        assert_eq!(
            error,
            r#""load" fits load.py and load.sh; give the whole name"#
        );
    }

    #[test]
    fn a_path_into_the_folder_names_its_file() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("statusbar");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("disk.sh").to_str().unwrap().to_owned();
        assert_eq!(inside(&folder, &path), "disk.sh");
        assert_eq!(inside(&folder, "disk"), "disk");
        let other = home.path().join("disk.sh").to_str().unwrap().to_owned();
        assert_eq!(inside(&folder, &other), other);
    }

    #[test]
    fn a_check_waits_for_the_program_as_it_was_saved() {
        let line = r#"{"bar": ["up"]}"#;
        let running = |since_ms, printed| {
            let state = StatusItemState::Running { since_ms };
            row("a.py", state, printed)
        };
        let failed = StatusItemState::Failed {
            error: "exited with 1".into(),
            stderr: None,
            again_ms: None,
        };
        let failed = row("a.py", failed, Some((line, 900)));
        let waiting = |printed| {
            let state = StatusItemState::Waiting { again_ms: 90_000 };
            row("a.py", state, Some((line, printed)))
        };
        let saved = 10_000;
        for (row, now, expected) in [
            // The old program, still there just after the save.
            (running(500, Some((line, 900))), 10_100, Look::Nothing),
            (failed.clone(), 12_000, Look::Nothing),
            (waiting(900), 10_100, Look::Nothing),
            // The old picture stays until the new program prints.
            (running(10_300, Some((line, 900))), 10_400, Look::Nothing),
            (running(10_300, None), 20_000, Look::Nothing),
            (running(10_300, Some((line, 10_500))), 10_600, Look::Printed),
            (waiting(10_500), 10_600, Look::Drawn),
            // Long after the save, the row is about the file as it is.
            (failed, 13_100, Look::Failed),
            (running(500, Some((line, 900))), 13_100, Look::Printed),
            (row("a.py", StatusItemState::Off {}, None), 0, Look::Failed),
        ] {
            assert_eq!(look(&row, saved, now), expected, "{row:?} at {now}");
        }
    }

    #[test]
    fn json_has_the_picture_as_the_program_printed_it() {
        let line = r#"{"bar": [{"dot": "green"}, "buildbox"], "values": {"up": true}}"#;
        let state = StatusItemState::Running { since_ms: 5 };
        assert_eq!(
            to_json(&row("buildbox.py", state, Some((line, 7)))),
            json!({
                "name": "buildbox", "file": "buildbox.py",
                "path": "/Users/me/.config/chasm/statusbar/buildbox.py",
                "state": "running", "since_ms": 5, "printed_ms": 7, "warnings": [],
                "bar": [{"dot": "green"}, "buildbox"], "card": [], "values": {"up": true},
            })
        );
        let state = StatusItemState::Failed {
            error: "exited with 1".into(),
            stderr: Some("oh".into()),
            again_ms: None,
        };
        let failed = to_json(&row("a.py", state, None));
        assert_eq!(failed["error"], "exited with 1");
        assert_eq!(failed["values"], json!({}), "a script can always look");
    }

    #[test]
    fn a_list_line_says_what_is_seen() {
        let program = BarEntry::Program("a.py".into());
        let left = Some(BarSide::Left);
        let shown = |line| {
            let state = StatusItemState::Waiting { again_ms: 0 };
            let row = row("a.py", state, Some((line, 0)));
            summary(left, &program, Some(&row), 3000)
        };
        assert_eq!(shown(r#"{"bar": ["up"]}"#), "left\ta.py\twaiting\tup\t3s");
        assert_eq!(shown(r#"{"bar": []}"#), "left\ta.py\twaiting\thidden\t3s");
        assert_eq!(
            shown(r#"{"bar": [{"dot": "red"}]}"#),
            "left\ta.py\twaiting\tred dot\t3s"
        );
        let off = row("a.py", StatusItemState::Off {}, None);
        assert_eq!(summary(None, &program, Some(&off), 0), "-\ta.py\toff\t-\t-");
        assert_eq!(
            summary(left, &program, None, 0),
            "left\ta.py\tmissing\t-\t-"
        );
        let memory = part("memory").unwrap();
        let line = summary(Some(BarSide::Right), &memory, None, 0);
        assert_eq!(line, "right\tmemory\tbuilt-in\t-\t-");
        assert_eq!(
            listed_json(None, &memory, None),
            json!({"name": "memory", "state": "built-in", "side": null})
        );
    }

    #[test]
    fn a_list_has_the_bar_in_its_order_and_then_the_rest() {
        let rows: Rows = ["a.sh", "b.sh"]
            .map(|file| (file.to_owned(), running(file)))
            .into();
        let names = |names: &str| -> Vec<BarEntry> {
            names.split(' ').map(|name| name.parse().unwrap()).collect()
        };
        let layout = BarLayout {
            left: names("agents b.sh gone.sh"),
            right: names("usage connection"),
        };
        let listed: Vec<_> = (listed(&layout, &rows).into_iter())
            .map(|(side, entry)| format!("{} {entry}", side_name(side).unwrap_or("-")))
            .collect();
        assert_eq!(
            listed,
            [
                "left agents",
                "left b.sh",
                "left gone.sh",
                "right usage",
                "right connection",
                "- memory",
                "- pull_request",
                "- update",
                "- a.sh"
            ]
        );
    }

    #[test]
    fn a_report_has_the_error_the_picture_and_the_warnings() {
        let state = StatusItemState::Failed {
            error: "exited with 1: KeyError: 'cpu'".into(),
            stderr: Some("Traceback\nKeyError: 'cpu'".into()),
            again_ms: None,
        };
        let line = r#"{"bar": [], "card": ["a", {"dot": "lime"}], "values": {"cpu": 81}}"#;
        let report = report(&row("a.py", state, Some((line, 0))));
        assert!(
            report.starts_with(
                "error: exited with 1: KeyError: 'cpu'\nstderr:\n  Traceback\n  KeyError: 'cpu'\n\
                 bar: empty, so the item is hidden\ncard:\n  \"a\"\n  grey dot\nvalues: cpu=81\n\
                 warnings:\n  card[1]: no colour called \"lime\""
            ),
            "{report}"
        );
    }
}
