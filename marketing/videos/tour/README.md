# Otto product tour film

One music-led film (3:00, 1920×1080, 30 fps, H.264 + AAC) that walks through
every main area of the app, chaptered by sidebar section, and leads with what
the release brings (edition 20261128: Otto 0.7.0). The Help →
Walkthroughs page plays it from `ui/src/lib/walkthroughs/film.json`.

The edit is cut to its own score. The score runs at 120 BPM, so a beat is
exactly 15 frames and a bar is 60. Every chapter starts on a bar line, and every
cut, camera move and callout lands on a beat. Chapter starts get a fill and a
crash in the music. Section starts get a riser and an impact, and the visuals
answer with a soft light ring and a kinetic title.

Everything here is self-contained: its own `package.json`, footage captured from
the **current** UI, an original score synthesized from code, and short captions.
No samples or commercial music are used.

```
script/chapters.json      the edit plan: chapters → Help sections, length in bars, music sections, captions (edit this first)
scripts/timing.mjs        chapters.json → src/generated/timing.json + otto-tour-<edition>.vtt (bar grid)
scripts/soundtrack.mjs    the score + UI accents, arranged from timing.json → public/audio/
scripts/capture.mjs       isolated daemon + demo DBs + seed + Playwright → public/capture/
scripts/capture-agent-debug.mjs an agent debugging a real Go service (real delve, MariaDB, Redis) + DB Watch → public/capture/dbg/
scripts/agent-debug/film.ts  the film's test, appended to the helpers of ui/e2e/desktop-ide-agent-debug-real.spec.ts
scripts/capture-workflows.mjs Workflows on the fake agents (real runs on the isolated e2e daemon) → public/capture/wf/
scripts/workflows/film.spec.ts the film's Workflows test, on ui/e2e/workflowsFixture.ts
scripts/capture-rooms.mjs genuine two-person Rooms footage → public/capture/rooms/
scripts/reuse-rooms.mjs   the same genuine Rooms clips, cut from the published (hash-checked) capture
scripts/lib/demo-codex.mjs scripted `codex app-server` for Threads / Personal Agents on the structured runtime
scripts/lib/demo-claude.mjs scripted stream-json `claude` for Council seats, the judge, child threads and the IDE agent dock
scripts/lib/demo-ledger.mjs the fictional multi-language project (Python, Go, TypeScript) the IDE chapter opens
scripts/lib/demo-ide.mjs  the 0.7.0 IDE projects: Zig suites (Debug All Tests, Trust project…), Kotlin / C# / Vue / C++ files, a notebook on a real ipykernel
scripts/lib/stack.mjs     the isolated stack, incl. the fictional tailnet for Phone access
scripts/lib/shots.mjs     the shot list (routes, clicks, stills, flow clips)
scripts/render.mjs        Remotion render → loudnorm → poster → out/film.candidate.json
scripts/validate.mjs      checks the candidate (media, chapters, captions, loudness, Rooms provenance)
scripts/activate.mjs      points the app at the candidate (only after the assets are published)
src/                      the Remotion compositions (Tour, Poster) and the shot specs (src/scenes.ts)
```

## The score

`node scripts/soundtrack.mjs` writes `public/audio/music.wav`. The score is
electronic pop in D major at 120 BPM. It uses an uplifting vi–IV–I–V loop (Bm G D A)
and is arranged from the edit's music sections in `chapters.json`:

| Section | Chapters | What plays |
|---|---|---|
| Intro build | Meet Otto | The filter opens on a supersaw pad, the pluck arp comes in, then the kick from bar 3, a snare roll, a riser and half a beat of silence |
| Drop / chorus | Home → Threads (incl. One sidebar system) | Four-on-the-floor kick, clap with a short room, swung 16th hats with open off-beats, pumping 8th bass, side-chained pad, arp and the lead hook. The last 4 bars are a post-chorus. |
| Verse | Workflows, Personal Agents | Lighter hats, a syncopated bass, a darker pad and a prominent arp, with the hook's figure answered on the pluck |
| Chorus | IDE (Beta), Languages and trust, Debug All Tests, Jupyter notebooks, Security scans | Riser and impact in, then the hook again. The last 4 bars are a post-chorus. |
| Verse | Debug with an agent → Database Explorer | As the first verse |
| Breakdown | Connections and cloud, Insights and Usage | Drums out, a resonant pad sweep, the hook on the pluck, then a 2-bar riser and snare roll |
| Final chorus | On your phone, Updates | Full energy, with the hook harmonised a third below |
| Outro | Everywhere | vi–IV–V resolves to I under the logo lockup, followed by a tonic hit and the hook's tag. The track then rings out. |

Sound design (all in code):

- polyBLEP saws, which suppress aliasing
- a 7-voice supersaw pad through a resonant state-variable filter
- a side-chain pump from the kick
- a filtered-saw pluck arp with a dotted-8th ping-pong delay
- a detuned saw lead whose 3+3+2 hook recurs in every chorus
- a layered kick (pitched body, click and saturation, so it reads on laptop speakers) and 808-style metallic hats
- a Freeverb hall on a high-passed send

The master high-passes at 34 Hz. No fundamental sits below 43 Hz. The mix keeps
its weight in the mids, where the hook, arp and bass harmonics sit. A two-pass
**linear** loudnorm to −16 LUFS keeps the section contrast: the intro builds
from about −25 to −20 dB RMS, the choruses sit near −17, the verses near −19 and
the breakdown near −24. The UI accents (`sfx-tick` and the rest) are tuned to
the key.

To check the score objectively without listening:

```bash
ffmpeg -i public/audio/music.wav -lavfi showspectrumpic=s=1400x600:scale=log:fscale=log:legend=1 /tmp/spec.png
ffmpeg -hide_banner -nostats -i public/audio/music.wav -af ebur128=peak=true -f null - 2>&1 | tail -12
```

## The picture

- **Opening (4 bars).** "Your agents. Your repos. Your data. Your
  infrastructure." lands one word every two beats, each with its screen. On
  bar 3 the screens rush into a wall and "One home." appears. On bar 4 the logo
  slams in. The camera then zooms through the logo onto the drop.
- **Chapters.** On the downbeat, a kinetic title (the group plus the words
  rising from masks) holds for about 1.5 beats. It then docks into a header
  band above the window. Its second line follows the shot on screen. A
  progress rail, top right, fills chapter by chapter in the sidebar group
  colours.
- **Shots** are 2–8 beats long. Cuts rotate through whip-pan (with motion
  blur), push and diagonal wipe. Chapter changes zoom through to the next
  window. The camera springs to each key: zoom to a callout, then a slow drift.
  Callouts pulse with the beat. Highlight rings glow around a region.
- **Backdrop.** Drifting light fields in the chapter's group colours, taken
  from `tokens.css` (`--accent` and `--cat-*`). It has a soft ring on each
  chapter downbeat and a gentle on-beat lift in the choruses. There is no
  flashing.
- **Montages.** Connections and cloud is quick cuts, one every two beats,
  each with a glass name card.
- **Rooms** (editions up to 20261126) used five genuine room clips. Edition
  20261128 has no Rooms chapter: that footage predates the 0.7.0 sidebars,
  and the film shows only the UI as it is.
- **Outro.** Snip, Slack & Telegram and the phone view land on successive beats.
  The logo, the line and "Download Otto for macOS" arrive on the tonic hit.

## Prerequisites

- ffmpeg on PATH (or set `FFMPEG`).
- A daemon binary built from this tree: `cargo build -p ottod` (or point
  `OTTO_E2E_BIN` at an existing one).
- The production UI build: `cd ui && npm run build` (→ `ui/dist`).
- A local `clickhouse` binary (optional; `~/.local/bin/clickhouse` or
  `OTTO_TOUR_CLICKHOUSE`) for the Database Explorer chapter: the capture
  starts a throwaway ClickHouse server on its own temp dir and 127.0.0.1:18911,
  loads the fictional storefront and stops it at the end
  (`OTTO_TOUR_NO_CLICKHOUSE=1` skips it).
- For the IDE chapter: `python3` and `pytest`, plus `pyright` and
  `typescript-language-server` for the hover and the diagnostic, on `PATH`.
- Docker (optional) for the other demo databases. The capture uses local images
  `mariadb:11.8.4`, `mongo:8.2` and `redpandadata/redpanda:v24.2.7`. It skips
  any image that isn't present, and the chapters that need it look emptier.
- `npm install` in this folder. This installs Remotion, which downloads its own
  headless Chrome on first render. It also installs Playwright 1.63, which reuses
  the Chromium in `~/Library/Caches/ms-playwright`.
- **Rooms only.** A local whisper.cpp binary and multilingual model, macOS `say`,
  the UI's installed Playwright, and `CODEX_HOME` pointing to a signed-in Codex
  subscription. Alternatively, reuse an existing genuine capture (see below).

## Producing the film: one heavy sequence

Run these one at a time; each is CPU-bound. `nice` keeps the Mac responsive.

```bash
cd marketing/videos/tour

# 1. Footage from the current UI (isolated daemon on its own port; never touches :7700).
#    Give it a TMPDIR with no symlink in its path (not /var or /tmp: the IDE keeps
#    /var/… roots while its language-server trust check resolves /private/var/…),
#    and a PATH holding only the tools below. The 0.7.0 IDE chapters also want
#    OTTO_TOUR_UV + OTTO_TOUR_PYTHON (the notebook's .venv), OTTO_TOUR_ZIG_HOME
#    (a Zig 0.16 the engine project builds with) and OTTO_TOUR_ZLS (its zls).
TMPDIR=/Users/Shared/otto-tour-tmp/ OTTO_E2E_BIN=/path/to/ottod OTTO_E2E_PORT=7811 OTTO_E2E_PW_PORT=5211 \
  nice -n 10 node scripts/capture.mjs
node scripts/contact.mjs public/capture            # optional: contact sheets in .cache/cs/ to eyeball

# 1b. Agent debugging + DB Watch (needs dlv, Go and Docker with mariadb:11.8.9 and redis:7-alpine;
#     an ottod built with the test-util feature, as the e2e uses).
OTTO_E2E_BIN=/path/to/ottod OTTO_E2E_GO_DIR=/dir/with/dlv \
  nice -n 10 node scripts/capture-agent-debug.mjs

# 1c. Workflows: real runs acted out by the build's fake agents (otto-fake-claude,
#     -codex, -agent next to OTTO_E2E_BIN), never a real agent CLI.
#     TMPDIR outside /var/folders (the prompts on screen name it; /var/folders/… is hidden).
TMPDIR=/private/tmp/acme-wf/ OTTO_E2E_BIN=/path/to/ottod nice -n 10 node scripts/capture-workflows.mjs

# 2. Rooms footage: re-capture, OR reuse a previous genuine capture verbatim.
OTTO_E2E_BIN=/path/to/ottod OTTO_E2E_PORT=7831 OTTO_E2E_PW_PORT=5231 \
OTTO_TOUR_WHISPER=/path/to/whisper-cli OTTO_TOUR_WHISPER_MODEL=/path/to/ggml-small.bin \
  nice -n 10 node scripts/capture-rooms.mjs
#   (only for an edit with a Rooms chapter; or: cp -R <checkout>/marketing/videos/tour/public/capture/rooms public/capture/)
#   (or, with no raw clips anywhere: node scripts/reuse-rooms.mjs — cuts them out of
#    the published otto-tour-rooms-20260928.mp4, refusing any file whose SHA-256
#    differs from script/rooms-validation.md; validate.mjs checks that hash)

# 3. Timeline and score (seconds, light).
node scripts/timing.mjs
nice -n 10 node scripts/soundtrack.mjs

# 4. Check a few frames, then render (concurrency ≤ 4).
nice -n 10 node scripts/render.mjs --stills 120,262,900,3500,4060
nice -n 10 node scripts/render.mjs --concurrency 3

# 5. Verify the candidate.
node scripts/validate.mjs
```

`render.mjs` writes these to `out/`:

- `otto-tour-<edition>.mp4`, with a two-pass loudnorm to −16 LUFS and −1.5 dBTP
  and the video stream copied
- `otto-tour-<edition>-poster.jpg`
- `otto-tour-<edition>.vtt`
- `film.candidate.json`

The active app manifest is **not** touched.

To iterate on one capture without reseeding each time:

```bash
node scripts/capture.mjs --serve          # bring up + seed, keep running
node scripts/capture.mjs --attach --only db-builder,browser
```

`npx remotion studio src/index.ts` previews the edit interactively.

## Publish (after the owner approves)

`out/`, `public/capture/` and `public/audio/` are git-ignored. The mp4, poster
and captions are published as assets of the `walkthroughs` GitHub release:

```bash
gh release upload walkthroughs out/otto-tour-<edition>.mp4 out/otto-tour-<edition>-poster.jpg out/otto-tour-<edition>.vtt
node scripts/activate.mjs   # → ui/src/lib/walkthroughs/film.json + the bundled .vtt; commit both
```

Captions are bundled next to `film.json` because release assets are served
without CORS headers. `TourFilm` resolves the VTT by the manifest's `captions`
basename.

## Editing the film

- **Timing.** Change a chapter's `bars` in `script/chapters.json`, then run
  `timing.mjs`. Next, make that chapter's shots in `src/scenes.ts` add up to
  `bars × 4` beats; `layout()` refuses a mismatch. Finally re-run
  `soundtrack.mjs`, which re-arranges itself to the new chapter starts.
- **Music sections.** The `music` key on a chapter starts a section there:
  `intro`, `chorus`, `verse`, `breakdown`, `final` or `outro`. Keep sections a
  multiple of 4 bars so the chord loop lands.
- **Captions.** These are the `captions` lines in `chapters.json`. They are
  split evenly across the chapter, or by `captionBeats`.
- **What's on screen.** Edit `src/scenes.ts`. Each shot has a length in
  `beats` and may have any of these:
  - camera keys `{b, x, y, z}`, in beats and normalized footage coordinates
  - `callouts` and `highlights` from beat `b` to `until`
  - a header `label`
  - a montage `card`
  - an optional `transition` (`whip`, `push` or `wipe`)
- **After a UI change.** Re-run the capture, then render.

## Runtime threads and Phone access: what is staged

- **Threads, Council and Personal Agents** run on the real structured
  runtime, the real Codex and Claude drivers and the production UI. Only the
  agent processes are stand-ins: `scripts/lib/demo-codex.mjs` speaks the
  `codex app-server` wire protocol and `scripts/lib/demo-claude.mjs` the
  Claude Agent SDK's stream-json protocol. They stream scripted turns (plan,
  commands, a file change, a test run, an inline approval, an
  `otto.slack_digest` tool call, a Council seat's answer, the judge's
  synthesis, a child thread's review, the IDE agent dock's proposal) and
  report fictional plan windows for Usage → Remaining. No account or network
  is used. OpenCode, pi and Muse are listed in the agent picker through
  `--version`-only stand-ins.
- **IDE (Beta)** opens `~/Code/acme-ledger` in the capture's temp HOME
  (`scripts/lib/demo-ledger.mjs`): one commit plus an uncommitted change for
  the git gutter. The language servers (pyright, typescript-language-server),
  pytest and the Python debugger are the real ones found on `PATH`; the
  project root's temp path is hidden in the tree. The IDE shot runs last,
  because its agent chat is a thread the Threads shots would otherwise show.
- **Phone access** pairs through the daemon's real pairing routes and its real
  tailnet-only peer check. The tailnet is fictional: `OTTO_TAILSCALE_CLI`
  points the daemon at a scripted CLI (`acme-mbp.tail0demo.ts.net`, 100.101.10.x),
  and the phone browser reaches the UI through a local proxy that adds what
  `tailscale serve` adds (the ts.net Host and a 100.x `X-Forwarded-For`). The
  real tailnet, hostname and device tokens never appear on screen.

## The 0.7.0 chapters: what is staged

- **One sidebar system** and **On your phone** are the production UI on the
  capture stack (`side` and `phone-nav` in `scripts/lib/shots.mjs`; the
  phone at 390 px with touch, the recorder's pointer hidden).
- **Languages and trust**, **Debug All Tests**, **Jupyter notebooks** and
  **Security scans** open the projects of `scripts/lib/demo-ide.mjs`, each a
  named IDE project. The tools are real and live in throwaway places:
  - Zig 0.16.0 (the official tarball, SHA-256 checked against
    ziglang.org's index) as the engine project's `zig_home`, added as a local
    toolchain (`OTTO_TOUR_ZIG_HOME`), with zls 0.16.1 from zigtools' release
    selector (checked against its digest) in the stack's toolchains dir
    (`OTTO_TOUR_ZLS`). Trust project… is clicked on camera; the debugger is
    the Xcode `lldb-dap`.
  - The notebook's `.venv` is built by uv (`OTTO_TOUR_UV`, the given
    `OTTO_TOUR_PYTHON`, a throwaway `OTTO_TOUR_UV_CACHE`) with ipykernel,
    numpy and matplotlib; Run All runs on that real ipykernel.
  - The scan is Otto's own Opengrep download (into the stack's data dir) with
    the checks set to SAST; `pyapp/payout_tokens.py` holds the two lines its
    community rules flag.
- **Updates** mocks the desktop shell as below, offering 0.7.0 to a 0.6.1 with
  the release's real headline notes.

## Workflows: what is staged

`scripts/capture-workflows.mjs` runs `scripts/workflows/film.spec.ts` with the
UI's Playwright and `ui/e2e/global-setup.ts`: an isolated daemon (temp data
dir, its own port, HOME outside the temp dir), the dev UI, and the build's
fake agent CLIs as the only agents on its PATH. Every run on screen is a real
run of the engine on the Threads runtime: workflows built with
`ui/e2e/workflowsFixture.ts`, their steps acted out by `OTTO_FAKE:` scripts
(a question, a signed-out failure, a goal's edits), the twelve reviewers by
the fake review persona (`fake-review/reviewer.pre` gives them their work
time). The goal's checks are real commands (`node --test`, `grep`) on a
fictional `acme-storefront` repository; Optimize reads the workflow's own
three runs. Only the agents' words are scripted.

## Debug with an agent, DB Watch and Updates: what is staged

- **Debug with an agent** runs the real-debugger e2e path
  (`ui/e2e/desktop-ide-agent-debug-real.spec.ts` and its `go-orders`
  fixture): real delve, a real Go service, real MariaDB and Redis containers,
  the production UI bridge and the real confirms. Only the agent is a
  stand-in: a `shell` session that makes the agent's `otto.ui_ide_debug_*`
  calls through `ottod mcp-tools` with its own session token, and whose
  narration ("say") is scripted. The IDE opens beside the agent's session (the
  browser's stand-in for its own window), so those shots frame the right half.
- **DB Watch** is the same run: the rows the request wrote, read from the
  run's MariaDB at each stop.
- **Updates** mocks the desktop shell's update commands and events exactly as
  `ui/e2e/desktop-updates.spec.ts` does (no app bundle is built, launched or
  replaced; the version and notes are fictional). The restart dialog's "keeps
  running" list is the capture daemon's real answer.

## Rooms footage: what is genuine

The Rooms capture drives two independent browser participants through the
production UI and an isolated daemon. No room endpoints, WebSocket events,
transcripts or summary responses are mocked.

- **Synthetic media inputs.** The fictional Acme screen content is live canvas
  video, carried by the real WebRTC pipeline. Locally synthesized speech is the
  microphone input, recognized by real local whisper.cpp.
- **Real execution.** A real shell runs the demonstrated regression test.
- **Real summary.** The recap draft comes from the actual signed-in Codex
  subscription, after the UI confirmation, with the production read-only,
  tool-disabled invocation.
- **Credentials.** None are copied into artifacts or printed.

`validate.mjs` requires the capture's `recap-evidence.json`, with a ready draft,
and `provenance.json`, with no runtime errors. `script/rooms-validation.md`
records the 2026-09-28 capture.

**Limits shown honestly.**

- This is browser room footage, not native macOS window chrome.
- Takeover controls the shared session terminal, not arbitrary OS apps.
- The product does not imply webcam video.
- Screen recap images are periodic samples, not continuous video.
