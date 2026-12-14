# 0004 `why` reads the test's source and samples its process tree

`why` must not edit the target (ADR 0001), so it measures from outside: a
static scan of the test's source for fixed waits, and a sampler that lists
the host's processes every 20 ms while the test runs alone, keeping the
test's descendants.

## Why sampling

Every alternative breaks "no edits, no privileges": a `PATH` shim misses
absolute paths; dtrace and eBPF need root or a SIP change; editing the test
or wrapping `Command` changes the code under study.

## How a fixed wait is counted

The scan cites each sleep, limit (`*_seconds: N`, a timeout) and
`recv_timeout`-style wait, marked a poll (in `loop` / `while`), repeated
(in `for`) or fixed. A test's fixed wait is the larger, not the sum, of
its fixed sleeps (times the call sites reaching them, each no longer than
the test) and the largest limit it ran up to: a limit runs beside a sleep,
which is often there to outlast it. The kind reported first is fixed-wait
when that holds a quarter of the test's time, else process-heavy (20
processes, or children alive half the time), then poll, then cpu.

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
