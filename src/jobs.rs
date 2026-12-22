//! Jobs: a long command's progress, log and result, kept in the store so
//! `dash` and a waiting caller can read them, and run in tmux on request.
//!
//! tmux layout: one session, `testopt`. Window `dash` runs `testopt dash`
//! for the workspace; each long job gets a window `run-<job id>` of its own,
//! which stays open after the job ends until a key is pressed. The caller
//! never reads a pane: it waits on the job's `result.json`.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::nextest::Progress;
use crate::store::{Store, write_json};

pub struct Job {
    pub id: String,
    pub dir: PathBuf,
    /// Echo notes to stderr too (not when running in a tmux window).
    pub quiet: bool,
}

pub fn new_id(kind: &str) -> String {
    let ts = jiff::Zoned::now().strftime("%Y%m%d-%H%M%S").to_string();
    format!("{ts}-{kind}-{}", std::process::id())
}

impl Job {
    pub fn open(store: &Store, id: &str) -> Result<Job> {
        let dir = store.jobs_dir().join(id);
        std::fs::create_dir_all(&dir)?;
        Ok(Job {
            id: id.to_string(),
            dir,
            quiet: false,
        })
    }

    pub fn log_path(&self) -> PathBuf {
        self.dir.join("log")
    }
    pub fn progress_path(&self) -> PathBuf {
        self.dir.join("progress.json")
    }
    pub fn result_path(&self) -> PathBuf {
        self.dir.join("result.json")
    }

    pub fn note(&self, msg: &str) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())
        {
            let _ = writeln!(f, "[testopt] {msg}");
        }
        if !self.quiet {
            eprintln!("[testopt] {msg}");
        }
    }

    pub fn finish(&self, result: &Result<Value>) -> Result<()> {
        let v = match result {
            Ok(v) => serde_json::json!({"ok": true, "result": v}),
            Err(e) => serde_json::json!({"ok": false, "error": format!("{e:#}")}),
        };
        write_json(&self.result_path(), &v)
    }
}

/// Job ids start with a timestamp. Filter before choosing the newest.
fn newest(store: &Store, eligible: impl Fn(&Path) -> bool) -> std::io::Result<Option<PathBuf>> {
    Ok(std::fs::read_dir(store.jobs_dir())?
        .flatten()
        .map(|e| e.path())
        .filter(|p| eligible(p))
        .max())
}

/// A named check or the newest check, even when another command ran since.
/// A completed check can still report lost coverage.
pub fn check_result(store: &Store, job: &str) -> Result<(PathBuf, Value)> {
    let dir = if job == "latest" {
        newest(store, |p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains("-check-"))
        })?
        .ok_or_else(|| anyhow::anyhow!("no check job yet"))?
    } else {
        store.jobs_dir().join(job)
    };
    let mut result: Value = serde_json::from_slice(&std::fs::read(dir.join("result.json"))?)?;
    if result["ok"] != true {
        bail!(
            "check job {} did not finish: {}",
            dir.display(),
            result["error"]
        );
    }
    Ok((dir, result["result"].take()))
}

pub fn latest(store: &Store) -> Option<PathBuf> {
    newest(store, |_| true).ok()?
}

/// Every job without a result, oldest first.
pub fn without_result(store: &Store) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(store.jobs_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|d| state(d) != State::Finished)
        .collect();
    dirs.sort();
    dirs
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The tmux session this process runs inside, if any.
pub fn own_session() -> Option<String> {
    std::env::var_os("TMUX")?;
    let out = Command::new("tmux")
        .args(["display-message", "-p", "#S"])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

/// Refuses to touch `session` when it is the one this process runs in: a
/// caller inside tmux (an agent, a human's shell) must never have its own
/// session killed, replaced, or filled with job windows by testopt.
pub fn guard_session(session: &str) -> Result<()> {
    if let Some(own) = own_session()
        && own == session
    {
        bail!(
            "refusing to use tmux session `{session}`: testopt is running inside it, and killing or reusing it would take the caller down; pass --tmux-session <another name>"
        );
    }
    Ok(())
}

/// Kills the job session `session`, never the one this process runs in.
pub fn kill_session(session: &str) -> Result<serde_json::Value> {
    guard_session(session)?;
    let st = Command::new("tmux")
        .args(["kill-session", "-t", &format!("={session}")])
        .output()?;
    Ok(serde_json::json!({"session": session, "killed": st.status.success()}))
}

/// Starts this same command, without `--tmux`, in a new window of the job
/// tmux session `session` (making it, with its `dash` window, if there is
/// none), and returns the job directory to wait on. Refuses when `session`
/// is the session this process runs in.
pub fn start_in_tmux(
    store: &Store,
    ws_root: &Path,
    session: &str,
    kind: &str,
    args: &[String],
) -> Result<Job> {
    guard_session(session)?;
    let id = new_id(kind);
    let job = Job::open(store, &id)?;
    // The window runs under the tmux server's environment, not ours: carry
    // ours over in a script the window sources first.
    let mut env = String::new();
    for (k, v) in std::env::vars() {
        if k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !k.starts_with("TMUX") {
            env.push_str(&format!("export {k}={}\n", shell_quote(&v)));
        }
    }
    std::fs::write(job.dir.join("env.sh"), env)?;
    // The job runs its own copy of testopt: a new file, so a rebuild or
    // reinstall while it runs replaces nothing it is executing (a binary
    // overwritten in place is killed by macOS as it next runs).
    let exe = job.dir.join("testopt");
    std::fs::copy(std::env::current_exe()?, &exe)?;
    let mut cmd = vec![
        shell_quote(&exe.to_string_lossy()),
        "--job".into(),
        shell_quote(&id),
    ];
    cmd.extend(job_args(args).iter().map(|a| shell_quote(a)));
    let script = format!(
        ". {}; cd {}; {}; rc=$?; echo $rc > {}; echo; if [ $rc -eq 0 ]; then echo \"[testopt] job {id} ended (exit 0); this window closes in 60s\"; sleep 60; else echo \"[testopt] job {id} ended (exit $rc); press enter to close\"; read _; fi",
        shell_quote(&job.dir.join("env.sh").to_string_lossy()),
        shell_quote(&ws_root.to_string_lossy()),
        cmd.join(" "),
        shell_quote(&job.dir.join("exit").to_string_lossy())
    );
    let has = Command::new("tmux")
        .args(["has-session", "-t", &format!("={session}")])
        .output()
        .context("running tmux")?;
    if !has.status.success() {
        let dash = format!(
            ". {}; cd {}; {} dash",
            shell_quote(&job.dir.join("env.sh").to_string_lossy()),
            shell_quote(&ws_root.to_string_lossy()),
            shell_quote(&exe.to_string_lossy())
        );
        let st = Command::new("tmux")
            .args([
                "new-session",
                "-d",
                "-s",
                session,
                "-n",
                "dash",
                "-x",
                "160",
                "-y",
                "48",
                "sh",
                "-c",
                &dash,
            ])
            .status()?;
        if !st.success() {
            bail!("tmux new-session failed");
        }
    }
    let st = Command::new("tmux")
        .args([
            "new-window",
            "-d",
            "-t",
            &format!("={session}:"),
            "-n",
            &format!("run-{id}"),
            "sh",
            "-c",
            &script,
        ])
        .status()?;
    if !st.success() {
        bail!("tmux new-window failed");
    }
    Ok(job)
}

/// Waits for a job's result file, saying its progress on stderr now and then.
pub fn wait(job_dir: &Path, timeout: Duration) -> Result<Value> {
    let result = job_dir.join("result.json");
    let began = Instant::now();
    let mut last_say = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(&result)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
        {
            if v["ok"] == true {
                return Ok(v["result"].clone());
            }
            bail!(
                "job failed: {}",
                v["error"].as_str().unwrap_or("unknown error")
            );
        }
        // The job's window writes its exit code when testopt ends there. Ended
        // with no result (it failed before it could write one, or was
        // killed): say so now rather than wait out the timeout.
        if let Ok(code) = std::fs::read_to_string(job_dir.join("exit"))
            && !result.exists()
        {
            let log = std::fs::read_to_string(job_dir.join("log")).unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(5).collect();
            bail!(
                "job {} ended (exit {}) without a result; its window in tmux shows why{}",
                job_dir.display(),
                code.trim(),
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; its log ends: {}",
                        tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
                    )
                }
            );
        }
        if began.elapsed() > timeout {
            bail!(
                "job {} not done after {}s; it keeps running in tmux; `testopt job` shows it",
                job_dir.display(),
                timeout.as_secs()
            );
        }
        if let Some(line) = waiting_line(job_dir, &mut last_say, Instant::now()) {
            eprintln!("[testopt] waiting: {line}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Poll the result frequently, but read and report progress at most every 30s.
fn waiting_line(job_dir: &Path, last_say: &mut Instant, now: Instant) -> Option<String> {
    if now.duration_since(*last_say) <= Duration::from_secs(30) {
        return None;
    }
    *last_say = now;
    progress(job_dir).as_ref().map(progress_line)
}

/// Where a job stands, read from its directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// It wrote its result.
    Finished,
    /// Its window wrote this exit code, and it left no result.
    Ended(String),
    /// Its log changed in the last 2 minutes.
    Running,
    Silent,
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            State::Finished => f.write_str("finished"),
            State::Ended(code) => write!(f, "ended without a result (exit {code})"),
            State::Running => f.write_str("running"),
            State::Silent => f.write_str("silent for 2+ minutes (killed?)"),
        }
    }
}

pub fn state(job_dir: &Path) -> State {
    if job_dir.join("result.json").exists() {
        return State::Finished;
    }
    if let Ok(code) = std::fs::read_to_string(job_dir.join("exit")) {
        return State::Ended(code.trim().to_string());
    }
    let log_age = std::fs::metadata(job_dir.join("log"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok());
    match log_age {
        Some(age) if age < Duration::from_secs(120) => State::Running,
        _ => State::Silent,
    }
}

/// A job may have a log before nextest reports progress.
pub fn progress(job_dir: &Path) -> Option<Progress> {
    serde_json::from_slice(&std::fs::read(job_dir.join("progress.json")).ok()?).ok()
}

/// One line of a job's progress: `538/993, 0 failed, 209s, ~176s left — last: …`.
fn progress_line(p: &Progress) -> String {
    format!(
        "{}/{}, {} failed, {:.0}s{} — last: {}",
        p.done,
        p.total,
        p.failed,
        p.elapsed_s,
        p.eta_s()
            .map(|e| format!(", ~{e:.0}s left"))
            .unwrap_or_default(),
        p.last
    )
}

/// The command a job ran, from its id (`<date>-<time>-<command>-<pid>`).
pub fn kind_of(job_dir: &Path) -> String {
    job_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.split('-').nth(2))
        .unwrap_or_default()
        .to_string()
}

/// The arguments a job runs with: the caller's, less `--tmux`, and less the
/// workspace (`-C`): the job runs in the workspace root, where a relative
/// `-C` would name another directory.
fn job_args(args: &[String]) -> Vec<String> {
    let mut out = vec![];
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        match a.as_str() {
            "--tmux" => {}
            "-C" | "--workspace" => skip = true,
            _ if a.starts_with("--workspace=") || (a.starts_with("-C") && a.len() > 2) => {}
            _ => out.push(a.clone()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_job_check_and_unfinished_job_can_all_differ() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            dir: dir.path().into(),
        };
        Job::open(&store, "20261201-115959-survey-1")?;
        let newest = Job::open(&store, "20261201-120003-record-1")?;
        newest.finish(&Ok(Value::Null))?;
        let check = Job::open(&store, "20261201-120002-check-1")?;
        check.finish(&Ok(serde_json::json!({"pass": false})))?;
        let ended = Job::open(&store, "20261201-120001-time-1")?;
        std::fs::write(ended.dir.join("exit"), "2")?;
        let old = Job::open(&store, "20261201-120000-check-1")?;
        old.finish(&Ok(serde_json::json!({"pass": true})))?;

        assert_eq!(latest(&store), Some(newest.dir));
        assert_eq!(without_result(&store).pop(), Some(ended.dir));
        assert_eq!(
            check_result(&store, "latest")?,
            (check.dir, serde_json::json!({"pass": false}))
        );
        assert_eq!(
            check_result(&store, &old.id)?,
            (old.dir, serde_json::json!({"pass": true}))
        );
        let failed = Job::open(&store, "20261201-120004-check-1")?;
        failed.finish(&Err(anyhow::anyhow!("build failed")))?;
        let err = check_result(&store, "latest").unwrap_err().to_string();
        assert!(
            err.contains("did not finish") && err.contains("build failed"),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn waiting_reports_progress_only_after_another_thirty_seconds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            dir: dir.path().into(),
        };
        let job = Job::open(&store, "running")?;
        write_json(
            &job.progress_path(),
            &Progress {
                total: 20,
                ..Default::default()
            },
        )?;
        let start = Instant::now();
        let mut last = start;
        let mut at = |s| waiting_line(&job.dir, &mut last, start + Duration::from_secs(s));
        assert_eq!(at(30), None);
        assert_eq!(at(31).as_deref(), Some("0/20, 0 failed, 0s — last: "));
        assert_eq!(at(32), None);
        assert!(at(62).is_some());
        Ok(())
    }

    #[test]
    fn progress_is_one_line_with_an_eta() {
        let p = Progress {
            done: 538,
            total: 993,
            failed: 0,
            elapsed_s: 209.4,
            last: "PASS lander::a_landing".into(),
            finished: false,
        };
        assert_eq!(
            progress_line(&p),
            "538/993, 0 failed, 209s, ~177s left — last: PASS lander::a_landing"
        );
        let start = Progress {
            total: 20,
            ..Default::default()
        };
        assert_eq!(progress_line(&start), "0/20, 0 failed, 0s — last: ");
        let end = Progress {
            done: 20,
            elapsed_s: 30.0,
            ..start
        };
        assert_eq!(progress_line(&end), "20/20, 0 failed, 30s — last: ");
    }

    #[test]
    fn a_job_runs_without_tmux_or_the_workspace() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            job_args(&a(&[
                "-C", "rel/ws", "--tmux", "covers", "x", "--peers", "file"
            ])),
            a(&["covers", "x", "--peers", "file"])
        );
        assert_eq!(
            job_args(&a(&[
                "--workspace=w",
                "-Cw",
                "--workspace",
                "w",
                "why",
                "t"
            ])),
            a(&["why", "t"])
        );
    }

    #[test]
    fn a_job_is_silent_from_two_minutes_without_a_log_line() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(state(dir.path()), State::Silent, "no log");
        let log = std::fs::File::create(dir.path().join("log")).unwrap();
        let aged = |s: u64| {
            let at = std::time::SystemTime::now() - Duration::from_secs(s);
            log.set_modified(at).unwrap();
            state(dir.path())
        };
        // Well short of the bound: the clock runs on between the two reads.
        assert_eq!(aged(90), State::Running);
        assert_eq!(aged(120), State::Silent);
        // How it ended outranks its log's age, a result outranks both.
        std::fs::write(dir.path().join("exit"), "3\n").unwrap();
        assert_eq!(aged(0), State::Ended("3".into()));
        std::fs::write(dir.path().join("result.json"), "{}").unwrap();
        assert_eq!(state(dir.path()), State::Finished);
    }

    #[test]
    fn wait_ends_when_the_job_ended_without_a_result() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("exit"), "2\n").unwrap();
        std::fs::write(
            dir.path().join("log"),
            "running cargo metadata: no such file\n",
        )
        .unwrap();
        let t = Instant::now();
        let e = wait(dir.path(), Duration::from_secs(60))
            .unwrap_err()
            .to_string();
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(e.contains("ended (exit 2) without a result"), "{e}");
        assert!(e.contains("running cargo metadata"), "{e}");
    }
}
