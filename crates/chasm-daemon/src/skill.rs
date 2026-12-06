//! The guide for agents using chasm: `chasm skill` prints [`BODY`], and the
//! agents chasm runs get it as the `chasm` skill, [`SKILL_MD`], through
//! [`crate::plugin`].

/// The guide.
pub const BODY: &str = include_str!("skill.md");

/// The guide as a skill file: [`BODY`] under the frontmatter that tells
/// an agent when to load it.
pub const SKILL_MD: &str = concat!(
    "---\n",
    "name: chasm\n",
    "description: See, message, wait on and start the other chasm agents, read \
     past sessions of any agent, and run dev servers, watchers and other \
     long-running commands in terminal tabs the user can see. Use when the \
     user mentions other agents or worktrees, asks what an agent did or said, \
     wants work handed to another agent, or a process should outlive your \
     turn.\n",
    "---\n\n",
    include_str!("skill.md"),
);
