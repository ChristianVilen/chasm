//! What an agent does with its chat's browser through `chasm browser`:
//! reads the page, acts on it and captures it, on the page the user sees.
//! Each call is answered once, through chasmd, whatever becomes of it.
use std::time::{Duration, Instant};

use super::*;
use crate::sync::state::BrowserCalled;
use futures_lite::future;
use chasm_protocol::{BrowserCommand, BrowserReply};
use gpui::{AsyncWindowContext, WeakEntity};
use serde_json::json;

/// Reads and acts on the page in Chasm's own script world.
const AGENT: &str = include_str!("agent.js");
/// Runs an agent's expression in the page's world, where [`EXPRESSION`]
/// stands.
const EVAL: &str = include_str!("eval.js");
const EXPRESSION: &str = "__CHASM_EXPRESSION__";
/// Reads what `console.js` kept, in the page's world.
const CONSOLE: &str = r#"
const read = window[Symbol.for("chasm.console")];
if (!read) return JSON.stringify({ ok: false, error: "The page's console isn't recorded. Reload the page and try again." });
const { entries, dropped } = read(args.clear);
const lines = entries.map((e) => `[${e.level}] ${e.text}`);
if (dropped) lines.unshift(`(${dropped} older messages were dropped)`);
return JSON.stringify({ ok: true, text: lines.length ? lines.join("\n") : "No console messages." });
"#;
/// What a screenshot holds still while it captures: only the page's size,
/// so a page that animates can still be captured.
const VIEWPORT: &str = "JSON.stringify({ width: innerWidth, height: innerHeight, elements: [] })\0";

/// How long a call may take in all, which ends before chasmd stops
/// waiting for its answer.
const CALL_WAIT: Duration = Duration::from_secs(25);
/// How long a call waits for a page that is loading.
const LOAD_WAIT: Duration = Duration::from_secs(15);
/// How long a script may run before the call gives up on it.
const SCRIPT_WAIT: Duration = Duration::from_secs(10);
/// How long after an action a navigation it started is looked for.
const NAVIGATION_GRACE: Duration = Duration::from_millis(300);

const NO_BROWSER: &str =
    "No browser is open beside this chat. Open one with `chasm browser open <port or URL>`.";
const CLOSED: &str = "The browser closed.";

type Answer = Result<String, String>;

/// The most an answer holds, well inside what one message to chasmd may.
const MAX_ANSWER: usize = 1 << 20;

fn reply(call: u64, answer: Answer, cx: &mut App) {
    let bound = |mut text: String| {
        if text.len() > MAX_ANSWER {
            text.truncate(text.floor_char_boundary(MAX_ANSWER));
            text.push_str("… (cut at 1 MiB)");
        }
        text
    };
    let result = answer
        .map(|text| BrowserReply { text: bound(text) })
        .map_err(bound);
    SyncHub::global(cx).update(cx, |hub, _| hub.browser_reply(call, result));
}

impl Shell {
    pub(in crate::shell) fn browser_call(
        &mut self,
        called: &BrowserCalled,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let BrowserCalled { call, request } = called.clone();
        match self.browsers.get(&request.session).cloned() {
            Some(browser) => {
                browser.update(cx, |b, cx| b.agent_call(call, request.command, window, cx))
            }
            None => reply(call, Err(NO_BROWSER.into()), cx),
        }
    }
}

impl Browser {
    /// Refuses what could change the page while the user marks an area on
    /// it.
    fn free_for(&self, command: &BrowserCommand) -> Result<(), &'static str> {
        let reads = matches!(
            command,
            BrowserCommand::Snapshot {} | BrowserCommand::Console { .. }
        );
        if !reads && matches!(self.mode, Mode::Capturing | Mode::Frozen { .. }) {
            return Err(
                "The user is marking an area of this page. Try again once they send or \
                        put away their note.",
            );
        }
        Ok(())
    }

    fn agent_call(
        &mut self,
        call: u64,
        command: BrowserCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(busy) = self.free_for(&command) {
            return reply(call, Err(busy.into()), cx);
        }
        // An address an agent opened waits for its chat to show; a call
        // needs the page now, which loads it out of sight.
        if let Some(url) = self.pending.take() {
            self.navigate(url.as_str(), cx);
        }
        if self.page.is_none() {
            let none = "The browser beside this chat shows no page yet. Open one with \
                        `chasm browser open <port or URL>`.";
            return reply(call, Err(none.into()), cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer(&this, command, cx).await;
            gpui::AsyncApp::update(cx, |cx| reply(call, answer, cx));
        })
        .detach();
    }
}

async fn answer(
    this: &WeakEntity<Browser>,
    command: BrowserCommand,
    cx: &mut AsyncWindowContext,
) -> Answer {
    let deadline = Instant::now() + CALL_WAIT;
    if !matches!(command, BrowserCommand::Reload {}) {
        loaded(this, deadline, cx).await?;
    }
    // The user may have started marking an area meanwhile.
    this.read_with(cx, |b, _| b.free_for(&command))
        .map_err(|_| CLOSED)??;
    if let BrowserCommand::Reload {} = command {
        this.update(cx, |b, cx| {
            b.error = None;
            b.host.load(None);
            // Until the page says it is loading.
            b.status = Some(LOADING.into());
            b.loaded = false;
            cx.notify();
        })
        .map_err(|_| CLOSED)?;
        loaded(this, deadline, cx).await?;
        let url = this
            .read_with(cx, |b, _| b.host.url())
            .map_err(|_| CLOSED)?;
        return Ok(format!("Reloaded {}.", url.unwrap_or_default()));
    }
    match command {
        BrowserCommand::Snapshot {} => {
            let args = json!({ "op": "snapshot" });
            script(this, &agent(this, args, cx)?, false, deadline, cx).await
        }
        BrowserCommand::Click { target } => {
            act(
                this,
                json!({ "op": "click", "target": target }),
                deadline,
                cx,
            )
            .await
        }
        BrowserCommand::Fill { target, text } => {
            let args = json!({ "op": "fill", "target": target, "text": text });
            act(this, args, deadline, cx).await
        }
        BrowserCommand::Press { target, key } => {
            let args = json!({ "op": "press", "target": target, "key": key });
            act(this, args, deadline, cx).await
        }
        BrowserCommand::Eval { expression } => {
            let expression = expression.trim().trim_end_matches(';');
            if expression.is_empty() {
                return Err("Give an expression to evaluate.".into());
            }
            let (before, after) = EVAL.split_once(EXPRESSION).expect("eval.js has its slot");
            let body = format!("{before}{expression}{after}");
            script(this, &body, true, deadline, cx).await
        }
        BrowserCommand::Console { clear } => {
            let body = with(json!({ "clear": clear }), CONSOLE);
            script(this, &body, true, deadline, cx).await
        }
        BrowserCommand::Screenshot {} => screenshot(this, deadline, cx).await,
        BrowserCommand::Reload {} => unreachable!("answered above"),
    }
}

/// Waits for a page that is loading, then fails unless it loaded.
async fn loaded(
    this: &WeakEntity<Browser>,
    deadline: Instant,
    cx: &mut AsyncWindowContext,
) -> Result<(), String> {
    let until = deadline.min(Instant::now() + LOAD_WAIT);
    loop {
        let (status, loaded) = this
            .read_with(cx, |b, _| (b.status.clone(), b.loaded))
            .map_err(|_| CLOSED)?;
        match status.as_deref() {
            None => return Ok(()),
            Some(NOT_LOCAL) if loaded => return Ok(()),
            // On Linux a frame of the loading page may be the one refused.
            Some(LOADING | NOT_LOCAL) if Instant::now() < until => {}
            Some(LOADING) => return Err("The page is still loading.".into()),
            Some(trouble) => return Err(format!("The page didn't load: {trouble}")),
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
}

/// `body` after a line that defines `args`.
fn with(args: serde_json::Value, body: &str) -> String {
    format!("const args = {args};\n{body}")
}

/// The driver, to do what `args` says.
fn agent(
    this: &WeakEntity<Browser>,
    mut args: serde_json::Value,
    cx: &mut AsyncWindowContext,
) -> Result<String, String> {
    args["given"] = this
        .read_with(cx, |b, _| b.refs_given)
        .map_err(|_| CLOSED)?
        .into();
    Ok(with(args, AGENT))
}

/// Runs `body` as an async function in the page's world or chasm's, for
/// the text its envelope holds.
async fn script(
    this: &WeakEntity<Browser>,
    body: &str,
    page: bool,
    deadline: Instant,
    cx: &mut AsyncWindowContext,
) -> Answer {
    if body.contains('\0') {
        return Err("The script holds a NUL character.".into());
    }
    let run = this
        .read_with(cx, |b, _| b.host.run(body, page))
        .map_err(|_| CLOSED)?;
    let wait = SCRIPT_WAIT.min(deadline.saturating_duration_since(Instant::now()));
    let timer = cx.background_executor().timer(wait);
    let raw = future::or(run, async {
        timer.await;
        Err(format!(
            "The page didn't answer within {} s.",
            wait.as_secs()
        ))
    })
    .await?;
    // `{ok: true, text}` or `{ok: false, error}`.
    let envelope: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|_| "The page's script answered with something unreadable.".to_owned())?;
    if let Some(given) = envelope["given"].as_u64() {
        this.update(cx, |b, _| b.refs_given = b.refs_given.max(given))
            .map_err(|_| CLOSED)?;
    }
    let field = |name| envelope[name].as_str().unwrap_or_default().to_owned();
    if envelope["ok"] == true {
        Ok(field("text"))
    } else {
        Err(field("error"))
    }
}

/// Acts on the page, then says where it went if the action navigated.
async fn act(
    this: &WeakEntity<Browser>,
    args: serde_json::Value,
    deadline: Instant,
    cx: &mut AsyncWindowContext,
) -> Answer {
    let state = |b: &Browser| (b.host.url(), b.status.as_deref() == Some(NOT_LOCAL));
    let (before, refused) = this.read_with(cx, |b, _| state(b)).map_err(|_| CLOSED)?;
    let mut text = script(this, &agent(this, args, cx)?, false, deadline, cx).await?;
    cx.background_executor().timer(NAVIGATION_GRACE).await;
    let settled = loaded(this, deadline, cx).await;
    let (after, refuses) = this.read_with(cx, |b, _| state(b)).map_err(|_| CLOSED)?;
    if let Err(trouble) = settled {
        text.push_str(&format!("\n{trouble}"));
    } else if refuses && !refused {
        text.push_str(&format!(
            "\nIt tried to leave the page, which stayed. {NOT_LOCAL}"
        ));
    } else if after != before
        && let Some(url) = after
    {
        text.push_str(&format!("\nThe page is now at {url}."));
    }
    Ok(text)
}

/// Captures the page as shown and writes it to a new PNG, answering with
/// its path.
async fn screenshot(
    this: &WeakEntity<Browser>,
    deadline: Instant,
    cx: &mut AsyncWindowContext,
) -> Answer {
    let capture = this
        .update_in(cx, |b, window, _| {
            (matches!(b.mode, Mode::Live) && !b.covered.get())
                .then(|| b.host.freeze(window, VIEWPORT))
        })
        .map_err(|_| CLOSED)?
        .ok_or(
            "A screenshot needs the page showing beside its chat. Ask the user to view the chat, \
             or read the page with `chasm browser snapshot`.",
        )?;
    let timer = cx
        .background_executor()
        .timer(deadline.saturating_duration_since(Instant::now()));
    let frame = future::or(capture, async {
        timer.await;
        None
    })
    .await
    .ok_or("The page couldn't be captured. Try again.")?;
    let image = frame.image.clone();
    cx.background_spawn(async move {
        let bytes = capture::png(&image)?;
        let path = new_png(&bytes).map_err(|e| format!("Cannot write the screenshot: {e}"))?;
        Ok(path.display().to_string())
    })
    .await
}

/// Writes `bytes` to a new file of the user's alone in the temporary
/// directory.
fn new_png(bytes: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dir = std::env::temp_dir();
    for n in 0.. {
        let path = dir.join(format!("chasm-page-{stamp}-{n}.png"));
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path);
        match file {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("some name is free")
}
