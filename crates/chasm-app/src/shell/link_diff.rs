//! Resolve a chat file menu against the same turn listings as Changes.

use chasm_model::{ActionId, SessionId};
use chasm_protocol::{ChangeScope, Changes, FetchBody, FetchReq, WorktreeRef};
use gpui::Context;

use super::{MenuTarget, Shell};
use crate::file_actions::FileTarget;
use crate::workspace::Selection;

struct Lookup {
    key: usize,
    session: SessionId,
    worktree: WorktreeRef,
    turns: Vec<ActionId>,
    index: usize,
}

#[derive(Debug, PartialEq)]
enum Step {
    Found(ActionId),
    Read(ActionId),
    Stop,
}

impl Lookup {
    // The first (uncommitted) listing supplies only the turn order. Never
    // skip a gap or mix two histories if a rewind or new prompt intervenes.
    fn advance(&mut self, path: &str, changes: &Changes) -> Step {
        let prompts = changes.turns.iter().map(|t| t.prompt);
        if self.turns.is_empty() {
            self.turns.extend(prompts);
        } else {
            if changes.turn_gone
                || changes.unavailable.is_some()
                || !prompts.eq(self.turns.iter().copied())
            {
                return Step::Stop;
            }
            // Even a bare citation has already resolved to a particular
            // file. A basename match could open a different file.
            let mut matches = changes.files.iter().filter(|f| f.path == path);
            if matches.next().is_some() {
                return if matches.next().is_none() {
                    Step::Found(self.turns[self.index])
                } else {
                    Step::Stop
                };
            }
            if changes.omitted != 0 {
                return Step::Stop;
            }
            self.index += 1;
        }
        self.turns
            .get(self.index)
            .copied()
            .map_or(Step::Stop, Step::Read)
    }
}

impl Shell {
    pub(super) fn link_worktree(
        &self,
        session: SessionId,
        file: &FileTarget,
    ) -> Option<WorktreeRef> {
        let worktree = self.selected_worktree()?;
        (self.selected() == Some(Selection::Agent(session))
            && self.model.agent(session)?.worktree.as_ref() == Some(&worktree)
            && worktree.path.trim_end_matches('/') == file.root
            && !self.model.worktree(&worktree)?.1.folder
            && !file.is_absolute()
            && !file
                .path
                .split('/')
                .any(|part| matches!(part, "" | "." | "..")))
        .then_some(worktree)
    }

    pub(super) fn find_link_diff(
        &mut self,
        session: SessionId,
        file: &FileTarget,
        cx: &mut Context<Self>,
    ) {
        let Some(worktree) = self.link_worktree(session, file) else {
            return;
        };
        let lookup = Lookup {
            key: self.menus_opened,
            session,
            worktree,
            turns: Vec::new(),
            index: 0,
        };
        self.read_link_turn(lookup, ChangeScope::Uncommitted {}, cx);
    }

    fn read_link_turn(&mut self, mut lookup: Lookup, scope: ChangeScope, cx: &mut Context<Self>) {
        let session = lookup.session;
        let what = FetchReq::Changes {
            worktree: lookup.worktree.clone(),
            scope,
            turns_of: Some(session),
            ignore_whitespace: false,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |shell, _, body, cx| {
                let Ok(FetchBody::Changes { changes }) = body else {
                    return;
                };
                let Some(menu) = shell.menu.as_mut().filter(|m| m.key == lookup.key) else {
                    return;
                };
                let MenuTarget::File(file) = &mut menu.target else {
                    return;
                };
                match lookup.advance(&file.path, &changes) {
                    Step::Read(prompt) => {
                        shell.read_link_turn(lookup, ChangeScope::Turn { session, prompt }, cx)
                    }
                    Step::Found(prompt) => {
                        file.turn = Some((session, prompt));
                        // Only append to the existing choices.
                        menu.picks = None;
                        cx.notify();
                    }
                    Step::Stop => {}
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_protocol::{ChangedFile, ProjectId, TurnSummary};

    fn lookup() -> Lookup {
        Lookup {
            key: 1,
            session: format!("{:026}", 1).parse().unwrap(),
            worktree: WorktreeRef {
                project: ProjectId("p".into()),
                path: "/w".into(),
            },
            turns: Vec::new(),
            index: 0,
        }
    }

    fn listing(paths: &[&str]) -> Changes {
        Changes {
            turns: (1..=3)
                .rev()
                .map(|n| TurnSummary {
                    prompt: format!("{n:026}").parse().unwrap(),
                    title: String::new(),
                    at_ms: n,
                })
                .collect(),
            files: paths
                .iter()
                .map(|path| ChangedFile {
                    path: (*path).into(),
                    old_path: None,
                    status: 'M',
                    lines: Some((1, 1)),
                    whitespace_only: false,
                })
                .collect(),
            ..Changes::default()
        }
    }

    #[test]
    fn newest_exact_turn_wins_over_namesakes_and_uncommitted_changes() {
        let mut search = lookup();
        let path = "src/lib.rs";
        let list = listing(&[path, "other/lib.rs"]);
        let newest = list.turns[0].prompt;
        let previous = list.turns[1].prompt;
        assert_eq!(search.advance(path, &list), Step::Read(newest));
        assert_eq!(
            search.advance(path, &listing(&["lib.rs"])),
            Step::Read(previous)
        );
        assert_eq!(search.advance(path, &list), Step::Found(previous));
    }

    #[test]
    fn unchanged_and_ambiguous_names_have_no_diff() {
        for path in ["lib.rs", "untouched.rs"] {
            let mut search = lookup();
            let list = listing(&["a/lib.rs", "b/lib.rs"]);
            for turn in &list.turns {
                assert_eq!(search.advance(path, &list), Step::Read(turn.prompt));
            }
            assert_eq!(search.advance(path, &list), Step::Stop);
        }
    }

    #[test]
    fn a_gap_or_rewind_stops_the_search() {
        let list = listing(&[]);
        let mut rewound = listing(&["lib.rs"]);
        rewound.turns.remove(0);
        for incomplete in [
            Changes {
                omitted: 1,
                ..list.clone()
            },
            Changes {
                turn_gone: true,
                ..list.clone()
            },
            Changes {
                unavailable: Some("missing".into()),
                ..list.clone()
            },
            rewound,
        ] {
            let mut search = lookup();
            assert_eq!(
                search.advance("lib.rs", &list),
                Step::Read(list.turns[0].prompt)
            );
            assert_eq!(search.advance("lib.rs", &incomplete), Step::Stop);
        }
    }
}
