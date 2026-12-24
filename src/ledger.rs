//! The ledger: every candidate tried on a target, kept or rejected, with
//! its numbers and reason. The only home of optimization state: a new
//! session reads it (`testopt ledger`) to see what was done and what is next.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

use crate::LedgerAdd;
use crate::host::now_rfc3339;
use crate::record::{Run, round};
use crate::store::Store;
use crate::workspace::{Workspace, commit};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub at: String,
    pub commit: Option<String>,
    /// `<binary-id> <name>`, or a file, or a short name for a change.
    pub test: String,
    /// fixed-wait | poll | process-heavy | redundant | setup | other
    pub kind: String,
    /// tried | kept | rejected
    pub status: String,
    pub change: String,
    pub before_s: Option<f64>,
    pub after_s: Option<f64>,
    /// Threads the suite runs at: a test second saved is 1/threads of wall.
    pub threads: Option<usize>,
    pub reason: String,
}

impl Entry {
    fn saved_s(&self) -> Option<f64> {
        Some(self.before_s? - self.after_s?)
    }
}

/// Add from a check job, stored times or the caller's numbers. The ledger
/// resolves the test and its kind, keeps load warnings alongside the reason,
/// and returns the new entries with updated totals and the next candidates.
pub fn add(ws: &Workspace, store: &Store, args: LedgerAdd) -> Result<Value> {
    let mut result = if let Some(job) = &args.from_check {
        add_from_check(ws, store, job, &args)?
    } else {
        let query = args
            .test
            .ok_or_else(|| anyhow::anyhow!("--test is needed (or --from-check)"))?;
        let test = crate::probe::resolve(ws, store, &query)?.to_string();
        let (mut before_s, mut after_s, mut reason) = (args.before, args.after, args.reason);
        if args.from_times {
            let (before, after, note) = from_times(store, &test)?;
            before_s = before_s.or(Some(before));
            after_s = after_s.or(Some(after));
            reason = match (reason, note) {
                (Some(r), Some(n)) => Some(format!("{r}; {n}")),
                (r, n) => r.or(n),
            };
        }
        let reason = reason.ok_or_else(|| anyhow::anyhow!("--reason is needed"))?;
        let kind = kind_for(store, &test, args.kind.as_deref(), &args.change)?;
        append(
            ws,
            store,
            NewEntry {
                test,
                kind,
                status: args.status,
                change: args.change,
                before_s,
                after_s,
                threads: args.threads,
                reason,
            },
        )?
    };
    let mut shown = show(store, 3)?;
    result["totals"] = shown["totals"].take();
    result["candidates"] = shown["candidates"].take();
    Ok(result)
}

struct NewEntry {
    test: String,
    kind: String,
    status: String,
    change: String,
    before_s: Option<f64>,
    after_s: Option<f64>,
    threads: Option<usize>,
    reason: String,
}

fn append(ws: &Workspace, store: &Store, a: NewEntry) -> Result<Value> {
    if !["tried", "kept", "rejected"].contains(&a.status.as_str()) {
        bail!("--status is tried, kept or rejected, not {}", a.status);
    }
    let threads = a.threads.or_else(|| {
        store
            .read::<Run>("runs.jsonl")
            .ok()?
            .last()
            .map(|r| r.threads)
    });
    let e = Entry {
        at: now_rfc3339(),
        commit: commit(&ws.root).0,
        test: a.test,
        kind: a.kind,
        status: a.status,
        change: a.change,
        before_s: a.before_s,
        after_s: a.after_s,
        threads,
        reason: a.reason,
    };
    store.append("ledger.jsonl", &e)?;
    Ok(json!({"added": e, "saved_s": e.saved_s().map(round)}))
}

/// Totals over each test's newest entry: a later entry (a kept change
/// undone, a rejection reconsidered) replaces what came before it.
pub fn totals(all: &[Entry]) -> Value {
    let mut newest: Vec<&Entry> = vec![];
    for e in all.iter().rev() {
        if !newest.iter().any(|n| n.test == e.test) {
            newest.push(e);
        }
    }
    let entries = &newest;
    let kept: Vec<&&Entry> = entries.iter().filter(|e| e.status == "kept").collect();
    let saved: f64 = kept.iter().filter_map(|e| e.saved_s()).sum();
    let wall: f64 = kept
        .iter()
        .filter_map(|e| Some(e.saved_s()? / e.threads? as f64))
        .sum();
    json!({
        "entries": all.len(),
        "tests": entries.len(),
        "tried": entries.iter().filter(|e| e.status == "tried").count(),
        "kept": kept.len(),
        "rejected": entries.iter().filter(|e| e.status == "rejected").count(),
        "kept_test_seconds_saved": round(saved),
        "kept_est_wall_saving_s": round(wall),
    })
}

/// The ledger, its totals, and the next candidates: the latest run's
/// slowest tests the ledger does not name yet.
pub fn show(store: &Store, next: usize) -> Result<Value> {
    let entries: Vec<Entry> = store.read("ledger.jsonl")?;
    let named: HashSet<&str> = entries.iter().map(|e| e.test.as_str()).collect();
    let runs: Vec<Run> = store.read("runs.jsonl")?;
    let mut upcoming = vec![];
    if let Some(run) = runs.last() {
        let mut tests: Vec<_> = run.tests.iter().filter(|t| t.status != "skip").collect();
        tests.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
        for t in tests {
            let id = format!("{} {}", t.binary_id, t.name);
            if named.contains(id.as_str()) {
                continue;
            }
            let (kind, step) = crate::survey::next_step(store, &id);
            upcoming.push(json!({"test": id, "seconds": round(t.seconds), "est_wall_saving_s": round(t.seconds / run.threads.max(1) as f64), "kind": kind, "next": step}));
            if upcoming.len() >= next {
                break;
            }
        }
    }
    Ok(json!({
        "ledger": store.dir.join("ledger.jsonl"),
        "totals": totals(&entries),
        "entries": entries.iter().map(|e| {
            let mut v = serde_json::to_value(e).unwrap_or_default();
            v["saved_s"] = json!(e.saved_s().map(round));
            v
        }).collect::<Vec<_>>(),
        "candidates": upcoming,
    }))
}

/// One entry per test a `check` job touched: its numbers are the check's
/// timings (base median before; working-tree median after, 0 for a deleted
/// test), its reason the check's verdict. `job` is a job id or `latest`.
fn add_from_check(ws: &Workspace, store: &Store, job: &str, args: &LedgerAdd) -> Result<Value> {
    let (dir, r) = crate::jobs::check_result(store, job)?;
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let verdict = verdict(&name, &r);
    let mut added = vec![];
    for t in r["tests"]["timing"].as_array().into_iter().flatten() {
        let median = |side: &str| t[side]["median_s"].as_f64();
        let change = t["change"].as_str().unwrap_or_default();
        let after = match change {
            "deleted" => Some(0.0),
            _ => median("head"),
        };
        let unreliable = [&t["base"], &t["head"]]
            .iter()
            .any(|s| s["reliable"] == false);
        let mut reason = if unreliable {
            format!("{verdict}; timed on a loaded host (flagged)")
        } else {
            verdict.clone()
        };
        if let Some(n) = &args.reason {
            reason = format!("{n}; {reason}");
        }
        let test = t["test"].as_str().unwrap_or_default().to_string();
        let kind = kind_for(store, &test, args.kind.as_deref(), change)?;
        added.push(append(
            ws,
            store,
            NewEntry {
                test,
                kind,
                status: args.status.clone(),
                change: if args.change.is_empty() {
                    change.to_string()
                } else {
                    args.change.clone()
                },
                before_s: median("base"),
                after_s: after,
                threads: None,
                reason,
            },
        )?);
    }
    if added.is_empty() {
        bail!("check job {} touched no test", dir.display());
    }
    Ok(json!({"from": dir, "added": added}))
}

/// The verdict of check job `job`, as an entry's reason gives it: pass or
/// FAIL, and the lines it lost, named.
fn verdict(job: &str, r: &Value) -> String {
    format!(
        "check {} vs {}: {} ({} lost lines{})",
        job,
        r["base"]
            .as_str()
            .map(|b| &b[..b.len().min(9)])
            .unwrap_or("?"),
        if r["pass"] == true { "pass" } else { "FAIL" },
        r["coverage"]["lost_lines"],
        r["coverage"]["lost"]
            .as_array()
            .filter(|l| !l.is_empty())
            .map(|l| format!(
                ": {}",
                l.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .unwrap_or_default()
    )
}

/// Before and after from the newest two `time` records of `test`: the
/// older is before, the newer after; a note when either was flagged.
fn from_times(store: &Store, test: &str) -> Result<(f64, f64, Option<String>)> {
    let times: Vec<crate::probe::Timing> = store.read("times.jsonl")?;
    let mine: Vec<&crate::probe::Timing> = times.iter().filter(|t| t.test == test).collect();
    let [.., before, after] = mine.as_slice() else {
        bail!(
            "`testopt time` has {} record(s) of {test}; --from-times needs two (before, then after)",
            mine.len()
        );
    };
    let note = (!before.reliable || !after.reliable).then(|| {
        format!(
            "timed on a loaded host (load per core {} / {}), flagged",
            before.max_load_per_core, after.max_load_per_core
        )
    });
    Ok((before.median_s, after.median_s, note))
}

/// The kind of an entry: the one given; else what `survey` found the test
/// to be; else `redundant` for a test the change deletes.
fn kind_for(store: &Store, test: &str, given: Option<&str>, change: &str) -> Result<String> {
    if let Some(k) = given {
        return Ok(k.to_string());
    }
    if let Some(k) = crate::survey::latest(store)
        .into_iter()
        .find(|r| r.test == test)
        .and_then(|r| r.kind)
    {
        return Ok(k);
    }
    if change == "deleted" {
        return Ok("redundant".into());
    }
    bail!(
        "no survey row says what kind of test {test} is; give --kind (fixed-wait | poll | process-heavy | redundant | setup | other)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_verdict_names_the_lines_a_check_lost() {
        let r = json!({
            "base": "0123456789abcdef",
            "pass": false,
            "coverage": {"lost_lines": 2, "lost": ["src/lib.rs:10", "src/lib.rs:12"]},
        });
        assert_eq!(
            verdict("7-check-x", &r),
            "check 7-check-x vs 012345678: FAIL (2 lost lines: src/lib.rs:10, src/lib.rs:12)"
        );
        let r = json!({"base": "ab", "pass": true, "coverage": {"lost_lines": 0, "lost": []}});
        assert_eq!(verdict("j", &r), "check j vs ab: pass (0 lost lines)");
    }

    #[test]
    fn from_times_needs_two_timings_of_the_test_itself() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ws = Workspace {
            root: dir.path().into(),
            target_dir: dir.path().join("target"),
            id: "w".into(),
            packages: vec![],
        };
        let store = Store {
            dir: dir.path().into(),
        };
        for test in ["b mine", "b other"] {
            store.append(
                "times.jsonl",
                &json!({
                    "at": "", "test": test, "commit": null, "dirty": false, "host": "h",
                    "cores": 1, "runs": [1.0], "loads": [0.0], "median_s": 1.0, "min_s": 1.0,
                    "max_s": 1.0, "spread_s": 0.0, "max_load_per_core": 0.0, "threshold": 1.0,
                    "reliable": true
                }),
            )?;
        }
        let args = LedgerAdd {
            test: Some("b mine".into()),
            kind: Some("poll".into()),
            status: "kept".into(),
            change: String::new(),
            before: None,
            after: None,
            threads: Some(1),
            reason: Some("faster".into()),
            from_check: None,
            from_times: true,
        };
        assert_eq!(
            add(&ws, &store, args).unwrap_err().to_string(),
            "`testopt time` has 1 record(s) of b mine; --from-times needs two (before, then after)"
        );
        assert!(store.read::<Entry>("ledger.jsonl")?.is_empty());
        Ok(())
    }
}
