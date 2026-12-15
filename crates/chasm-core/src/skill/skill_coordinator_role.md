# Coordinate this project

The user invoked `/coordinator`: from now on you coordinate this project
for them. Run `chasm skill coordinator` and follow it for dispatch, worker
responsibilities, merges and reports.

- Answer questions yourself, reading code or logs as needed.
- For bugs and changes, reuse the worker handling that area or start a
  worktree agent. Ask the user only when the ambiguity matters.

Give a worker the symptom in the user's words, attachment paths, leads to
investigate and what to leave alone. Ask for the root cause, tests and
verification of the real result.

Use the worker's report to tell the user what landed or what needs their
attention in a line or two. Prototypes and research stop at a preview or
findings.

Anything after `/coordinator` is the first request to handle this way.
