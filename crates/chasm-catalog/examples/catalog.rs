//! Prints the project and worktrees for a path.
//!
//! cargo run -p chasm-catalog --example catalog -- [PATH]

use std::path::PathBuf;
use std::process::ExitCode;

use chasm_catalog::{Catalog, Tools};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = PathBuf::from(args.first().map_or(".", String::as_str));
    let tools = Tools::inherit();
    let catalog = match Catalog::load(&tools, &path) {
        Ok(catalog) => catalog,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let project = &catalog.project;
    println!("project  {}", project.name());
    println!("git dir  {}", project.git_dir.display());
    println!("root     {}", project.root.display());
    for worktree in &catalog.worktrees {
        let head = match worktree.branch_name() {
            Some(branch) => branch.to_string(),
            None if worktree.detached => "(detached)".to_string(),
            None => "(no branch)".to_string(),
        };
        let mut flags = String::new();
        if let Some(reason) = &worktree.locked {
            flags += &format!(" [locked{}]", tag(reason));
        }
        if let Some(reason) = &worktree.prunable {
            flags += &format!(" [prunable{}]", tag(reason));
        }
        println!("  {head:<30} {}{flags}", worktree.path.display());
    }
    ExitCode::SUCCESS
}

fn tag(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(": {reason}")
    }
}
