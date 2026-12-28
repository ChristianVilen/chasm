---
title: Automations
description: Have an agent do a job on a schedule, such as a nightly fix or a daily check, and hear about it only when there is something to know.
---

An automation is a saved prompt with a schedule. Each time it's due, Chasm starts a new agent with that prompt, in a chat of its own. You're told when the agent finds something, changes something, needs you or can't do the job. Otherwise it stays quiet.

Use one for a job that should go on for weeks or months:

- "Every night at 2, find a flaky test and fix it."
- "Check the error log every morning at 9 and tell me about errors that are new."
- "Every weekday at 8, label the new issues and tell me about crashes."
- "Check `build-box` once a day for signs of a failing disk."

## Creating an automation

Ask for one in any chat, in your own words. Say what the agent should do, when, and what is worth telling you about. If the job changes code, say that too, so that each run gets [a worktree of its own](#jobs-that-change-code).

The agent writes the prompt and creates the automation, which is active at once. A card in the chat shows when and where it runs, with which agent, and the prompt.

![Card of the automation New errors: every day at 9:00 on This Mac, in the main checkout of yard-portal, with its prompt and the buttons Edit, Run now and Pause](../../assets/screenshots/automation-card.png)
![Card of the automation New errors: every day at 9:00 on This Mac, in the main checkout of yard-portal, with its prompt and the buttons Edit, Run now and Pause](../../assets/screenshots/automation-card-light.png)

<p class="media-caption">Read the prompt before the first run. It's all that the run's agent knows about the job.</p>

A prompt can start with a slash command of the agent, such as `/triage new issues`. It is then sent as that command.

Click **Run now** to try it without waiting, then the card's title to see the run. If you don't like the result, [change the prompt](#changing-an-automation) and run it again.

An automation belongs to one project, or to Home if the job isn't about a project. Unless you say otherwise, that is the project of the chat you ask in.

## Following the runs

Once you have an automation, the sidebar has an **Automations** section above your projects, with a row for each. The row shows how the latest run went. Before the first run, it shows when that is.

![Automations in the sidebar, beside the page of New errors with a run that found an error, its result and its chat](../../assets/screenshots/automation-run.png)
![Automations in the sidebar, beside the page of New errors with a run that found an error, its result and its chat](../../assets/screenshots/automation-run-light.png)

<p class="media-caption">A blue dot marks something new. "To merge" means that a run left changes for you.</p>

| Row | Meaning |
| --- | --- |
| Clock | It hasn't run yet |
| Spinner | A run is going, or its agent works on your reply |
| Green check mark | The agent answered your reply, and you haven't looked yet |
| Grey check mark | The latest run had nothing to tell |
| Blue dot and a line of text | A run found something, or left changes, and you haven't opened it. The dot turns grey once you have |
| Shield or question mark | A run [needs you](#when-a-run-needs-you) |
| Red cross | The latest run failed or couldn't do its job |
| **to merge** | A run's [changes wait](#jobs-that-change-code) |
| **Paused** | It won't run until you resume it |
| Pencil | Its editor has changes you haven't saved, or the run a reply you haven't sent |

A finding stays marked until you open it, even if later runs find nothing. Click a row to open the run that needs you or has something new, or else the latest one. A run whose changes wait comes before older findings.

The page shows the run's result and, below it, its chat. Click **3 runs** at the top for a list of all runs, or a bar beside it to open that run. The arrows go to the run before and after. The page also says when the next run is, or what it waits for.

To find an automation from the keyboard, open the command palette and choose **Automations…**. `Enter` opens the highlighted one, and `⌘Enter` (`Ctrl+Enter` on Linux and Windows) runs it now.

### Replying to a run

Reply in a run's chat as in any other, for example to ask for a fix or for more detail. The agent works where the run did, so a run in the main checkout changes your project's own files. A reply doesn't hold up the next run.

Each run is told how the last few ended and which of them you replied to, and can read those chats. So it knows what you've been told, and is told not to report the same thing as new.

A reply lasts only as long as its chat, which is [deleted after 30 days](#what-is-kept). If you reply with something that should hold for later runs, such as "ignore that from now on", the run's agent is told to write it into the automation's prompt and to say that it did.

## Results and notifications

A run's agent ends with a result in one line, and says whether you should know about it. The automation's prompt decides what is worth telling, so say it there.

| How a run ends | What happens |
| --- | --- |
| Nothing to tell | No notification. The result is on the run's page |
| Something you should know | You're notified, and the row is marked |
| It left changes in its worktree | You're notified, whatever the agent says about the run |
| It couldn't do the job, for example because a server didn't answer, or it failed or didn't say how it went | You're notified, and the row turns red |

If runs keep failing in the same way, you're told once. All runs whose agent says that it couldn't do the job count as one way, even if the causes differ. The row stays red and counts them until a run works.

A run that is still going when the next one is due also notifies you once. Chasm never stops a run by itself. Click **Stop** on its row to end it, or stop the agent in the run's chat at any time.

For notifications outside the window, turn on [banners](/configuration/#notification-banners). Automations show theirs even if you've limited banners to agents that need you. [Muting the project](/worktrees/#mute-a-project) silences them. What happened while Chasm was closed is told when you open it.

## When a run needs you

A run can ask for an approval or an answer, like any agent. You're notified, and its row shows what it asks. Click the row and [answer it](/agents/#approvals-and-questions) there, and the run goes on.

Until then it waits, and no other run of that automation starts. Afterwards, the run's page says how many were skipped.

A run may also wait for something of its own, such as CI, a background command or an agent it started. It isn't over until that is done.

### Permissions

Each automation has a permission mode of its own. It starts as your default for new chats, or as the one you ask for, and changing your default later doesn't affect it.

An approval, or **Allow for session**, counts only for that run. If runs stop every night to ask for the same thing, choose a mode with more autonomy under **Edit**. In a mode that never asks, an agent runs commands while you aren't there to see them.

## Jobs that change code

An automation works in one of two places:

- **Main checkout:** each run works in the project's own folder. This suits jobs that only read.
- **New worktree each run:** each run gets a new [worktree](/worktrees/), on a branch from the latest main branch such as `auto/flaky-tests/dec-30`. If your local main is behind the remote's, that is the remote's. This suits jobs that change files.

If you asked for a job that changes code and its card says **in the main checkout**, click **Edit** and change **Working copy**.

A run that changes nothing has its worktree removed. If it leaves commits, edited files or new files that Git doesn't ignore, the worktree stays and the row says **to merge**.

### Merging or removing the changes

Open the run. Under its result is a line with the branch and how many lines changed:

1. Click the line counts to read the diff.
2. To have something done differently, reply to the run. Its agent works on in the same worktree.
3. If the line says that files aren't committed, reply "commit this". Merging takes only commits, and files left over keep holding up the next run.
4. Click **Merge into main** to merge on this machine, without pushing. The worktree is then removed for you within a minute, unless an agent or a terminal is at work in it. If you merge outside Chasm, that can take ten minutes. Or click **Remove…** to throw the changes away. A removed worktree can be [restored for 30 days](/worktrees/#30-day-snapshots).

You can also ask the agent to open a pull request, or have the automation's prompt say so, and merge that on GitHub.

**No new run starts while changes wait**, so that two runs never fix the same thing. The page says **Waiting for you**, and due runs are skipped. The next one runs as usual once the changes are merged or the worktree is removed. If you merged on GitHub, Chasm notices by the next due time. If you restore a removed worktree, its changes wait again.

Removing the worktree of a run that is still going stops the run.

You can still ask a run something after its worktree is gone, also one that changed nothing. Sending the reply brings the worktree back. If that isn't possible, the chat says why and keeps your text. What the agent changes then doesn't hold up the next run or mark the row, so merge or remove it on that run's page.

## Changing an automation

Ask any agent, including the one in a run's chat: "Run the error check at 8 instead", or "Leave out timeouts from now on".

To do it yourself, click **Edit** on the automation's page or card, or right-click its row. You can change its name, schedule, project, working copy, agent, model, effort, permission mode and prompt. Then click **Save**, or press `⌘Enter` (`Ctrl+Enter` on Linux and Windows).

- **Schedule:** every day, weekdays, chosen days of the week, an interval of a minute or more, or a cron expression. On this machine, the line under it shows the next two runs. Times are in the time zone of the machine it runs on. If a server's differs from yours, the row's tooltip, the page and the card say so.
- A new time counts from now. If you change 9:00 to 8:00 at half past eight, the next run is tomorrow.
- A run that is going keeps the settings it started with.
- The project can't be changed while a run is going or its changes wait.
- You can look at something else before you save. Click the automation's row to come back to the editor with your changes, also after you quit Chasm. **Cancel** and `Esc` ask before they discard them.

### Running, pausing and deleting

These are on the automation's page and in the menu when you right-click its row:

- **Run now** starts a run right away, also while the automation is paused. It isn't available while a run is going or changes wait.
- **Pause** stops future runs. One that is going continues. **Resume** goes on with the next time in the schedule, without catching up.
- **Delete automation and results** (under **⋯** on the page) deletes the automation, its results and its runs' chats. There's no confirmation, but **Undo** shows at the bottom right for 8 seconds and brings everything back. It shows too when an agent or a command deletes one. A run that is going is stopped a few seconds after that. A worktree with changes stays, with its branch. Click **quiet worktrees** at the end of its project in the sidebar to find it.

## When your computer sleeps or Chasm is closed

An automation runs on the machine it belongs to, with that machine's files, tools and sign-ins. Runs don't need the Chasm window: they start even if you've closed it.

| Meanwhile | What happens |
| --- | --- |
| The computer sleeps | It runs once, about two minutes after waking, however many runs it missed |
| A run hit its agent's usage limit | It continues once the limit resets, or when the computer wakes after that |
| The computer was restarted | Nothing runs until you open Chasm. Then a missed run starts |
| The project was closed in Chasm | It keeps running |
| The project's folder is gone | It pauses and tells you. Bring the folder back and click **Resume**, or choose another project under **Edit** |

For a job that must run at night, keep the computer awake or use a server.

### On a server

To have an automation run on a [server](/servers/) you've connected, name the server when you ask: "Every night at 2 on `build-box`, …". The project has to be open there. No card shows in your chat, so look for the new row under **Automations**. The server keeps the schedule and runs the agent, also while your computer sleeps, and you're told what it found when you're connected again.

The Automations section lists those of all your machines together, with the server's name on its rows. While a server isn't connected, its rows say **Not connected** and show what was last known, until you quit Chasm.

To move an automation to another machine, choose **Edit** on its page and pick the **Machine**, then the project there, or ask an agent to move it. Machines that aren't connected can't be chosen. It also can't move while a run is going or while the last run's changes wait for you.

Its earlier runs and their chats are deleted, and it starts afresh there. If the connection drops during a move, the automation stays here, paused, and you're told that it may be on the other machine too.

## Automation, watch or wake-up

Your agent chooses between these from what you ask for. You can also name the one you want.

| You want | Use |
| --- | --- |
| A job that needs an agent every time and goes on for months | An automation |
| To hear when something changes, checked every few minutes | A [background watch](/watches/). It uses an agent only when it finds something |
| This chat to go on later, once or repeatedly, such as "check the deploy in 15 minutes" | A wake-up or a heartbeat, which the agent sets in this chat |

Watches, wake-ups and heartbeats belong to a chat and stop when you archive it. An automation doesn't depend on the chat you made it in.

## What is kept

- **Results** are kept for as long as the automation exists.
- **A run's chat** is deleted 30 days after its last message. Replying starts the 30 days again.
- **A worktree with changes** and its chat are kept until you merge or remove it. Deleting the automation deletes the chat and keeps the worktree.

Runs' chats are only on the automation's page. They aren't in [History](/profiles-and-history/#history-browser) or search.

## From the terminal

`chasm automation` does the same from a shell. Agents use it too.

```sh
chasm automation list
chasm automation show "New errors"              # settings, prompt and latest runs
chasm automation add "New errors" --cron "0 9 * * *" --file prompt.md
chasm automation add "Flaky tests" --cron "0 2 * * *" --new-worktree "Find a flaky test and fix it."
chasm automation change "New errors" --cron "0 8 * * *"
chasm automation run "New errors"               # also pause, resume and delete
```

`add` uses the project of the folder you're in, or the one you name with `--project`. If the project already has an automation with that name or prompt, `add` says so and still makes another. `--on` names another machine. `delete` can't be undone from the terminal, only with **Undo** in the app. Add `--help` to a command for its other options.
