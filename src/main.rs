//! testopt: find where a cargo-nextest suite's time goes, and check that a
//! faster suite kept its coverage. JSON on stdout; progress on stderr and in
//! the job's log.

mod coverage;
mod dash;
mod env;
mod hints;
mod host;
mod jobs;
mod ledger;
mod nextest;
mod probe;
mod procs;
mod record;
mod schedule;
mod source;
mod status;
mod store;
mod survey;
mod workspace;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

use record::Selection;
use store::Store;
use workspace::Workspace;

/// The manual's part no one command holds: the loop, the store, tmux.
const MANUAL: &str = "\
Every command prints one JSON object on stdout, and progress on stderr. An
answer starts with `summary`, one line, and `next`, the commands that follow
from it, ready to run. An error is {\"error\": ...}, exit 2. testopt never
writes to the target workspace (-C): its state is in the store.

A test is named `<binary-id> <name>` as nextest lists it, or by its name alone
or the end of its name when that names exactly one test.

The one-session loop:
  0. Once per target, its gate's environment: testopt env set NAME=value...
  1. testopt --tmux record [--filter-file F | -E EXPR] [--profile P]
  2. testopt rank --top 30: sort by replayed_wall_saving_s; look at the middle
     bands too, not only the top.
  3. testopt status, then testopt ledger: what was tried, and the next
     candidates with their next step.
  4. testopt --tmux survey --top 20, or testopt why <test>: each test's kind,
     seconds, cited lines and process range.
  5. Change the test: wait on the condition instead of a fixed sleep, fewer
     poll rounds, fewer processes, or delete one of two tests that cover the
     same lines and arms (testopt --tmux covers <test> --peers file).
  6. testopt time <test> -n 5, before and after (compare CPU seconds when the
     host is loaded), and testopt check <base>, which must pass.
  7. testopt ledger add --from-check latest --status kept|rejected; then 3.

The store: $TESTOPT_HOME (default ~/.local/share/testopt), one directory per
repository (<repo>-<root commit>), shared by its worktrees and copies:
env.json (testopt env), runs.jsonl (one line per record), times.jsonl (one
per time), ledger.jsonl (the only home of optimization state),
coverage/<tree>/ (each test's lines and arms), jobs/<id>/ (log,
progress.json, result.json, the job's own testopt), src/<commit>/ (base
copies for check).

tmux: --tmux runs a command that runs tests (record, check, survey, covers,
time, why) as a job in the job session (--tmux-session): window dash shows
testopt dash; window run-<job id> runs the job and shows its exit code. Watch
with tmux attach -t testopt; clear it with testopt tmux-kill, never a raw
tmux kill-session. Install testopt with brew or cargo install, never cp over
the installed binary: macOS kills a binary overwritten in place.";

#[derive(Parser)]
#[command(
    name = "testopt",
    version,
    about = "Find where a cargo-nextest suite's time goes",
    after_long_help = MANUAL
)]
struct Cli {
    /// The target workspace (any directory in it).
    #[arg(short = 'C', long = "workspace", global = true, default_value = ".")]
    workspace: PathBuf,
    /// Run a long job (record, check) in a window of the `testopt` tmux
    /// session and wait on its result file.
    #[arg(long, global = true)]
    tmux: bool,
    /// The tmux session --tmux puts jobs in (never the one testopt runs inside).
    #[arg(long, global = true, default_value = "testopt")]
    tmux_session: String,
    /// With --tmux: how long to wait for the result, in seconds.
    #[arg(long, global = true, default_value_t = 3 * 3600)]
    wait_timeout: u64,
    /// With --tmux: return the job id at once instead of waiting.
    #[arg(long, global = true)]
    detach: bool,
    /// The job this process runs as (set by --tmux).
    #[arg(long, global = true, hide = true)]
    job: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the tests with nextest and keep each one's time.
    Record {
        /// A file of `<binary-id> <test name>` lines (afkconvoy's .config/slow-tests).
        #[arg(long)]
        filter_file: Option<PathBuf>,
        /// A nextest filter expression.
        #[arg(short = 'E', long = "expr")]
        expr: Option<String>,
        /// The nextest profile to run under.
        #[arg(long, default_value = "default")]
        profile: String,
        #[arg(long)]
        test_threads: Option<usize>,
        /// Further `cargo nextest run` arguments.
        #[arg(last = true)]
        extra: Vec<String>,
    },
    /// Rank the latest run's tests by time, share and estimated wall saving.
    ///
    /// Also time bands, per-file totals, each test's previous time and the
    /// trend across runs. Each test gets two wall savings: est_wall_saving_s
    /// (seconds / threads) and replayed_wall_saving_s, the run's own schedule
    /// replayed from its JUnit start order with and without the test;
    /// replayed_wall_s checks the replay against the measured run.
    Rank {
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// A run id other than the latest.
        #[arg(long)]
        run: Option<String>,
    },
    /// Say where one test's time goes: fixed waits, polls, processes, setup.
    Why {
        test: String,
        #[arg(long, default_value = "default")]
        profile: String,
        /// Process sampling interval.
        #[arg(long, default_value_t = 20)]
        interval_ms: u64,
        /// How many calls deep to follow helpers for waits.
        #[arg(long, default_value_t = 3)]
        depth: usize,
        /// Every wait and process, not only those that weigh.
        #[arg(long)]
        full: bool,
    },
    /// Run one test alone N times: median, spread and load.
    Time {
        test: String,
        #[arg(short = 'n', default_value_t = 5)]
        n: usize,
        #[arg(long, default_value = "default")]
        profile: String,
        /// Load per core above which a time is flagged unreliable.
        #[arg(long, default_value_t = 1.0)]
        max_load_per_core: f64,
        /// Refuse (exit 3) instead of flagging an unreliable time.
        #[arg(long)]
        strict: bool,
    },
    /// Lines one test covers, and which other tests cover the same lines.
    Covers {
        test: String,
        /// Also measure these tests (a nextest filter) to compare with.
        #[arg(long)]
        against: Option<String>,
        /// Also measure its peers: `file` (tests in its file) or `binary`.
        #[arg(long)]
        peers: Option<String>,
        #[arg(long, default_value = "default")]
        profile: String,
    },
    /// Compare the working tree with a base: touched tests' times, and
    /// whether any line covered at base is covered no more.
    ///
    /// Exits 1 when a line or branch arm still in the code, covered by some
    /// test at base, is covered by none now. With -E or --filter-file it
    /// measures those tests; without, its scope comes from the diff: every
    /// test in a changed file, and every test that covered a changed file
    /// of code under test in coverage already cached for the base. A changed
    /// file no cached coverage reaches is listed in scope_unknown_for: give
    /// -E, or run covers first, to widen the scope. Deleted, added and
    /// changed tests are timed on base and working tree interleaved.
    Check {
        base: String,
        #[arg(long)]
        filter_file: Option<PathBuf>,
        #[arg(short = 'E', long = "expr")]
        expr: Option<String>,
        #[arg(long, default_value = "default")]
        profile: String,
        /// Timed runs of each touched test, per side.
        #[arg(short = 'n', default_value_t = 3)]
        n: usize,
        #[arg(long, default_value_t = 1.0)]
        max_load_per_core: f64,
    },
    /// A terminal view for a tmux pane: job progress, top 10, ledger.
    Dash {
        /// Print one frame and exit.
        #[arg(long)]
        once: bool,
        #[arg(long, default_value_t = 2)]
        interval: u64,
    },
    /// Read the ledger, or add an entry to it.
    Ledger {
        #[command(subcommand)]
        add: Option<LedgerCmd>,
        /// How many next candidates to list.
        #[arg(long, default_value_t = 10)]
        next: usize,
    },
    /// Where the optimization stands: run, jobs, survey, ledger, and what to
    /// run next. The first command of a session.
    Status,
    /// `why` on the latest run's slowest N tests, one at a time: one table.
    Survey {
        #[arg(long, default_value_t = 20)]
        top: usize,
        #[arg(long, default_value = "default")]
        profile: String,
    },
    /// Wait for a job (the newest without a result, or the one named) and
    /// print its result.
    Wait {
        job: Option<String>,
        /// Seconds to wait at most.
        #[arg(long, default_value_t = 3 * 3600)]
        timeout: u64,
    },
    /// A job's state: the newest, or the one named.
    Job { id: Option<String> },
    /// The target's environment, applied to every command: show it, or
    /// `set NAME=value...` (values may name {root} and {commit}) or `unset NAME...`.
    Env {
        #[command(subcommand)]
        change: Option<EnvCmd>,
    },
    /// Kill the job tmux session (--tmux-session); refuses the one testopt runs in.
    TmuxKill,
}

#[derive(Subcommand)]
enum EnvCmd {
    Set { pairs: Vec<String> },
    Unset { names: Vec<String> },
}

#[derive(Subcommand)]
enum LedgerCmd {
    Add {
        /// `<binary-id> <name>` of the test (or a name for the change).
        #[arg(long)]
        test: Option<String>,
        /// fixed-wait | poll | process-heavy | redundant | setup | other.
        /// Default: the kind `survey` found, or `redundant` for a deleted test.
        #[arg(long)]
        kind: Option<String>,
        /// tried | kept | rejected
        #[arg(long)]
        status: String,
        #[arg(long, default_value = "")]
        change: String,
        #[arg(long)]
        before: Option<f64>,
        #[arg(long)]
        after: Option<f64>,
        #[arg(long)]
        threads: Option<usize>,
        #[arg(long)]
        reason: Option<String>,
        /// One entry per test a check job touched, its numbers and verdict
        /// from the job (a job id, or `latest`).
        #[arg(long)]
        from_check: Option<String>,
        /// Before and after from the test's newest two `time` records.
        #[arg(long)]
        from_times: bool,
    },
}

impl Cmd {
    /// The command's name, as its answer's hints and its job know it; ""
    /// for a command whose answer has none.
    fn name(&self) -> &'static str {
        match self {
            Cmd::Record { .. } => "record",
            Cmd::Rank { .. } => "rank",
            Cmd::Why { .. } => "why",
            Cmd::Time { .. } => "time",
            Cmd::Covers { .. } => "covers",
            Cmd::Check { .. } => "check",
            Cmd::Survey { .. } => "survey",
            Cmd::Ledger { add: None, .. } => "ledger",
            Cmd::Ledger { add: Some(_), .. } => "ledger-add",
            Cmd::Status => "status",
            _ => "",
        }
    }

    /// The commands that run tests, and so can take minutes: each can run
    /// as a tmux job.
    fn runs_tests(&self) -> bool {
        matches!(
            self,
            Cmd::Record { .. }
                | Cmd::Check { .. }
                | Cmd::Survey { .. }
                | Cmd::Covers { .. }
                | Cmd::Time { .. }
                | Cmd::Why { .. }
        )
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("__cov-runner") {
        coverage::runner(&args[2..]);
    }
    let cli = Cli::parse();
    let name = cli.cmd.name();
    match run(cli, &args[1..]) {
        Ok((mut v, code)) => {
            hints::annotate(name, &mut v);
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            std::process::exit(code);
        }
        Err(e) => {
            eprintln!("testopt: {e:#}");
            println!("{}", serde_json::json!({"error": format!("{e:#}")}));
            std::process::exit(2);
        }
    }
}

fn run(cli: Cli, raw_args: &[String]) -> Result<(Value, i32)> {
    let ws = Workspace::find(&cli.workspace)?;
    let store = Store::of(&ws)?;
    // The target's own environment first: cargo metadata itself may depend
    // on it (a toolchain), so the workspace is read again under it.
    let ws = if env::apply(&store, &ws)? > 0 {
        Workspace::find(&cli.workspace)?
    } else {
        ws
    };
    // A short command asked to run as a tmux job is refused, not run in the
    // foreground.
    let kind = cli.cmd.runs_tests().then(|| cli.cmd.name());
    let strict = matches!(cli.cmd, Cmd::Time { strict: true, .. });
    if cli.tmux {
        let Some(kind) = kind else {
            anyhow::bail!(
                "--tmux runs a command that runs tests (record, check, survey, covers, time, why); this one returns at once"
            );
        };
        let job = jobs::start_in_tmux(&store, &ws.root, &cli.tmux_session, kind, raw_args)?;
        eprintln!(
            "[testopt] job {} started in tmux window {}:run-{}; waiting on {}",
            job.id,
            cli.tmux_session,
            job.id,
            job.result_path().display()
        );
        if cli.detach {
            return Ok((
                serde_json::json!({"job": job.id, "result": job.result_path()}),
                0,
            ));
        }
        let v = jobs::wait(&job.dir, Duration::from_secs(cli.wait_timeout))?;
        return Ok((v.clone(), exit_code(kind, &v, strict)));
    }
    // Run as a job (by --tmux): commands that keep no job of their own get
    // one here, so the waiting caller finds their result.
    let own_job = match (&cli.job, kind) {
        (Some(id), Some("covers" | "time" | "why")) => Some(jobs::Job::open(&store, id)?),
        _ => None,
    };
    let r = run_cmd(cli, ws, store);
    if let Some(job) = own_job {
        job.finish(
            &r.as_ref()
                .map(|(v, _)| v.clone())
                .map_err(|e| anyhow::anyhow!("{e:#}")),
        )?;
    }
    r
}

/// The exit code of a result: 1 for a failed check, 3 for a flagged time
/// under --strict, 0 otherwise.
fn exit_code(kind: &str, v: &Value, strict: bool) -> i32 {
    match kind {
        "check" if v["pass"] == false => 1,
        "time" if strict && v["reliable"] == false => 3,
        _ => 0,
    }
}

fn run_cmd(cli: Cli, ws: Workspace, store: Store) -> Result<(Value, i32)> {
    match cli.cmd {
        Cmd::Record {
            filter_file,
            expr,
            profile,
            test_threads,
            extra,
        } => {
            let job = jobs::Job::open(
                &store,
                &cli.job.clone().unwrap_or_else(|| jobs::new_id("record")),
            )?;
            let sel = Selection { filter_file, expr };
            let r = record::record(&ws, &store, &sel, &profile, test_threads, extra, &job);
            job.finish(&r)?;
            Ok((r?, 0))
        }
        Cmd::Rank { top, run } => Ok((record::rank(&ws, &store, top, run.as_deref())?, 0)),
        Cmd::Why {
            test,
            profile,
            interval_ms,
            depth,
            full,
        } => {
            let mut v = probe::why(&ws, &store, &test, &profile, interval_ms, depth)?;
            if !full {
                hints::compact_why(&mut v);
            }
            Ok((v, 0))
        }
        Cmd::Status => Ok((status::status(&ws, &store), 0)),
        Cmd::Survey { top, profile } => {
            let job = jobs::Job::open(
                &store,
                &cli.job.clone().unwrap_or_else(|| jobs::new_id("survey")),
            )?;
            let r = survey::survey(&ws, &store, top, &profile, &job);
            job.finish(&r)?;
            Ok((r?, 0))
        }
        Cmd::Wait { job, timeout } => {
            let dir = match job {
                Some(j) => store.jobs_dir().join(j),
                None => jobs::unfinished(&store)
                    .ok_or_else(|| anyhow::anyhow!("no job without a result"))?,
            };
            let mut v = jobs::wait(&dir, Duration::from_secs(timeout))?;
            // The answer of the command the job ran: its summary and next steps.
            let kind = jobs::kind_of(&dir);
            hints::annotate(&kind, &mut v);
            Ok((v.clone(), exit_code(&kind, &v, false)))
        }
        Cmd::Time {
            test,
            n,
            profile,
            max_load_per_core,
            strict,
        } => {
            let v = probe::time(&ws, &store, &test, &profile, n, max_load_per_core)?;
            let code = exit_code("time", &v, strict);
            Ok((v, code))
        }
        Cmd::Covers {
            test,
            against,
            peers,
            profile,
        } => {
            let id = probe::resolve(&ws, &store, &test)?;
            Ok((
                coverage::covers(
                    &ws,
                    &store,
                    &id,
                    against.as_deref(),
                    peers.as_deref(),
                    &profile,
                )?,
                0,
            ))
        }
        Cmd::Check {
            base,
            filter_file,
            expr,
            profile,
            n,
            max_load_per_core,
        } => {
            let job = jobs::Job::open(
                &store,
                &cli.job.clone().unwrap_or_else(|| jobs::new_id("check")),
            )?;
            let sel = Selection { filter_file, expr };
            let opts = coverage::CheckOpts {
                base: &base,
                filter: sel.filter()?,
                profile: &profile,
                runs: n,
                threshold: max_load_per_core,
            };
            let r = coverage::check(&ws, &store, &opts, &|m| job.note(m));
            job.finish(&r)?;
            let v = r?;
            let code = exit_code("check", &v, false);
            Ok((v, code))
        }
        Cmd::Dash { once, interval } => {
            dash::run(&ws, &store, once, Duration::from_secs(interval))?;
            Ok((Value::Null, 0))
        }
        Cmd::Ledger { add, next } => match add {
            None => Ok((ledger::show(&store, next)?, 0)),
            Some(LedgerCmd::Add {
                test,
                kind,
                status,
                change,
                before,
                after,
                threads,
                reason,
                from_check,
                from_times,
            }) => {
                let mut v = if let Some(job) = from_check {
                    ledger::add_from_check(
                        &ws,
                        &store,
                        &job,
                        kind.as_deref(),
                        &status,
                        &change,
                        reason.as_deref(),
                    )?
                } else {
                    let test =
                        test.ok_or_else(|| anyhow::anyhow!("--test is needed (or --from-check)"))?;
                    // One name per test, as `record` and `check` write it.
                    let test = probe::resolve(&ws, &store, &test)?.to_string();
                    let (mut before, mut after, mut reason) = (before, after, reason);
                    if from_times {
                        let (b, a, note) = ledger::from_times(&store, &test)?;
                        before = before.or(Some(b));
                        after = after.or(Some(a));
                        reason = match (reason, note) {
                            (Some(r), Some(n)) => Some(format!("{r}; {n}")),
                            (r, n) => r.or(n),
                        };
                    }
                    let reason = reason.ok_or_else(|| anyhow::anyhow!("--reason is needed"))?;
                    let kind = ledger::kind_for(&store, &test, kind.as_deref(), &change)?;
                    let entry = ledger::Add {
                        test,
                        kind,
                        status,
                        change,
                        before_s: before,
                        after_s: after,
                        threads,
                        reason,
                    };
                    ledger::add(&ws, &store, entry)?
                };
                // Where the ledger stands now, and what to try next.
                let shown = ledger::show(&store, 3)?;
                v["totals"] = shown["totals"].clone();
                v["candidates"] = shown["candidates"].clone();
                Ok((v, 0))
            }
        },
        Cmd::Env { change } => Ok((
            match change {
                None => env::show(&store, &ws),
                Some(EnvCmd::Set { pairs }) => env::set(&store, &pairs)?,
                Some(EnvCmd::Unset { names }) => env::unset(&store, &names)?,
            },
            0,
        )),
        Cmd::TmuxKill => Ok((jobs::kill_session(&cli.tmux_session)?, 0)),
        Cmd::Job { id } => {
            let dir = match id {
                Some(i) => store.jobs_dir().join(i),
                None => jobs::latest(&store).ok_or_else(|| anyhow::anyhow!("no job yet"))?,
            };
            let read = |f: &str| -> Value {
                std::fs::read(dir.join(f))
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(Value::Null)
            };
            Ok((
                serde_json::json!({"job": dir, "progress": read("progress.json"), "result": read("result.json")}),
                0,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each command's name (its hints' and its job's) and whether it may
    /// run as a tmux job, as parsed from its command line.
    #[test]
    fn each_command_has_its_name_and_only_test_runners_are_jobs() {
        let cases: &[(&[&str], &str, bool)] = &[
            (&["record"], "record", true),
            (&["rank"], "rank", false),
            (&["why", "t"], "why", true),
            (&["time", "t"], "time", true),
            (&["covers", "t"], "covers", true),
            (&["check", "HEAD"], "check", true),
            (&["survey"], "survey", true),
            (&["ledger"], "ledger", false),
            (
                &["ledger", "add", "--status", "kept", "--reason", "r"],
                "ledger-add",
                false,
            ),
            (&["status"], "status", false),
            (&["wait"], "", false),
            (&["tmux-kill"], "", false),
        ];
        for (args, name, runs) in cases {
            let cli = Cli::try_parse_from(std::iter::once(&"testopt").chain(args.iter()))
                .unwrap_or_else(|e| panic!("{args:?}: {e}"));
            assert_eq!(cli.cmd.name(), *name, "{args:?}");
            assert_eq!(cli.cmd.runs_tests(), *runs, "{args:?}");
        }
    }
}
