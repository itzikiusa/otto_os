#!/bin/sh
# Otto update finisher. Written by the app (updater/finish.rs) and run ONCE by
# launchd as `com.otto.update-finish`, outside the app's and the daemon's
# process trees, so it outlives both restarting:
#   wait for the old app to quit → atomic swap (renamex_np RENAME_SWAP: the
#   app path is never missing) → open the new app → poll /api/v1/meta for the
#   new version → keep it (the old app becomes the one rollback copy) or swap
#   back, reopen the old app and record why.
# The journal (finish.state: "<pid> <phase> <from> <to> <log>") lets the next
# app launch finish an interrupted run (finish.rs `recover`). The outcome
# (last-result.json) is real JSON, written atomically, and ALWAYS before an
# app is reopened, so the app that opens sees it (and skips a failed version).
# OTTO_FINISH_DIE_AT=<point> kills the script at that point: tests use it to
# prove recovery from every crash point; the launchd job never sets it.
# Never quits an app by name: only the pid it was given and the process whose
# executable is exactly $OTTO_APP_EXE. `open` comes only from $OTTO_OPEN (the
# job sets /usr/bin/open; tests pass a stub) — there is no default.
set -u
APP="$OTTO_APP"; SLOT="$OTTO_SLOT"; PREV="$OTTO_PREVIOUS"; FROM="$OTTO_FROM"; TO="$OTTO_TO"
STATE="$OTTO_UPDATES/finish.state"; RESULT="$OTTO_UPDATES/last-result.json"
OPEN="$OTTO_OPEN"; EXE="$OTTO_APP_EXE"; LOGF="${OTTO_LOG:-}"; QUIT_SECS="${OTTO_QUIT_SECS:-30}"; VERIFY_SECS="${OTTO_VERIFY_SECS:-120}"; EXPECTED_API="${OTTO_EXPECTED_API_VERSION:-}"; HEALTH_URL="${OTTO_HEALTH_URL:-}"; CHECKPOINT_FILE="$OTTO_UPDATES/pre-update-checkpoint.json"; DATA_DIR="${OTTO_DATA_DIR:-$(dirname "$OTTO_UPDATES")}"; WINDOWS_FILE="${OTTO_WINDOWS_FILE:-$DATA_DIR/windows.json}"; DB_FILE="${OTTO_DB_FILE:-$DATA_DIR/otto.db}"

log() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*"; }
die_at() { [ "${OTTO_FINISH_DIE_AT:-}" = "$1" ] && kill -9 $$; }
journal() { printf '%s %s %s %s %s\n' "$$" "$1" "$FROM" "$TO" "$LOGF" > "$STATE.tmp" && mv -f "$STATE.tmp" "$STATE"; }
# JavaScript for Automation (always present, unlike python3): JSON in and out.
# Script text is ONLY the fixed first argument; every value after `--` is
# argv (osascript would otherwise read a value starting with "-e" as more
# script — a daemon answer could run code here).
jxa() { _s="$1"; shift; /usr/bin/osascript -l JavaScript -e "$_s" -- "$@"; }
# result <ok> <skip> <reason>: the outcome the next launch shows; ends the journal.
result() {
    jxa 'function run(a){return JSON.stringify({ok:a[0]==="true",skip:a[1]==="true",from:a[2],to:a[3],reason:a[4],log:a[5]})}' \
        "$1" "$2" "$FROM" "$TO" "$3" "$LOGF" > "$RESULT.tmp" && mv -f "$RESULT.tmp" "$RESULT"
    rm -f "$STATE"
    log "RESULT ok=$1: $3"
}
# Only stdout decides: osascript's stderr (warnings) goes to the log.
swap() {
    [ "$(jxa 'function run(a){ObjC.import("stdio");return $.renamex_np(a[0],a[1],2)===0?"swapped":"failed"}' "$1" "$2")" = swapped ]
}
app_pid() {
    for p in $(pgrep -x "$(basename "$EXE")"); do
        [ "$(ps -p "$p" -o comm= | sed 's/^ *//')" = "$EXE" ] && { echo "$p"; return 0; }
    done
    return 1
}
# wait_gone <pid> <secs>
wait_gone() {
    # A normal quit finishes quickly. Split the first half-second into
    # shorter polls without shortening the grace period for a busy app.
    [ "$2" -gt 0 ] || ! kill -0 "$1" 2>/dev/null || return 1
    for delay in 0.025 0.05 0.1 0.125 0.2; do
        kill -0 "$1" 2>/dev/null || return 0
        sleep "$delay"
    done
    n=1
    while kill -0 "$1" 2>/dev/null; do
        [ "$n" -ge $(( $2 * 2 )) ] && return 1
        sleep 0.5; n=$((n + 1))
    done
}
stop_app() {
    p="$(app_pid)" || return 0
    kill -TERM "$p" 2>/dev/null
    wait_gone "$p" 10 || { kill -KILL "$p" 2>/dev/null; wait_gone "$p" 5; }
}
meta_version() {
    body="$(curl -fsS --max-time 3 "$OTTO_META_URL" 2>/dev/null)" || return 0
    jxa 'function run(a){try{var o=JSON.parse(a[0]);var v=typeof o.version==="string"?o.version:"";var api=(typeof o.api_version==="number"&&isFinite(o.api_version))?String(o.api_version):"";return api+":"+v}catch(e){return ""}}' "$body"
}
health_ok() {
    [ -z "$HEALTH_URL" ] && return 0
    curl -fsS --max-time 3 "$HEALTH_URL" >/dev/null 2>&1
}
checkpoint_intact() {
    [ ! -f "$CHECKPOINT_FILE" ] && return 0
    raw="$(cat "$CHECKPOINT_FILE" 2>/dev/null)" || return 1
    [ "$(jxa 'function run(a){try{var o=JSON.parse(a[0]);return (o&&typeof o==="object"&&Array.isArray(o.items))?"ok":"bad"}catch(e){return "bad"}}' "$raw")" = ok ]
}
windows_registry_intact() {
    [ ! -f "$WINDOWS_FILE" ] && return 0
    raw="$(cat "$WINDOWS_FILE" 2>/dev/null)" || return 1
    [ "$(jxa 'function run(a){try{var o=JSON.parse(a[0]);return (o&&typeof o==="object"&&Array.isArray(o.windows))?"ok":"bad"}catch(e){return "bad"}}' "$raw")" = ok ]
}
db_intact() {
    [ ! -f "$DB_FILE" ] && return 0
    if [ -x /usr/bin/sqlite3 ]; then
        chk="$(/usr/bin/sqlite3 "$DB_FILE" 'PRAGMA quick_check;' 2>/dev/null | head -n 1)"
        [ "$chk" = ok ] && return 0
        return 1
    fi
    return 0
}

journal waiting
log "waiting for Otto $FROM (pid $OTTO_APP_PID) to quit"
if ! wait_gone "$OTTO_APP_PID" "$QUIT_SECS"; then
    kill -TERM "$OTTO_APP_PID" 2>/dev/null
    if ! wait_gone "$OTTO_APP_PID" "$QUIT_SECS"; then
        result false false "Otto did not quit, so the update was not installed. Nothing changed."
        exit 1
    fi
fi
if ! swap "$SLOT" "$APP"; then
    result false false "Otto could not be replaced in $(dirname "$APP"). Nothing changed."
    "$OPEN" "$APP" || log "open failed"
    exit 1
fi
die_at after_swap
journal swapped
die_at after_journal
log "Otto $TO is in place; opening it"
"$OPEN" "$APP" || log "open failed"
die_at after_open

why="the new version did not start"
end=$(( $(date +%s) + VERIFY_SECS ))
while [ "$(date +%s)" -lt "$end" ]; do
    if app_pid > /dev/null; then
        meta="$(meta_version)"
        case "$meta" in
            *:*)
                api="${meta%%:*}"
                v="${meta#*:}"
                ;;
            *)
                api=""
                v=""
                ;;
        esac
        if [ "$v" = "$TO" ]; then
            if [ -n "$EXPECTED_API" ] && [ "$api" != "$EXPECTED_API" ]; then
                why="missing or incompatible UI API version (expected $EXPECTED_API, daemon reported ${api:-none})"
            elif ! health_ok; then
                why="daemon health check did not pass before commit"
            elif ! checkpoint_intact; then
                why="saved pre-update checkpoint state failed integrity verification"
            elif ! windows_registry_intact; then
                why="restored window registry (windows.json) failed integrity verification"
            elif ! db_intact; then
                why="SQLite database (otto.db) failed integrity verification"
            else
                rm -rf "$PREV"; mkdir -p "$(dirname "$PREV")"
                mv "$SLOT" "$PREV" || rm -rf "$SLOT"
                die_at after_keep
                result true false "Updated to $TO."
                exit 0
            fi
        else
            why="the daemon did not report version $TO (last answer: ${v:-none})"
        fi
    fi
    sleep 2
done

log "FAILED: $why — putting $FROM back"
stop_app
die_at before_swap_back
if swap "$SLOT" "$APP"; then
    die_at after_swap_back
    journal rolled_back
    rm -rf "$SLOT"
    die_at after_rolled_back
    result false true "Otto $TO did not come up within $VERIFY_SECS s ($why), so the update was undone and $FROM is back."
    "$OPEN" "$APP" || log "open failed"
else
    result false true "Otto $TO did not come up ($why) and $FROM could not be put back automatically. It is at $SLOT."
fi
exit 1
