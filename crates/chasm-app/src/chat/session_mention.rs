//! How a mention of another Chasm session, `@session:<id>`, shows: as a
//! file mention's chip with the agent icon, the session's title and where
//! it works, faint: its worktree's directory, else its project's name. The
//! tooltip names the session. The text stays as typed, so an agent reads
//! the ID and can look the session up with `chasm agent read <id>`.
//!
//! A mention of one turn, `@session:<id>#<turn>`, shows the turn in place
//! of where the session works, and its tooltip the start of the turn's
//! prompt, which [`Excerpts`] asks chasmd for. A click shows the session
//! scrolled to the turn.

use std::collections::HashMap;
use std::path::Path;

use chasm_model::{SessionId, SessionMention};
use chasm_protocol::{Disposition, FetchBody, FetchReq, Key, PromptSummary, Row, TimelinePos};
use chasm_ui::inline_text::{self, Segment};
use gpui::{App, AppContext as _, Context, Entity, Global};

use super::facts::{Facts, Place};
use super::file_mention::{self, Look, shorten_middle};
use crate::icons::Icon;
use crate::sync::SyncHub;

/// Longest title a chip shows whole; a longer one loses its middle.
const TITLE_MAX: usize = 40;
/// Longest place a chip shows whole; a longer one loses its middle.
const PLACE_MAX: usize = 24;

/// The longest excerpt of a turn's prompt a tooltip shows, in characters.
const EXCERPT_MAX: usize = 160;

/// How the chip of `mention` shows, as `rows`, the `Index`, know its
/// session, and `excerpt`, the start of a mentioned turn's prompt, if
/// known; a session they don't list shows muted, by its ID.
pub fn look(
    mention: SessionMention,
    rows: Option<&HashMap<Key, Row>>,
    excerpt: Option<&str>,
) -> Look {
    let mut look = session_look(mention.session, rows);
    let Some(turn) = mention.turn else {
        return look;
    };
    look.parent = Some(format!("turn {turn}"));
    if !look.missing {
        look.tip = format!("Turn {turn} of {}", look.tip);
    }
    if let Some(excerpt) = excerpt.map(|e| one_line(e, EXCERPT_MAX)) {
        look.tip.push_str(&format!("\n“{excerpt}”"));
    }
    look
}

/// `text` on one line, its whitespace runs single spaces, cut to `max`
/// characters with an ellipsis.
fn one_line(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    chasm_model::shorten(&joined, max)
}

/// How the chip of a mention of `session` shows, as `rows`, the `Index`,
/// know it; a session they don't list shows muted, by its ID.
fn session_look(session: SessionId, rows: Option<&HashMap<Key, Row>>) -> Look {
    let summary = rows.and_then(|rows| match rows.get(&Key::Session { id: session })? {
        Row::Session(s) => Some(s),
        _ => None,
    });
    let (Some(rows), Some(s)) = (rows, summary) else {
        let short: String = session.to_string().chars().take(8).collect();
        return Look {
            icon: Icon::Warn,
            name: format!("session {short}"),
            parent: None,
            tip: format!("Session {session} — not found"),
            missing: true,
        };
    };
    let title =
        (s.title.clone()).unwrap_or_else(|| crate::harness::short_name(s.harness).to_owned());
    let place = Facts::of(rows, session).and_then(|f| {
        let dir = (f.worktree.as_ref())
            .filter(|_| f.place == Some(Place::Worktree))
            .and_then(|(w, _)| Path::new(&w.path).file_name())
            .map(|n| n.to_string_lossy().into_owned());
        dir.or(f.project_name)
    });
    let archived = matches!(s.disposition, Some(Disposition::Archived { .. }));
    let mut tip = format!("{} session “{title}”", s.harness.display_name());
    if let Some(place) = &place {
        tip.push_str(&format!(" in {place}"));
    }
    if archived {
        tip.push_str(", archived");
    }
    Look {
        icon: Icon::Agent,
        name: shorten_middle(&title, TITLE_MAX),
        parent: place.map(|p| shorten_middle(&p, PLACE_MAX)),
        tip,
        missing: false,
    }
}

/// [`look`], from the `Index` the app holds and the excerpts it was told
/// or asked for. A turn whose excerpt isn't known is asked for.
pub fn look_in_app(mention: SessionMention, cx: &mut App) -> Look {
    let excerpt = mention
        .turn
        .and_then(|turn| Excerpts::of(mention.session, turn, cx));
    let hub = SyncHub::try_global(cx);
    look(
        mention,
        hub.as_ref().and_then(|h| h.read(cx).index()),
        excerpt.as_deref(),
    )
}

/// A mention as a sent prompt's segments: a chip that shows the session,
/// at the turn it names, on a click.
pub fn segments(mention: SessionMention, zoom: f32, cx: &mut App) -> Vec<Segment> {
    let open: inline_text::OpenLink = Box::new(move |window, cx| {
        window.dispatch_action(Box::new(ShowMentionedSession(mention)), cx);
    });
    file_mention::segments(&look_in_app(mention, cx), zoom, open, None)
}

/// Asks the shell to show a mentioned session, at the turn it names.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct ShowMentionedSession(pub SessionMention);

/// The start of the prompt of each turn of the sessions mentions name,
/// for their tooltips: as a copied link's chat told it, else as chasmd
/// lists the session's prompts, asked once per session.
#[derive(Default)]
pub struct Excerpts {
    told: HashMap<(crate::hosts::HostId, SessionId, u32), String>,
    listed: HashMap<(crate::hosts::HostId, SessionId), Listing>,
}

enum Listing {
    Asked,
    Prompts(Vec<String>),
}

struct GlobalExcerpts(Entity<Excerpts>);

impl Global for GlobalExcerpts {}

impl Excerpts {
    /// The app's, made on first use.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalExcerpts>() {
            return g.0.clone();
        }
        let store = cx.new(|_| Self::default());
        cx.set_global(GlobalExcerpts(store.clone()));
        store
    }

    /// Notes the start of `turn`'s prompt in `session` on `host`.
    pub fn tell_for(
        host: &crate::hosts::HostId,
        session: SessionId,
        turn: u32,
        excerpt: String,
        cx: &mut App,
    ) {
        let host = host.clone();
        Self::global(cx).update(cx, |e, cx| {
            e.told.insert((host, session, turn), excerpt);
            cx.notify();
        });
    }

    /// The start of `turn`'s prompt in `session` on the local host, if
    /// known; if not, the session's prompts are asked for, once.
    pub fn of(session: SessionId, turn: u32, cx: &mut App) -> Option<String> {
        let hub = SyncHub::try_global(cx)?;
        Self::of_for(&crate::hosts::HostId::Local, &hub, session, turn, cx)
    }

    /// The start of `turn`'s prompt in `session` on `host`, if known; if
    /// not, the session's prompts are asked for from `hub`, once.
    pub fn of_for(
        host: &crate::hosts::HostId,
        hub: &Entity<SyncHub>,
        session: SessionId,
        turn: u32,
        cx: &mut App,
    ) -> Option<String> {
        let store = Self::global(cx);
        let key = (host.clone(), session);
        let known = store.read(cx).known(host, session, turn);
        if known.is_some() || store.read(cx).listed.contains_key(&key) {
            return known;
        }
        store.update(cx, |e, _| e.listed.insert(key.clone(), Listing::Asked));
        let what = FetchReq::SessionPrompts {
            session,
            before: TimelinePos(i64::MAX as u64),
        };
        let weak = store.downgrade();
        hub.update(cx, |hub, _| {
            hub.fetch_then(what, weak, move |e: &mut Self, _, body, cx| {
                e.listed(key, body.ok(), cx)
            })
        });
        None
    }

    fn known(&self, host: &crate::hosts::HostId, session: SessionId, turn: u32) -> Option<String> {
        if let Some(told) = self.told.get(&(host.clone(), session, turn)) {
            return Some(told.clone());
        }
        match self.listed.get(&(host.clone(), session))? {
            Listing::Prompts(texts) => texts.get(turn.checked_sub(1)? as usize).cloned(),
            Listing::Asked => None,
        }
    }

    /// Takes `session`'s prompts chasmd listed. A failed ask leaves the
    /// session unlisted, to be asked again.
    fn listed(
        &mut self,
        key: (crate::hosts::HostId, SessionId),
        body: Option<FetchBody>,
        cx: &mut Context<Self>,
    ) {
        match body {
            Some(FetchBody::SessionPrompts { prompts }) => {
                let texts = prompts.into_iter().map(|p: PromptSummary| p.text).collect();
                self.listed.insert(key, Listing::Prompts(texts));
                cx.notify();
            }
            _ => {
                self.listed.remove(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::model::tests::{id, project, session, worktree};
    use chasm_protocol::SessionStatus;

    fn whole(n: u8) -> SessionMention {
        SessionMention {
            session: id(n),
            turn: None,
        }
    }

    fn rows(list: Vec<Row>) -> HashMap<Key, Row> {
        list.into_iter().map(|r| (r.key(), r)).collect()
    }

    fn titled(row: Row, title: &str) -> Row {
        match row {
            Row::Session(mut s) => {
                s.title = Some(title.into());
                Row::Session(s)
            }
            row => row,
        }
    }

    #[test]
    fn a_session_shows_its_title_and_where_it_works() {
        let idle = SessionStatus::Idle {};
        let rows = rows(vec![
            project("p", "chasm", "/code/chasm"),
            worktree("p", "/code/chasm", Some("main"), true),
            worktree("p", "/code/chasm__worktrees/login", Some("login"), false),
            titled(
                session(1, "/code/chasm__worktrees/login", Some("p"), idle.clone()),
                "Fix the login redirect",
            ),
            session(2, "/code/chasm", Some("p"), idle),
        ]);
        let linked = look(whole(1), Some(&rows), None);
        assert_eq!(linked.icon, Icon::Agent);
        assert_eq!(linked.name, "Fix the login redirect");
        assert_eq!(linked.parent.as_deref(), Some("login"));
        assert_eq!(
            linked.tip,
            "Claude Code session “Fix the login redirect” in login"
        );
        assert!(!linked.missing);
        // In the main worktree it is named by its project; untitled, by its
        // harness.
        let main = look(whole(2), Some(&rows), None);
        assert_eq!(
            (main.name.as_str(), main.parent.as_deref()),
            ("Claude", Some("chasm"))
        );
    }

    #[test]
    fn a_session_unknown_to_the_index_shows_muted_by_its_id() {
        let look = look(whole(7), Some(&rows(Vec::new())), None);
        assert!(look.missing);
        assert_eq!(look.name, "session 01JEB6Q8");
        assert_eq!(look.tip, format!("Session {} — not found", id(7)));
    }

    #[test]
    fn a_turn_shows_in_place_of_where_the_session_works() {
        let rows = rows(vec![
            project("p", "chasm", "/code/chasm"),
            worktree("p", "/code/chasm__worktrees/login", Some("login"), false),
            titled(
                session(
                    1,
                    "/code/chasm__worktrees/login",
                    Some("p"),
                    SessionStatus::Idle {},
                ),
                "Fix the login redirect",
            ),
        ]);
        let turn = SessionMention::turn(id(1), 12);
        let shown = look(turn, Some(&rows), Some("  Why does the\nredirect loop?"));
        assert_eq!(shown.name, "Fix the login redirect");
        assert_eq!(shown.parent.as_deref(), Some("turn 12"));
        assert_eq!(
            shown.tip,
            "Turn 12 of Claude Code session “Fix the login redirect” in login\n\
             “Why does the redirect loop?”"
        );
        let unknown = look(SessionMention::turn(id(7), 3), Some(&rows), None);
        assert!(unknown.missing);
        assert_eq!(unknown.parent.as_deref(), Some("turn 3"));
        assert_eq!(unknown.tip, format!("Session {} — not found", id(7)));
    }
}
