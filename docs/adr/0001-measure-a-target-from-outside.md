# 0001 Measure a target from outside, never writing to it

testopt measures any cargo-nextest workspace, and changes nothing in it:
no edit to its tests, no worktree or checkout added to its repository, no
file left in its tree. What it learns lives in a store outside the
workspace (`$TESTOPT_HOME`), one per repository (keyed by its root commit),
shared by every worktree and copy of it.

## Why

- The suites worth measuring belong to other projects, and other sessions
  work in them at the same time. An edit, a stray file or a branch there
  is someone else's mess to clean up.
- A gate often deletes nextest's output after each run (afkconvoy's
  `gate.sh` did), so no per-test history exists unless something outside
  keeps it. Runs are appended to the store, never rewritten.

## Consequences

- The tool's own tests run against `tests/fixture`, a tiny workspace of
  their own, never against a real target.
- Work on a real target is done in a detached worktree of it under this
  repository's ignored `work/`, removed when done.
