---
title: Coordinating agents
description: Have one agent split work across others, answer their requests from one chat, and know when Chasm notifies you.
---

Ask an agent to split up a job, or start your prompt with `/coordinator`. It can start other agents in separate [worktrees](/worktrees/), send them tasks, and collect their results as they finish. The agent that starts them is the lead, and the others are its workers.

## How workers report back

When a worker finishes a turn that another agent asked for, its report goes to that agent, which carries on by itself. The sidebar shows the worker with a grey check mark.

## When you're notified

You get no notification, sound or unread mark for a worker's report to its lead. You are still notified when:

- a worker needs an approval or an answer, fails or is signed out
- a worker finishes a turn you prompted, alone or together with the agent
- the report can't reach the agent, for example because you archived it
- the coordinating agent itself finishes

Agents started with `chasm agent new --detach` report to nobody, so they notify you as any other agent does.

## Answer workers from their lead's chat

While workers wait for you, their requests also show above the composer in the chat of the agent that started them, oldest first. Click **Allow** or **Deny** to answer there, and **2 more** to see the rest. Questions, plans and other requests that need more than yes or no have **Open**, which takes you to the worker's chat. So does clicking the worker's name, for **Allow for session** or to deny with feedback.

Only a click answers a worker. The approval shortcuts, and what you type in the composer, go to the agent whose chat it is. When a request has only just appeared, its buttons take half a second to work, so a click meant for the one before it doesn't answer it.

In the conversation, each request a worker reports is a single line. Once it's answered, the line says how, such as "You allowed rate-limits".
