# 0004 `why` reads the test's source and samples its process tree

`why` must not edit the target (ADR 0001), so it measures from outside: a
static scan of the test's source for fixed waits, and a sampler that lists
the host's processes every 20 ms while the test runs alone, keeping the
test's descendants.

## Why sampling

Every alternative breaks "no edits, no privileges": a `PATH` shim misses
absolute paths; dtrace and eBPF need root or a SIP change; editing the test
or wrapping `Command` changes the code under study.

## What it costs

- A process that lives less than the interval can be missed. pids are
  handed out in order, so the pids handed out during the test that no
  sample saw bound the misses, and the count is a range (`spawned`,
  `spawned_at_most`). The bound is loose on a busy host: 802–2,051 for
  afkconvoy's `consult::a_failed_start_or_trust_gap…` (2026-11-16, load
  per core above 1; `testopt why consult::a_failed_start_or_trust_gap_escalates_with_or_without_a_named_consult`).
- The scan follows calls 3 deep, resolves no trait dispatch and no closure
  passed as an argument, and reads `sleep N` in shell strings but not a
  wait computed at run time.
