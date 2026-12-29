#![cfg(unix)]
//! chasmd's integration tests, in one binary: each module is one area.

#![allow(clippy::disallowed_methods)]

mod support;

mod agy;
mod archive;
mod attention;
mod automation_notices;
mod automation_trees;
mod automations;
mod ci_targets;
mod codex;
mod commands;
mod config;
mod device_use;
mod devices;
mod direnv;
mod fds;
mod git_calls;
mod git_tool;
mod github_inbox;
mod idle_compact;
mod jobs;
mod last_pick;
mod live;
mod merge_train;
mod moves;
mod opencode;
mod pi;
mod profiles;
mod projects;
mod pull_requests;
mod pull_reviews;
mod queued_edits;
mod recovery;
mod reported_finish;
mod request_outcome;
mod retention;
mod side_chat;
mod silent_projects;
mod slash;
mod snooze;
mod status_bar;
mod stop;
mod survival;
mod sync;
mod terminals;
mod unread_worktrees;
mod upstream;
mod watch_carry;
mod watches;
mod worktree_history;
mod worktree_prs;
mod worktrees;
