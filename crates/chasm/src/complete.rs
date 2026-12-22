//! Values the shell completes, once the user's shell has sourced what
//! `COMPLETE=<shell> chasm` prints.

use std::ffi::OsStr;

use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};

/// Completes the branches of the repository in the current directory, as a
/// create takes them: local ones and, as `<remote>/<branch>`, those of
/// remotes git fetched before. Nothing is asked of a remote.
pub fn branches() -> ArgValueCompleter {
    ArgValueCompleter::new(matching)
}

fn matching(typed: &OsStr) -> Vec<CompletionCandidate> {
    let (Some(typed), Ok(here)) = (typed.to_str(), std::env::current_dir()) else {
        return Vec::new();
    };
    let tools = chasm_catalog::Tools::inherit();
    let Ok(catalog) = chasm_catalog::Catalog::load(&tools, &here) else {
        return Vec::new();
    };
    let Ok(found) = chasm_worktree::list::checkouts(&tools, &catalog.project, false) else {
        return Vec::new();
    };
    (found.branches.into_iter())
        .filter(|b| b.name.starts_with(typed))
        .map(|b| {
            let author = (!b.author.is_empty()).then(|| b.author.into());
            CompletionCandidate::new(b.name).help(author)
        })
        .collect()
}
