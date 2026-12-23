//! Browsing the index a page at a time: every session that matches a
//! query and a [`Filter`], most recently active first, and a session's
//! messages a page at a time from the newest.
//!
//! Unlike [`Searcher::search`], which stops reading matches once it has
//! enough sessions, a browse lists every match: a page holds the sessions
//! after the last one of the page before in one total order (`last_ms`,
//! then the session's row ID, both descending), so paging never skips or
//! repeats one that didn't change meanwhile. Sessions listed only because
//! they mention a directory ([`Filter::mentions`]) come after the rest, in
//! that same order.

use std::path::PathBuf;

use rusqlite::OptionalExtension;

use super::{COUNTS_SQL, Counts, Hit, Result, SCAN_CAP, Searcher, Snippet, TIME_SHIFT};
use crate::snippet::{self, Term};
use crate::{Harness, Role};

/// Which sessions a browse lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub harness: Option<Harness>,
    /// Last active at or after this time, in Unix milliseconds.
    pub since_ms: Option<i64>,
    /// Last active before this time.
    pub until_ms: Option<i64>,
    /// Where they ran; `None` lists sessions wherever they ran.
    pub scope: Option<Scope>,
    /// A directory whose mention in a prompt or reply lists a session that
    /// ran outside `scope` too, after those inside; see [`Mention`].
    pub mentions: Option<String>,
    /// Sessions other tools started are listed too ([`super::hidden`]);
    /// side chats' never are.
    pub hidden: bool,
    /// Only this profile's sessions; `None` lists every session, those of
    /// no known profile among them.
    pub profile: Option<String>,
    /// Only these sessions, by harness and native ID; `None` lists any.
    pub only: Option<Vec<(Harness, String)>>,
}

/// Which directories' sessions are listed, by the directories that hold
/// them: a session belongs to the deepest root that is its directory or
/// contains it, or, for an exact root, that is its directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    /// Each root, with whether its sessions are listed.
    pub roots: Vec<(String, bool)>,
    /// The roots that hold only their own directory: a folder project's
    /// folder, whose sessions are only those started in it.
    pub exact: Vec<String>,
    /// Whether sessions under no root are, those with no known directory
    /// among them.
    pub others: bool,
}

impl Scope {
    /// Whether a session that ran in `cwd` (empty when unknown) is listed.
    pub fn admits(&self, cwd: &str) -> bool {
        let holds = |root: &str| {
            let exact = self.exact.iter().any(|e| e == root);
            // `/` holds every known directory.
            let root = root.trim_end_matches('/');
            !cwd.is_empty()
                && cwd
                    .strip_prefix(root)
                    .is_some_and(|rest| rest.is_empty() || (!exact && rest.starts_with('/')))
        };
        self.roots
            .iter()
            .filter(|(root, _)| holds(root))
            .max_by_key(|(root, _)| root.trim_end_matches('/').len())
            .map_or(self.others, |&(_, admitted)| admitted)
    }
}

/// How prompts and replies name a directory: by the end of its path, since
/// they shorten what is before it.
///
/// That is its last two components, or more while the first of them is a
/// directory every repository's worktrees may be in, as in
/// `acme/.worktrees/fix`: `.worktrees/fix` alone names another's as well.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mention(String);

impl Mention {
    fn of(path: &str) -> Self {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let mut from = parts.len().saturating_sub(2);
        while from > 0 && (parts[from].starts_with('.') || parts[from] == "worktrees") {
            from -= 1;
        }
        Self(parts[from..].join("/"))
    }

    /// The FTS5 phrase of its words, which every mention matches; none
    /// without a word to find.
    fn phrase(&self) -> Option<String> {
        let words: Vec<&str> = (self.0.split(|c: char| !c.is_alphanumeric()))
            .filter(|w| !w.is_empty())
            .collect();
        (!words.is_empty()).then(|| format!("\"{}\"", words.join(" ")))
    }

    /// Whether `text` names the directory or something in it, not one
    /// whose name only starts or ends the same, as `fix-2` for `fix`.
    fn is_in(&self, text: &str) -> bool {
        let in_name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
        text.match_indices(&self.0).any(|(at, found)| {
            let before = text[..at].chars().next_back();
            let mut after = text[at + found.len()..].chars();
            let starts = before.is_none_or(|c| !in_name(c) && c != '.');
            let ends = match after.next() {
                // A sentence's end, not an extension.
                Some('.') => after.next().is_none_or(|c| !in_name(c)),
                Some(c) => !in_name(c),
                None => true,
            };
            starts && ends
        })
    }
}

/// Where a page ends: the next page starts after this session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub last_ms: i64,
    /// The session's row ID, which orders sessions active at the same
    /// time.
    pub id: i64,
    /// It is listed for [`Filter::mentions`], after every session of the
    /// scope.
    pub mentioning: bool,
}

/// One page of a browse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub hits: Vec<Hit>,
    /// Where the next page starts; `None` on the last.
    pub next: Option<Position>,
}

/// One indexed prompt or reply of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Its place in the index: later messages have greater IDs.
    pub id: i64,
    pub role: Role,
    pub at_ms: i64,
    pub text: String,
}

/// A page of a session's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Messages {
    /// Oldest first.
    pub messages: Vec<Message>,
    /// Messages before the first one are indexed.
    pub earlier: bool,
}

/// Messages of a session read at most for its snippet, newest first.
const SNIPPET_SCAN: i64 = 400;

const COLUMNS: &str =
    "s.harness, s.native_id, s.title, s.cwd, s.path, s.last_ms, s.id, s.profile_id";

/// Session `s` ran in the scope.
const INSIDE: &str = "s.cwd IN (SELECT value FROM json_each(:cwds))";
const INSIDE_OR_MENTIONING: &str = "(s.cwd IN (SELECT value FROM json_each(:cwds)) \
     OR s.id IN (SELECT value FROM json_each(:mentioning)))";
/// Session `s` is after the last page's, with those in the scope first.
const AFTER_WITH_MENTIONING: &str = "(s.cwd IN (SELECT value FROM json_each(:cwds)), \
     s.last_ms, s.id) < (:after_inside, :after_ms, :after_id)";

impl Searcher {
    /// Up to `limit` sessions after `after` that match `query` and
    /// `filter`, most recently active first, those only mentioning
    /// [`Filter::mentions`] last. A session matches when its title, directory and messages together contain every word of the
    /// query, the last as a prefix while it is being typed; an empty query
    /// matches every session.
    pub fn browse(
        &self,
        query: &str,
        filter: &Filter,
        after: Option<Position>,
        limit: usize,
    ) -> Result<Page> {
        self.browse_with_titles(query, filter, after, limit, &[])
    }

    /// Like [`Self::browse`], including matches on Chasm's session names.
    pub fn browse_with_titles(
        &self,
        query: &str,
        filter: &Filter,
        after: Option<Position>,
        limit: usize,
        titles: &[super::TitleMatch],
    ) -> Result<Page> {
        let words = snippet::words(query);
        let terms: Vec<Term> = words.iter().flatten().cloned().collect();
        let expr = snippet::fts_expr(&words);
        // Every read below sees one commit of the indexer.
        let _snapshot = self.conn.unchecked_transaction()?;
        let cwds = filter
            .scope
            .as_ref()
            .map(|scope| self.admitted(scope))
            .transpose()?;
        let mentioning = match (&cwds, &filter.mentions) {
            (Some(_), Some(path)) => Some(self.mentioning(&Mention::of(path))?),
            _ => None,
        };
        let only = filter.only.as_ref().map(|only| {
            let ids: Vec<_> = only.iter().map(|(h, id)| (h.as_str(), id)).collect();
            serde_json::to_string(&ids).expect("strings encode")
        });
        // Only the filters set, so SQLite seeks to the cursor in
        // `sessions_recent` rather than reading every session before it.
        let harness = filter.harness.map(Harness::as_str);
        let after_ms = after.map(|a| a.last_ms);
        let after_id = after.map(|a| a.id);
        let after_inside = after.map(|a| !a.mentioning);
        let limit_param = limit as i64 + 1;
        let mut conds = vec!["1"];
        conds.push(match filter.hidden {
            true => super::NOT_SIDE_CHAT,
            false => super::VISIBLE,
        });
        let mut params: Vec<(&str, &dyn rusqlite::ToSql)> = Vec::new();
        let names;
        if let Some(expr) = &expr {
            names = serde_json::to_string(titles).unwrap();
            params.push((":names", &names));
            params.push((":expr", expr));
        }
        if let Some(harness) = &harness {
            conds.push("s.harness = :harness");
            params.push((":harness", harness));
        }
        if let Some(profile) = &filter.profile {
            conds.push("s.profile_id = :profile");
            params.push((":profile", profile));
        }
        if let Some(since) = &filter.since_ms {
            conds.push("s.last_ms >= :since");
            params.push((":since", since));
        }
        if let Some(until) = &filter.until_ms {
            conds.push("s.last_ms < :until");
            params.push((":until", until));
        }
        if let Some(cwds) = &cwds {
            conds.push(match mentioning {
                None => INSIDE,
                Some(_) => INSIDE_OR_MENTIONING,
            });
            params.push((":cwds", cwds));
        }
        if let Some(mentioning) = &mentioning {
            params.push((":mentioning", mentioning));
        }
        if let Some(only) = &only {
            conds.push(
                "(s.harness, s.native_id) IN \
                 (SELECT value ->> 0, value ->> 1 FROM json_each(:only))",
            );
            params.push((":only", only));
        }
        if let (Some(ms), Some(id)) = (&after_ms, &after_id) {
            conds.push(match mentioning {
                None => "(s.last_ms, s.id) < (:after_ms, :after_id)",
                Some(_) => AFTER_WITH_MENTIONING,
            });
            if mentioning.is_some() {
                params.push((":after_inside", &after_inside));
            }
            params.push((":after_ms", ms));
            params.push((":after_id", id));
        }
        // One more than asked tells whether there is another page.
        params.push((":limit", &limit_param));
        let conds = conds.join(" AND ");
        // Without mentions every session is inside, and SQLite reads them
        // in `sessions_recent`'s order.
        let (inside, order) = match mentioning {
            None => ("1", "s.last_ms DESC, s.id DESC"),
            Some(_) => (INSIDE, "inside DESC, s.last_ms DESC, s.id DESC"),
        };
        let sql = match expr {
            None => format!(
                "SELECT {COLUMNS}, {inside} AS inside, {COUNTS_SQL} FROM sessions s \
                 WHERE {conds} ORDER BY {order} LIMIT :limit"
            ),
            // One document per session, so a word in most messages
            // matches each session once.
            Some(_) => format!(
                "SELECT {COLUMNS}, {inside} AS inside, {COUNTS_SQL} FROM sessions s WHERE s.id IN (\
                     SELECT rowid FROM sessions_text WHERE sessions_text MATCH :expr \
                     UNION ALL {}) AND {conds} \
                 ORDER BY {order} LIMIT :limit",
                super::title_matches("sessions_text")
            ),
        };
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let params = params.as_slice();
        let mut rows: Vec<(Hit, i64, bool)> = stmt
            .query_map(params, |r| {
                let harness: String = r.get(0)?;
                let hit = Hit {
                    harness: Harness::parse(&harness).ok_or_else(|| {
                        rusqlite::Error::InvalidColumnType(0, harness, rusqlite::types::Type::Text)
                    })?,
                    native_id: r.get(1)?,
                    title: r.get(2)?,
                    title_matches: Vec::new(),
                    cwd: r.get(3)?,
                    path: PathBuf::from(r.get::<_, String>(4)?),
                    last_ms: r.get(5)?,
                    profile: r.get(7)?,
                    snippet: None,
                    counts: Counts::read(r, 9)?,
                };
                Ok((hit, r.get(6)?, r.get(8)?))
            })?
            .collect::<Result<_>>()?;
        drop(stmt);
        let next = match rows.len() > limit {
            true => {
                rows.truncate(limit);
                rows.last().map(|(hit, id, inside)| Position {
                    last_ms: hit.last_ms,
                    id: *id,
                    mentioning: !inside,
                })
            }
            false => None,
        };
        let mut hits = Vec::with_capacity(rows.len());
        for (mut hit, id, _) in rows {
            if !terms.is_empty() {
                hit.title_matches = snippet::matches(&hit.title, &terms);
                hit.snippet = self.newest_match(id, &terms)?;
            }
            hits.push(hit);
        }
        Ok(Page { hits, next })
    }

    /// The newest of the session's messages that holds every term, else
    /// the newest that holds any, among the last [`SNIPPET_SCAN`] holding
    /// the longest; none when only its title or directory does.
    fn newest_match(&self, session: i64, terms: &[Term]) -> Result<Option<Snippet>> {
        // SQLite skips the messages without the longest term anywhere in
        // them, ignoring ASCII case; the words are checked below.
        let needle = terms
            .iter()
            .filter(|t| t.text.is_ascii())
            .max_by_key(|t| t.text.len())
            .map_or_else(|| "%".to_owned(), |t| format!("%{}%", t.text));
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, role, text FROM items INDEXED BY items_timeline \
             WHERE session_id = ?1 AND role IN (?2, ?3) AND text LIKE ?5 \
             ORDER BY id DESC LIMIT ?4",
        )?;
        let mut rows = stmt.query(rusqlite::params![
            session,
            Role::User.as_i64(),
            Role::Assistant.as_i64(),
            SNIPPET_SCAN,
            needle
        ])?;
        let mut any: Option<(i64, i64, String)> = None;
        while let Some(r) = rows.next()? {
            let text: String = r.get(2)?;
            let found = terms.iter().filter(|t| snippet::holds(&text, t)).count();
            if found == 0 {
                continue;
            }
            let row = (r.get(0)?, r.get(1)?, text);
            if found == terms.len() {
                any = Some(row);
                break;
            }
            any.get_or_insert(row);
        }
        Ok(any.map(|(id, role, body)| {
            let (text, matches) = snippet::snippet(&body, terms);
            Snippet {
                role: Role::from_i64(role),
                text,
                matches,
                at_ms: id >> TIME_SHIFT,
            }
        }))
    }

    /// The directories sessions ran in that `scope` admits, as a JSON
    /// array; the empty one stands for sessions with none known.
    fn admitted(&self, scope: &Scope) -> Result<String> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT DISTINCT cwd FROM sessions")?;
        let cwds: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(|cwd| match cwd {
                Ok(cwd) if !scope.admits(&cwd) => None,
                other => Some(other),
            })
            .collect::<Result<_>>()?;
        Ok(serde_json::to_string(&cwds).expect("strings encode"))
    }

    /// The sessions with a prompt or reply that holds `mention`, as a JSON
    /// array of row IDs; of the messages with its words, only the newest
    /// [`SCAN_CAP`] are read.
    fn mentioning(&self, mention: &Mention) -> Result<String> {
        let mut found = std::collections::BTreeSet::new();
        if let Some(phrase) = mention.phrase() {
            let mut stmt = self.conn.prepare_cached(
                "SELECT i.session_id, i.text FROM items_fts f JOIN items i ON i.id = f.rowid \
                 WHERE items_fts MATCH ?1 ORDER BY f.rowid DESC LIMIT ?2",
            )?;
            let mut rows = stmt.query(rusqlite::params![phrase, SCAN_CAP as i64])?;
            while let Some(r) = rows.next()? {
                let session: i64 = r.get(0)?;
                if !found.contains(&session) && mention.is_in(r.get_ref(1)?.as_str()?) {
                    found.insert(session);
                }
            }
        }
        Ok(serde_json::to_string(&found).expect("numbers encode"))
    }

    /// Up to `limit` messages of `harness`'s session `native_id` before
    /// the message `before` (from the newest when `None`), oldest first;
    /// `None` when the index doesn't hold the session.
    pub fn messages_page(
        &self,
        harness: Harness,
        native_id: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Option<Messages>> {
        let _snapshot = self.conn.unchecked_transaction()?;
        let session: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM sessions WHERE harness = ?1 AND native_id = ?2",
                rusqlite::params![harness.as_str(), native_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(session) = session else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, role, text FROM items WHERE session_id = ?1 AND id < ?2 \
             ORDER BY id DESC LIMIT ?3",
        )?;
        let mut messages: Vec<Message> = stmt
            .query_map(
                rusqlite::params![session, before.unwrap_or(i64::MAX), limit as i64 + 1],
                |r| {
                    let id: i64 = r.get(0)?;
                    Ok(Message {
                        id,
                        role: Role::from_i64(r.get(1)?),
                        at_ms: id >> TIME_SHIFT,
                        text: r.get(2)?,
                    })
                },
            )?
            .collect::<Result<_>>()?;
        let earlier = messages.len() > limit;
        messages.truncate(limit);
        messages.reverse();
        Ok(Some(Messages { messages, earlier }))
    }
}
