//! The guide for agents using chasm: `chasm skill` prints [`BODY`], and the
//! agents chasm runs get it as the `chasm` skill, [`SKILL_MD`], through
//! [`crate::plugin`].

/// The guide.
pub const BODY: &str = include_str!("skill.md");

/// What every agent chasm runs is told as it starts, resumes or forks, in
/// its system prompt where its harness has one: that it runs in chasm, and
/// where to learn what that gives it. The skill, which a harness loads
/// when its description matches the task, has the detail.
pub const HINT: &str = "You run inside chasm. The `chasm` command reaches the other agents and the \
user's terminal tabs; the chasm skill has details.\n\
- To come back to something later (CI, a deploy), don't sleep in your turn: \
`chasm agent heartbeat add \"<what to check>\" --in 10m` (or --every).";

/// The guide as a skill file: [`BODY`] under the frontmatter that tells
/// an agent when to load it.
pub const SKILL_MD: &str = concat!(
    "---\n",
    "name: chasm\n",
    "description: See, message, wait on and start the other chasm agents, read \
     past sessions of any agent, wake yourself later, and run dev servers, \
     watchers and other long-running commands in terminal tabs the user can \
     see. Use when the user mentions other agents or worktrees, asks what an \
     agent did or said, wants work handed to another agent, or a process \
     should outlive your turn; or when you must wait on CI, a deploy or a \
     long job and want chasm to wake you later instead of polling.\n",
    "---\n\n",
    include_str!("skill.md"),
);
