# Closure states and severity (live targets)

Used by every pentest lane and by the Triage step of a Security Review run.
Adapted from Strix's counterevidence, severity-calibration and fix-verification
modules (usestrix/strix, Apache-2.0, see `NOTICE`). For static findings without
targets, `references/severity-and-evidence.md` is the ladder.

## Closure states

Every candidate ends in exactly one state, because the report has to say what
was proved, what was disproved and what is still unknown.

| Closure state | What it needs | Triage verdict | Flow status |
| --- | --- | --- | --- |
| **Confirmed** | Reproduction request ids that show the weakness (for example: `req-12` as playerA returns order 41, `req-13` as playerB returns the same order body), **or** a complete source trace: source → missing control → sink → impact, each with file:line | `confirmed` | `verified` |
| **Ruled out** | The named control at file:line that runs on this path, or a reproduction showing the control works (`req-14`: playerB gets 404) | `dismissed` + the control | `refuted` |
| **Open proof gap** | What was shown, what is missing, and the one step that would close it (an account with a second tenant, unsafe methods on, a route the budget did not reach) | `questionable` + the gap | `unverified` |

"Moved on", "probably fine" and "could not test" are not states. "Could not
test" becomes an open proof gap that names why.

## Counterevidence before confirming

Before calling a candidate confirmed, look for the reason it might not be one:

- **A control upstream.** Middleware, a group guard, a repository-level
  `WHERE owner = ?`, a gateway or WAF rule. Read the registration order.
- **Public by design.** A D5 route answering 2xx without a credential may be a
  public catalogue or health route; check the route's purpose and the data in
  the response before calling it broken authentication.
- **Same body, different meaning.** A D6 "same body for both accounts" is a
  BOLA only when the body holds the owner's private data; shared reference data
  is the same for everyone.
- **Expected behaviours.** The target's `expected` list (for example
  `HEAD → 405` from a session guard) is by design; do not report it.
- **Environment artefacts.** A staging-only debug route, a test account with
  extra rights. Report them, rated for staging, and say so.

## Severity calibration

Rate the weakness that was proved, not the worst chain imagined. Each
precondition an attacker needs moves the rating down one step; say which.

| Security severity | Flow severity | Proved weakness (examples) |
| --- | --- | --- |
| **critical** | blocker | Token forgery accepted (`alg: none`, stripped signature); read or write of any account's data by changing an ID; authentication bypass on a sensitive route; injection with data access |
| **high** | blocker | IDOR on personal or financial data limited to one tenant; player token reaching operator functions; reflected-origin CORS with credentials on authenticated data; a live committed secret |
| **medium** | major | Enumeration oracle on login; token not revoked on logout; SSRF confirmed from source with a partial allow-list; verbose errors exposing internals on an authenticated route |
| **low** | minor | Missing security header on a browser-facing route; long token lifetime with revocation working; stack trace on an unauthenticated 404 |
| **info** | note | Missing header on an API-only host; version banner; observations without a proved weakness |

A missing header on an API that no browser renders is usually dismissed, not
rated low.

## Triage step (verdicts)

The skeptic triages every finding, deterministic and agent alike:

1. Read the claim, the source trace and the request records it cites.
2. Re-run the reproduction through `otto.security_request` when it is cheap
   (one to three requests); cite your own request ids.
3. Apply the counterevidence list above.
4. Give the verdict, a one-paragraph reason, the evidence ids and the
   calibrated severity.

## Fix verification

When the run's fix loop is on, a confirmed finding is fixed only when its
original reproduction, replayed after the fix, now fails **for the expected
reason** (403 from the new ownership check, not a 500 or a changed route), and
the owner's own request still succeeds. Cite both request ids. A reproduction
that can no longer run (route renamed, account gone) leaves the finding open.

## Report

Per target: verdict counts by severity; each confirmed finding with its
reproduction request ids or source trace; each questionable one with its open
proof gap; each dismissed one with the named control; and the lanes that were
declined, with the provider that declined them.
