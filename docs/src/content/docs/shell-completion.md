---
title: Shell completion
description: Complete chasm commands, options, agents, branches, worktrees and more with Tab in zsh, bash and fish.
---

Press `Tab` in your shell to complete `chasm` commands, their options, and the values they take: your agents, branches, worktrees, terminals, projects and more.

## Turn it on

Add the line for your shell to its startup file, then open a new shell.

**zsh**, in `~/.zshrc`, after the line that runs `compinit`:

```sh
source <(chasm completions zsh)
```

If your `~/.zshrc` doesn't run `compinit`, add `autoload -Uz compinit && compinit` above it.

**bash**, in `~/.bashrc` (or `~/.bash_profile` on macOS):

```sh
eval "$(chasm completions bash)"
```

**fish**, in `~/.config/fish/config.fish`:

```sh
chasm completions fish | source
```

`chasm completions powershell` and `chasm completions elvish` print scripts for those shells.

## What it completes

| Type | Then `Tab` offers |
| --- | --- |
| `chasm agent read` | agents, with their title and status; the ones that need you come first |
| `chasm add` | local branches, and the remote ones you've fetched after `origin/` |
| `chasm worktree path` | worktrees |
| `chasm agent new --harness` | harnesses; `--model`, `--effort` and `-a` offer models, efforts and presets |
| `chasm automation show` | automations, by name |
| `chasm terminal read` | open terminals, with their names |
| `chasm docs` | docs pages, and a page's sections after `#` |

Both `--option value` and `--option=value` work, and values with spaces are quoted for you.

Nothing is offered where you write your own text, such as a prompt or a message.

Agents and terminals come from Chasm while it's running. When it isn't, `Tab` still completes commands, options, branches and worktrees, and never starts Chasm.
