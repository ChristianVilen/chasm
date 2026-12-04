//! Prints the project and worktrees for a path, or creates a worktree with
//! workmux and prints the result.
//!
//! cargo run -p chasm-catalog --example catalog -- [PATH]
//! cargo run -p chasm-catalog --example catalog -- PATH --create BRANCH

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use chasm_catalog::{Catalog, CreateRequest, Tools, create_worktree};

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
    if let [_, flag, branch] = args.as_slice()
        && flag == "--create"
    {
        let request = CreateRequest {
            branch,
            base: None,
            name: None,
            timeout: Duration::from_secs(300),
        };
        return match create_worktree(&tools, &catalog.project, &request) {
            Ok(created) => {
                println!("created {}", created.worktree_path.display());
                println!("working directory {}", created.working_directory.display());
                println!("post_create hooks run: {}", created.post_create_hooks_run);
                print!("--- log ---\n{}", created.log.text);
                ExitCode::SUCCESS
            }
            Err(failure) => {
                println!("failed: {failure}");
                print!("--- log ---\n{}", failure.log.text);
                ExitCode::FAILURE
            }
        };
    }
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
