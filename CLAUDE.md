# testopt

Decisions, each with why and the evidence it rests on: `docs/adr/`.
`testopt --help` is the manual. Scratch and measurement worktrees go under
./work (ignored).

Never edit, commit to or push a target workspace testopt measures: measure
a detached worktree of it under ./work, and remove it when done.
