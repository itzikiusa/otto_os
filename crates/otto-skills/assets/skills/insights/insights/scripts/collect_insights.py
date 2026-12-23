#!/usr/bin/env python3
"""
collect_insights.py — multi-provider session collector for the Otto `insights` skill.

Gathers coding-agent sessions from every provider Otto uses, tags each with its
provider, aggregates a COMBINED view plus PER-PROVIDER views, writes the run's
metrics to a history directory (so the next run can compute trends), and prints
the whole thing as JSON for the agent to render into an action-first HTML report.

Providers
---------
  claude  — FULL signal. Transcripts in ~/.claude/projects/<enc_cwd>/*.jsonl
            PLUS the rich facet data in ~/.claude/usage-data/{session-meta,facets}/*.json
            (goal_categories, friction, outcomes, brief_summary, ...). This is the
            only provider with narrative facets, so its insights can be narrative.
  codex   — BASIC signal. Transcripts in
            ~/.codex/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl
            First line is a `session_meta` object; user messages are
            event_msg/user_message, tools are response_item/function_call +
            custom_tool_call, timing is event_msg/task_complete. NO facets, so its
            insights are quantitative/behavioral only (message counts, durations,
            tools, hour histogram). The report must say so.
  agy     — PLUGGABLE / BASIC. The exact transcript path for agy is NOT
            confirmed in this codebase, so this is a clearly-marked adapter that
            *probes* a list of candidate locations and parses whatever it finds with
            the generic basic-metrics path. If nothing is found it emits an empty
            provider section with a note — it never hardcodes a wrong path.

Usage
-----
  collect_insights.py                         # back-compat: last 7 days (combined+per-provider)
  collect_insights.py 14                      # back-compat positional days_back
  collect_insights.py --period day            # the CURRENT day
  collect_insights.py --period week --offset 1   # the PREVIOUS week (Mon-Sun)
  collect_insights.py --period month --offset 1  # the PREVIOUS calendar month
  collect_insights.py --start 2026-06-01 --end 2026-06-07   # explicit range (inclusive)
  collect_insights.py --period day --offset 1 --no-history  # don't write history

  # Otto-generated facets (two-step; see SKILL.md "Generate missing facets"):
  collect_insights.py --period week --emit-unfaceted   # list in-window sessions
                                                       # WITHOUT a facet + a small
                                                       # capped transcript extraction
                                                       # for the agent to classify
  collect_insights.py --period week \
      --extra-facets-dir "~/Library/Application Support/Otto/insights/facets"
                                                       # merge the agent's cached
                                                       # facets back in (real Claude
                                                       # facets always win over generated)

Week convention: Monday 00:00 .. Sunday 23:59:59 (ISO week, Mon-Sun).

Output shape
------------
  {
    "period":   { kind, start, end, label, offset, ... },
    "providers_present": ["claude", "codex", ...],
    "combined": { ...same aggregate shape as the original report... },
    "per_provider": {
        "claude": { ...full aggregate + session_summaries/friction_details... },
        "codex":  { ...basic aggregate, "depth": "basic", "note": "..." },
        "agy":    { ...basic-or-empty, "depth": "basic", "note": "..." }
    },
    "history": { "kind": ..., "metrics_path": ..., "previous_metrics_path": ... or null }
  }

On total failure (no sessions anywhere) it prints {"error": "..."} and exits 0,
matching the original's graceful behavior so a headless scheduler never crashes.
"""

import argparse
import calendar
try:
    import fcntl
except ImportError:  # pragma: no cover - non-POSIX fallback
    fcntl = None
import glob
import heapq
import json
import os
import re
import sys
import tempfile
import uuid
from collections import defaultdict
from datetime import datetime, timedelta, timezone
from typing import Any, Dict

# ----------------------------------------------------------------------------- paths
HOME = os.path.expanduser("~")

# claude
CLAUDE_USAGE_DIR = os.path.join(HOME, ".claude", "usage-data")
CLAUDE_META_DIR = os.path.join(CLAUDE_USAGE_DIR, "session-meta")
CLAUDE_FACETS_DIR = os.path.join(CLAUDE_USAGE_DIR, "facets")
CLAUDE_PROJECTS_DIR = os.path.join(HOME, ".claude", "projects")

# codex
CODEX_SESSIONS_DIR = os.path.join(HOME, ".codex", "sessions")

# Antigravity (agy) — UNCONFIRMED. We probe these candidates; we do NOT assert any of
# them is "the" path. Add/adjust as the real layout is confirmed in Otto.
AGY_CANDIDATE_DIRS = [
    os.path.join(HOME, ".agy", "sessions"),
    os.path.join(HOME, ".gemini", "antigravity-cli", "sessions"),
    os.path.join(HOME, ".gemini", "sessions"),
    os.path.join(HOME, ".gemini", "tmp"),  # last resort; may contain session jsonl
]

# history (the collector writes the run's metrics here; the skill writes HTML beside it)
HISTORY_ROOT = os.path.join(
    HOME, "Library", "Application Support", "Otto", "insights"
)

# Otto-generated facets cache. When a session has NO real Claude facet (the
# ~/.claude/usage-data/facets/ instrumentation is empty on most machines, and
# codex/agy have no facets at all), the skill classifies the session itself from
# the transcript and caches the resulting facet JSON here, provider-namespaced, so
# future runs reuse it instead of reclassifying. This never pollutes ~/.claude.
GENERATED_FACETS_ROOT = os.path.join(HISTORY_ROOT, "facets")

# Default cap on how many unfaceted sessions `--emit-unfaceted` emits per run. The
# newest N are emitted (classification cost is bounded); the rest are reported as
# "left unclassified this run" so the agent can note it and they get picked up next
# run. Override with --emit-cap.
DEFAULT_EMIT_CAP = 40

# How much of each transcript the compact extraction keeps. Small + capped so
# classifying one session is cheap — never dump a whole transcript.
EXTRACT_MAX_REP_MESSAGES = 6   # representative user messages (besides first/last)
EXTRACT_MSG_CHARS = 240        # max chars kept per user message
EXTRACT_MAX_TOOLS = 10         # distinct tools kept in the tool-mix
EXTRACT_MAX_ERRORS = 5         # sample tool-error snippets kept


# ----------------------------------------------------------------------------- time
def parse_date(iso_str):
    """Normalize provider instants to the daemon-local report calendar.

    Naive legacy timestamps already denote local wall time. astimezone() uses
    the offset at the event instant, including historical DST transitions.
    """
    if isinstance(iso_str, (int, float)):
        ts = iso_str / 1000.0 if iso_str > 1e11 else float(iso_str)
        dt = datetime.fromtimestamp(ts, tz=timezone.utc)
    else:
        dt = datetime.fromisoformat(str(iso_str).replace("Z", "+00:00"))
    return dt.astimezone().replace(tzinfo=None) if dt.tzinfo else dt


def timestamp_in_window(value, start, end):
    try:
        return value is not None and in_window(parse_date(value), start, end)
    except (ValueError, TypeError, OverflowError, OSError):
        return False


def resolve_window(args):
    """Return (kind, start_dt, end_dt, label). Inclusive end (23:59:59.999999)."""
    # A daemon run keeps its accepted calendar even if collection starts later.
    as_of = getattr(args, "as_of", None)
    now = datetime.fromisoformat(as_of) if as_of else datetime.now()

    def day_floor(d):
        return d.replace(hour=0, minute=0, second=0, microsecond=0)

    def day_ceil(d):
        return d.replace(hour=23, minute=59, second=59, microsecond=999999)

    # explicit start/end wins
    if args.start and args.end:
        s = day_floor(datetime.fromisoformat(args.start))
        e = day_ceil(datetime.fromisoformat(args.end))
        return ("adhoc", s, e, f"{args.start} → {args.end}")

    if args.period:
        off = args.offset or 0
        if args.period == "day":
            anchor = day_floor(now) - timedelta(days=off)
            s, e = day_floor(anchor), day_ceil(anchor)
            return ("daily", s, e, s.strftime("%a %d %b %Y"))
        if args.period == "week":
            # ISO week, Monday-Sunday
            this_mon = day_floor(now) - timedelta(days=now.weekday())
            mon = this_mon - timedelta(weeks=off)
            sun = mon + timedelta(days=6)
            s, e = day_floor(mon), day_ceil(sun)
            return (
                "weekly",
                s,
                e,
                f"week of {mon.strftime('%d %b')}–{sun.strftime('%d %b %Y')}",
            )
        if args.period == "month":
            # walk back `off` calendar months from the current month
            y, mth = now.year, now.month
            total = (y * 12 + (mth - 1)) - off
            y2, m2 = divmod(total, 12)
            m2 += 1
            last_day = calendar.monthrange(y2, m2)[1]
            s = datetime(y2, m2, 1, 0, 0, 0, 0)
            e = datetime(y2, m2, last_day, 23, 59, 59, 999999)
            return ("monthly", s, e, s.strftime("%B %Y"))

    # back-compat positional days_back
    days_back = args.days_back if args.days_back is not None else 7
    s = day_floor(now - timedelta(days=days_back))
    e = now
    return ("adhoc", s, e, f"last {days_back} days")


# ----------------------------------------------------------------------------- shared aggregate
def in_window(dt, start, end):
    return start <= dt <= end


# A `git commit` / `git push` invocation inside a shell command: `git` as its
# own word (`/usr/bin/git` counts, `legit` does not), optional global options
# (`-C dir`, `-c k=v`, `--no-pager`), then the subcommand as a whole word
# (`git commit-tree` and `git pushd`-style lookalikes do not count).
_GIT_GLOBAL_OPTS = r"(?:\s+-[cC]\s+\S+|\s+--[\w-]+(?:=\S+)?)*"
GIT_COMMIT_RE = re.compile(r"(?<![\w.-])git" + _GIT_GLOBAL_OPTS + r"\s+commit(?![\w-])")
GIT_PUSH_RE = re.compile(r"(?<![\w.-])git" + _GIT_GLOBAL_OPTS + r"\s+push(?![\w-])")


def git_ops(command):
    """(commits, pushes) a shell command string runs."""
    text = str(command or "")
    return len(GIT_COMMIT_RE.findall(text)), len(GIT_PUSH_RE.findall(text))


# A reply faster than this is a queued/pasted message, and one this slow means
# the person left — neither is "time to respond to the agent's turn".
RESPONSE_TIME_MIN_S = 2
RESPONSE_TIME_MAX_S = 3600

# Per-session meta fields that feed a stat or chart, and what they feed. A
# session that did not MEASURE a field in the window (it is absent, or listed
# in the session's `_unavailable_window_metrics`) adds nothing to it — never a
# silent 0. A view where no session measured a field reports `null` and lists
# it in `unavailable_window_metrics`; a view where only some did lists it in
# `partial_window_metrics` (field → sessions that measured it).
WINDOW_METRIC_STATS = {
    "git_commits": "total_commits",
    "git_pushes": "total_pushes",
    "lines_added": "total_lines_added",
    "lines_removed": "total_lines_removed",
    "files_modified": "total_files_modified",
    "input_tokens": "total_input_tokens",
    "output_tokens": "total_output_tokens",
    "duration_minutes": "total_duration_minutes",
}
WINDOW_METRIC_CHARTS = {
    "tool_counts": "tool_counts",
    "tool_error_categories": "tool_error_categories",
    "user_response_times": "response_time_buckets",
}
WINDOW_METRIC_FIELDS = tuple(WINDOW_METRIC_STATS) + tuple(WINDOW_METRIC_CHARTS)

# What a Claude transcript cannot tell for a window (line/file counts live only
# in session-meta, which covers the whole session).
CLAUDE_TRANSCRIPT_UNMEASURED = ("lines_added", "lines_removed", "files_modified")


def _measured(meta, field):
    return field in meta and field not in meta.get("_unavailable_window_metrics", [])


def empty_aggregate(provider, depth, note):
    """The shape every provider/combined view conforms to (matches the original)."""
    return {
        "provider": provider,
        "depth": depth,  # "full" (claude) or "basic" (codex/agy)
        "note": note,
        "stats": {
            "total_sessions": 0,
            "analyzed_sessions": 0,
            "total_messages": 0,
            "total_duration_minutes": 0,
            "total_commits": 0,
            "total_pushes": 0,
            "active_days": 0,
            "msgs_per_day": 0,
            "achievement_rate": 0,
            "median_response_time": 0,
            "avg_response_time": 0,
            "total_lines_added": 0,
            "total_lines_removed": 0,
            "total_files_modified": 0,
            "total_input_tokens": 0,
            "total_output_tokens": 0,
        },
        "charts": {
            "goal_categories": {},
            "tool_counts": {},
            "languages": {},
            "session_types": {},
            "outcomes": {},
            "friction_types": {},
            "satisfaction": {},
            "success_types": {},
            "helpfulness": {},
            "projects": {},
            "hour_counts": {},
            "tool_error_categories": {},
            "response_time_buckets": {},
        },
        "multi_clauding": {
            "overlap_events": 0,
            "overlap_sessions": 0,
            "overlap_messages_pct": 0,
        },
        "unavailable_window_metrics": [],
        "partial_window_metrics": {},
        "session_summaries": [],
        "friction_details": [],
        "project_sessions": {},
    }


def aggregate(sessions, provider, depth, note, start, end):
    """Aggregate a list of {"meta","facet","date"} into the report shape.

    This is the original generate_report.py aggregation, generalized so it works
    for any provider. `facet` is empty {} for codex/agy (no facet signal), so all
    the facet-derived charts simply come out empty for those providers.
    """
    out = empty_aggregate(provider, depth, note)
    if not sessions:
        return out

    sessions = sorted(sessions, key=lambda x: x["date"])

    measured = {f: sum(1 for s in sessions if _measured(s["meta"], f))
                for f in WINDOW_METRIC_FIELDS}

    def window_total(field):
        """Sum over the sessions that measured `field`; None if none did."""
        if not measured[field]:
            return None
        return sum(s["meta"][field] for s in sessions if _measured(s["meta"], field))

    total_messages = sum(s["meta"].get("user_message_count", 0) for s in sessions)
    total_sessions = len(sessions)
    analyzed_sessions = sum(1 for s in sessions if s["facet"])

    active_day_set = set()
    for s in sessions:
        tss = s["meta"].get("user_message_timestamps", [])
        if tss:
            for ts in tss:
                try:
                    mt = parse_date(ts)
                    if in_window(mt, start, end):
                        active_day_set.add(mt.strftime("%Y-%m-%d"))
                except (ValueError, TypeError):
                    continue
        else:
            active_day_set.add(s["date"][:10])
    active_days = len(active_day_set)


    tool_counts = defaultdict(int)
    lang_counts = defaultdict(int)
    goal_cats = defaultdict(int)
    friction_counts = defaultdict(int)
    satisfaction_counts = defaultdict(int)
    success_counts = defaultdict(int)
    session_types = defaultdict(int)
    outcome_counts = defaultdict(int)
    helpfulness_counts = defaultdict(int)
    project_counts = defaultdict(int)
    tool_error_cats = defaultdict(int)
    hour_counts = defaultdict(int)
    response_times = []

    for s in sessions:
        m = s["meta"]
        f = s["facet"]
        for tool, cnt in m.get("tool_counts", {}).items():
            tool_counts[tool] += cnt
        for lang, cnt in m.get("languages", {}).items():
            lang_counts[lang] += cnt
        for cat, cnt in m.get("tool_error_categories", {}).items():
            tool_error_cats[cat] += cnt
        proj = m.get("project_path", "unknown").split("/")[-1]
        project_counts[proj] += 1

        rts = m.get("user_response_times", [])
        response_times.extend([t for t in rts if isinstance(t, (int, float))])

        tss = m.get("user_message_timestamps", [])
        if tss:
            for ts in tss:
                try:
                    hour_counts[str(parse_date(ts).hour)] += 1
                except (ValueError, TypeError):
                    pass
        else:
            try:
                hour_counts[str(parse_date(m["start_time"]).hour)] += m.get(
                    "user_message_count", 0
                )
            except (ValueError, TypeError, KeyError):
                pass

        if f:
            for k, v in f.get("goal_categories", {}).items():
                goal_cats[k] += v
            for k, v in f.get("friction_counts", {}).items():
                friction_counts[k] += v
            for k, v in f.get("user_satisfaction_counts", {}).items():
                satisfaction_counts[k] += v
            ps = f.get("primary_success", "")
            if ps:
                success_counts[ps] += 1
            st = f.get("session_type", "")
            if st:
                session_types[st] += 1
            outcome = f.get("outcome", "")
            if outcome:
                outcome_counts[outcome] += 1
            ch = f.get("claude_helpfulness", "")
            if ch:
                helpfulness_counts[ch] += 1

    # per-project detail
    project_sessions = defaultdict(list)
    for s in sessions:
        proj = s["meta"].get("project_path", "unknown").split("/")[-1]
        project_sessions[proj].append(
            {
                "date": s["date"],
                "duration_minutes": s["meta"].get("duration_minutes", 0),
                "user_messages": s["meta"].get("user_message_count", 0),
                "outcome": s["facet"].get("outcome", "unknown"),
                "summary": s["facet"].get("brief_summary", ""),
                "underlying_goal": s["facet"].get("underlying_goal", ""),
                "friction": list(s["facet"].get("friction_counts", {}).keys()),
                "friction_detail": s["facet"].get("friction_detail", ""),
                "primary_success": s["facet"].get("primary_success", ""),
                "session_type": s["facet"].get("session_type", ""),
                "helpfulness": s["facet"].get("claude_helpfulness", ""),
            }
        )

    # No measured reply at all is "not available", not a 0 s median.
    sorted_rt = sorted(response_times)
    median_rt = sorted_rt[len(sorted_rt) // 2] if sorted_rt else None
    avg_rt = sum(sorted_rt) / len(sorted_rt) if sorted_rt else None

    fully = outcome_counts.get("fully_achieved", 0)
    mostly = outcome_counts.get("mostly_achieved", 0)
    total_analyzed = sum(outcome_counts.values()) or 1
    achievement_rate = round((fully + mostly) / total_analyzed * 100)

    session_summaries = []
    for s in sessions[:50]:
        summary = s["facet"].get("brief_summary", "")
        if summary:
            proj = s["meta"].get("project_path", "unknown").split("/")[-1]
            session_summaries.append(f"[{proj}] {summary}")

    friction_details = []
    for s in sessions:
        fd = s["facet"].get("friction_detail", "")
        if fd and fd.strip():
            friction_details.append(fd)
    friction_details = friction_details[:20]

    # multi-session overlap (parallel sessions / "multi-clauding"):
    # O(N log N) sweep-line with a min-heap of active session end times.
    overlap_events = 0
    overlap_sessions = set()
    intervals = []
    for idx, s in enumerate(sessions):
        try:
            s_start = parse_date(s["meta"]["start_time"])
        except (ValueError, TypeError, KeyError):
            continue
        s_end = s_start + timedelta(
            minutes=max(s["meta"].get("duration_minutes", 0), 1)
        )
        intervals.append((s_start, s_end, idx, s["meta"]["session_id"]))
    intervals.sort(key=lambda item: (item[0], item[2]))
    active = []  # min-heap of (end_time, idx, session_id)
    unmarked_active = {}  # idx -> session_id for active sessions not yet in overlap_sessions
    for s_start, s_end, idx, sid in intervals:
        while active and active[0][0] <= s_start:
            _, expired_idx, _ = heapq.heappop(active)
            unmarked_active.pop(expired_idx, None)
        if active:
            overlap_events += len(active)
            overlap_sessions.add(sid)
            if unmarked_active:
                overlap_sessions.update(unmarked_active.values())
                unmarked_active.clear()
        else:
            unmarked_active[idx] = sid
        heapq.heappush(active, (s_end, idx, sid))
    overlap_messages = sum(
        s["meta"].get("user_message_count", 0)
        for s in sessions
        if s["meta"]["session_id"] in overlap_sessions
    )
    overlap_pct = (
        round(overlap_messages / total_messages * 100) if total_messages > 0 else 0
    )

    out["unavailable_window_metrics"] = sorted(f for f, n in measured.items() if n == 0)
    out["partial_window_metrics"] = {
        f: n for f, n in sorted(measured.items()) if 0 < n < total_sessions}
    out["stats"] = {
        "total_sessions": total_sessions,
        "analyzed_sessions": analyzed_sessions,
        "total_messages": total_messages,
        "active_days": active_days,
        "msgs_per_day": round(total_messages / active_days, 1)
        if active_days > 0
        else 0,
        "achievement_rate": achievement_rate,
        "median_response_time": None if median_rt is None else round(median_rt, 1),
        "avg_response_time": None if avg_rt is None else round(avg_rt, 1),
    }
    for field, stat in WINDOW_METRIC_STATS.items():
        out["stats"][stat] = window_total(field)
    out["charts"] = {
        "goal_categories": dict(sorted(goal_cats.items(), key=lambda x: -x[1])),
        "tool_counts": None if not measured["tool_counts"]
        else dict(sorted(tool_counts.items(), key=lambda x: -x[1])[:8]),
        "languages": dict(sorted(lang_counts.items(), key=lambda x: -x[1])[:6]),
        "session_types": dict(sorted(session_types.items(), key=lambda x: -x[1])),
        "outcomes": dict(sorted(outcome_counts.items(), key=lambda x: -x[1])),
        "friction_types": dict(sorted(friction_counts.items(), key=lambda x: -x[1])),
        "satisfaction": dict(sorted(satisfaction_counts.items(), key=lambda x: -x[1])),
        "success_types": dict(sorted(success_counts.items(), key=lambda x: -x[1])),
        "helpfulness": dict(sorted(helpfulness_counts.items(), key=lambda x: -x[1])),
        "projects": dict(sorted(project_counts.items(), key=lambda x: -x[1])),
        "hour_counts": dict(hour_counts),
        "tool_error_categories": None if not measured["tool_error_categories"] else dict(
            sorted(tool_error_cats.items(), key=lambda x: -x[1])
        ),
        "response_time_buckets": None if not sorted_rt else {
            "2-10s": sum(1 for t in response_times if t < 10),
            "10-30s": sum(1 for t in response_times if 10 <= t < 30),
            "30s-1m": sum(1 for t in response_times if 30 <= t < 60),
            "1-2m": sum(1 for t in response_times if 60 <= t < 120),
            "2-5m": sum(1 for t in response_times if 120 <= t < 300),
            "5-15m": sum(1 for t in response_times if 300 <= t < 900),
            ">15m": sum(1 for t in response_times if t >= 900),
        },
    }
    out["multi_clauding"] = {
        "overlap_events": overlap_events,
        "overlap_sessions": len(overlap_sessions),
        "overlap_messages_pct": overlap_pct,
    }
    out["session_summaries"] = session_summaries
    out["friction_details"] = friction_details
    out["project_sessions"] = dict(project_sessions)
    return out


# ----------------------------------------------------------------------------- facet merge (real Claude wins; generated fills gaps)
def _load_generated_facet(extra_facets_dir, provider, session_id):
    """Load an Otto-generated (cached) facet for a session, or {} if none.

    `extra_facets_dir` is the cache root passed via --extra-facets-dir. Facets are
    provider-namespaced: <root>/<provider>/<session_id>.json. Returns {} on any
    miss/parse error so a bad cache file never breaks collection.
    """
    if not extra_facets_dir or not session_id:
        return {}
    path = os.path.join(extra_facets_dir, provider, str(session_id) + ".json")
    if not os.path.exists(path):
        return {}
    try:
        with open(path) as fh:
            data = json.load(fh)
        return data if isinstance(data, dict) else {}
    except (json.JSONDecodeError, OSError):
        return {}


def _merge_facet(real_facet, extra_facets_dir, provider, session_id):
    """Pick the facet for a session: a REAL Claude facet always wins; otherwise the
    Otto-generated cached facet (if any) fills the gap. Returns (facet, generated?).
    """
    if real_facet:  # real Claude facet present → never override with generated
        return real_facet, False
    gen = _load_generated_facet(extra_facets_dir, provider, session_id)
    return (gen, True) if gen else ({}, False)


_CLAUDE_TRANSCRIPT_INDEX = None


def _claude_transcript_for(session_id):
    """Best-effort: locate the `<session_id>.jsonl` transcript under the projects
    dir. Built lazily and cached for the process (only needed by --emit-unfaceted).
    Returns the path or None.
    """
    global _CLAUDE_TRANSCRIPT_INDEX
    if _CLAUDE_TRANSCRIPT_INDEX is None:
        _CLAUDE_TRANSCRIPT_INDEX = {}
        if os.path.isdir(CLAUDE_PROJECTS_DIR):
            for jf in glob.glob(
                os.path.join(CLAUDE_PROJECTS_DIR, "*", "*.jsonl")
            ):
                _CLAUDE_TRANSCRIPT_INDEX.setdefault(
                    os.path.basename(jf).replace(".jsonl", ""), jf
                )
    return _CLAUDE_TRANSCRIPT_INDEX.get(str(session_id))


# ----------------------------------------------------------------------------- claude collector (FULL)
def collect_claude(start, end, extra_facets_dir=None):
    """Port of the original collector: session-meta + facets + JSONL fallback.

    `extra_facets_dir` (optional): when a session has NO real Claude facet, merge in
    an Otto-generated cached facet from <dir>/claude/<sid>.json. Real facets always
    win — generated only fills gaps.
    """
    sessions = []
    if os.path.isdir(CLAUDE_META_DIR):
        for f in glob.glob(os.path.join(CLAUDE_META_DIR, "*.json")):
            try:
                with open(f) as fh:
                    meta = json.load(fh)
                st = parse_date(meta["start_time"])

                has_activity = False
                for ts in meta.get("user_message_timestamps", []):
                    try:
                        if in_window(parse_date(ts), start, end):
                            has_activity = True
                            break
                    except (ValueError, TypeError):
                        continue
                if not has_activity and in_window(st, start, end):
                    has_activity = True
                if not has_activity:
                    dur = meta.get("duration_minutes", 0)
                    session_end = st + timedelta(minutes=max(dur, 1))
                    if st < start and session_end >= start:
                        has_activity = True
                if not has_activity:
                    continue

                sid = meta["session_id"]
                facet = {}
                facet_path = os.path.join(CLAUDE_FACETS_DIR, sid + ".json")
                if os.path.exists(facet_path):
                    with open(facet_path) as fh2:
                        facet = json.load(fh2)
                facet, _gen = _merge_facet(facet, extra_facets_dir, "claude", sid)

                in_window_ts = []
                effective_date = st
                for ts in meta.get("user_message_timestamps", []):
                    try:
                        mt = parse_date(ts)
                        if in_window(mt, start, end):
                            in_window_ts.append(ts)
                            if effective_date < start:
                                effective_date = mt
                    except (ValueError, TypeError):
                        continue
                if in_window_ts:
                    meta["user_message_timestamps"] = in_window_ts
                    meta["user_message_count"] = len(in_window_ts)
                if "transcript_path" not in meta:
                    tp = _claude_transcript_for(sid)
                    if tp:
                        meta["transcript_path"] = tp
                # Metadata counters cover the whole session. Timestamped
                # transcripts supply additive window metrics even when rich
                # metadata/facets exist. Never invent a fractional allocation.
                tp = meta.get("transcript_path")
                window_meta = _parse_claude_jsonl(tp, meta.get("project_path", "unknown"), start, end) if tp else None
                lifetime = ("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens",
                            "duration_minutes", "git_commits", "git_pushes", "lines_added", "lines_removed",
                            "files_modified", "tool_counts", "user_response_times", "tool_error_categories")
                for field in lifetime:
                    meta.pop(field, None)
                if window_meta:
                    # Carries its own `_unavailable_window_metrics`.
                    meta.update(window_meta)
                    effective_date = parse_date(meta["start_time"])
                else:
                    meta["user_message_timestamps"] = in_window_ts
                    meta["user_message_count"] = len(in_window_ts)
                    meta["_unavailable_window_metrics"] = sorted(
                        set(CLAUDE_TRANSCRIPT_UNMEASURED) | set(lifetime))
                sessions.append(
                    {
                        "meta": meta,
                        "facet": facet,
                        "date": effective_date.isoformat(),
                        "provider": "claude",
                    }
                )
            except (json.JSONDecodeError, KeyError, OSError):
                continue

    known = set(s["meta"]["session_id"] for s in sessions)

    # JSONL fallback for sessions missing from session-meta
    if os.path.isdir(CLAUDE_PROJECTS_DIR):
        name_map = {}
        for d in os.listdir(CLAUDE_PROJECTS_DIR):
            name_map[d] = d.replace("-", "/", 3)
        for proj_dir in os.listdir(CLAUDE_PROJECTS_DIR):
            proj_path = os.path.join(CLAUDE_PROJECTS_DIR, proj_dir)
            if not os.path.isdir(proj_path):
                continue
            for jf in glob.glob(os.path.join(proj_path, "*.jsonl")):
                sid = os.path.basename(jf).replace(".jsonl", "")
                if sid in known:
                    continue
                meta = _parse_claude_jsonl(jf, name_map.get(proj_dir, proj_dir), start, end)
                if meta:
                    facet = {}
                    fp = os.path.join(CLAUDE_FACETS_DIR, sid + ".json")
                    if os.path.exists(fp):
                        with open(fp) as fh2:
                            facet = json.load(fh2)
                    facet, _gen = _merge_facet(facet, extra_facets_dir, "claude", sid)
                    sessions.append(
                        {
                            "meta": meta,
                            "facet": facet,
                            "date": parse_date(meta["start_time"]).isoformat(),
                            "provider": "claude",
                        }
                    )
                    known.add(sid)
    return sessions


def _accumulate_claude_usage(obj, start, end, responses):
    """Fold one assistant line's usage into `responses` (key -> 4 buckets),
    keeping each bucket's max per message.id:requestId (the final usage)."""
    msg = obj.get("message", {})
    if not isinstance(msg, dict):
        return
    usage = msg.get("usage")
    ts = obj.get("timestamp", "")
    if not isinstance(usage, dict) or not ts:
        return
    try:
        if not in_window(parse_date(ts), start, end):
            return
    except (ValueError, TypeError):
        return
    key = "%s:%s" % (msg.get("id") or id(obj), obj.get("requestId") or "")
    prev = responses.setdefault(key, [0, 0, 0, 0])
    for i, field in enumerate((
        "input_tokens", "output_tokens",
        "cache_read_input_tokens", "cache_creation_input_tokens",
    )):
        val = usage.get(field) or 0
        if isinstance(val, (int, float)) and val > prev[i]:
            prev[i] = int(val)


def _claude_tool_name(block):
    name = block.get("name", "unknown") or "unknown"
    return name.split("__")[-1] if name.startswith("mcp__") else name


def _parse_claude_jsonl(path, project_dir, start, end):
    """Window metrics from one Claude transcript. Everything it returns is
    measured inside [start, end]; what a transcript cannot tell is listed in
    `_unavailable_window_metrics`."""
    real_ts = []
    tool_counts = defaultdict(int)
    # In-window failed tool results, by the tool that failed (a result names
    # its call by `tool_use_id`; the call may sit before the window).
    tool_names = {}
    tool_errors = defaultdict(int)
    # Seconds from the end of an agent turn (its last assistant line) to the
    # person's next real message, for replies landing in the window.
    response_times = []
    last_assistant = None
    git_commits = 0
    git_pushes = 0
    # Token usage per API response, keyed like Otto's usage tailer
    # (message.id:requestId). A streamed response is written as several
    # lines and only the LAST carries the final output_tokens, so keep the
    # per-bucket max instead of the first line (which under-counts ~3x).
    responses = {}
    try:
        with open(path) as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                mt = obj.get("type", "")
                if mt == "user":
                    ts = obj.get("timestamp", "")
                    is_real = False
                    msg = obj.get("message", {})
                    if isinstance(msg, dict):
                        content = msg.get("content", "")
                        if isinstance(content, str) and content.strip():
                            is_real = True
                        elif isinstance(content, list):
                            results = [c for c in content if isinstance(c, dict)
                                       and c.get("type") == "tool_result"]
                            if not results:
                                is_real = True
                            elif timestamp_in_window(ts, start, end):
                                for r in results:
                                    if r.get("is_error"):
                                        name = tool_names.get(r.get("tool_use_id"), "unknown")
                                        tool_errors[name] += 1
                    if is_real and ts:
                        real_ts.append(ts)
                        try:
                            replied = parse_date(ts)
                            if last_assistant is not None and in_window(replied, start, end):
                                gap = (replied - last_assistant).total_seconds()
                                if RESPONSE_TIME_MIN_S <= gap < RESPONSE_TIME_MAX_S:
                                    response_times.append(round(gap, 1))
                        except (ValueError, TypeError, OverflowError, OSError):
                            pass
                        last_assistant = None
                elif mt == "assistant":
                    msg = obj.get("message", {})
                    if isinstance(msg, dict):
                        _accumulate_claude_usage(obj, start, end, responses)
                        try:
                            last_assistant = parse_date(obj.get("timestamp"))
                        except (ValueError, TypeError, OverflowError, OSError):
                            pass
                        blocks = [b for b in (msg.get("content", []) or [])
                                  if isinstance(b, dict) and b.get("type") == "tool_use"]
                        for block in blocks:
                            tool_names[block.get("id")] = _claude_tool_name(block)
                        if not timestamp_in_window(obj.get("timestamp"), start, end):
                            continue
                        for block in blocks:
                            name = _claude_tool_name(block)
                            tool_counts[name] += 1
                            if name == "Bash":
                                commits, pushes = git_ops(
                                    (block.get("input") or {}).get("command", ""))
                                git_commits += commits
                                git_pushes += pushes
    except (IOError, OSError):
        return None

    # Subagent transcripts (<sid>/subagents/*.jsonl) bill to this session —
    # they are most of the streamed (partial-output) responses.
    sub_dir = os.path.join(os.path.dirname(path), os.path.basename(path)[:-len(".jsonl")], "subagents")
    for sub in glob.glob(os.path.join(sub_dir, "*.jsonl")):
        try:
            with open(sub) as fh:
                for line in fh:
                    if '"assistant"' not in line:
                        continue
                    try:
                        obj = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    if obj.get("type") == "assistant":
                        _accumulate_claude_usage(obj, start, end, responses)
        except (IOError, OSError):
            continue

    in_window_ts = []
    for ts in real_ts:
        try:
            mt = parse_date(ts)
            if in_window(mt, start, end):
                in_window_ts.append(mt)
        except (ValueError, TypeError):
            continue
    if not in_window_ts:
        return None

    first_ts, last_ts = min(in_window_ts), max(in_window_ts)
    return {
        "session_id": os.path.basename(path).replace(".jsonl", ""),
        "start_time": first_ts.isoformat(),
        "user_message_count": len(in_window_ts),
        "user_message_timestamps": [t.isoformat() for t in in_window_ts],
        "duration_minutes": int((last_ts - first_ts).total_seconds() / 60),
        "project_path": project_dir,
        "tool_counts": dict(tool_counts),
        "tool_error_categories": dict(tool_errors),
        "user_response_times": response_times,
        "git_commits": git_commits,
        "git_pushes": git_pushes,
        "_unavailable_window_metrics": list(CLAUDE_TRANSCRIPT_UNMEASURED),
        "transcript_path": path,
        "input_tokens": sum(r[0] for r in responses.values()),
        "output_tokens": sum(r[1] for r in responses.values()),
        "cache_read_tokens": sum(r[2] for r in responses.values()),
        "cache_write_tokens": sum(r[3] for r in responses.values()),
        "_source": "jsonl",
    }


# ----------------------------------------------------------------------------- codex collector (BASIC)
_CODEX_COVERAGE_MAX = 10000


def _atomic_write_json(path, payload):
    parent = os.path.dirname(path)
    os.makedirs(parent, exist_ok=True)
    fd, tmp_path = tempfile.mkstemp(prefix=".tmp-", suffix=".json", dir=parent)
    try:
        with os.fdopen(fd, "w") as fh:
            json.dump(payload, fh, indent=2)
        os.replace(tmp_path, path)
    except Exception:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass
        raise


def _load_json_dict(path):
    try:
        with open(path) as fh:
            data = json.load(fh)
        return data if isinstance(data, dict) else {}
    except (OSError, json.JSONDecodeError):
        return {}


def _codex_dir_date(path):
    try:
        rel = os.path.relpath(path, CODEX_SESSIONS_DIR)
    except ValueError:
        return None
    parts = rel.split(os.sep)
    if len(parts) < 4:
        return None
    y, m, d = parts[0], parts[1], parts[2]
    if len(y) == 4 and len(m) == 2 and len(d) == 2 and y.isdigit() and m.isdigit() and d.isdigit():
        try:
            return datetime(int(y), int(m), int(d)).date()
        except ValueError:
            return None
    return None


def collect_codex(start, end, extra_facets_dir=None):
    """Parse ~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl into basic metrics.

    Format (confirmed in this codebase):
      line 1: {type:"session_meta", payload:{id,cwd,timestamp,...}}
      user msgs: {type:"event_msg", payload:{type:"user_message", message:"..."}}
      tools:     {type:"response_item", payload:{type:"function_call", name:"..."}}
                 {type:"response_item", payload:{type:"custom_tool_call", name:"..."}}
      timing:    {type:"event_msg", payload:{type:"task_complete", duration_ms, ...}}
    No facets exist for codex, so facet={} → all narrative charts come out empty.
    """
    sessions = []
    if not os.path.isdir(CODEX_SESSIONS_DIR):
        return sessions

    cache_dir = os.path.join(HISTORY_ROOT, ".cache")
    cov_path = os.path.join(cache_dir, "codex_coverage.json")
    win_tag = f"{start.strftime('%Y%m%d%H%M%S')}_{end.strftime('%Y%m%d%H%M%S')}"
    win_path = os.path.join(cache_dir, f"codex_win_{win_tag}.json")

    coverage = _load_json_dict(cov_path)
    win_cache = _load_json_dict(win_path)
    cov_dirty = False
    win_dirty = False
    start_pad = start.timestamp() - 3600.0
    end_pad = end.timestamp() + 3600.0
    max_dir_date = (end + timedelta(days=1)).date()

    for jf in glob.glob(
        os.path.join(CODEX_SESSIONS_DIR, "*", "*", "*", "rollout-*.jsonl")
    ):
        dir_date = _codex_dir_date(jf)
        if dir_date is not None and dir_date > max_dir_date:
            continue
        try:
            st = os.stat(jf)
            rpath = os.path.realpath(jf)
        except OSError:
            continue
        mtime_ns = getattr(st, "st_mtime_ns", int(st.st_mtime * 1e9))
        size = st.st_size

        w_entry = win_cache.get(rpath)
        if (
            isinstance(w_entry, dict)
            and w_entry.get("mtime_ns") == mtime_ns
            and w_entry.get("size") == size
        ):
            meta = w_entry.get("meta")
        else:
            c_entry = coverage.get(rpath)
            if (
                isinstance(c_entry, dict)
                and c_entry.get("mtime_ns") == mtime_ns
                and c_entry.get("size") == size
            ):
                min_ts = c_entry.get("min_ts")
                max_ts = c_entry.get("max_ts")
                if (min_ts is None and max_ts is None) or (
                    isinstance(min_ts, (int, float))
                    and isinstance(max_ts, (int, float))
                    and (max_ts < start_pad or min_ts > end_pad)
                ):
                    continue

            cov_out = {}
            meta = _parse_codex_jsonl(jf, start, end, coverage_out=cov_out)
            if cov_out:
                if len(coverage) >= _CODEX_COVERAGE_MAX and rpath not in coverage:
                    coverage.clear()
                coverage[rpath] = {
                    "mtime_ns": mtime_ns,
                    "size": size,
                    "min_ts": cov_out.get("min_ts"),
                    "max_ts": cov_out.get("max_ts"),
                }
                cov_dirty = True
            if len(win_cache) >= _CODEX_COVERAGE_MAX and rpath not in win_cache:
                win_cache.clear()
            win_cache[rpath] = {
                "mtime_ns": mtime_ns,
                "size": size,
                "meta": meta,
            }
            win_dirty = True

        if meta:
            facet, _gen = _merge_facet(
                {}, extra_facets_dir, "codex", meta["session_id"]
            )
            sessions.append(
                {
                    "meta": meta,
                    "facet": facet,
                    "date": parse_date(meta["start_time"]).isoformat(),
                    "provider": "codex",
                }
            )

    if cov_dirty:
        try:
            _atomic_write_json(cov_path, coverage)
        except OSError:
            pass
    if win_dirty:
        try:
            _atomic_write_json(win_path, win_cache)
        except OSError:
            pass
    return sessions


def _parse_codex_jsonl(path, start, end, coverage_out=None):
    cwd = None
    sid = None
    in_window_ts = []
    tool_counts = defaultdict(int)
    durations_ms = []
    min_ts = None
    max_ts = None
    try:
        with open(path) as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                outer = obj.get("type")
                payload = obj.get("payload", {})
                if not isinstance(payload, dict):
                    continue
                ts = obj.get("timestamp")
                mt = None
                if ts is not None:
                    try:
                        mt = parse_date(ts)
                        epoch = mt.timestamp()
                        if min_ts is None or epoch < min_ts:
                            min_ts = epoch
                        if max_ts is None or epoch > max_ts:
                            max_ts = epoch
                    except (ValueError, TypeError, OverflowError, OSError):
                        mt = None

                if outer == "session_meta":
                    cwd = payload.get("cwd")
                    sid = payload.get("id")
                    continue

                if mt is None or not in_window(mt, start, end):
                    continue
                ptype = payload.get("type")
                if outer == "event_msg" and ptype == "user_message":
                    in_window_ts.append(mt)
                elif outer == "response_item" and ptype in (
                    "function_call",
                    "custom_tool_call",
                ):
                    name = payload.get("name", "unknown") or "unknown"
                    tool_counts[name] += 1
                elif outer == "event_msg" and ptype == "task_complete":
                    d = payload.get("duration_ms")
                    if isinstance(d, (int, float)):
                        durations_ms.append(d)
    except (IOError, OSError):
        return None

    if coverage_out is not None:
        coverage_out["min_ts"] = min_ts
        coverage_out["max_ts"] = max_ts

    if not in_window_ts:
        return None

    first_ts, last_ts = min(in_window_ts), max(in_window_ts)
    if not sid:
        sid = os.path.basename(path).replace(".jsonl", "")
    # codex task durations are per-turn response latency → reuse as response_times (seconds)
    response_times = [d / 1000.0 for d in durations_ms if isinstance(d, (int, float))]
    return {
        "session_id": sid,
        "start_time": first_ts.isoformat(),
        "user_message_count": len(in_window_ts),
        "user_message_timestamps": [t.isoformat() for t in in_window_ts],
        "duration_minutes": int((last_ts - first_ts).total_seconds() / 60),
        "project_path": cwd or "unknown",
        "tool_counts": dict(tool_counts),
        "user_response_times": response_times,
        "transcript_path": path,
        "_source": "codex",
    }


# ----------------------------------------------------------------------------- agy collector (PLUGGABLE STUB)
def collect_agy(start, end, extra_facets_dir=None):
    """Adapter STUB for Antigravity (agy).

    The transcript path for agy is NOT confirmed in this codebase, so we probe a
    list of candidate locations rather than hardcode a (possibly wrong) one. If a
    candidate dir holds rollout-style or *.jsonl session files, parse them with the
    generic basic parser. Otherwise return [] and let the caller emit an empty
    provider section with a note.

    To "wire up" agy once its real format is known: confirm the directory, add it
    to AGY_CANDIDATE_DIRS, and (if its schema differs) write a dedicated parser
    mirroring _parse_codex_jsonl. Do NOT guess the schema here.
    """
    sessions = []
    for d in AGY_CANDIDATE_DIRS:
        if not os.path.isdir(d):
            continue
        # recursively look for *.jsonl session transcripts
        for jf in glob.glob(os.path.join(d, "**", "*.jsonl"), recursive=True):
            meta = _parse_generic_basic_jsonl(jf, start, end, provider="agy")
            if meta:
                facet, _gen = _merge_facet(
                    {}, extra_facets_dir, "agy", meta["session_id"]
                )
                sessions.append(
                    {
                        "meta": meta,
                        "facet": facet,
                        "date": parse_date(meta["start_time"]).isoformat(),
                        "provider": "agy",
                    }
                )
        if sessions:
            break  # first candidate that yields data wins
    return sessions


def _parse_generic_basic_jsonl(path, start, end, provider):
    """Best-effort basic parse of an UNKNOWN jsonl transcript.

    Heuristic only: counts lines that look like a user turn (role=="user" or
    type containing "user_message"), collects timestamps, and counts anything that
    looks like a tool call (a "name" alongside a tool-ish type). It is intentionally
    conservative and honest about being a heuristic. If it finds nothing it returns
    None so the provider stays empty rather than showing garbage.
    """
    user_ts = []
    tool_counts = defaultdict(int)
    cwd = None
    try:
        with open(path) as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                payload = obj.get("payload", {})
                if not isinstance(payload, dict):
                    payload = {}
                ts = (
                    obj.get("timestamp")
                    or obj.get("ts")
                    or payload.get("timestamp")
                )
                cwd = cwd or obj.get("workspace") or obj.get("cwd")
                ptype = payload.get("type")
                otype = obj.get("type", "")
                role = obj.get("role") or payload.get("role")
                looks_user = (
                    role == "user"
                    or "user_message" in str(ptype)
                    or otype == "user"
                    or "display" in obj  # gemini history.jsonl shape
                )
                if looks_user and ts:
                    user_ts.append(ts)
                if timestamp_in_window(ts, start, end) and "tool" in str(ptype or "").lower():
                    name = payload.get("name")
                    if name:
                        tool_counts[name] += 1
    except (IOError, OSError):
        return None

    in_window_ts = []
    for ts in user_ts:
        try:
            mt = parse_date(ts)
            if in_window(mt, start, end):
                in_window_ts.append(mt)
        except (ValueError, TypeError):
            continue
    if not in_window_ts:
        return None

    first_ts, last_ts = min(in_window_ts), max(in_window_ts)
    return {
        "session_id": os.path.basename(path),
        "start_time": first_ts.isoformat(),
        "user_message_count": len(in_window_ts),
        "user_message_timestamps": [t.isoformat() for t in in_window_ts],
        "duration_minutes": int((last_ts - first_ts).total_seconds() / 60),
        "project_path": cwd or "unknown",
        "tool_counts": dict(tool_counts),
        "transcript_path": path,
        "_source": provider,
    }


# ----------------------------------------------------------------------------- history
def history_paths(kind, start, end):
    """Return (kind_dir, metrics_path) for this run's stored metrics."""
    kind_dir = os.path.join(HISTORY_ROOT, kind)
    fname = (
        f"metrics-{kind}-{start.strftime('%Y%m%d')}_{end.strftime('%Y%m%d')}.json"
    )
    return kind_dir, os.path.join(kind_dir, fname)


def find_previous_metrics(kind, start):
    """Find the most recent stored metrics file whose period ENDS before `start`.

    That is the previous comparable period (e.g. last week for a weekly run).
    Returns the path or None.
    """
    kind_dir = os.path.join(HISTORY_ROOT, kind)
    if not os.path.isdir(kind_dir):
        return None
    best = None
    best_end = None
    for f in glob.glob(os.path.join(kind_dir, f"metrics-{kind}-*.json")):
        base = os.path.basename(f)
        try:
            span = base[len(f"metrics-{kind}-"):-len(".json")]
            e_str = span.split("_")[1]
            f_end = datetime.strptime(e_str, "%Y%m%d")
        except (ValueError, IndexError):
            continue
        # strictly before this run's start → a prior period
        if f_end < start and (best_end is None or f_end > best_end):
            best_end = f_end
            best = f
    return best


def _snapshot(view):
    """The stored part of one aggregate view (with what it could not measure,
    so a later trend never reads a missing metric as a drop to 0)."""
    return {k: view.get(k) for k in ("stats", "charts", "multi_clauding",
                                      "unavailable_window_metrics",
                                      "partial_window_metrics")}


def write_history(kind, start, end, period, providers_present, combined, per_provider):
    kind_dir, metrics_path = history_paths(kind, start, end)
    os.makedirs(kind_dir, exist_ok=True)
    # Store a compact metrics snapshot (stats + chart keys) — enough for trends,
    # without the bulky per-session narrative text.
    snapshot = {
        "period": period,
        "providers_present": providers_present,
        "combined": _snapshot(combined),
        "per_provider": {p: _snapshot(v) for p, v in per_provider.items()},
        "written_at": datetime.now().isoformat(),
    }
    try:
        _atomic_write_json(metrics_path, snapshot)
    except OSError:
        return metrics_path, None
    return metrics_path, kind_dir


def already_generated(kind, start, end):
    """Idempotency check for the catch-up scheduler.

    A period counts as "already generated" if BOTH the rolling index.json has a
    series row for (kind, period_start, period_end) AND the period's HTML report
    file exists on disk. The series row is written by the collector; the HTML is
    written by the skill — requiring both means a half-finished run (collector ran
    but the agent never produced the report) is correctly treated as NOT done, so
    catch-up will retry it.

    Returns (is_done: bool, report_path: str|None).
    """
    kind_dir, _ = history_paths(kind, start, end)
    report_path = os.path.join(
        kind_dir,
        f"report-{kind}-{start.strftime('%Y%m%d')}_{end.strftime('%Y%m%d')}.html",
    )
    report_on_disk = os.path.exists(report_path)

    period_key = f"{kind}:{start.strftime('%Y%m%d')}_{end.strftime('%Y%m%d')}"
    in_index = False
    index_path = os.path.join(HISTORY_ROOT, "index.json")
    if os.path.exists(index_path):
        try:
            with open(index_path) as fh:
                idx = json.load(fh)
            in_index = any(
                r.get("period_key") == period_key
                for r in (idx.get("series", []) or [])
            )
        except (json.JSONDecodeError, OSError):
            in_index = False

    return (report_on_disk and in_index), (report_path if report_on_disk else None)


def update_index(kind, start, end, label, combined):
    """Maintain the single rolling index.json at the insights root.

    index.json is the WHOLE history trajectory in one small file — the only file
    the skill reads to see full-history trends, so read-cost stays ~constant as
    history grows. It holds:
      - "series": a headline-metric time series, one compact row per period/kind.
      - "action_ledger": the carry-forward action items (the skill appends/updates
        entries here; the collector only ensures the structure exists and records
        the latest headline values so the skill can mark items improved/closed).

    The collector does NOT invent action items (those come from the agent's
    analysis) — it guarantees the file exists, appends/updates this period's series
    row, and leaves the ledger for the skill to edit. This keeps the numeric series
    deterministic while the qualitative ledger stays the agent's job.
    """
    os.makedirs(HISTORY_ROOT, exist_ok=True)
    index_path = os.path.join(HISTORY_ROOT, "index.json")
    lock_path = os.path.join(HISTORY_ROOT, ".index.lock")

    st = combined["stats"]
    period_key = f"{kind}:{start.strftime('%Y%m%d')}_{end.strftime('%Y%m%d')}"
    row = {
        "period_key": period_key,
        "kind": kind,
        "label": label,
        "start": start.strftime("%Y-%m-%d"),
        "end": end.strftime("%Y-%m-%d"),
        "headline": {
            "total_sessions": st["total_sessions"],
            "total_messages": st["total_messages"],
            "active_days": st["active_days"],
            "msgs_per_day": st["msgs_per_day"],
            "achievement_rate": st["achievement_rate"],
            "median_response_time": st["median_response_time"],
            "total_duration_minutes": st["total_duration_minutes"],
            # null when no session measured tool errors (not "0 errors").
            "tool_error_total": None
            if combined["charts"].get("tool_error_categories") is None
            else sum(combined["charts"]["tool_error_categories"].values()),
        },
        "provider_mix": combined.get("provider_mix", {}),
    }

    try:
        with open(lock_path, "a+") as lock_fh:
            if fcntl is not None:
                fcntl.flock(lock_fh.fileno(), fcntl.LOCK_EX)
            try:
                index: Dict[str, Any] = {"series": [], "action_ledger": []}
                if os.path.exists(index_path):
                    try:
                        with open(index_path) as fh:
                            loaded = json.load(fh)
                        if isinstance(loaded, dict):
                            index["series"] = loaded.get("series", []) or []
                            index["action_ledger"] = loaded.get("action_ledger", []) or []
                    except (json.JSONDecodeError, OSError):
                        pass

                # replace any existing row for this exact period_key (idempotent re-runs)
                index["series"] = [
                    r for r in index["series"] if r.get("period_key") != period_key
                ]
                index["series"].append(row)
                index["series"].sort(
                    key=lambda r: (r.get("start", ""), r.get("kind", ""))
                )
                index["updated_at"] = datetime.now().isoformat()
                _atomic_write_json(index_path, index)
            finally:
                if fcntl is not None:
                    fcntl.flock(lock_fh.fileno(), fcntl.LOCK_UN)
    except OSError:
        return None
    return index_path


# ----------------------------------------------------------------------------- Otto-generated facets: compact extraction (--emit-unfaceted)
def _clip(text, limit=EXTRACT_MSG_CHARS):
    text = " ".join(str(text or "").split())
    return text if len(text) <= limit else text[: limit - 1] + "…"


class _UserMsgSampler:
    """Bounded, streaming sampler for user messages during facet extraction.

    Clips every message on read and keeps only first, last, and a fixed-size
    middle buffer so memory stays O(1) on long transcripts.
    """

    def __init__(self, cap=EXTRACT_MAX_REP_MESSAGES * 4):
        self.count = 0
        self.first = ""
        self.last = ""
        self._cap = max(1, cap)
        self._middle = []
        self._prev_clipped = None

    def add(self, text):
        if not isinstance(text, str):
            return
        stripped = text.strip()
        if not stripped:
            return
        clipped = _clip(stripped)
        self.count += 1
        if self.count == 1:
            self.first = clipped
            self.last = clipped
            return
        if self.count > 2 and self._prev_clipped is not None:
            mid_idx = self.count - 3
            if len(self._middle) < self._cap:
                self._middle.append((mid_idx, self._prev_clipped))
            else:
                # Deterministic stride compaction: keep evenly spaced samples.
                keep = self._middle[::2]
                keep.append((mid_idx, self._prev_clipped))
                self._middle = keep[-self._cap:]
        self._prev_clipped = clipped
        self.last = clipped

    def sample(self):
        if not self._middle:
            return []
        if len(self._middle) <= EXTRACT_MAX_REP_MESSAGES:
            return [m for _, m in self._middle]
        step = max(1, len(self._middle) // EXTRACT_MAX_REP_MESSAGES)
        return [
            self._middle[i][1]
            for i in range(0, len(self._middle), step)
        ][:EXTRACT_MAX_REP_MESSAGES]


def _extract_claude_transcript(path):
    """Compact, capped extraction from a Claude transcript for classification.

    Returns {first_user, last_user, sample_user[], tool_mix{}, user_msg_count,
    tool_call_count, tool_error_count, error_samples[], git_commits, git_pushes}.
    Caps everything (see EXTRACT_* constants) so it stays tiny — never the whole
    transcript.
    """
    user_msgs = _UserMsgSampler()
    tool_counts = defaultdict(int)
    tool_calls = 0
    tool_errors = 0
    error_samples = []
    git_commits = 0
    git_pushes = 0
    try:
        with open(path) as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                t = obj.get("type", "")
                msg = obj.get("message", {})
                if t == "user" and isinstance(msg, dict):
                    content = msg.get("content")
                    if isinstance(content, str):
                        user_msgs.add(content)
                    elif isinstance(content, list):
                        parts = [
                            b.get("text", "")
                            for b in content
                            if isinstance(b, dict) and b.get("type") == "text"
                        ]
                        results = [
                            b
                            for b in content
                            if isinstance(b, dict) and b.get("type") == "tool_result"
                        ]
                        for b in results:
                            if b.get("is_error"):
                                tool_errors += 1
                                if len(error_samples) < EXTRACT_MAX_ERRORS:
                                    snippet = b.get("content", "")
                                    if isinstance(snippet, list):
                                        snippet = " ".join(
                                            x.get("text", "")
                                            for x in snippet
                                            if isinstance(x, dict)
                                        )
                                    error_samples.append(_clip(snippet, 160))
                        if parts and not results:
                            user_msgs.add(" ".join(parts))
                elif t == "assistant" and isinstance(msg, dict):
                    for b in msg.get("content", []) or []:
                        if isinstance(b, dict) and b.get("type") == "tool_use":
                            name = b.get("name", "unknown")
                            if name.startswith("mcp__"):
                                name = name.split("__")[-1]
                            tool_counts[name] += 1
                            tool_calls += 1
                            if name == "Bash":
                                commits, pushes = git_ops(
                                    (b.get("input", {}) or {}).get("command", ""))
                                git_commits += commits
                                git_pushes += pushes
    except (IOError, OSError):
        return None
    return _build_extract(
        user_msgs, tool_counts, tool_calls, tool_errors, error_samples,
        git_commits, git_pushes,
    )


def _extract_codex_transcript(path):
    """Compact, capped extraction from a Codex rollout transcript."""
    user_msgs = _UserMsgSampler()
    tool_counts = defaultdict(int)
    tool_calls = 0
    git_commits = 0
    git_pushes = 0
    try:
        with open(path) as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                outer = obj.get("type")
                payload = obj.get("payload", {})
                if not isinstance(payload, dict):
                    continue
                ptype = payload.get("type")
                if outer == "event_msg" and ptype == "user_message":
                    user_msgs.add(payload.get("message", ""))
                elif outer == "response_item" and ptype in (
                    "function_call", "custom_tool_call",
                ):
                    name = payload.get("name", "unknown") or "unknown"
                    tool_counts[name] += 1
                    tool_calls += 1
                    commits, pushes = git_ops(payload.get("arguments", ""))
                    git_commits += commits
                    git_pushes += pushes
    except (IOError, OSError):
        return None
    return _build_extract(
        user_msgs, tool_counts, tool_calls, 0, [], git_commits, git_pushes,
    )


def _extract_generic_transcript(path):
    """Compact extraction from an unknown (agy) transcript — best effort."""
    user_msgs = _UserMsgSampler()
    tool_counts = defaultdict(int)
    tool_calls = 0
    try:
        with open(path) as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    obj = json.loads(line)
                except json.JSONDecodeError:
                    continue
                payload = obj.get("payload", {})
                if not isinstance(payload, dict):
                    payload = {}
                ptype = payload.get("type")
                otype = obj.get("type", "")
                role = obj.get("role") or payload.get("role")
                if (
                    role == "user"
                    or "user_message" in str(ptype)
                    or otype == "user"
                ):
                    m = (
                        payload.get("message")
                        or obj.get("text")
                        or obj.get("display")
                        or ""
                    )
                    user_msgs.add(m)
                if "tool" in str(ptype or "").lower():
                    name = payload.get("name")
                    if name:
                        tool_counts[name] += 1
                        tool_calls += 1
    except (IOError, OSError):
        return None
    return _build_extract(user_msgs, tool_counts, tool_calls, 0, [], 0, 0)


def _build_extract(user_msgs, tool_counts, tool_calls, tool_errors,
                   error_samples, git_commits, git_pushes):
    """Assemble the small, capped extraction dict shared by all providers."""
    if isinstance(user_msgs, _UserMsgSampler):
        first_user = user_msgs.first
        last_user = user_msgs.last
        sample = user_msgs.sample()
        user_msg_count = user_msgs.count
    else:
        first_user = _clip(user_msgs[0]) if user_msgs else ""
        last_user = _clip(user_msgs[-1]) if user_msgs else ""
        middle = user_msgs[1:-1] if len(user_msgs) > 2 else []
        sample = []
        if middle:
            step = max(1, len(middle) // EXTRACT_MAX_REP_MESSAGES)
            for i in range(0, len(middle), step):
                sample.append(_clip(middle[i]))
                if len(sample) >= EXTRACT_MAX_REP_MESSAGES:
                    break
        user_msg_count = len(user_msgs)
    tool_mix = dict(
        sorted(tool_counts.items(), key=lambda x: -x[1])[:EXTRACT_MAX_TOOLS]
    )
    return {
        "first_user": first_user,
        "last_user": last_user,
        "sample_user": sample,
        "user_msg_count": user_msg_count,
        "tool_mix": tool_mix,
        "tool_call_count": tool_calls,
        "tool_error_count": tool_errors,
        "error_samples": error_samples,
        "git_commits": git_commits,
        "git_pushes": git_pushes,
    }


def _extract_for_provider(provider, path):
    if not path or not os.path.exists(path):
        return None
    if provider == "claude":
        return _extract_claude_transcript(path)
    if provider == "codex":
        return _extract_codex_transcript(path)
    return _extract_generic_transcript(path)


def emit_unfaceted(by_provider, period, extra_facets_dir, cap):
    """Build the --emit-unfaceted payload: the in-window sessions that have NO facet
    (neither a real Claude facet nor an already-cached Otto-generated one), each with
    a small capped transcript extraction for the agent to classify.

    Sessions are sorted newest-first and capped at `cap`; any beyond the cap are
    reported in `left_unclassified` so the agent can note them (and they'll be picked
    up on a future run). Idempotent: a session already carrying a (real or cached)
    facet is skipped, so it's never reclassified.
    """
    cache_dir = extra_facets_dir or GENERATED_FACETS_ROOT
    candidates = []
    skipped_with_facet = 0
    for provider, sessions in by_provider.items():
        for s in sessions:
            sid = s["meta"].get("session_id")
            # already has a facet (real Claude facet merged in collect_*, OR a
            # cached generated one) → never reclassify
            if s.get("facet"):
                skipped_with_facet += 1
                continue
            if _load_generated_facet(cache_dir, provider, sid):
                skipped_with_facet += 1
                continue
            candidates.append((provider, s))

    # newest first (by session date)
    candidates.sort(key=lambda ps: ps[1].get("date", ""), reverse=True)
    chosen = candidates[:cap]
    left = candidates[cap:]

    items = []
    for provider, s in chosen:
        meta = s["meta"]
        extraction = _extract_for_provider(
            provider, meta.get("transcript_path")
        )
        items.append({
            "provider": provider,
            "session_id": meta.get("session_id"),
            "date": s.get("date"),
            "project": str(meta.get("project_path", "unknown")).split("/")[-1],
            "duration_minutes": meta.get("duration_minutes", 0),
            "user_message_count": meta.get("user_message_count", 0),
            "cache_path": os.path.join(
                cache_dir, provider, str(meta.get("session_id")) + ".json"
            ),
            "transcript_available": bool(extraction),
            "extraction": extraction or {},
        })

    return {
        "period": period,
        "cache_dir": cache_dir,
        "cap": cap,
        "facet_shape": [
            "goal_categories", "friction_counts", "outcome", "primary_success",
            "session_type", "brief_summary", "claude_helpfulness",
        ],
        "counts": {
            "unfaceted_total": len(candidates),
            "emitted": len(items),
            "left_unclassified": len(left),
            "already_faceted_skipped": skipped_with_facet,
        },
        "left_unclassified": [
            {"provider": p, "session_id": s["meta"].get("session_id"),
             "date": s.get("date")}
            for p, s in left
        ],
        "unfaceted_sessions": items,
    }


# ----------------------------------------------------------------------------- main
def main():
    ap = argparse.ArgumentParser(description="Multi-provider insights collector")
    ap.add_argument("days_back", nargs="?", type=int, default=None,
                    help="back-compat: number of days back (default 7)")
    ap.add_argument("--period", choices=["day", "week", "month"],
                    help="named period; week is Mon-Sun, month is calendar month")
    ap.add_argument("--offset", type=int, default=0,
                    help="periods back: 1 = the PREVIOUS day/week/month")
    ap.add_argument("--as-of", type=lambda value: datetime.strptime(value, "%Y-%m-%d").strftime("%Y-%m-%d"),
                    help="freeze the reference calendar date YYYY-MM-DD for named periods")
    ap.add_argument("--start", help="explicit start date YYYY-MM-DD (inclusive)")
    ap.add_argument("--end", help="explicit end date YYYY-MM-DD (inclusive)")
    ap.add_argument("--no-history", action="store_true",
                    help="do not write this run's metrics to the history dir")
    ap.add_argument("--force", action="store_true",
                    help="regenerate even if this period was already generated "
                         "(idempotency override for the catch-up scheduler)")
    ap.add_argument("--extra-facets-dir",
                    help="merge Otto-generated (cached) facets from this dir "
                         "(<dir>/<provider>/<session_id>.json). Real Claude facets "
                         "always win; generated facets only fill gaps. Defaults to "
                         "the Otto facets cache when --emit-unfaceted is used.")
    ap.add_argument("--emit-unfaceted", action="store_true",
                    help="instead of the full report, list the in-window sessions "
                         "WITHOUT a facet, each with a small capped transcript "
                         "extraction for the agent to classify and cache. Step 1 of "
                         "the 'Generate missing facets' flow (see SKILL.md).")
    ap.add_argument("--emit-cap", type=int, default=DEFAULT_EMIT_CAP,
                    help=f"max unfaceted sessions to emit per run "
                         f"(newest first; default {DEFAULT_EMIT_CAP}). The rest are "
                         f"reported as left_unclassified to bound classification cost.")
    args = ap.parse_args()

    extra_facets_dir = (
        os.path.expanduser(args.extra_facets_dir)
        if args.extra_facets_dir else None
    )

    kind, start, end, label = resolve_window(args)

    # --- collect every provider (each is isolated; a failure in one never blocks others)
    by_provider = {}
    failed_providers = []
    for name, fn in (("claude", collect_claude), ("codex", collect_codex),
                     ("agy", collect_agy)):
        try:
            by_provider[name] = fn(start, end, extra_facets_dir)
        except Exception as e:  # never let one provider crash the whole run
            sys.stderr.write(f"[insights] {name} collector failed: {e}\n")
            by_provider[name] = []
            failed_providers.append(name)

    all_sessions = [s for lst in by_provider.values() for s in lst]
    providers_present = [p for p, lst in by_provider.items() if lst]

    period_block = {
        "kind": kind, "start": start.strftime("%Y-%m-%d"),
        "end": end.strftime("%Y-%m-%d"), "label": label,
        "offset": args.offset or 0,
    }

    if failed_providers:
        print(json.dumps({
            "error": "Could not collect activity for " + ", ".join(failed_providers),
            "collection_failed": True,
            "period": period_block,
            "providers_present": providers_present,
        }))
        raise SystemExit(1)

    if not all_sessions:
        print(json.dumps({
            "message": f"No sessions found for {label} "
                     f"({start.date()}..{end.date()}) in any provider "
                     f"(claude/codex/agy).",
            "no_activity": True,
            "period": period_block,
            "providers_present": [],
        }))
        return

    # --- Otto-generated facets, step 1: emit the in-window sessions lacking a facet
    #     with a compact capped extraction for the agent to classify + cache.
    if args.emit_unfaceted:
        print(json.dumps(
            emit_unfaceted(by_provider, period_block, extra_facets_dir,
                           max(args.emit_cap, 0)),
            indent=2,
        ))
        return

    # --- per-provider notes / depth
    notes = {
        "claude": "Full signal: rich facets (goals, friction, outcomes, summaries).",
        "codex": "Basic signal: codex has NO facets — quantitative/behavioral only "
                 "(message counts, durations, tools, hour-of-day). No narrative "
                 "outcome/friction analysis is available for codex.",
        "agy": "Basic signal: Antigravity (agy) transcript path is not yet confirmed; "
               "parsed via the pluggable adapter. No facets.",
    }
    depths = {"claude": "full", "codex": "basic", "agy": "basic"}

    per_provider = {}
    for name in ("claude", "codex", "agy"):
        sess = by_provider[name]
        if sess:
            per_provider[name] = aggregate(
                sess, name, depths[name], notes[name], start, end
            )
        else:
            note = (notes[name] + " (no sessions found this period.)")
            if name == "agy":
                note = ("No Antigravity (agy) sessions found. The transcript path is not "
                        "confirmed in this codebase — adapter probed candidate "
                        "locations and found nothing. See references/data-and-history.md.")
            per_provider[name] = empty_aggregate(name, depths[name], note)

    # --- combined view (all providers together)
    combined = aggregate(
        all_sessions, "combined", "mixed",
        "All providers combined. Facet-derived sections reflect claude sessions "
        "only (codex/agy contribute volume, tools, timing, hours).",
        start, end,
    )
    # tag combined provider mix for the report
    combined["provider_mix"] = {
        p: len(lst) for p, lst in by_provider.items() if lst
    }

    # --- history: write this run, locate previous comparable period
    kind_dir = history_paths(kind, start, end)[0]
    summary_target = os.path.join(
        kind_dir,
        f"summary-{kind}-{start.strftime('%Y%m%d')}_{end.strftime('%Y%m%d')}.md",
    )
    report_target = os.path.join(
        kind_dir,
        f"report-{kind}-{start.strftime('%Y%m%d')}_{end.strftime('%Y%m%d')}.html",
    )
    is_done, existing_report = already_generated(kind, start, end)
    history_block = {
        "kind": kind,
        "history_dir": kind_dir,
        "metrics_path": None,          # written by THIS script (numbers)
        "previous_metrics_path": None, # prior comparable period's metrics (read for trend)
        "index_path": os.path.join(HISTORY_ROOT, "index.json"),
        "summary_target": summary_target,  # the skill writes the ≤10-sentence summary here
        "report_target": report_target,    # the skill writes the full HTML here (human-only)
        "previous_summary_path": None,
        # idempotency for the catch-up scheduler: True if this exact period was
        # already fully generated (index row + HTML on disk).
        "already_generated": is_done and not args.force,
        "existing_report_path": existing_report,
        "force": bool(args.force),
    }
    prev = find_previous_metrics(kind, start)
    history_block["previous_metrics_path"] = prev
    if prev:
        cand = os.path.join(
            os.path.dirname(prev),
            os.path.basename(prev).replace("metrics-", "summary-").replace(
                ".json", ".md"),
        )
        if os.path.exists(cand):
            history_block["previous_summary_path"] = cand
    if not args.no_history and kind != "adhoc":
        metrics_path, _ = write_history(
            kind, start, end,
            {"kind": kind, "start": start.strftime("%Y-%m-%d"),
             "end": end.strftime("%Y-%m-%d"), "label": label,
             "offset": args.offset or 0},
            providers_present, combined, per_provider,
        )
        history_block["metrics_path"] = metrics_path
        history_block["index_path"] = update_index(
            kind, start, end, label, combined) or history_block["index_path"]
    elif kind == "adhoc":
        history_block["note"] = ("adhoc/explicit ranges are not stored to history "
                                 "by default (use --period for trend tracking).")

    result = {
        "period": {
            "kind": kind,
            "start": start.strftime("%Y-%m-%d"),
            "end": end.strftime("%Y-%m-%d"),
            "label": label,
            "offset": args.offset or 0,
            "run_id": uuid.uuid4().hex[:8],
        },
        "providers_present": providers_present,
        "combined": combined,
        "per_provider": per_provider,
        "history": history_block,
    }
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
