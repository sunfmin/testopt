# 0002 Rank tests by the wall time removing them saves

`rank` orders a run's tests by the wall time the suite would save without
each, not by each test's own seconds, and shows the time bands, so the
middle of the suite is seen as well as its top.

## Why

A suite runs its tests N at a time, so its wall time is roughly its
test-seconds divided by N: a finding is worth the seconds it saves divided
by the threads, and a test's own seconds overstate it N times.

Measured on afkconvoy's slow gate, 2026-11-16 (991 tests, 12 at a time,
`cargo nextest run --profile slow` with the gate's filter, before testopt
existed): 435 s wall for 4,119 test-seconds. By share of test time the
bands were ≥20 s 7 %, 10–20 s 19 %, 2–10 s 65 %, <2 s 9 %: the middle, not
the top, is the lever.
