//! How a mention of another Chasm session, `@session:<id>`, shows: as a
//! file mention's chip with the agent icon, the session's title and where
//! it works, faint: its worktree's directory, else its project's name. The
//! tooltip names the session. The text stays as typed, so an agent reads
//! the ID and can look the session up with `chasm agent read <id>`.

use std::collections::HashMap;
use std::path::Path;

use chasm_model::SessionId;
use chasm_protocol::{Disposition, Key, Row};
use chasm_ui::inline_text::{self, Segment};
use gpui::App;

use super::facts::{Facts, Place};
use super::file_mention::{self, Look, shorten_middle};
use crate::icons::Icon;
use crate::sync::SyncHub;

/// Longest title a chip shows whole; a longer one loses its middle.
const TITLE_MAX: usize = 40;
/// Longest place a chip shows whole; a longer one loses its middle.
const PLACE_MAX: usize = 24;

/// How the chip of a mention of `session` shows, as `rows`, the `Index`,
/// know it; a session they don't list shows muted, by its ID.
pub fn look(session: SessionId, rows: Option<&HashMap<Key, Row>>) -> Look {
    let summary = rows.and_then(|rows| {
        rows.values().find_map(|r| match r {
            Row::Session(s) if s.id == session => Some(s),
            _ => None,
        })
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

/// [`look`], from the `Index` the app holds.
pub fn look_in_app(session: SessionId, cx: &App) -> Look {
    let hub = SyncHub::try_global(cx);
    look(session, hub.as_ref().and_then(|h| h.read(cx).index()))
}

/// A mention of `session` as a sent prompt's segments: a chip that shows
/// the session on a click.
pub fn segments(session: SessionId, zoom: f32, cx: &App) -> Vec<Segment> {
    let open: inline_text::OpenLink = Box::new(move |window, cx| {
        window.dispatch_action(Box::new(ShowMentionedSession(session)), cx);
    });
    file_mention::segments(&look_in_app(session, cx), zoom, open, None)
}

/// Asks the shell to show a mentioned session.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct ShowMentionedSession(pub SessionId);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::model::tests::{id, project, session, worktree};
    use chasm_protocol::SessionStatus;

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
        let linked = look(id(1), Some(&rows));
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
        let main = look(id(2), Some(&rows));
        assert_eq!(
            (main.name.as_str(), main.parent.as_deref()),
            ("Claude", Some("chasm"))
        );
    }

    #[test]
    fn a_session_unknown_to_the_index_shows_muted_by_its_id() {
        let look = look(id(7), Some(&rows(Vec::new())));
        assert!(look.missing);
        assert_eq!(look.name, "session 01JEB6Q8");
        assert_eq!(look.tip, format!("Session {} — not found", id(7)));
    }
}
