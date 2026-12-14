# 0003 Long jobs run in tmux, and the caller waits on a result file

A command that runs tests can take minutes to hours. With `--tmux` it runs
as a job in a window of a tmux session of its own (`--tmux-session`,
default `testopt`), whose window 0 shows `testopt dash`. The caller waits
on the job's `result.json`, never on the pane.

## Why

- The job outlives the agent session that started it, and a person can
  attach and watch it.
- A result file is read the same whether the caller waited or came back
  later (`testopt job`, `testopt wait`); a pane's text is not an answer.
