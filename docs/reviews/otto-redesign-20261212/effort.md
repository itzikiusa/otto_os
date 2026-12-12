# Model, reasoning and login

## P0 · What actually runs

- [x] The original picker ended at Extra High. The installed Codex catalog listed Max, Ultra and Persistent for GPT-6.3-Astra. The UI omitted Persistent and the Codex driver rejected all three. The picker now intersects the model's levels with the driver capabilities. A named Codex login uses its own cached catalog through the owner-scoped `GET /auth/provider-accounts/{id}/models`. An empty catalog offers Default or a custom ID with no invented Persistent option.
- [x] A draft distinguishes inheritance from an explicit reset. Missing or null effort inherits the current level. An empty string clears the pin. A model change clears incompatible inherited effort. Invalid explicit reasoning choices surface as errors and can no longer trigger a silent second create at another level.
- [x] Codex Plan mode could reuse its launch model after a live model switch. It now uses the requested model or the thread's latest model and copies the selected effort into collaboration settings. A changed effort waits for a new turn when the steering protocol cannot carry it.
- [x] A delayed account list could clear a saved profile before Send. The composer keeps the ID while loading. A person changing login resets the model and reasoning selection. An explicit provider handoff states that it uses the destination provider's own login and removes the previous account ID. A failed handoff restores it. Start a separate thread to select a different named profile.

## P1 · Selecting and inspecting the model

- [x] **Settings → Agent accounts** shows the registered agents, reported runtime features, models and levels. The Codex and Claude Code sections reuse New Session's native login and **Check sign-in** actions. CLI availability and authentication are separate. Administrative provider registration stays in **Settings → Providers**.
- [x] On touch devices the picker follows the visible browser area. The model list and short-screen fallback scroll independently. The regression caught a tablet-only keyboard overlap after the phone case passed. Portrait and landscape tablets now keep the same sheet throughout typing.
- [x] `/model` and `/effort` open the active thread's picker. `/effort persistent` applies locally when supported. Search accepts arrows and Enter. Escape clears search, then closes the picker and restores the chip's focus. The selected option now matches the checkmark for screen readers.
- [x] Showing a long model list used to scan the whole list for each row. It now builds one index. A terminal model switch writes an incompatible effort reset in the same session patch so a single choice needs at most one restart.

## Verification

| Layer | Evidence |
| --- | --- |
| Scoped Rust | `cargo test -j 2 -p otto-agent-protocol -p otto-sessions --lib effort` passed 16 tests. The runtime fixture recorded Astra Persistent, queued Sol Max, Astra Ultra, process exit and resume, explicit profile default and Sol with default effort. It also checked an invalid request and an incompatible inherited pin. A separate driver fixture inspected emitted `turn/start` and Plan-mode parameters. |
| Scoped UI | 191 tests in 15 unit files passed. These include the old-daemon error path, slash handling, draft persistence, provider switching, settings registration, IDE state and a single terminal configuration request. |
| Browser | Both cases in `ui/e2e/threads-effort-mobile.spec.ts` passed across nine WebKit and Chromium device profiles. They verify actual taps after shrinking and panning the visual viewport, no outbound prompt for local effort commands, explicit default on Send, profile-specific settings, and switching between Work and Personal in a new thread. |

A separate keyboard-only desktop run passed in Chromium and WebKit. It opened `/model`, picked Sol with search and Enter, cleared search and restored focus with two Escapes, refused Persistent for Sol, accepted Max and observed zero outgoing agent prompts.

The browser run used Vite with mock accounts, simulated browser controls and keyboard dimensions. The Rust tests used local fixtures. Real subscription sign-in, token refresh, physical keyboards and live model execution were outside these checks. The additional owner, handoff persistence and rollback regressions were added after the scoped Rust run. Their results belong to the integration gate. The scoped checks did not exercise a live peer, queue Edit after reconnect or a native goal continuation.

| Light | Dark |
| --- | --- |
| ![Reasoning picker on iPhone SE](effort-picker-light.png) | ![Dark reasoning picker on iPhone SE](effort-picker-dark.png) |
| ![Agent accounts on iPhone SE](effort-accounts-light.png) | ![Dark agent accounts on iPhone SE](effort-accounts-dark.png) |
