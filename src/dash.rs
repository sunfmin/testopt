//! `dash`: a terminal view for a tmux pane. The newest job's progress, the
//! latest run's top 10, the ledger's totals; redrawn every few seconds.

use anyhow::Result;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use crate::host::Load;
use crate::jobs::State;
use crate::ledger::{Entry, totals};
use crate::record::Run;
use crate::store::Store;

fn frame(root: &Path, store: &Store) -> String {
    let mut s = String::new();
    let load = Load::now();
    let _ = writeln!(
        s,
        "testopt dash — {}   {}   load {:.1} / {} cores",
        root.display(),
        jiff::Zoned::now().strftime("%H:%M:%S"),
        load.load1,
        load.cores
    );
    let _ = writeln!(s, "{}", "─".repeat(78));
    match crate::jobs::latest(store) {
        Some(dir) => {
            let id = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let progress = crate::jobs::progress(&dir);
            let state = crate::jobs::state(&dir);
            let _ = writeln!(s, "job {id}: {state}");
            if let Some(p) = progress {
                let pct = if p.total > 0 {
                    100.0 * p.done as f64 / p.total as f64
                } else {
                    0.0
                };
                let width = 40;
                let filled = (pct / 100.0 * width as f64).round() as usize;
                let eta = p
                    .eta_s()
                    .filter(|_| !matches!(state, State::Finished | State::Ended(_)))
                    .map(|e| format!("  ~{e:.0}s left"))
                    .unwrap_or_default();
                let _ = writeln!(
                    s,
                    "  [{}{}] {}/{} tests, {} failed, {:.0}s{eta}",
                    "#".repeat(filled.min(width)),
                    ".".repeat(width - filled.min(width)),
                    p.done,
                    p.total,
                    p.failed,
                    p.elapsed_s
                );
                if !p.last.is_empty() {
                    let _ = writeln!(
                        s,
                        "  last: {}",
                        p.last.chars().take(110).collect::<String>()
                    );
                }
            } else if let Ok(log) = std::fs::read_to_string(dir.join("log")) {
                for l in log
                    .lines()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    let _ = writeln!(s, "  {}", l.chars().take(110).collect::<String>());
                }
            }
        }
        None => {
            let _ = writeln!(s, "no job yet");
        }
    }
    let _ = writeln!(s);
    let runs: Vec<Run> = store.read("runs.jsonl").unwrap_or_default();
    match runs.last() {
        Some(run) => {
            let total = run.test_seconds();
            let _ = writeln!(
                s,
                "latest run {} — {} tests, {:.0} test-s, {:.0}s wall, {} at a time",
                run.id,
                run.tests.len(),
                total,
                run.wall_s,
                run.threads
            );
            let mut tests: Vec<_> = run.tests.iter().collect();
            tests.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
            let _ = writeln!(s, "  {:>7} {:>6} {:>7}  test", "secs", "share", "wall-s");
            for t in tests.iter().take(10) {
                let name = format!("{} {}", t.binary_id, t.name);
                let name: String = if name.chars().count() > 90 {
                    format!(
                        "…{}",
                        name.chars()
                            .rev()
                            .take(89)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<String>()
                    )
                } else {
                    name
                };
                let _ = writeln!(
                    s,
                    "  {:>7.2} {:>5.1}% {:>7.2}  {name}",
                    t.seconds,
                    100.0 * t.seconds / total.max(1e-9),
                    t.seconds / run.threads.max(1) as f64
                );
            }
        }
        None => {
            let _ = writeln!(s, "no run recorded yet");
        }
    }
    let _ = writeln!(s);
    let entries: Vec<Entry> = store.read("ledger.jsonl").unwrap_or_default();
    let t = totals(&entries);
    let _ = writeln!(
        s,
        "ledger: {} tests — {} kept, {} rejected, {} tried; kept saves {} test-s ≈ {} s wall",
        t["tests"],
        t["kept"],
        t["rejected"],
        t["tried"],
        t["kept_test_seconds_saved"],
        t["kept_est_wall_saving_s"]
    );
    for e in entries.iter().rev().take(5) {
        let _ = writeln!(
            s,
            "  {:<8} {:<13} {}",
            e.status,
            e.kind,
            e.test.chars().take(90).collect::<String>()
        );
    }
    s
}

pub fn run(root: &Path, store: &Store, once: bool, interval: Duration) -> Result<()> {
    loop {
        let f = frame(root, store);
        if once {
            print!("{f}");
            return Ok(());
        }
        // Clear, home, draw.
        print!("\x1b[2J\x1b[H{f}");
        use std::io::Write;
        std::io::stdout().flush()?;
        std::thread::sleep(interval);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nextest::Progress;

    #[test]
    fn a_result_hides_the_eta_even_with_partial_progress() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            dir: dir.path().into(),
        };
        let job = crate::jobs::Job::open(&store, "partial")?;
        crate::store::write_json(
            &job.progress_path(),
            &Progress {
                done: 2,
                total: 5,
                elapsed_s: 8.0,
                ..Default::default()
            },
        )?;
        let running = frame(dir.path(), &store);
        assert!(
            running.contains("2/5 tests, 0 failed, 8s  ~12s left"),
            "{running}"
        );
        job.finish(&Ok(serde_json::Value::Null))?;
        let finished = frame(dir.path(), &store);
        assert!(finished.contains("job partial: finished"), "{finished}");
        assert!(finished.contains("2/5 tests, 0 failed, 8s\n"), "{finished}");
        Ok(())
    }

    #[test]
    fn a_job_that_ended_without_a_result_is_not_shown_running() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            dir: dir.path().into(),
        };
        let job = crate::jobs::Job::open(&store, "dead")?;
        let progress = Progress {
            done: 2,
            total: 5,
            elapsed_s: 8.0,
            ..Default::default()
        };
        crate::store::write_json(&job.progress_path(), &progress)?;
        std::fs::write(job.dir.join("exit"), "101\n")?;
        let f = frame(dir.path(), &store);
        assert!(
            f.contains("job dead: ended without a result (exit 101)\n"),
            "{f}"
        );
        assert!(f.contains("2/5 tests, 0 failed, 8s\n"), "no time left: {f}");
        Ok(())
    }

    #[test]
    fn a_job_without_progress_shows_its_log_s_last_three_lines_cut_to_width() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            dir: dir.path().to_path_buf(),
        };
        let job = store.jobs_dir().join("20261215-job");
        std::fs::create_dir_all(&job).unwrap();
        let long = "x".repeat(120);
        std::fs::write(job.join("log"), format!("one\ntwo\nthree\nfour\n{long}\n")).unwrap();
        let f = frame(dir.path(), &store);
        let job_part: Vec<&str> = f
            .lines()
            .skip_while(|l| !l.starts_with("job "))
            .take_while(|l| !l.is_empty())
            .collect();
        let cut = format!("  {}", "x".repeat(110));
        assert_eq!(
            job_part,
            vec![
                "job 20261215-job: running",
                "  three",
                "  four",
                cut.as_str()
            ]
        );
    }

    #[test]
    fn the_latest_run_s_long_test_names_keep_their_last_89_chars_after_an_ellipsis() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            dir: dir.path().to_path_buf(),
        };
        let long = format!("head{}", "y".repeat(100));
        let test = |name: &str, seconds: f64| serde_json::json!({"binary_id": "b", "name": name, "seconds": seconds, "status": "pass"});
        let run = serde_json::json!({
            "id": "r1", "started": "", "ended": "", "commit": null, "dirty": false,
            "host": "h", "cores": 1, "load_start": 0.0, "load_end": 0.0, "threads": 1,
            "profile": "default", "selection": "all", "wall_s": 1.0, "success": true,
            "nextest_summary": null,
            "tests": [test(&long, 2.0), test("short", 1.0)]
        });
        store.append("runs.jsonl", &run).unwrap();
        let f = frame(dir.path(), &store);
        let names: Vec<&str> = f
            .lines()
            .skip_while(|l| !l.starts_with("latest run "))
            .skip(2)
            .take_while(|l| !l.is_empty())
            .map(|l| l.rsplit("  ").next().unwrap())
            .collect();
        // "b " + 104 chars is 106: cut to its last 89 after an ellipsis.
        let full = format!("b {long}");
        let cut = format!("…{}", &full[full.len() - 89..]);
        assert_eq!(names, vec![cut.as_str(), "b short"]);
    }
}
