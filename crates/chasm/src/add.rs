//! `chasm add`, short for `chasm worktree add`: creates a worktree with an
//! agent in it, for a person. `chasm agent new --branch` is the agents' and
//! scripts' own: it takes a prompt and reports back to its caller.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use chasm_model::Harness;
use chasm_protocol::{ActResult, Action, Created, Row, WorktreeOpRow, WorktreeRef};

use crate::agent::start;
use crate::chasmd::Chasmd;
use crate::{act, layout};

#[derive(clap::Args)]
pub struct Args {
    /// The branch: an existing local one, `origin/<branch>` for a remote's,
    /// fetched first, or the name of a new one
    branch: String,
    /// The revision a new branch starts from, such as a branch or
    /// origin/main; by default the project's base_branch, else the current
    /// branch
    #[arg(long)]
    base: Option<String>,
    /// The agent's first prompt; without one it waits for yours
    #[arg(short, long)]
    prompt: Option<String>,
    /// Start this preset of `agents.presets` in the config file
    #[arg(short = 'a', long = "agent")]
    preset: Option<String>,
    /// The agent: claude, agy, pi, codex or opencode. By default the
    /// preset's, else `agents.default_harness`, else claude
    #[arg(long)]
    harness: Option<Harness>,
    /// Create the worktree without an agent; it opens on a shell
    #[arg(long, conflicts_with_all = ["prompt", "preset", "harness"])]
    no_agent: bool,
    /// Leave the app on what it shows rather than switching to the
    /// worktree, as always when an agent runs this
    #[arg(long)]
    background: bool,
    /// Any path in the project's repository; the current directory by
    /// default
    #[arg(long, default_value = ".")]
    project: PathBuf,
}

pub fn run(paths: &ChannelPaths, args: Args) -> Result<()> {
    let name = args.branch.trim().to_owned();
    let dir = Path::new(&name);
    // No branch's name starts so.
    if name.starts_with(['.', '/', '~']) {
        bail!("{name:?} isn't a branch name; to open a folder as a project, run `chasm open`");
    }
    if dir.join(".git").exists() {
        eprintln!(
            "note: {name} is taken as a branch name; to open that folder as a project, \
             run `chasm open {name}`"
        );
    }
    let start = chasm_core::os::canonicalize(&args.project)?;
    let chosen = match args.no_agent {
        true => None,
        false => {
            let preset = args
                .preset
                .map(|p| anyhow::Ok((p.clone(), crate::config::agent_preset(paths, &p)?)))
                .transpose()?;
            let flags = start::Flags {
                harness: args.harness,
                ..start::Flags::default()
            };
            Some(start::resolve(flags, preset, None, || {
                crate::config::default_harness(paths)
            })?)
        }
    };
    crate::daemon::ensure_started(paths)?;
    let project = act::project_id(paths, &start)?;
    let mut told = Told::of(&start, &name);

    let switch = !args.background && crate::agent::me().is_none();
    let mut chasmd = Chasmd::connect(paths)?;
    let prompt = (args.prompt)
        .map(|text| crate::agent::detached_text(&mut chasmd, &text))
        .transpose()?;
    let id = chasm_client::new_action_id();
    let action = Action::CreateWorktree {
        start: Some(start.to_string_lossy().into_owned()),
        project: project.clone(),
        name,
        pr: None,
        base: args.base,
        prompt,
        attachments: Vec::new(),
        agent: chosen.is_some(),
        harness: chosen.as_ref().map_or(Harness::Claude, |c| c.harness.value),
        from: None,
        model: (chosen.as_ref()).and_then(|c| Some(c.model.as_ref()?.value.clone())),
        effort: (chosen.as_ref()).and_then(|c| Some(c.effort.as_ref()?.value.clone())),
        issue: None,
        issue_title: None,
        mode: None,
        last_picked: false,
    };
    let show = |path: &str| {
        let worktree = WorktreeRef {
            project: project.clone(),
            path: path.to_owned(),
        };
        if let Err(e) = layout::open_worktree(paths, worktree, None) {
            eprintln!("chasm: created, but not shown in the app: {e:#}");
        }
    };
    let mut steps = 0;
    let mut shown = false;
    let result = chasmd.act_worktree(id, action, |op| {
        tell_steps(op, &mut steps);
        told.warn(op);
        // Its tab shows how far it is.
        let there = op.session.is_some() || chosen.is_none() && op.placed;
        if switch && !shown && there {
            shown = true;
            show(&op.path);
        }
    })?;
    match result {
        ActResult::Done {
            created: Some(Created::Worktree { path, .. }),
            ..
        } => {
            if switch && !shown {
                show(&path);
            }
            told.created();
            if let Some(chosen) = chosen {
                eprintln!("agent: {}", chosen.describe());
            }
            println!("{path}");
            Ok(())
        }
        ActResult::Done { created: None, .. } => bail!(UNDONE),
        ActResult::Done { created, .. } => bail!(crate::unexpected("result", created)),
        ActResult::Rejected { reason } => {
            let mut message = match &chosen {
                Some(c)
                    if matches!(reason, chasm_protocol::Rejection::HarnessUnavailable { .. }) =>
                {
                    c.unavailable(crate::fmt::rejection(&reason))
                }
                _ => crate::fmt::rejection(&reason),
            };
            // Kept where a step of the setup failed, not where it never
            // began.
            let kept = chasmd.index().ok().and_then(|rows| {
                rows.into_iter().find_map(|row| match row {
                    Row::WorktreeOp(op) if op.id == id => Some(op),
                    _ => None,
                })
            });
            if let Some(op) = kept {
                message += &format!("\nthe setup waits: {}", retry_help(&op));
            }
            bail!("{message}")
        }
    }
}

/// Why a create another client stopped before its worktree had its files
/// made nothing.
pub const UNDONE: &str = "stopped before its files were checked out, so there is no worktree";

/// Prints the steps `op` has reached since `told` of them were.
fn tell_steps(op: &WorktreeOpRow, told: &mut usize) {
    let reached = (op.step as usize + 1).min(op.steps.len());
    for step in op.steps.iter().take(reached).skip(*told) {
        eprintln!("{step}");
    }
    *told = reached.max(*told);
}

/// The commands that go on with a setup that stopped at a step.
pub fn retry_help(op: &WorktreeOpRow) -> String {
    let mut help = format!(
        "`chasm ctl act retry-worktree-op {} --attempt {}` runs the step again",
        op.id, op.attempt
    );
    if op.can_continue {
        help += ", `continue-worktree-op` skips it";
    }
    help
}

/// What `warning`, to which each step adds, says beyond `said`.
fn unsaid<'a>(said: &str, warning: &'a str) -> Option<&'a str> {
    let more = warning.strip_prefix(said).unwrap_or(warning);
    let more = more.strip_prefix("; ").unwrap_or(more);
    (!more.is_empty()).then_some(more)
}

/// The warnings of a worktree operation, each printed once.
#[derive(Default)]
pub struct Warnings(String);

impl Warnings {
    /// Prints what `op` warns of since this was last asked.
    pub fn print(&mut self, op: &WorktreeOpRow) {
        if let Some(new) = op.warning.as_deref().and_then(|w| unsaid(&self.0, w)) {
            eprintln!("warning: {new}");
        }
        self.0 = op.warning.clone().unwrap_or_default();
    }
}

/// What a create tells the user on stderr of its branch.
pub struct Told {
    root: PathBuf,
    name: String,
    note: Option<String>,
    warnings: Warnings,
}

impl Told {
    /// Before the create of `name` in the repository at `root`.
    pub fn of(root: &Path, name: &str) -> Self {
        let tools = chasm_catalog::Tools::inherit();
        Self {
            root: root.to_owned(),
            name: name.to_owned(),
            note: chasm_worktree::create::new_branch_note(&tools, root, name)
                .ok()
                .flatten(),
            warnings: Warnings::default(),
        }
    }

    /// Prints what `op` warns of since this was last asked.
    pub fn warn(&mut self, op: &WorktreeOpRow) {
        self.warnings.print(op);
    }

    /// Once created, prints what else the new branch may have been meant
    /// as. Not where the name was a remote's branch after all.
    pub fn created(&self) {
        if let Some(note) = &self.note
            && chasm_worktree::create::is_branch(
                &chasm_catalog::Tools::inherit(),
                &self.root,
                &self.name,
            )
        {
            eprintln!("note: {note}");
        }
    }
}
