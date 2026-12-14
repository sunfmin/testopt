# 0003 Long jobs run in tmux, and the caller waits on a result file

A command that runs tests can take minutes to hours. With `--tmux` it runs
as a job in a window of a tmux session of its own (`--tmux-session`,
default `testopt`), whose window 0 shows `testopt dash`. The caller waits
on the job's result.json, never on the pane.

## Why

- The job outlives the agent session that started it, and a person can
  attach and watch it.
- A result file is read the same whether the caller waited or came back
  later (`testopt job`, `testopt wait`); a pane's text is not an answer.

## Rules each learned from a failure

- **Never the caller's session.** An agent running inside a tmux session
  named `testopt` once cleared old jobs with `tmux kill-session -t testopt`
  and ended itself. `--tmux` and `testopt tmux-kill` read the caller's
  session from `$TMUX` and refuse it; `tmux-kill` replaces a raw
  `kill-session`.
- **A job runs its own copy of testopt**, kept in its job directory: macOS
  kills a binary overwritten in place at its next start, so a rebuild
  killed a running job.
- **The window writes the job's exit code** to the job directory, so a job
  that dies before its result.json ends the caller's wait at once, with
  the code and its log's tail, instead of after the whole `--wait-timeout`.
