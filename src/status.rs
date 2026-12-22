//! `status`: where an optimization of this target stands, in one answer —
//! the first command of a new session. The latest run and whether it is of
//! this tree, any job running, the survey, the ledger, the environment,
//! the tools, and the command to run next.

use serde_json::{Value, json};
use std::process::Command;

use crate::record::{Run, round};
use crate::store::Store;
use crate::workspace::{Workspace, commit};

fn has(tool: &[&str]) -> bool {
    Command::new(tool[0])
        .args(&tool[1..])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn age_minutes(rfc3339: &str) -> Option<f64> {
    let t: jiff::Timestamp = rfc3339.parse().ok()?;
    Some(round(
        (jiff::Timestamp::now().as_second() - t.as_second()) as f64 / 60.0,
    ))
}

pub fn status(ws: &Workspace, store: &Store) -> Value {
    let (head, dirty) = commit(&ws.root);
    let runs: Vec<Run> = store.read("runs.jsonl").unwrap_or_default();
    let latest = runs
        .iter()
        .rev()
        .find(|r| r.tests.len() > 1)
        .or(runs.last());
    let run = latest.map(|r| {
        json!({
            "id": r.id,
            "age_min": age_minutes(&r.ended),
            "commit": r.commit,
            "of_this_tree": r.commit == head && !r.dirty && !dirty,
            "selection": r.selection,
            "tests": r.tests.len(),
            "test_seconds": round(r.test_seconds()),
            "wall_s": round(r.wall_s),
            "threads": r.threads,
            "start_order_recorded": r.tests.iter().all(|t| t.start.is_some()),
        })
    });
    let jobs = unfinished_jobs(store);
    let survey = crate::survey::latest(store);
    let ledger = crate::ledger::show(store, 5).unwrap_or(Value::Null);
    let env = crate::env::load(store);

    let mut next: Vec<String> = vec![];
    if let Some(j) = jobs.iter().find(|j| j["state"] == "running") {
        next.push(format!("testopt wait {}", j["job"].as_str().unwrap_or("")));
    }
    let run_ok = latest.is_some_and(|r| r.commit == head && r.tests.len() > 1);
    if !run_ok {
        next.extend(record_steps(&ws.root, !env.is_empty()));
    } else if survey.is_empty() {
        next.push("testopt --tmux survey --top 20".into());
    }
    if let Some(step) = ledger["candidates"][0]["next"].as_str() {
        next.push(step.to_string());
    }
    let summary = format!(
        "{}; {}; {} survey row(s); ledger {} tests ({} kept)",
        match latest {
            Some(r) => format!(
                "latest run {} tests, {:.0}s wall, {}",
                r.tests.len(),
                r.wall_s,
                if run_ok {
                    "of this commit"
                } else {
                    "of another commit or tree: stale"
                }
            ),
            None => "no run yet".into(),
        },
        if jobs.is_empty() {
            "no job running".to_string()
        } else {
            format!("{} job(s) without a result", jobs.len())
        },
        survey.len(),
        ledger["totals"]["tests"],
        ledger["totals"]["kept"],
    );
    json!({
        "summary": summary,
        "next": next,
        "workspace": ws.root,
        "store": store.dir,
        "head": head,
        "dirty": dirty,
        "env": env,
        "latest_run": run,
        "jobs": jobs,
        "survey": survey.iter().take(10).map(|r| json!({
            "test": r.test, "kind": r.kind, "recorded_s": r.recorded_s, "replayed_wall_saving_s": r.replayed_wall_saving_s,
            "fixed_waits_s": r.fixed_waits_s, "spawned": r.spawned,
        })).collect::<Vec<_>>(),
        "ledger": {"totals": ledger["totals"], "candidates": ledger["candidates"]},
        "tools": {
            "cargo-nextest": has(&["cargo", "nextest", "--version"]),
            "cargo-llvm-cov": has(&["cargo", "llvm-cov", "--version"]),
            "tmux": has(&["tmux", "-V"]),
        },
    })
}

/// Jobs without a result: running, or ended without one (killed).
fn unfinished_jobs(store: &Store) -> Vec<Value> {
    let mut jobs = vec![];
    if let Ok(entries) = std::fs::read_dir(store.jobs_dir()) {
        for e in entries.flatten() {
            let dir = e.path();
            if dir.join("result.json").exists() {
                continue;
            }
            let log_age_s = std::fs::metadata(dir.join("log"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .map(|d| d.as_secs());
            let progress: Value = std::fs::read(dir.join("progress.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or(Value::Null);
            let exit = std::fs::read_to_string(dir.join("exit")).ok();
            jobs.push(json!({
                "job": e.file_name().to_string_lossy(),
                "state": job_state(exit, log_age_s),
                "progress": progress,
            }));
        }
    }
    jobs
}

/// A job without a result: ended, with its exit code; running, while its
/// log changed in the last 2 minutes; else silent.
fn job_state(exit: Option<String>, log_age_s: Option<u64>) -> String {
    match (exit, log_age_s) {
        (Some(code), _) => format!("ended without a result (exit {})", code.trim()),
        (None, Some(age)) if age < 120 => "running".to_string(),
        (None, _) => "silent for 2+ minutes (killed?)".to_string(),
    }
}

/// The steps to a run of the tree at `root`: its gate's environment, where
/// it has a gate and none is kept yet, then a run for each profile.
fn record_steps(root: &std::path::Path, env_kept: bool) -> Vec<String> {
    let mut steps = vec![];
    if !env_kept && root.join("gate.sh").exists() {
        steps.push(
            "record the gate's environment first: testopt env set NAME=value … (see ./gate.sh)"
                .into(),
        );
    }
    steps.push("testopt --tmux record".into());
    for p in nextest_profiles(root) {
        steps.push(format!("testopt --tmux record --profile {p}"));
    }
    steps
}

/// The profiles the workspace's `.config/nextest.toml` names, but `default`.
fn nextest_profiles(root: &std::path::Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join(".config/nextest.toml")) else {
        return vec![];
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return vec![];
    };
    doc.get("profile")
        .and_then(|p| p.as_table())
        .map(|t| {
            t.keys()
                .filter(|k| *k != "default" && !k.starts_with("default-"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_s_environment_is_recorded_before_the_first_run_until_it_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let record = "testopt --tmux record";
        assert_eq!(record_steps(dir.path(), false), [record], "no gate");
        std::fs::write(dir.path().join("gate.sh"), "").unwrap();
        assert_eq!(record_steps(dir.path(), true), [record], "kept");
        let steps = record_steps(dir.path(), false);
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert!(steps[0].contains("testopt env set NAME=value"), "{steps:?}");
        assert_eq!(steps[1], record);
    }

    #[test]
    fn a_job_without_a_result_is_running_ended_or_silent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            dir: dir.path().to_path_buf(),
        };
        let job = |id: &str, files: &[(&str, &str)]| {
            let d = store.jobs_dir().join(id);
            std::fs::create_dir_all(&d).unwrap();
            for (name, text) in files {
                std::fs::write(d.join(name), text).unwrap();
            }
        };
        job("1-done", &[("log", ""), ("result.json", "{}")]);
        job("2-ended", &[("log", ""), ("exit", "3\n")]);
        job(
            "3-running",
            &[("log", "x"), ("progress.json", r#"{"done":1}"#)],
        );
        job("4-silent", &[]);
        let mut got: Vec<(String, String, Value)> = unfinished_jobs(&store)
            .into_iter()
            .map(|j| {
                (
                    j["job"].as_str().unwrap().to_string(),
                    j["state"].as_str().unwrap().to_string(),
                    j["progress"].clone(),
                )
            })
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            got,
            vec![
                (
                    "2-ended".into(),
                    "ended without a result (exit 3)".into(),
                    Value::Null
                ),
                ("3-running".into(), "running".into(), json!({"done": 1})),
                (
                    "4-silent".into(),
                    "silent for 2+ minutes (killed?)".into(),
                    Value::Null
                ),
            ]
        );
        // Silent from two minutes without a log line, not before.
        assert_eq!(job_state(None, Some(119)), "running", "at 119s");
        assert_eq!(
            job_state(None, Some(120)),
            "silent for 2+ minutes (killed?)",
            "at 120s"
        );
    }
}
