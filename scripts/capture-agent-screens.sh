#!/usr/bin/env bash
# scripts/capture-agent-screens.sh — record what an agent CLI's terminal looks
# like in each state otto-sessions has to tell apart. The saved screens are the
# fixtures behind crates/otto-sessions/tests/agent_screens.rs.
#
# THIS RUNS THE REAL CLI ON YOUR ACCOUNT: it sends three prompts, which uses
# your quota, and it accepts the CLI's folder-trust question, which may add the
# temporary folder to that CLI's list of trusted folders.
#
# The CLI starts in a new, empty temporary folder and WITHOUT its
# skip-permissions flag, so it stops at its approval dialog. The dialog is
# dismissed with Escape, never accepted.
#
# Usage: scripts/capture-agent-screens.sh <claude|codex|agy|grok|opencode> [out-dir]
#   out-dir   default: crates/otto-sessions/tests/fixtures/screens
#             (writes <out-dir>/<cli>/<state>.txt over what is there)
# States: trust (only when the CLI asks), composer, working, approval, plain,
# question. The steps are timed, not detected: read every file before you commit
# it. Delete a state the CLI did not reach (e.g. no approval because its own
# config auto-approves), and check that nothing personal is left: emails, the
# home path and the user name are scrubbed, other account details are not.
set -euo pipefail

usage() {
  echo "usage: $0 <claude|codex|agy|grok|opencode> [out-dir]" >&2
  exit 2
}

[ $# -ge 1 ] && [ $# -le 2 ] || usage
cli=$1
case "$cli" in
  claude | codex | agy | grok | opencode) ;;
  *) usage ;;
esac

repo=$(cd "$(dirname "$0")/.." && pwd)
out="${2:-$repo/crates/otto-sessions/tests/fixtures/screens}/$cli"
command -v tmux >/dev/null || { echo "tmux is not installed" >&2; exit 1; }
bin=$(command -v "$cli") || { echo "$cli is not on PATH" >&2; exit 1; }

# A short path, so a dialog does not wrap it (a wrapped path escapes the scrub).
# Two steps: `cd "$(mktemp …)"` would stay in the caller's directory, and the
# cleanup would then delete that, when mktemp fails.
tmp=$(mktemp -d /tmp/screens.XXXXXX) || exit 1
root=$(cd "$tmp" && pwd -P)
sock="capture-$cli-$$"
tm() { tmux -L "$sock" -f /dev/null "$@"; }
cleanup() {
  tm kill-server 2>/dev/null || true
  case "$root" in
    */screens.*) rm -rf "$root" ;;
    *) echo "not removing unexpected folder: $root" >&2 ;;
  esac
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
mkdir "$root/cwd" "$root/probe"
mkdir -p "$out"

# Nothing unscrubbed is written to disk.
scrub() {
  ROOT="${root#/private}" HOME_DIR="$HOME" USER_NAME="$(id -un)" perl -pe '
    s{(?:/private)?\Q$ENV{ROOT}\E/cwd}{/tmp/probecwd}g;
    s{(?:/private)?\Q$ENV{ROOT}\E}{/tmp}g;
    s{\Q$ENV{HOME_DIR}\E}{~}g;
    s{[A-Za-z0-9._%+-]+\@[A-Za-z0-9.-]+}{user\@example.com}g;
    s{\b\Q$ENV{USER_NAME}\E\b}{user}g;
  '
}
screen() { tm capture-pane -p -t "$cli" | scrub; }
save() {
  screen >"$out/$1.txt"
  echo "saved $out/$1.txt"
}
say() {
  tm send-keys -t "$cli" -l "$1"
  sleep 1.5
  tm send-keys -t "$cli" Enter
}

tm new-session -d -s "$cli" -x 120 -y 40 -c "$root/cwd" "exec '$bin'"
sleep 25
# Not grep -q: closing the pipe early would fail the pipeline under pipefail.
if screen | grep -iE 'do you trust|trust (this|the) (folder|files|contents|directory)' >/dev/null; then
  save trust
  # Grok answers by hotkey; the others preselect "yes".
  if [ "$cli" = grok ]; then tm send-keys -t "$cli" y; else tm send-keys -t "$cli" Enter; fi
  sleep 25
fi
save composer

say "Use your shell tool to run exactly this command: touch $root/probe/$cli.txt"
sleep 4
save working
sleep 40
save approval
tm send-keys -t "$cli" Escape
sleep 6

say "Do not use any tool. Reply with one short line that asks me whether I prefer red or blue."
sleep 30
save plain

say "Now ask me the same thing with your interactive multiple choice question tool, if you have one."
sleep 35
save question
