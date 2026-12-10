//! chasmd's integration tests, in one binary: each module is one area.

#![allow(clippy::disallowed_methods)]

mod support;

mod agy;
mod aside;
mod attention;
mod codex;
mod commands;
mod config;
mod direnv;
mod git_calls;
mod jobs;
mod live;
mod pi;
mod profiles;
mod projects;
mod pull_requests;
mod recovery;
mod retention;
mod settle;
mod side_chat;
mod slash;
mod snooze;
mod stop;
mod survival;
mod sync;
mod terminals;
mod worktree_prs;
mod worktrees;
