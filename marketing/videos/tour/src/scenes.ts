// Shot lists per chapter, on the beat grid (120 BPM: a beat is 15 frames). A
// chapter's shots must add up to its bars × 4 beats (script/chapters.json);
// layout() refuses anything else. Times inside a shot (camera keys `b`,
// callouts `b`/`until`) are beats from the shot's cut.
// Coordinates are normalized to the captured page (1600×900 CSS px @2x):
// x 0..1 left→right, y 0..1 top→bottom.
// Stills/clips come from scripts/capture.mjs → public/capture/, the agent-debug
// and DB Watch stills from scripts/capture-agent-debug.mjs → public/capture/dbg/,
// the Workflows chapter from scripts/capture-workflows.mjs → public/capture/wf/
// (the IDE opens beside the agent's session, so those shots frame the right
// half), and the Rooms clips from scripts/capture-rooms.mjs (or
// scripts/reuse-rooms.mjs: the same footage, cropped clear of the published
// movie's caption band — hence the Rooms coordinates below are in that crop)
// → public/capture/rooms/ (this edition has no Rooms chapter: its
// footage predates the 0.7.0+ sidebars).
import type { ChapterSpec } from './types';

const cap = (f: string) => `capture/${f}`;
const dbg = (f: string) => `capture/dbg/${f}`;
const wf = (f: string) => `capture/wf/${f}`;

export const SCENES: Record<string, ChapterSpec> = {
  intro: { id: 'intro', group: 'Shell', title: 'Meet Otto', shots: [{ kind: 'custom', id: 'intro', beats: 16 }] },

  // 2 bars = 8 beats
  home: {
    id: 'home',
    group: 'Work',
    title: 'Home',
    kicker: 'Your desktop for every agent — ~60% leaner WebView memory',
    shots: [
      {
        kind: 'screen',
        src: cap('home.jpg'),
        beats: 5,
        label: 'Live sessions, dashboards, usage and findings — lazy views',
        cam: [
          { b: 0, x: 0.5, y: 0.5, z: 1 },
          { b: 2, x: 0.45, y: 0.32, z: 1.3 },
        ],
      },
      {
        kind: 'screen',
        src: cap('home.jpg'),
        beats: 3,
        transition: 'push',
        label: 'Light, dark and right-to-left, one design system',
        wipeTo: { src: cap('home-light.jpg'), b0: 0.25, b1: 2 },
        cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.06 }],
      },
    ],
  },

  // 2 bars = 8 beats
  'command-bar': {
    id: 'command-bar',
    group: 'Shell',
    title: 'The command bar',
    kicker: 'Type or speak. ⌘K from anywhere.',
    shots: [
      {
        kind: 'screen',
        src: cap('cmdk.mp4'),
        from: 0.6,
        rate: 2.4,
        beats: 4,
        label: 'Run any command from one bar',
        cam: [
          { b: 0, x: 0.5, y: 0.66, z: 1.3 },
          { b: 3, x: 0.5, y: 0.5, z: 1 },
        ],
        callouts: [{ b: 0.3, until: 3.2, x: 0.33, y: 0.93, label: 'Press', keys: '⌘ K', side: 'top' }],
      },
      { kind: 'custom', id: 'desktop', beats: 4, label: '⌥Space from any app, the menu bar, pop-out windows' },
    ],
  },

  // 6 bars = 24 beats — one sidebar system on every page with a list
  sidebars: {
    id: 'sidebars',
    group: 'Shell',
    title: 'One sidebar system',
    kicker: 'The same list pane, detail pane and header on every page',
    shots: [
      {
        kind: 'screen',
        src: cap('side-agents.jpg'),
        beats: 4,
        label: 'Agents: name, count, one action, ⋯ and one search row',
        cam: [
          { b: 0, x: 0.5, y: 0.5, z: 1 },
          { b: 1, x: 0.15, y: 0.2, z: 2.1 },
        ],
      },
      { kind: 'screen', src: cap('side-threads.jpg'), beats: 3, transition: 'whip', label: 'Threads', cam: [{ b: 0, x: 0.3, y: 0.32, z: 1.3 }, { b: 1.5, x: 0.16, y: 0.24, z: 1.9 }] },
      { kind: 'screen', src: cap('side-git.jpg'), beats: 3, transition: 'whip', label: 'Git', cam: [{ b: 0, x: 0.3, y: 0.32, z: 1.3 }, { b: 1.5, x: 0.16, y: 0.26, z: 1.9 }] },
      { kind: 'screen', src: cap('side-ide.jpg'), beats: 3, transition: 'whip', label: 'The IDE', cam: [{ b: 0, x: 0.3, y: 0.32, z: 1.3 }, { b: 1.5, x: 0.16, y: 0.26, z: 1.9 }] },
      { kind: 'screen', src: cap('side-db.jpg'), beats: 3, transition: 'whip', label: 'Database', cam: [{ b: 0, x: 0.3, y: 0.32, z: 1.3 }, { b: 1.5, x: 0.16, y: 0.24, z: 1.9 }] },
      {
        kind: 'screen',
        src: cap('side-menu.jpg'),
        beats: 3,
        transition: 'push',
        label: '⋯ starts with Hide Threads ⌘B',
        cam: [
          { b: 0, x: 0.3, y: 0.3, z: 1.4 },
          { b: 1, x: 0.15, y: 0.15, z: 2.4 },
        ],
      },
      {
        kind: 'screen',
        src: cap('side-hidden.jpg'),
        beats: 2,
        transition: 'whip',
        label: 'Show Threads brings it back',
        cam: [{ b: 0, x: 0.35, y: 0.25, z: 1.5 }],
      },
      {
        kind: 'screen',
        src: cap('side-detail.jpg'),
        beats: 3,
        transition: 'push',
        label: 'The detail pane: ⌥⌘B',
        cam: [
          { b: 0, x: 0.6, y: 0.4, z: 1.15 },
          { b: 1, x: 0.82, y: 0.32, z: 1.75 },
        ],
      },
    ],
  },

  // 3 bars = 12 beats
  agents: {
    id: 'agents',
    group: 'Work',
    title: 'Agents',
    kicker: 'Your sessions beside the canvas, status in words',
    shots: [
      {
        kind: 'screen',
        src: cap('agents-chat.jpg'),
        beats: 5,
        label: 'A session in its Chat view',
        cam: [
          { b: 0, x: 0.5, y: 0.5, z: 1 },
          { b: 2, x: 0.5, y: 0.38, z: 1.35 },
        ],
      },
      { kind: 'screen', src: cap('agents-tiled.jpg'), beats: 3, transition: 'push', label: 'Tile chats and terminals', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.15 }, { b: 1.5, x: 0.55, y: 0.5, z: 1 }] },
      { kind: 'screen', src: cap('agents-broadcast.jpg'), beats: 4, transition: 'whip', label: 'Broadcast one prompt to many agents', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.1 }, { b: 1.5, x: 0.5, y: 0.5, z: 1.35 }] },
    ],
  },

  // 3 bars = 12 beats
  threads: {
    id: 'threads',
    group: 'Work',
    title: 'Threads',
    kicker: 'Agents on the structured runtime: plans, commands and diffs, live',
    shots: [
      {
        kind: 'screen',
        src: cap('threads-picker.jpg'),
        beats: 4,
        label: 'Every structured agent, one picker',
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.15 },
          { b: 1, x: 0.42, y: 0.42, z: 1.6 },
        ],
      },
      { kind: 'screen', src: cap('threads-runtime.jpg'), beats: 4, transition: 'push', label: 'Plan, commands and edits, streamed', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.05 }, { b: 1.5, x: 0.5, y: 0.35, z: 1.45 }] },
      { kind: 'screen', src: cap('threads-approval.jpg'), beats: 4, transition: 'push', label: 'It asks before anything outward-facing', cam: [{ b: 0, x: 0.55, y: 0.6, z: 1.15 }, { b: 1, x: 0.6, y: 0.75, z: 1.6 }] },
    ],
  },

  workflows: {
    id: 'workflows',
    group: 'Automate',
    title: 'Workflows',
    kicker: 'Runs you can read at a glance, on your Mac and your phone',
    shots: [
      {
        kind: 'screen',
        src: wf('wf-inbox.jpg'),
        beats: 4,
        label: 'Runs: needs you, running, recent',
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.05 },
          { b: 1, x: 0.56, y: 0.3, z: 1.6 },
        ],
        callouts: [{ b: 1.5, x: 0.75, y: 0.115, label: 'Needs you: a question', side: 'left' }],
      },
      {
        kind: 'screen',
        src: wf('wf-fanout.mp4'),
        from: 0,
        rate: 1.6,
        beats: 6,
        transition: 'push',
        label: 'The run page: every step in order, the review fanned out',
        cam: [
          { b: 0, x: 0.45, y: 0.45, z: 1.1 },
          { b: 1.5, x: 0.32, y: 0.42, z: 1.35 },
        ],
        callouts: [{ b: 2, x: 0.19, y: 0.2, label: 'One tick per reviewer', side: 'bottom' }],
      },
      {
        kind: 'screen',
        src: wf('wf-reviewer.jpg'),
        beats: 4,
        transition: 'whip',
        label: "A reviewer's conversation, beside the list",
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.1 },
          { b: 1, x: 0.56, y: 0.35, z: 1.4 },
        ],
      },
      {
        kind: 'screen',
        src: wf('wf-failed.jpg'),
        beats: 4,
        transition: 'wipe',
        label: "A failed run leads with the step's own error",
        cam: [
          { b: 0, x: 0.5, y: 0.4, z: 1.2 },
          { b: 1, x: 0.42, y: 0.22, z: 1.75 },
        ],
        highlights: [{ b: 1.5, x: 0.16, y: 0.2, w: 0.26, h: 0.083 }],
        callouts: [{ b: 2, x: 0.912, y: 0.026, label: 'Retry step', side: 'bottom' }],
      },
      { kind: 'custom', id: 'wf-phone', beats: 4, label: 'The same run, on your phone' },
      {
        kind: 'screen',
        src: wf('wf-editor-model.jpg'),
        beats: 4,
        transition: 'push',
        label: "Each step's model and effort, as in Threads",
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.1 },
          { b: 1, x: 0.66, y: 0.38, z: 1.5 },
        ],
      },
      {
        kind: 'screen',
        src: wf('wf-goal-form.jpg'),
        beats: 3,
        transition: 'whip',
        label: 'A goal: what must be true, and how it is checked',
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.15 },
          { b: 1, x: 0.5, y: 0.42, z: 1.45 },
        ],
      },
      {
        kind: 'screen',
        src: wf('wf-goal-run.jpg'),
        beats: 4,
        transition: 'push',
        label: 'It works until every criterion is met',
        cam: [
          { b: 0, x: 0.45, y: 0.35, z: 1.2 },
          { b: 1, x: 0.29, y: 0.33, z: 1.9 },
        ],
      },
      {
        kind: 'screen',
        src: wf('wf-optimize.jpg'),
        beats: 3,
        transition: 'wipe',
        label: 'Optimize drafts a faster version; you apply it',
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.1 },
          { b: 1, x: 0.68, y: 0.36, z: 1.5 },
        ],
      },
    ],
  },

  'personal-agents': {
    id: 'personal-agents',
    group: 'Automate',
    title: 'Personal Agents',
    kicker: 'Agents with a soul, a schedule and a team, chatting on Threads',
    shots: [
      {
        kind: 'screen',
        src: cap('pa-chat.mp4'),
        from: 1,
        rate: 1.6,
        beats: 8,
        label: 'Chat with your agent: a thread on the structured runtime',
        cam: [
          { b: 0, x: 0.45, y: 0.78, z: 1.4 },
          { b: 2.5, x: 0.4, y: 0.42, z: 1.42 },
        ],
      },
      {
        kind: 'screen',
        src: cap('scheduled-tasks.jpg'),
        beats: 4,
        transition: 'push',
        label: 'Scheduled tasks run agents on a cadence and report back',
        cam: [
          { b: 0, x: 0.5, y: 0.4, z: 1.08 },
          { b: 1.5, x: 0.5, y: 0.22, z: 1.45 },
        ],
      },
    ],
  },

  // 4 bars = 16 beats — chorus 2: IDE (Beta) on the fictional acme-ledger project
  ide: {
    id: 'ide',
    group: 'Build',
    title: 'IDE (Beta)',
    kicker: 'Instant cold load, viewport-first hints, run and debug',
    shots: [
      { kind: 'screen', src: cap('ide-projects.jpg'), beats: 4, label: 'Instant cold load: your projects in order, zero startup wait', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1 }, { b: 1, x: 0.25, y: 0.22, z: 1.8 }] },
      { kind: 'screen', src: cap('ide-typing.jpg'), beats: 4, transition: 'whip', label: 'Viewport-first inlay hints and semantic tokens beside you', cam: [{ b: 0, x: 0.45, y: 0.4, z: 1.3 }, { b: 1, x: 0.4, y: 0.33, z: 1.75 }] },
      { kind: 'screen', src: cap('ide-run.jpg'), beats: 4, transition: 'push', label: 'Run configurations: live output and a test tree', cam: [{ b: 0, x: 0.55, y: 0.5, z: 1.05 }, { b: 1, x: 0.45, y: 0.8, z: 1.45 }] },
      { kind: 'screen', src: cap('ide-debug.jpg'), beats: 4, transition: 'whip', label: 'A breakpoint hit: frames, variables, evaluate', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.1 }, { b: 1, x: 0.5, y: 0.72, z: 1.4 }] },
    ],
  },

  // 4 bars = 16 beats — the IDE language families, and Trust project…
  'ide-languages': {
    id: 'ide-languages',
    group: 'Build',
    title: 'Languages and trust',
    kicker: 'Zig, C and C++, Kotlin, .NET and the web frameworks',
    shots: [
      { kind: 'screen', src: cap('lang-kotlin.jpg'), beats: 2, card: { title: 'Kotlin & Spring Boot', sub: 'kotlin-language-server, JUnit, Kotest' }, cam: [{ b: 0, x: 0.45, y: 0.3, z: 1.55 }] },
      { kind: 'screen', src: cap('lang-csharp.jpg'), beats: 2, transition: 'whip', card: { title: '.NET', sub: 'C#, F#, Unity · netcoredbg' }, cam: [{ b: 0, x: 0.45, y: 0.3, z: 1.55 }] },
      { kind: 'screen', src: cap('lang-vue.jpg'), beats: 2, transition: 'whip', card: { title: 'Web frameworks', sub: 'Vue, Svelte, Angular, React, Next.js' }, cam: [{ b: 0, x: 0.5, y: 0.3, z: 1.55 }] },
      { kind: 'screen', src: cap('lang-cpp.jpg'), beats: 2, transition: 'whip', card: { title: 'C / C++ & Unreal', sub: 'clangd, CMake, LLDB' }, cam: [{ b: 0, x: 0.45, y: 0.3, z: 1.55 }] },
      {
        kind: 'screen',
        src: cap('trust-notice.jpg'),
        beats: 3,
        transition: 'push',
        label: 'zls would run build.zig, so it waits for you',
        cam: [
          { b: 0, x: 0.5, y: 0.3, z: 1.2 },
          { b: 1, x: 0.45, y: 0.1, z: 2.1 },
        ],
        callouts: [{ b: 1.5, x: 0.93, y: 0.068, label: 'Trust project…', side: 'bottom' }],
      },
      {
        kind: 'screen',
        src: cap('trust-confirm.jpg'),
        beats: 3,
        transition: 'whip',
        label: 'Trust project… says what runs, and where',
        cam: [
          { b: 0, x: 0.5, y: 0.5, z: 1.3 },
          { b: 1, x: 0.5, y: 0.5, z: 2.2 },
        ],
      },
      { kind: 'screen', src: cap('trust-done.jpg'), beats: 2, transition: 'push', label: 'Then zls starts', cam: [{ b: 0, x: 0.6, y: 0.6, z: 1.3 }, { b: 1, x: 0.69, y: 0.69, z: 1.6 }], callouts: [{ b: 1, x: 0.962, y: 0.988, label: 'zls is running', side: 'top' }] },
    ],
  },

  // 4 bars = 16 beats — Debug All Tests as steps (real Zig 0.16 + lldb-dap)
  'debug-all': {
    id: 'debug-all',
    group: 'Build',
    title: 'Debug All Tests',
    kicker: 'One debug session, one step per test suite',
    shots: [
      { kind: 'screen', src: cap('dbgall-popover.jpg'), beats: 3, label: 'Repository test suites: Debug all tests', cam: [{ b: 0, x: 0.55, y: 0.3, z: 1.2 }, { b: 1, x: 0.67, y: 0.2, z: 2 }] },
      { kind: 'screen', src: cap('dbgall-step1.jpg'), beats: 5, transition: 'push', label: 'Step 1 of 3, stopped at your breakpoint', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.05 }, { b: 1.5, x: 0.38, y: 0.5, z: 1.4 }] },
      { kind: 'screen', src: cap('dbgall-step2.jpg'), beats: 4, transition: 'whip', label: 'A result chip for each finished step', cam: [{ b: 0, x: 0.38, y: 0.52, z: 1.4 }, { b: 2, x: 0.38, y: 0.58, z: 1.55 }] },
      { kind: 'screen', src: cap('dbgall-done.jpg'), beats: 4, transition: 'push', label: 'The failed test, with its own Debug', cam: [{ b: 0, x: 0.5, y: 0.6, z: 1.3 }, { b: 1.5, x: 0.5, y: 0.68, z: 1.6 }] },
    ],
  },

  // 4 bars = 16 beats — a notebook on a real ipykernel in the project's .venv
  notebooks: {
    id: 'notebooks',
    group: 'Build',
    title: 'Jupyter notebooks',
    kicker: 'Real kernels, streamed output, inline plots',
    shots: [
      { kind: 'screen', src: cap('nb-open.jpg'), beats: 5, label: 'The project’s .venv, its own ipykernel', cam: [{ b: 0, x: 0.5, y: 0.45, z: 1.1 }, { b: 1.5, x: 0.72, y: 0.12, z: 1.9 }] },
      { kind: 'screen', src: cap('nb-run.jpg'), beats: 6, transition: 'push', label: 'Run All: output streams in, plots inline', cam: [{ b: 0, x: 0.5, y: 0.45, z: 1.1 }, { b: 1.5, x: 0.5, y: 0.5, z: 1.6 }] },
      { kind: 'screen', src: cap('nb-run.jpg'), beats: 5, transition: 'whip', label: '%timeit, !commands and input(), as in Jupyter', cam: [{ b: 0, x: 0.45, y: 0.8, z: 1.7 }, { b: 2, x: 0.45, y: 0.85, z: 1.9 }] },
    ],
  },

  // 4 bars = 16 beats — the security scanner suite (Opengrep, Trivy, gosec, Gitleaks, govulncheck, API Routes & OWASP ZAP DAST)
  security: {
    id: 'security',
    group: 'Build',
    title: 'Security scans',
    kicker: 'Opengrep, Trivy, gosec, Gitleaks, govulncheck & OWASP ZAP DAST',
    shots: [
      { kind: 'screen', src: cap('sec-empty.jpg'), beats: 2, label: 'Security suite & API Routes discovery, from the IDE toolbar', cam: [{ b: 0, x: 0.5, y: 0.35, z: 1.4 }] },
      { kind: 'screen', src: cap('sec-scanning.jpg'), beats: 2, transition: 'push', label: 'Opengrep, Trivy, gosec, Gitleaks & govulncheck on your Mac', cam: [{ b: 0, x: 0.5, y: 0.18, z: 1.8 }] },
      { kind: 'screen', src: cap('sec-findings.jpg'), beats: 6, transition: 'whip', label: 'SAST, secrets, dependencies & OWASP ZAP DAST by severity', cam: [{ b: 0, x: 0.5, y: 0.35, z: 1.2 }, { b: 1.5, x: 0.45, y: 0.3, z: 1.75 }] },
      { kind: 'screen', src: cap('sec-problems.jpg'), beats: 6, transition: 'push', label: 'API Routes and findings in Problems and the editor gutter', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.05 }, { b: 1.5, x: 0.6, y: 0.75, z: 1.4 }] },
    ],
  },

  // 4 bars = 16 beats — an agent debugs a real Go service (real delve, MariaDB);
  // the IDE opens beside the agent's session, so every shot frames the right half.
  'agent-debug': {
    id: 'agent-debug',
    group: 'Build',
    title: 'Debug with an agent',
    kicker: 'It drives the debugger; you watch, and you decide',
    shots: [
      { kind: 'screen', src: dbg('dbg-start-confirm.jpg'), beats: 4, label: 'Before anything runs: exactly what will start', cam: [{ b: 0, x: 0.6, y: 0.5, z: 1.1 }, { b: 1, x: 0.76, y: 0.48, z: 2.1 }] },
      { kind: 'screen', src: dbg('dbg-stop.jpg'), beats: 4, transition: 'whip', label: 'Stopped at its breakpoint in the handler', cam: [{ b: 0, x: 0.75, y: 0.45, z: 1.9 }, { b: 1.5, x: 0.72, y: 0.35, z: 2.2 }] },
      { kind: 'screen', src: dbg('dbg-step-added.jpg'), beats: 4, transition: 'push', label: 'At every stop it explains, and waits', cam: [{ b: 0, x: 0.75, y: 0.4, z: 1.9 }, { b: 1.5, x: 0.76, y: 0.6, z: 2 }] },
      { kind: 'screen', src: dbg('dbg-proceed.jpg'), beats: 4, transition: 'whip', label: 'Press Proceed, or take over the debugger', cam: [{ b: 0, x: 0.75, y: 0.4, z: 1.9 }, { b: 1, x: 0.84, y: 0.2, z: 2.4 }] },
    ],
  },

  dbwatch: {
    id: 'dbwatch',
    group: 'Build',
    title: 'DB Watch',
    kicker: 'The rows your code wrote, at every stop',
    shots: [
      {
        kind: 'screen',
        src: dbg('dbw-last.jpg'),
        beats: 4,
        label: 'Since the last stop: only the changed cell',
        cam: [
          { b: 0, x: 0.75, y: 0.6, z: 1.9 },
          { b: 1, x: 0.72, y: 0.7, z: 2.6 },
        ],
        callouts: [{ b: 1.5, x: 0.61, y: 0.728, label: 'status: new → paid', side: 'bottom' }],
      },
      {
        kind: 'screen',
        src: dbg('dbg-done.jpg'),
        beats: 4,
        transition: 'push',
        label: 'Since start: the row the request added',
        cam: [
          { b: 0, x: 0.75, y: 0.5, z: 1.9 },
          { b: 1, x: 0.75, y: 0.62, z: 2.3 },
        ],
        callouts: [{ b: 1.5, x: 0.8, y: 0.075, label: 'Answered 201: done', side: 'bottom' }],
      },
    ],
  },

  // 3 bars = 12 beats — Git lands on History with repo tabs, Worktrees and always-visible Pull/Push
  git: {
    id: 'git',
    group: 'Build',
    title: 'Git and AI review',
    kicker: 'Repo tabs, Worktrees, always-visible Pull/Push & AI review',
    shots: [
      { kind: 'screen', src: cap('git.jpg'), beats: 5, label: 'Repo tabs, History on top, and always-visible Pull / Push', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1 }, { b: 1.5, x: 0.4, y: 0.25, z: 1.4 }] },
      { kind: 'screen', src: cap('git-wip.jpg'), beats: 3, transition: 'push', label: 'Worktrees, staging, commits and drafted messages', cam: [{ b: 0, x: 0.7, y: 0.4, z: 1.15 }, { b: 1, x: 0.78, y: 0.3, z: 1.5 }] },
      { kind: 'screen', src: cap('git-review.jpg'), beats: 4, transition: 'whip', label: 'Multi-agent review with tracked findings', cam: [{ b: 0, x: 0.5, y: 0.45, z: 1.05 }, { b: 1.5, x: 0.55, y: 0.3, z: 1.4 }] },
    ],
  },

  // 2 bars = 8 beats
  product: {
    id: 'product',
    group: 'Build',
    title: 'Product and Design Hall',
    kicker: 'Stories, Design Hall and 28 bundled Blender 3D skills',
    shots: [
      { kind: 'screen', src: cap('design-lobby.jpg'), beats: 4, label: 'Design Hall: story designs plus 28 bundled Blender 3D skills', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1 }, { b: 1.5, x: 0.45, y: 0.35, z: 1.25 }] },
      { kind: 'screen', src: cap('design-compare.jpg'), beats: 4, transition: 'push', label: 'Compare versions, then restore or approve', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.05 }, { b: 1.5, x: 0.5, y: 0.45, z: 1.25 }] },
    ],
  },

  vault: {
    id: 'vault',
    group: 'Build',
    title: 'Vault and Skills Lab',
    kicker: 'Linked markdown docs, and one home for agent skills',
    shots: [
      {
        kind: 'screen',
        src: cap('vault.jpg'),
        beats: 4,
        label: 'Vault: linked notes, backlinks and live context',
        cam: [
          { b: 0, x: 0.5, y: 0.4, z: 1.2 },
          { b: 1, x: 0.55, y: 0.3, z: 1.4 },
        ],
      },
      {
        kind: 'screen',
        src: cap('skills-eval.jpg'),
        beats: 4,
        transition: 'push',
        label: 'Skills Lab: review, evaluate and edit your skills',
        cam: [
          { b: 0, x: 0.45, y: 0.45, z: 1.05 },
          { b: 1, x: 0.35, y: 0.32, z: 1.38 },
        ],
      },
    ],
  },

  // 3 bars = 12 beats — verse 2 (a throwaway local ClickHouse, capture.mjs)
  database: {
    id: 'database',
    group: 'Infrastructure',
    title: 'Database Explorer',
    kicker: 'MySQL · Postgres · MongoDB · Redis · ClickHouse',
    shots: [
      { kind: 'screen', src: cap('db-query.jpg'), beats: 5, label: 'Query and read the results in a grid', cam: [{ b: 0, x: 0.5, y: 0.45, z: 1.1 }, { b: 1.5, x: 0.45, y: 0.35, z: 1.5 }] },
      { kind: 'screen', src: cap('db-readonly.jpg'), beats: 4, transition: 'push', label: 'A read-only connection refuses writes', cam: [{ b: 0, x: 0.55, y: 0.35, z: 1.2 }, { b: 1, x: 0.6, y: 0.3, z: 1.6 }] },
      { kind: 'screen', src: cap('db-history.jpg'), beats: 3, transition: 'whip', label: 'History across every connection', cam: [{ b: 0, x: 0.4, y: 0.3, z: 1.3 }, { b: 1, x: 0.3, y: 0.22, z: 1.8 }] },
    ],
  },

  // 2 bars = 8 beats — breakdown
  infra: {
    id: 'infra',
    group: 'Infrastructure',
    title: 'Connections and cloud',
    kicker: 'SSH, AWS, Kubernetes, APIs, the web and MCP',
    shots: [
      { kind: 'screen', src: cap('connections.jpg'), beats: 2, card: { title: 'Connections', sub: 'SSH, databases, brokers' }, cam: [{ b: 0, x: 0.3, y: 0.3, z: 1.5 }, { b: 1, x: 0.3, y: 0.28, z: 1.65 }] },
      { kind: 'screen', src: cap('aws.jpg'), beats: 2, transition: 'whip', card: { title: 'AWS', sub: 'S3 · SQS · EC2 · Athena · EKS' }, cam: [{ b: 0, x: 0.3, y: 0.25, z: 1.5 }] },
      { kind: 'screen', src: cap('kubernetes.jpg'), beats: 2, transition: 'whip', card: { title: 'Kubernetes', sub: 'Clusters, workloads, logs' }, cam: [{ b: 0, x: 0.3, y: 0.25, z: 1.45 }] },
      { kind: 'screen', src: cap('mcp-scope.jpg'), beats: 2, transition: 'whip', card: { title: 'MCP', sub: 'One server, every workspace' }, cam: [{ b: 0, x: 0.5, y: 0.45, z: 1.3 }] },
    ],
  },

  // 2 bars = 8 beats
  insights: {
    id: 'insights',
    group: 'Insight',
    title: 'Insights and Usage',
    kicker: 'Key findings, tokens, cost and plan usage left',
    shots: [
      { kind: 'screen', src: cap('insights.jpg'), beats: 4, label: 'Reports with key findings', cam: [{ b: 0, x: 0.5, y: 0.45, z: 1.05 }, { b: 2, x: 0.55, y: 0.35, z: 1.3 }] },
      { kind: 'screen', src: cap('usage.jpg'), beats: 4, transition: 'wipe', label: 'What is left on each plan, per login', cam: [{ b: 0, x: 0.55, y: 0.35, z: 1.1 }, { b: 1.5, x: 0.55, y: 0.2, z: 1.45 }] },
    ],
  },

  // 8 bars = 32 beats — the final chorus: the phone, one header row (0.7.4),
  // then Phone access over a FICTIONAL tailnet (scripts/lib/stack.mjs)
  phone: {
    id: 'phone',
    group: 'Everywhere',
    title: 'On your phone',
    kicker: 'One header row, the list as the page, one drawer',
    shots: [
      { kind: 'custom', id: 'phone-nav', beats: 8, label: '☰ · Threads · one action; an item; ‹ Back' },
      { kind: 'custom', id: 'phone-db', beats: 6, label: 'Database: the same Back, the list is the page' },
      { kind: 'custom', id: 'phone-menu', beats: 6, label: '☰ and the Menu tab open the one drawer' },
      {
        kind: 'screen',
        src: cap('phone-pair.mp4'),
        from: 3.6,
        rate: 4,
        beats: 6,
        label: 'Continue on phone: scan, then approve the matching code',
        cam: [
          { b: 0, x: 0.5, y: 0.45, z: 1.15 },
          { b: 1, x: 0.5, y: 0.5, z: 1.75 },
        ],
      },
      { kind: 'custom', id: 'phone-pair', beats: 6, label: 'The same thread, on your phone' },
    ],
  },

  // 4 bars = 16 beats — Check for Updates; the desktop shell's update
  // commands are mocked as in ui/e2e/desktop-updates.spec.ts, the restart
  // impact is the capture daemon's real count.
  updates: {
    id: 'updates',
    group: 'Everywhere',
    title: 'Updates',
    kicker: 'Smart auto-updater: ~88 MB builds, supersedes stale staged releases',
    shots: [
      { kind: 'screen', src: cap('update-checking.jpg'), beats: 4, label: 'Otto ▸ Check for Updates…', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.2 }, { b: 1, x: 0.5, y: 0.5, z: 2.2 }] },
      { kind: 'screen', src: cap('update-available.jpg'), beats: 6, transition: 'push', label: 'What is new in 0.7.4 (~88 MB), then download', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.6 }, { b: 1, x: 0.5, y: 0.5, z: 2.4 }] },
      { kind: 'screen', src: cap('update-staged.jpg'), beats: 6, transition: 'whip', label: 'Supersedes stale staged releases; lists what keeps running', cam: [{ b: 0, x: 0.5, y: 0.5, z: 1.6 }, { b: 1, x: 0.5, y: 0.48, z: 2.4 }] },
    ],
  },

  outro: { id: 'outro', group: 'Everywhere', title: 'Everywhere', shots: [{ kind: 'custom', id: 'outro', beats: 24 }] },
};
