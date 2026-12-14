# 0006 `time` flags a loaded host instead of returning a number

`time` records the load before and after each run. When load per core
passes a threshold (`--max-load-per-core`, default 1.0) the result is
`"reliable": false` with a `flag`, and `--strict` exits 3: a time taken on
a loaded host cannot be compared with one taken on a quiet host.

## Why CPU seconds too

`time` also reports the CPU seconds of the test's process tree, which move
less with load than wall time does. Neither is precise on a busy host:
afkconvoy's `four_clean_changes_are_one_group…`, timed 5 times at load
1.94 per core (2026-11-16; `testopt time four_clean_changes_are_one_group_with_one_fast_gate_and_land_in_one_fast_forward -n 5`),
spread 26 % of its median in wall time and 27 % in CPU time.
