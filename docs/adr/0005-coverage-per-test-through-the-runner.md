# 0005 Coverage per test, with testopt as nextest's target runner

`covers` and `check` need each test's own lines and branch arms. nextest
runs each test in its own process through a target runner; testopt is
that runner, and gives each test its own `LLVM_PROFILE_FILE` directory,
which the processes it spawns inherit. So one nextest run measures many
tests at once.

Coverage is counted in lines and in branch arms taken (lcov's BRDA), so
two tests down different arms of one line do not overlap there. Only code
under test counts: files under `tests/`, `#[cfg(test)]` modules and
`#[test]` functions are left out. Results are cached per tree, keyed by a
hash of its sources and the cache format.

## Rules each learned from a failure

- **Instrumented builds go to a directory named for a hash of their
  compiler flags.** cargo-llvm-cov passes `-Zcoverage-options=branch`
  through its rustc wrapper's environment, which cargo does not
  fingerprint: a lines-only build looked fresh, and `covers` silently
  reported 0 branch arms.
- **Stray profiles are swept, and counted.** A child started with a
  cleared environment writes `default_*.profraw` where it runs, which once
  left files in a target's tree. They are moved out and counted as
  `unattributed_profiles`; their lines count for no test. Build scripts
  and listings profile into a catch-all directory in the store.

## What it costs

Branch arms need a nightly toolchain; on stable, `covers` and `check`
compare lines only.
