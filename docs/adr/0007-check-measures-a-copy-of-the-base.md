# 0007 `check` measures a copy of the base, in target dirs of its own

`check <base>` needs the base's coverage beside the working tree's. It
copies the base with `git archive` into the store, and builds that copy in
target dirs of its own. Base lines map to working-tree lines through
`git diff -U0`; lines the diff removes are not counted as lost.

## Why

- A worktree or checkout would write to the target's repository
  (ADR 0001); an archive in the store does not.
- cargo names a workspace crate's artifacts the same whatever its path, so
  a target dir shared by the two trees would find one tree's build fresh
  for the other.
- A changed test is timed on both trees interleaved (base, head, head,
  base, ...), so both sides meet the same load (ADR 0006).
