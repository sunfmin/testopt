//! Running tests with cargo-nextest, without touching the target's config:
//! testopt hands nextest a tool config file (`--tool-config-file`) that
//! defines a profile of its own inheriting the caller's, with JUnit output
//! on, and reads per-test times back from that JUnit file.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::store::write_json;
use crate::workspace::Workspace;

/// A test as nextest names it: binary id and test name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TestId {
    pub binary_id: String,
    pub name: String,
}

impl TestId {
    pub fn filter(&self) -> String {
        format!("binary_id(={}) & test(={})", self.binary_id, self.name)
    }
}

/// The filter that selects each of `ids`, and nothing else.
pub fn filter_of<'a>(ids: impl IntoIterator<Item = &'a TestId>) -> String {
    let parts: Vec<String> = ids
        .into_iter()
        .map(|id| format!("({})", id.filter()))
        .collect();
    if parts.is_empty() {
        "none()".into()
    } else {
        parts.join(" | ")
    }
}

impl fmt::Display for TestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.binary_id, self.name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestTime {
    pub binary_id: String,
    pub name: String,
    pub seconds: f64,
    /// pass | fail | skip
    pub status: String,
    /// When it started, seconds since the epoch (from JUnit's `timestamp`):
    /// the order the run started tests in, for replaying its schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<f64>,
}

impl TestTime {
    pub fn id(&self) -> TestId {
        TestId {
            binary_id: self.binary_id.clone(),
            name: self.name.clone(),
        }
    }
}

/// One nextest filter from a file of `<binary-id> <test name>` lines, as
/// afkconvoy's gate.sh builds its slow gate's: `#` comments and blank lines
/// skipped.
pub fn filter_from_file(path: &Path) -> Result<String> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut ids = vec![];
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((binary, name)) = t.split_once(char::is_whitespace) else {
            bail!(
                "{}: line `{t}` is not `<binary-id> <test name>`",
                path.display()
            );
        };
        ids.push(TestId {
            binary_id: binary.into(),
            name: name.trim().into(),
        });
    }
    Ok(filter_of(&ids))
}

/// The tests nextest runs at once under `profile`: an explicit count, else
/// `NEXTEST_TEST_THREADS`, else the profile's `test-threads` (following
/// `inherits`, then `default`) in `.config/nextest.toml`, else one per core.
pub fn threads(ws: &Workspace, profile: &str, explicit: Option<usize>) -> usize {
    if let Some(n) = explicit {
        return n;
    }
    let cores = crate::host::cores();
    if let Some(n) = std::env::var("NEXTEST_TEST_THREADS")
        .ok()
        .and_then(|v| parse_threads(&v, cores))
    {
        return n;
    }
    let parsed = match profile_setting(ws, profile, &["test-threads"]) {
        Some(toml::Value::Integer(i)) => parse_threads(&i.to_string(), cores),
        Some(toml::Value::String(s)) => parse_threads(&s, cores),
        _ => None,
    };
    parsed.unwrap_or(cores)
}

/// The workspace's `.config/nextest.toml`; none where it is missing or not TOML.
fn config(ws: &Workspace) -> Option<toml::Table> {
    std::fs::read_to_string(ws.root.join(".config/nextest.toml"))
        .ok()?
        .parse()
        .ok()
}

/// The profiles the workspace defines of its own: all but nextest's `default`
/// and the `default-` names it reserves.
pub fn own_profiles(ws: &Workspace) -> Vec<String> {
    config(ws)
        .as_ref()
        .and_then(|c| c.get("profile")?.as_table())
        .into_iter()
        .flat_map(|t| t.keys())
        .filter(|k| *k != "default" && !k.starts_with("default-"))
        .cloned()
        .collect()
}

/// A setting of `profile` in the repo's `.config/nextest.toml`, following
/// `inherits` and then `default`, as nextest does.
fn profile_setting(ws: &Workspace, profile: &str, path: &[&str]) -> Option<toml::Value> {
    let config = config(ws)?;
    let profiles = config.get("profile")?.as_table()?;
    let mut name = profile.to_string();
    for _ in 0..8 {
        if let Some(p) = profiles.get(&name).and_then(|p| p.as_table()) {
            let mut v: Option<&toml::Value> = None;
            let mut table = Some(p);
            for (i, key) in path.iter().enumerate() {
                let got = table.and_then(|t| t.get(*key));
                if i + 1 == path.len() {
                    v = got;
                } else {
                    table = got.and_then(|g| g.as_table());
                }
            }
            if let Some(v) = v {
                return Some(v.clone());
            }
            if let Some(parent) = p.get("inherits").and_then(|v| v.as_str()) {
                name = parent.to_string();
                continue;
            }
        }
        if name == "default" {
            return None;
        }
        name = "default".into();
    }
    None
}

fn parse_threads(v: &str, cores: usize) -> Option<usize> {
    if v == "num-cpus" {
        return Some(cores);
    }
    let i: i64 = v.trim().parse().ok()?;
    match i {
        0 => None,
        i if i < 0 => Some((cores as i64 + i).max(1) as usize),
        i => Some(i as usize),
    }
}

/// Where nextest keeps its output for this workspace: its `[store] dir`,
/// default `target/nextest` under the workspace root.
fn nextest_store(ws: &Workspace) -> PathBuf {
    let config = config(ws);
    let dir = config
        .as_ref()
        .and_then(|c| c.get("store"))
        .and_then(|s| s.get("dir"))
        .and_then(|d| d.as_str())
        .unwrap_or("target/nextest");
    ws.root.join(dir)
}

/// What to run.
#[derive(Debug, Clone, Default)]
pub struct Spec {
    /// The nextest profile to run under.
    pub profile: String,
    pub filter: Option<String>,
    pub threads: Option<usize>,
    /// Further `cargo nextest run` arguments.
    pub extra: Vec<String>,
    /// Further environment for nextest and the tests.
    pub env: Vec<(String, String)>,
    /// Where nextest's stdout and stderr go, line by line.
    pub log: Option<PathBuf>,
    /// Where live progress is written as JSON.
    pub progress: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    pub elapsed_s: f64,
    pub last: String,
    pub finished: bool,
}

impl Progress {
    /// Seconds left at the rate so far, only while partway through the tests.
    pub fn eta_s(&self) -> Option<f64> {
        (self.done > 0 && self.done < self.total)
            .then(|| self.elapsed_s / self.done as f64 * (self.total - self.done) as f64)
    }
}

pub struct Running {
    child: Child,
    started: Instant,
    junit: PathBuf,
    /// Whether testopt named the JUnit file (and so removes it).
    owned_junit: bool,
    tool_dir: PathBuf,
    reader: std::thread::JoinHandle<Option<String>>,
    progress: Arc<Mutex<Progress>>,
    progress_path: Option<PathBuf>,
}

pub struct Outcome {
    pub tests: Vec<TestTime>,
    pub success: bool,
    pub wall_s: f64,
    /// nextest's own `Summary [...]` line.
    pub summary: Option<String>,
}

impl Outcome {
    /// What the run says of test `id`; refused where nextest ran no such test.
    pub fn test(&self, id: &TestId) -> Result<&TestTime> {
        self.tests
            .iter()
            .find(|t| t.name == id.name && t.binary_id == id.binary_id)
            .with_context(|| format!("nextest ran no test {id}"))
    }
}

impl Running {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn wait(mut self) -> Result<Outcome> {
        let status = self.child.wait()?;
        let wall_s = self.started.elapsed().as_secs_f64();
        let summary = self.reader.join().unwrap_or(None);
        {
            let mut p = self.progress.lock().unwrap();
            p.finished = true;
            p.elapsed_s = wall_s;
            if let Some(path) = &self.progress_path {
                let _ = write_json(path, &*p);
            }
        }
        let tests = if self.junit.exists() {
            let xml = std::fs::read_to_string(&self.junit)?;
            parse_junit(&xml)?
        } else {
            vec![]
        };
        let _ = std::fs::remove_dir_all(&self.tool_dir);
        if self.owned_junit {
            let _ = std::fs::remove_file(&self.junit);
        }
        if tests.is_empty() && !status.success() {
            bail!("nextest failed before running any test (exit {status}); see its log");
        }
        Ok(Outcome {
            tests,
            success: status.success(),
            wall_s,
            summary,
        })
    }
}

/// Starts `cargo nextest run` in `ws` per `spec`.
pub fn start(ws: &Workspace, spec: &Spec) -> Result<Running> {
    // nextest lets a tool's config set what the repo's leaves unset, but not
    // define a profile inheriting one of the repo's: so the run uses the
    // caller's profile as it is, and the tool config turns its JUnit output
    // on, in a file named for this process so concurrent runs do not share
    // one. Where the repo already writes JUnit for that profile, its file is
    // the one read.
    let profile = if spec.profile.is_empty() {
        "default"
    } else {
        &spec.profile
    };
    let tool_dir = std::env::temp_dir().join(format!("testopt-tool-{}", std::process::id()));
    std::fs::create_dir_all(&tool_dir)?;
    let tool_config = tool_dir.join("nextest.toml");
    let own_name = format!("testopt-{}.xml", std::process::id());
    std::fs::write(
        &tool_config,
        format!("[profile.\"{profile}\".junit]\npath = \"{own_name}\"\n"),
    )?;
    let repo_junit = profile_setting(ws, profile, &["junit", "path"])
        .and_then(|v| v.as_str().map(str::to_string));
    let owned = repo_junit.is_none();
    let junit = nextest_store(ws)
        .join(profile)
        .join(repo_junit.unwrap_or(own_name));
    let _ = std::fs::remove_file(&junit);

    let mut cmd = Command::new("cargo");
    cmd.current_dir(&ws.root)
        .args([
            "nextest",
            "run",
            "--workspace",
            "--no-fail-fast",
            "--no-tests=pass",
            // Plain lines to parse (CI sets CARGO_TERM_COLOR=always), and
            // no build chatter: testopt says what it does itself.
            "--color",
            "never",
            "--cargo-quiet",
        ])
        .arg("--tool-config-file")
        .arg(format!("testopt:{}", tool_config.display()))
        .args(["--profile", profile]);
    if let Some(f) = &spec.filter {
        cmd.args(["-E", f]);
    }
    if let Some(n) = spec.threads {
        cmd.args(["--test-threads", &n.to_string()]);
    }
    cmd.args(&spec.extra);
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut log = match &spec.log {
        Some(p) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)?,
        ),
        None => None,
    };
    // stdout (the tests' own, under --no-capture) goes straight to the log;
    // stderr carries the progress, and is copied there as it is read.
    cmd.stdin(Stdio::null())
        .stdout(match &log {
            Some(l) => l.try_clone()?.into(),
            None => Stdio::null(),
        })
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .context("starting cargo nextest (is cargo-nextest installed?)")?;
    let started = Instant::now();

    let progress = Arc::new(Mutex::new(Progress::default()));
    let stderr = child.stderr.take().unwrap();
    let prog = progress.clone();
    let progress_path = spec.progress.clone();
    let path_for_thread = progress_path.clone();
    let reader = std::thread::spawn(move || {
        let mut summary = None;
        let mut last_write = Instant::now();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(l) = &mut log {
                let _ = l.write_all(format!("{line}\n").as_bytes());
            }
            let plain = strip_ansi(&line);
            let t = plain.trim();
            let mut p = prog.lock().unwrap();
            if let Some(n) = starting_total(t) {
                p.total = n;
            }
            if let Some((word, done, total)) = status_line(t) {
                p.done = p.done.max(done);
                p.total = p.total.max(total);
                if matches!(
                    word,
                    "FAIL" | "TIMEOUT" | "SIGSEGV" | "SIGABRT" | "SIGKILL" | "ABORT" | "LEAK-FAIL"
                ) {
                    p.failed += 1;
                }
                p.last = t.to_string();
            }
            if t.starts_with("Summary [") {
                summary = Some(t.to_string());
            }
            p.elapsed_s = started.elapsed().as_secs_f64();
            if let Some(path) = &path_for_thread
                && last_write.elapsed().as_millis() >= 500
            {
                let _ = write_json(path, &*p);
                last_write = Instant::now();
            }
        }
        summary
    });
    Ok(Running {
        child,
        started,
        junit,
        owned_junit: owned,
        tool_dir,
        reader,
        progress,
        progress_path,
    })
}

pub fn run(ws: &Workspace, spec: &Spec) -> Result<Outcome> {
    start(ws, spec)?.wait()
}

/// A line without its ANSI escapes (`ESC [ … letter`).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `Starting 5 tests across 2 binaries` → 5.
fn starting_total(line: &str) -> Option<usize> {
    let rest = line.strip_prefix("Starting ")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// `PASS [   1.270s] (4/5) fixture::it spawns` → ("PASS", 4, 5).
fn status_line(line: &str) -> Option<(&str, usize, usize)> {
    let (word, rest) = line.split_once(char::is_whitespace)?;
    if !word.chars().all(|c| c.is_ascii_uppercase() || c == '-') || word.is_empty() {
        return None;
    }
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('[')?;
    let (_, rest) = rest.split_once(']')?;
    let rest = rest.trim_start().strip_prefix('(')?;
    let (count, _) = rest.split_once(')')?;
    let (done, total) = count.split_once('/')?;
    Some((word, done.trim().parse().ok()?, total.trim().parse().ok()?))
}

pub fn parse_junit(xml: &str) -> Result<Vec<TestTime>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut out: Vec<TestTime> = vec![];
    let mut in_case = false;
    loop {
        let event = reader.read_event()?;
        let has_children = matches!(event, Event::Start(_));
        match event {
            Event::Start(ref e) | Event::Empty(ref e) if e.name().as_ref() == b"testcase" => {
                let mut name = String::new();
                let mut class = String::new();
                let mut time = 0.0;
                let mut start = None;
                for a in e.attributes().flatten() {
                    let v = a.unescape_value()?.into_owned();
                    match a.key.as_ref() {
                        b"name" => name = v,
                        b"classname" => class = v,
                        b"time" => time = v.parse().unwrap_or(0.0),
                        b"timestamp" => {
                            start = v
                                .parse::<jiff::Timestamp>()
                                .ok()
                                .map(|t| t.as_millisecond() as f64 / 1000.0)
                        }
                        _ => {}
                    }
                }
                out.push(TestTime {
                    binary_id: class,
                    name,
                    seconds: time,
                    status: "pass".into(),
                    start,
                });
                in_case = has_children;
            }
            Event::Start(e) | Event::Empty(e) if in_case => {
                let status = match e.name().as_ref() {
                    b"failure" | b"error" => Some("fail"),
                    b"skipped" => Some("skip"),
                    _ => None,
                };
                if let (Some(s), Some(last)) = (status, out.last_mut()) {
                    last.status = s.into();
                }
            }
            Event::End(e) if e.name().as_ref() == b"testcase" => in_case = false,
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

/// A test nextest lists, with the binary that runs it.
#[derive(Debug, Clone)]
pub struct Listed {
    pub id: TestId,
    pub binary_path: PathBuf,
}

/// `cargo nextest list` of `filter` (building what it needs), matching tests only.
pub fn list(ws: &Workspace, filter: Option<&str>, env: &[(String, String)]) -> Result<Vec<Listed>> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(&ws.root).args([
        "nextest",
        "list",
        "--workspace",
        "--message-format",
        "json",
        "--color",
        "never",
        "--cargo-quiet",
    ]);
    if let Some(f) = filter {
        cmd.args(["-E", f]);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    // The build's output is kept, and shown only when it fails: a target's
    // own warnings are not testopt's to repeat.
    let out = cmd.output().context("running cargo nextest list")?;
    parse_list(&out)
}

fn parse_list(out: &std::process::Output) -> Result<Vec<Listed>> {
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(40).collect();
        bail!(
            "cargo nextest list failed (exit {}):\n{}",
            out.status,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let mut tests = vec![];
    for (bid, suite) in v["rust-suites"].as_object().into_iter().flatten() {
        let path = PathBuf::from(suite["binary-path"].as_str().unwrap_or_default());
        for (name, case) in suite["testcases"].as_object().into_iter().flatten() {
            if case["filter-match"]["status"] == "matches" {
                tests.push(Listed {
                    id: TestId {
                        binary_id: bid.clone(),
                        name: name.clone(),
                    },
                    binary_path: path.clone(),
                });
            }
        }
    }
    tests.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(tests)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_listing_reports_the_exit_and_last_forty_stderr_lines_in_order() {
        use std::os::unix::process::ExitStatusExt;
        let mut stderr = b"discarded\nfirst retained\n".to_vec();
        stderr.extend(b"warning\n".repeat(38));
        stderr.extend(b"error: \xff\n");
        let out = std::process::Output {
            status: std::process::ExitStatus::from_raw(7 << 8),
            stdout: b"{}".to_vec(),
            stderr,
        };
        assert_eq!(
            parse_list(&out).unwrap_err().to_string(),
            format!(
                "cargo nextest list failed (exit {}):\nfirst retained\n{}error: \u{fffd}",
                out.status,
                "warning\n".repeat(38)
            )
        );
    }

    #[test]
    fn reads_nextest_status_lines() {
        assert_eq!(
            status_line("PASS [   1.270s] (4/5) fixture::it spawns"),
            Some(("PASS", 4, 5))
        );
        assert_eq!(
            status_line("LEAK-FAIL [ 0.1s] (1/9) a b"),
            Some(("LEAK-FAIL", 1, 9))
        );
        assert_eq!(status_line("Summary [ 1.5s] 5 tests run"), None);
        assert_eq!(
            starting_total("Starting 991 tests across 9 binaries"),
            Some(991)
        );
        assert_eq!(
            strip_ansi("\x1b[32;1m     Summary\x1b[0m [ 1.5s]"),
            "     Summary [ 1.5s]"
        );
    }

    #[test]
    fn junit_times_and_failures() {
        let xml = r#"<testsuites><testsuite name="a::b" tests="2">
            <testcase name="x::y" classname="a::b" time="1.5"></testcase>
            <testcase name="z" classname="a::b" time="0.25"><failure type="test failure"/></testcase>
            <testcase name="s" classname="a::b" time="0"/>
        </testsuite></testsuites>"#;
        let t = parse_junit(xml).unwrap();
        assert_eq!(t.len(), 3);
        assert_eq!(
            (t[0].name.as_str(), t[0].seconds, t[0].status.as_str()),
            ("x::y", 1.5, "pass")
        );
        assert_eq!(t[1].status, "fail");
        assert_eq!(t[2].status, "pass");
    }

    #[test]
    fn a_run_answers_for_a_test_by_its_binary_and_its_name() {
        let id = |b: &str, n: &str| TestId {
            binary_id: b.into(),
            name: n.into(),
        };
        let xml = r#"<testsuites><testsuite name="s">
            <testcase name="other" classname="a::b" time="1"/>
            <testcase name="t" classname="a::c" time="2"/>
            <testcase name="t" classname="a::b" time="3"/>
        </testsuite></testsuites>"#;
        let out = Outcome {
            tests: parse_junit(xml).unwrap(),
            success: true,
            wall_s: 6.0,
            summary: None,
        };
        assert_eq!(out.test(&id("a::b", "t")).unwrap().seconds, 3.0);
        assert_eq!(
            out.test(&id("a::c", "other")).unwrap_err().to_string(),
            "nextest ran no test a::c other"
        );
    }

    #[test]
    fn filter_file_matches_gate_sh() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("slow");
        std::fs::write(&f, "# c\n\nafk::cli a::b\n  core x y \n").unwrap();
        assert_eq!(
            filter_from_file(&f).unwrap(),
            "(binary_id(=afk::cli) & test(=a::b)) | (binary_id(=core) & test(=x y))"
        );
        std::fs::write(&f, "# none yet\n").unwrap();
        assert_eq!(filter_from_file(&f).unwrap(), "none()");
        std::fs::write(&f, "afk::cli a::b\nlonely\n").unwrap();
        assert_eq!(
            filter_from_file(&f).unwrap_err().to_string(),
            format!(
                "{}: line `lonely` is not `<binary-id> <test name>`",
                f.display()
            )
        );
    }
}
