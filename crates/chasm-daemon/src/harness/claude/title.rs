//! Claude's name for a session, read from its transcript: the one the
//! user gave it, else the one Claude generated. Claude generates titles
//! only in interactive sessions, so a session started in chasm usually has
//! none and goes by its first prompt; one started in the CLI keeps the
//! title it had there.

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chasm_history::Adapter;
use chasm_history::Parsed;
use chasm_history::adapters::{Claude, LineState};
use chasm_model::LiveState;
use memchr::memmem;

use crate::claude_jsonl;
use crate::harness::Observer;
use crate::source::RunSource;

/// How often the transcript is looked at again.
const EVERY: Duration = Duration::from_secs(5);

/// The lines that name the session; every other line is skipped before
/// it is decoded. Claude writes its transcript as compact JSON.
static TITLE_LINES: LazyLock<[memmem::Finder<'static>; 3]> = LazyLock::new(|| {
    [
        memmem::Finder::new(br#""type":"custom-title""#),
        memmem::Finder::new(br#""type":"ai-title""#),
        memmem::Finder::new(br#""type":"summary""#),
    ]
});

/// Where the transcript of a provider session is.
type Find = Box<dyn Fn(&str) -> Option<PathBuf> + Send>;

pub(super) struct Transcript {
    find: Find,
    provider: String,
    path: Option<PathBuf>,
    /// How far the transcript is read: always to the end of a line.
    offset: u64,
    state: LineState,
    /// What the lines read so far tell; only its title is kept.
    parsed: Parsed,
    read_at: Option<Instant>,
}

impl Transcript {
    /// The transcript of `session`'s provider session, where
    /// [`claude_jsonl::locate`] finds it, `own` the Claude directory of
    /// the session's profile.
    pub(super) fn new(source: Arc<RunSource>, session: &str, own: PathBuf) -> Self {
        let session = session.to_owned();
        Self::with(Box::new(move |sid| {
            claude_jsonl::locate(source.as_ref(), Some(&session), sid, &own)
                .ok()
                .flatten()
        }))
    }

    fn with(find: Find) -> Self {
        Self {
            find,
            provider: String::new(),
            path: None,
            offset: 0,
            state: LineState::default(),
            parsed: Parsed::default(),
            read_at: None,
        }
    }

    /// Reads the lines appended since the last read. A line still being
    /// written is left for the next.
    fn read(&mut self) -> std::io::Result<()> {
        if self.path.is_none() {
            self.path = (self.find)(&self.provider);
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut file = match File::open(path) {
            Ok(file) => file,
            // Moved or removed: looked for again next time.
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.path = None;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        let len = file.metadata()?.len();
        if len < self.offset {
            // Rewritten: read it again from the start.
            self.offset = 0;
            self.state = LineState::default();
            self.parsed = Parsed::default();
        }
        if len == self.offset {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let parser = Claude::at(PathBuf::new());
        let source = chasm_history::Source {
            harness: parser.harness(),
            path: path.clone(),
            compressed: false,
            native_id: None,
        };
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 || line.last() != Some(&b'\n') {
                return Ok(());
            }
            self.offset += n as u64;
            if TITLE_LINES.iter().any(|k| k.find(&line).is_some()) {
                parser.line(&source, &line[..n - 1], &mut self.state, &mut self.parsed);
                self.parsed.items.clear();
            }
        }
    }
}

impl Observer for Transcript {
    fn refresh(&mut self, provider: &str) -> bool {
        let before = self.parsed.title.clone();
        if self.provider != provider {
            let find = std::mem::replace(&mut self.find, Box::new(|_| None));
            *self = Self {
                provider: provider.to_owned(),
                ..Self::with(find)
            };
        }
        if self.read_at.is_none_or(|at| at.elapsed() >= EVERY) {
            self.read_at = Some(Instant::now());
            // A transcript that can't be read now keeps what was read before.
            let _ = self.read();
        }
        self.parsed.title != before
    }

    fn apply(&self, live: &mut LiveState) {
        live.title.clone_from(&self.parsed.title);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use serde_json::json;

    use super::*;

    const SID: &str = "0b9c1d7e-1111-4222-8333-444455556666";

    fn transcript() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects/-tmp-billing");
        fs::create_dir_all(&project).unwrap();
        (dir, project.join(format!("{SID}.jsonl")))
    }

    fn append(path: &PathBuf, text: &str) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn lines(values: &[serde_json::Value]) -> String {
        values.iter().map(|v| format!("{v}\n")).collect()
    }

    /// The transcripts under configuration directory `config`.
    fn at(config: PathBuf) -> Transcript {
        Transcript::with(Box::new(move |sid| claude_jsonl::find(&config, sid)))
    }

    fn read(t: &mut Transcript) -> Option<String> {
        t.read_at = None;
        t.refresh(SID);
        let mut live = LiveState::default();
        t.apply(&mut live);
        live.title
    }

    #[test]
    fn the_users_name_stands_over_claudes() {
        let (dir, path) = transcript();
        let mut t = at(dir.path().to_owned());
        assert_eq!(read(&mut t), None);
        // A prompt names nothing: the first prompt chasmd saw is the
        // session's title without one.
        let prompt = json!({
            "type": "user", "sessionId": SID,
            "message": { "role": "user", "content": "Fix split invoices" },
        });
        append(&path, &lines(&[prompt]));
        assert_eq!(read(&mut t), None);
        append(
            &path,
            &lines(&[json!({ "type": "ai-title", "aiTitle": "Invoice rounding fix" })]),
        );
        assert_eq!(read(&mut t).as_deref(), Some("Invoice rounding fix"));
        append(
            &path,
            &lines(&[
                json!({ "type": "custom-title", "customTitle": "billing" }),
                json!({ "type": "ai-title", "aiTitle": "Something else" }),
            ]),
        );
        assert_eq!(read(&mut t).as_deref(), Some("billing"));
    }

    #[test]
    fn a_line_still_being_written_waits() {
        let (dir, path) = transcript();
        let mut t = at(dir.path().to_owned());
        let line = lines(&[json!({ "type": "ai-title", "aiTitle": "Rename the crate" })]);
        let (head, tail) = line.split_at(20);
        append(&path, head);
        assert_eq!(read(&mut t), None);
        append(&path, tail);
        assert_eq!(read(&mut t).as_deref(), Some("Rename the crate"));
    }

    #[test]
    fn summary_names_an_untitled_session() {
        let (dir, path) = transcript();
        let mut t = at(dir.path().to_owned());
        append(
            &path,
            &lines(&[json!({ "type": "summary", "summary": "Early summary" })]),
        );
        assert_eq!(read(&mut t).as_deref(), Some("Early summary"));
        append(
            &path,
            &lines(&[json!({ "type": "ai-title", "aiTitle": "Better title" })]),
        );
        assert_eq!(read(&mut t).as_deref(), Some("Better title"));
    }
}
