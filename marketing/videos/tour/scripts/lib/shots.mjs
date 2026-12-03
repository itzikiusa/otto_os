// The shot list: each entry drives the UI to one state and writes stills
// (<name>.jpg) and/or flow clips (<name>.mp4) into public/capture/. The film's
// scene specs (src/scenes.ts) reference these file names.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { devices } from 'playwright';
import { UI, API, TAILNET_HOST, TAILNET_UI } from './stack.mjs';
import { HIDE_TEMP_PATHS, record } from './recorder.mjs';

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

async function open(c, route, { settle = 2500, ready = '.shell', ...ctxOpts } = {}) {
  const context = await c.newContext(ctxOpts);
  const page = await context.newPage();
  page.on('pageerror', (e) => console.log(`  [pageerror] ${e.message.slice(0, 160)}`));
  await page.goto(`${UI}/#/${route}`);
  // #/tray and #/bar render without the app shell; they pass their own `ready`.
  await page.locator(ready).first().waitFor({ timeout: 60_000 }).catch(() => {});
  await wait(settle);
  return { context, page };
}

async function still(page, c, name, opts = {}) {
  await page.mouse.move(-20, -20).catch(() => {});
  await wait(150);
  await page.screenshot({ path: join(c.out, `${name}.jpg`), type: 'jpeg', quality: 90, ...opts });
  console.log(`  still ${name}.jpg`);
}

/** Smoothly glide the (visible) cursor to an element's center, then click it. */
async function glide(page, locator, { steps = 26, pause = 220, click = true } = {}) {
  await locator.waitFor({ timeout: 15_000 });
  const box = await locator.boundingBox();
  if (!box) throw new Error('glide: element has no box');
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps });
  await wait(pause);
  if (click) await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
}

async function typeSlow(page, text, delay = 55) {
  for (const ch of text) {
    await page.keyboard.type(ch);
    await wait(delay + Math.random() * 35);
  }
}

/** Best-effort click: logs instead of failing the whole shot. */
async function tryClick(locator, label) {
  try {
    await locator.first().click({ timeout: 6000 });
    return true;
  } catch {
    console.log(`  (skip: ${label})`);
    return false;
  }
}

const route = (name, path, settle = 3000, scheme = 'dark') => async (c) => {
  const { context, page } = await open(c, path, { settle, scheme });
  await still(page, c, name);
  await context.close();
};

const api = async (c, method, path, body) => {
  const r = await fetch(`${API}${path}`, {
    method,
    headers: { Authorization: `Bearer ${c.meta.token}`, 'Content-Type': 'application/json' },
    body: body ? JSON.stringify(body) : undefined,
  });
  return r.ok ? r.json().catch(() => null) : null;
};

export const SHOTS = {
  // ── Shell ─────────────────────────────────────────────────────────────────
  home: async (c) => {
    const { context, page } = await open(c, 'home', { settle: 6000 });
    await still(page, c, 'home');
    await context.close();
  },
  'home-light': async (c) => {
    const { context, page } = await open(c, 'home', { settle: 6000, scheme: 'light' });
    await still(page, c, 'home-light');
    await context.close();
  },
  // ⌘K: focus the bar, type a command, run it (it docks off Home), switch spaces.
  cmdk: async (c) => {
    const { context, page } = await open(c, 'home', { settle: 5000 });
    const rec = await record(page);
    await wait(900);
    await page.keyboard.press('Meta+k');
    await wait(700);
    await typeSlow(page, 'go to threads', 80);
    await wait(1300);
    await still(page, c, 'cmdk-typed');
    await page.keyboard.press('Enter');
    await wait(2600);
    // Docked as a status-bar chip on a work page — reopen it and ask.
    await page.keyboard.press('Meta+k');
    await wait(800);
    await typeSlow(page, 'what needs me today?', 70);
    await wait(1200);
    await still(page, c, 'cmdk-ask');
    for (const k of ['Control+2', 'Control+3', 'Control+1']) {
      await page.keyboard.press(k);
      await wait(650);
    }
    await wait(900);
    await page.keyboard.press('Escape');
    await wait(1200);
    await rec.stop(join(c.out, 'cmdk.mp4'));
    await context.close();
  },
  // The desktop-app surfaces rendered from their own routes.
  desktop: async (c) => {
    {
      const { context, page } = await open(c, 'tray', { settle: 3500, ready: 'body', viewport: { width: 540, height: 390 } });
      await still(page, c, 'desktop-tray');
      await context.close();
    }
    {
      const { context, page } = await open(c, 'bar', { settle: 3500, ready: '[data-testid="floating-bar"]', viewport: { width: 1000, height: 420 } });
      await page.keyboard.press('Meta+k').catch(() => {});
      const input = page.locator('input').first();
      await input.click().catch(() => {});
      await typeSlow(page, 'review PR 214', 40);
      await wait(1800);
      // Crop to the rendered bar (the window grows upward from the pill).
      const bar = page.getByTestId('floating-bar');
      const box = await bar.boundingBox().catch(() => null);
      await page.screenshot({ path: join(c.out, 'desktop-bar.png'), type: 'png', ...(box ? { clip: box } : {}) });
      console.log('  still desktop-bar.png');
      await context.close();
    }
    {
      const s = c.meta.ids.sessions[0];
      const { context, page } = await open(c, `agents/${s}`, { settle: 4000, viewport: { width: 900, height: 532 }, extra: [{ name: 'otto_rail_expanded', value: '0' }] });
      await still(page, c, 'desktop-popout');
      await context.close();
    }
  },
  // ── Work ──────────────────────────────────────────────────────────────────
  // Agents is one workspace: the inbox beside the canvas, a Claude session
  // in its Chat (conversation) view, then tiled with the terminals.
  agents: async (c) => {
    const [s0] = c.meta.ids.sessions;
    const { context, page } = await open(c, `agents/${s0}`, { settle: 5000, extra: [{ name: `otto_pane_view:${s0}`, value: 'chat' }] });
    await page.locator('.conv-list article.turn').last().waitFor({ timeout: 20_000 }).catch(() => console.log('  (no chat turns)'));
    await wait(1200);
    await still(page, c, 'agents-chat');
    const rec = await record(page);
    await wait(600);
    await glide(page, page.getByRole('button', { name: 'Tiled view' }));
    await wait(2600);
    await still(page, c, 'agents-tiled');
    await page.keyboard.press('Meta+Shift+b');
    await wait(1500);
    await page.keyboard.type('Rebase on main and re-run the tests', { delay: 35 });
    await wait(1200);
    await still(page, c, 'agents-broadcast');
    await rec.stop(join(c.out, 'agents.mp4'));
    await page.keyboard.press('Escape');
    await context.close();
  },
  threads: async (c) => {
    const [s0, s1, s2] = c.meta.ids.sessions;
    const primary = s1 ?? s0;
    const secondary = s2 ?? s1;
    const { context, page } = await open(c, `threads/${primary}`, {
      settle: 4000,
      extra: [
        { name: 'otto_rail_expanded', value: '0' },
        {
          name: 'otto_threads_v1',
          value: JSON.stringify({
            pinnedIds: s0 ? [s0] : [],
            paneIds: [primary, secondary].filter(Boolean),
            focusedSessionId: primary ?? null,
            layoutMode: 'split',
            sidebarOpen: true,
            inspectorOpen: true,
            inspectorTab: 'files',
            openFilesByWorkspace: {
              [c.meta.ids.ws]: {
                tabs: [
                  { path: 'src/middleware/rateLimit.ts', pinned: true },
                  { path: 'docs/rate-limits.md' },
                ],
                activeFilePath: 'src/middleware/rateLimit.ts',
              },
            },
          }),
        },
      ],
    });
    await wait(2000);
    await still(page, c, 'threads-split');

    await tryClick(page.getByTestId('threads-tab-peers'), 'peers tab');
    await wait(900);
    const peerInput = page.getByTestId('peers-message-input');
    if (await peerInput.isVisible().catch(() => false)) {
      await peerInput.fill('Rate-limit middleware landed on feat/rate-limit — safe to rebase cart totals and re-run.');
      await tryClick(page.getByTestId('peers-send-btn'), 'send peer relay');
      await wait(1400);
    } else {
      await wait(1200);
    }
    await still(page, c, 'threads-peers');
    await context.close();

    // New Thread stage with expanded main sidebar so Threads' sidebar entry is showcased too.
    {
      const { context: stageCtx, page: stagePage } = await open(c, `threads/${primary}`, {
        settle: 3200,
      });
      await tryClick(stagePage.getByTestId('threads-new-btn'), 'new thread stage');
      await wait(1600);
      await still(stagePage, c, 'threads-stage');
      await stageCtx.close();
    }

    // Also capture Light mode + RTL stills for visual QA and README docs.
    {
      const { context: lightCtx, page: lightPage } = await open(c, `threads/${primary}`, {
        settle: 3500,
        scheme: 'light',
        extra: [
          { name: 'otto_rail_expanded', value: '0' },
          {
            name: 'otto_threads_v1',
            value: JSON.stringify({
              pinnedIds: s0 ? [s0] : [],
              paneIds: [primary, secondary].filter(Boolean),
              focusedSessionId: primary ?? null,
              layoutMode: 'split',
              sidebarOpen: true,
              inspectorOpen: true,
              inspectorTab: 'changes',
            }),
          },
        ],
      });
      await wait(1800);
      await still(lightPage, c, 'threads-light');
      await lightCtx.close();
    }
    {
      const { context: rtlCtx, page: rtlPage } = await open(c, `threads/${primary}`, {
        settle: 3500,
        extra: [
          { name: 'otto_dir', value: 'rtl' },
          { name: 'otto_rail_expanded', value: '0' },
          {
            name: 'otto_threads_v1',
            value: JSON.stringify({
              pinnedIds: s0 ? [s0] : [],
              paneIds: [primary].filter(Boolean),
              focusedSessionId: primary ?? null,
              layoutMode: 'single',
              sidebarOpen: true,
              inspectorOpen: true,
              inspectorTab: 'files',
              openFilesByWorkspace: {
                [c.meta.ids.ws]: {
                  tabs: [{ path: 'docs/rate-limits.md', pinned: true }],
                  activeFilePath: 'docs/rate-limits.md',
                },
              },
            }),
          },
        ],
      });
      await rtlPage.evaluate(() => {
        document.documentElement.setAttribute('dir', 'rtl');
      });
      await wait(1400);
      await still(rtlPage, c, 'threads-rtl');
      await rtlCtx.close();
    }
  },
  // Threads on the structured runtime: a Codex thread (the capture's scripted
  // app-server) streams its plan, a command, a file change and the test run,
  // then asks inline before it opens a PR.
  'threads-runtime': async (c) => {
    const { context, page } = await open(c, 'threads', {
      settle: 3500,
      extra: [
        { name: 'otto_rail_expanded', value: '0' },
        { name: 'otto_threads_v1', value: JSON.stringify({ pinnedIds: [], paneIds: [], focusedSessionId: null, layoutMode: 'single', sidebarOpen: true, inspectorOpen: false }) },
      ],
    });
    const stage = page.getByTestId('new-thread-stage');
    await stage.waitFor({ timeout: 30_000 });
    const rec = await record(page);
    await wait(700);
    await glide(page, stage.getByTestId('picker-agent'));
    await wait(700);
    // Every structured agent in the picker's rail (stand-ins: lib/stack.mjs).
    await page.getByTestId('model-picker').getByTestId('model-picker-provider-muse').waitFor({ timeout: 10_000 }).catch(() => console.log('  (no muse in the picker)'));
    await still(page, c, 'threads-picker');
    await glide(page, page.getByTestId('model-picker').getByTestId('model-picker-provider-codex'));
    await wait(500);
    await page.keyboard.press('Escape');
    await wait(400);
    await stage.getByTestId('new-thread-input').click();
    await typeSlow(page, 'Add a regression test for the checkout rate limit and run it', 45);
    await wait(500);
    await glide(page, stage.getByTestId('new-thread-send-btn'));
    const thread = page.locator('[data-testid^="runtime-thread-"]');
    await thread.waitFor({ timeout: 30_000 });
    await thread.getByText('Want me to open a draft PR?').waitFor({ timeout: 40_000 });
    await wait(1500);
    await still(page, c, 'threads-runtime');
    const composer = thread.getByTestId('runtime-composer');
    await composer.click();
    await typeSlow(page, 'Yes, open a draft PR', 50);
    await page.keyboard.press('Enter');
    const approval = thread.locator('[data-testid^="runtime-approval-"]').first();
    await approval.waitFor({ timeout: 20_000 });
    await wait(1400);
    await still(page, c, 'threads-approval');
    await glide(page, page.getByRole('button', { name: /^(Approve|Allow once)/ }).first());
    await thread.getByText('Draft PR', { exact: false }).last().waitFor({ timeout: 20_000 }).catch(() => console.log('  (no draft PR yet)'));
    await wait(2200);
    await still(page, c, 'threads-pr');
    await rec.stop(join(c.out, 'threads-runtime.mp4'));
    await context.close();
  },
  // Ask another agent from inside that thread: Claude Opus answers in a child
  // thread, live as a card in the parent and nested under it in the sidebar
  // (lib/demo-claude.mjs on the real structured runtime).
  'threads-ask': async (c) => {
    const tid = await runtimeThread(c);
    if (!tid) return console.log('  (no runtime thread: run threads-runtime first)');
    const { context, page } = await open(c, `threads/${tid}`, { settle: 4000, extra: [{ name: 'otto_rail_expanded', value: '0' }] });
    const thread = page.locator('[data-testid^="runtime-thread-"]');
    const composer = thread.getByTestId('runtime-composer');
    await composer.waitFor({ timeout: 30_000 });
    const rec = await record(page);
    await wait(700);
    await glide(page, thread.getByTestId('runtime-ask-agent'));
    await wait(800);
    await glide(page, page.getByTestId('model-picker').getByTestId('model-picker-provider-claude'));
    await wait(600);
    await glide(page, page.getByTestId('model-picker').getByRole('button', { name: /Opus/ }).first());
    await wait(500);
    await page.keyboard.press('Escape');
    await composer.click();
    await typeSlow(page, 'Review tests/rateLimit.test.ts for missing edge cases', 40);
    await wait(700);
    await still(page, c, 'threads-ask-chip');
    await page.keyboard.press('Enter');
    await thread.locator('[data-testid^="runtime-child-"]').first().waitFor({ timeout: 20_000 }).catch(() => {});
    await wait(1200);
    await still(page, c, 'threads-ask-live');
    await thread.getByText('Done', { exact: false }).last().waitFor({ timeout: 30_000 }).catch(() => {});
    await wait(2500);
    await still(page, c, 'threads-ask');
    await rec.stop(join(c.out, 'threads-ask.mp4'));
    await context.close();
  },
  // Council: one prompt to two agents side by side, then Synthesize.
  'threads-council': async (c) => {
    const { context, page } = await open(c, 'threads', { settle: 3500, extra: [{ name: 'otto_rail_expanded', value: '0' }] });
    await tryClick(page.getByTestId('threads-new-btn'), 'new thread');
    const stage = page.getByTestId('new-thread-stage');
    await stage.getByTestId('picker-agent').waitFor({ timeout: 30_000 });
    await wait(1200);
    const rec = await record(page);
    await wait(600);
    await glide(page, stage.getByTestId('picker-agent'));
    await wait(600);
    await glide(page, page.getByTestId('model-picker').getByTestId('model-picker-provider-claude'));
    await wait(400);
    await glide(page, page.getByTestId('model-picker').getByRole('button', { name: /Opus/ }).first());
    await wait(500);
    await page.keyboard.press('Escape');
    await wait(300);
    await glide(page, stage.getByTestId('new-thread-ask-several'));
    await wait(600);
    await glide(page, stage.getByTestId('picker-agent'));
    await wait(600);
    await glide(page, page.getByTestId('model-picker').getByTestId('model-picker-provider-codex'));
    await wait(400);
    await glide(page, page.getByTestId('model-picker').locator('.mp-row').nth(1));
    await wait(500);
    await page.keyboard.press('Escape');
    await wait(300);
    await stage.getByTestId('new-thread-input').click();
    await typeSlow(page, 'Should checkout payment retries use exponential backoff or a fixed delay?', 38);
    await wait(700);
    await still(page, c, 'council-stage');
    await glide(page, stage.getByTestId('new-thread-send-btn'));
    await page.getByTestId('council-view').waitFor({ timeout: 30_000 });
    await wait(2600);
    await still(page, c, 'council-live');
    const synth = page.getByTestId('council-synthesize');
    await page.waitForFunction(() => {
      const b = document.querySelector('[data-testid="council-synthesize"]');
      return b && !b.hasAttribute('disabled');
    }, null, { timeout: 40_000 }).catch(() => {});
    await wait(1500);
    await still(page, c, 'council');
    await glide(page, synth);
    await page.getByText('Open question.', { exact: false }).last().waitFor({ timeout: 40_000 }).catch(() => {});
    await wait(2500);
    await still(page, c, 'council-synthesis');
    // Round 2: one follow-up to every seat.
    const follow = page.getByTestId('council-followup');
    if (await follow.isVisible().catch(() => false)) {
      await follow.click();
      await typeSlow(page, 'What should the customer see while it retries?', 38);
      await wait(600);
      await still(page, c, 'council-followup');
      await glide(page, page.getByTestId('council-send-followup'));
      await page.getByText('Try another card', { exact: false }).last().waitFor({ timeout: 40_000 }).catch(() => {});
      await page.getByText('retry link', { exact: false }).last().waitFor({ timeout: 40_000 }).catch(() => {});
      await wait(1500);
      // Each seat column keeps its scroll and offers "1 new message": follow it.
      for (const pill of await page.getByText(/new message/).all()) await pill.click({ timeout: 3000 }).catch(() => {});
      await wait(1800);
      await still(page, c, 'council-round2');
    } else console.log('  (skip: council follow-up)');
    await rec.stop(join(c.out, 'council.mp4'));
    await context.close();
  },
  // ── Automate ──────────────────────────────────────────────────────────────
  'scheduled-tasks': async (c) => {
    const { context, page } = await open(c, 'scheduled-tasks', { settle: 3000 });
    await still(page, c, 'scheduled-tasks');
    await context.close();
  },
  'personal-agents': route('personal-agents', 'personal-agents', 3500),
  // A personal agent's Chat tab is a Threads conversation on the same runtime.
  'pa-chat': async (c) => {
    const id = c.meta.ids.personalAgent;
    if (!id) return console.log('  (no personal agent)');
    // The agent opens on its conversation: a composer that starts the chat
    // (pa-composer), which then becomes a runtime thread.
    const { context, page } = await open(c, `personal-agents/${id}`, { settle: 4500 });
    const composer = page.getByTestId('pa-composer').or(page.getByTestId('runtime-composer')).first();
    await composer.waitFor({ timeout: 30_000 });
    await still(page, c, 'pa-chat-empty');
    const rec = await record(page);
    await wait(700);
    await composer.click();
    await typeSlow(page, 'What needs me today?', 60);
    await page.keyboard.press('Enter');
    await page.getByText('Shall I post this', { exact: false }).waitFor({ timeout: 40_000 });
    await wait(2000);
    await still(page, c, 'pa-chat');
    await rec.stop(join(c.out, 'pa-chat.mp4'));
    await context.close();
  },
  // ── Build ─────────────────────────────────────────────────────────────────
  git: async (c) => {
    // Git lands on History; uncommitted changes are its top row.
    const { context, page } = await open(c, `git/${c.meta.ids.repo}`, { settle: 4500 });
    await page.locator('.wip-row').first().waitFor({ timeout: 20_000 }).catch(() => console.log('  (no wip row)'));
    await wait(800);
    await still(page, c, 'git');
    const rec = await record(page);
    await wait(500);
    await glide(page, page.locator('.wip-row').first());
    await wait(2200);
    await still(page, c, 'git-wip');
    await glide(page, page.getByText('Review', { exact: true }).first());
    await wait(3000);
    await still(page, c, 'git-review');
    await rec.stop(join(c.out, 'git.mp4'));
    await context.close();
  },
  product: route('product', 'product', 3500),
  vault: async (c) => {
    const { context, page } = await open(c, 'vault', { settle: 4000 });
    await tryClick(page.getByText('services', { exact: true }), 'services folder');
    await wait(800);
    await tryClick(page.getByText('checkout-api', { exact: true }).or(page.getByText('Checkout API', { exact: true })), 'note');
    await wait(2200);
    await still(page, c, 'vault');
    if (await tryClick(page.getByRole('button', { name: 'Graph view' }), 'graph view')) {
      await wait(5000);
      await still(page, c, 'vault-graph');
    }
    await context.close();
  },
  design: async (c) => {
    const { context, page } = await open(c, 'design', { settle: 4500 });
    await still(page, c, 'design');
    for (const [id, name, settle] of [
      [c.meta.ids.frame, 'design-frame', 4000],
      [c.meta.ids.brand, 'design-brand', 3500],
      [c.meta.ids.scene3d, 'design-3d', 7000],
      [c.meta.ids.site, 'design-site', 4500],
    ]) {
      if (!id) continue;
      await page.goto(`${UI}/#/design/a/${id}`);
      await wait(settle);
      await still(page, c, name);
    }
    await page.goto(`${UI}/#/design/learned`);
    await wait(3000);
    await still(page, c, 'design-learned');
    await context.close();
  },
  // Design Hall, the one home for designs: lobby grouped by story, an
  // artifact with its versions, compare, and export.
  'design-hall': async (c) => {
    const { context, page } = await open(c, 'design', { settle: 4500 });
    await tryClick(page.getByTestId('design-group-story'), 'group by story');
    await wait(1800);
    await still(page, c, 'design-lobby');
    if (c.meta.ids.frame) {
      await page.goto(`${UI}/#/design/a/${c.meta.ids.frame}`);
      await wait(4000);
      await still(page, c, 'design-artifact');
      if (await tryClick(page.getByRole('button', { name: /^Comments/ }).or(page.getByRole('tab', { name: /^Comments/ })), 'comments tab')) {
        await wait(1800);
        await still(page, c, 'design-comments');
      }
      await tryClick(page.getByRole('button', { name: /^Versions/ }).or(page.getByRole('tab', { name: /^Versions/ })), 'versions tab');
      await wait(1800);
      await still(page, c, 'design-versions');
      const oldest = page.getByTestId('design-version-row').last();
      await tryClick(oldest.locator('.row-main'), 'oldest version row');
      await wait(900);
      if (await tryClick(page.getByTestId('design-version-compare'), 'compare')) {
        await wait(3500);
        await still(page, c, 'design-compare');
        await page.keyboard.press('Escape');
        await wait(800);
      }
      if (await tryClick(page.getByTestId('design-more'), 'more')) {
        await wait(600);
        if (await tryClick(page.getByText('Export…', { exact: true }), 'export')) {
          await wait(900);
          await still(page, c, 'design-export');
        }
        await page.keyboard.press('Escape');
      }
    }
    await context.close();
    if (c.meta.ids.story) {
      const { context: sc, page: sp } = await open(c, `product/${c.meta.ids.story}`, { settle: 4000 });
      await tryClick(sp.getByRole('button', { name: 'Design', exact: true }).or(sp.getByRole('tab', { name: 'Design', exact: true })), 'story design tab');
      await wait(3500);
      await still(sp, c, 'product-design');
      await sc.close();
    }
  },
  'skills-eval': route('skills-eval', 'skills-eval', 3500),
  // ── Infrastructure ────────────────────────────────────────────────────────
  connections: route('connections', 'connections', 3500),
  'db-builder': async (c) => {
    if (!c.meta.ids.mysql) return console.log('  (no mysql)');
    const { context, page } = await open(c, `database/${c.meta.ids.mysql}`, { settle: 4500 });
    await tryClick(page.locator('.main-tabs .mt', { hasText: 'Builder' }), 'builder tab');
    await page.getByTitle('Add orders to the canvas', { exact: true }).waitFor({ timeout: 20_000 });
    await wait(800);
    const rec = await record(page);
    await wait(500);
    await glide(page, page.getByTitle('Add orders to the canvas', { exact: true }));
    await wait(900);
    await glide(page, page.getByTitle('Add customers to the canvas', { exact: true }));
    await wait(1100);
    await glide(page, page.getByLabel('Select orders.region'));
    await wait(700);
    await glide(page, page.getByRole('button', { name: 'Aggregate' }));
    await wait(700);
    const agg = page.locator('.sel-row').nth(1);
    await agg.getByLabel('Aggregate', { exact: true }).selectOption('SUM');
    await wait(500);
    await agg.getByLabel('Aggregate of').selectOption('orders.total_cents');
    await wait(900);
    const having = page.locator('section[aria-labelledby="qb-having"]');
    await glide(page, having.getByRole('button', { name: 'Condition', exact: true }));
    await wait(600);
    await having.locator('.qb-row.cond').first().getByLabel('Value').fill('20');
    await wait(700);
    await glide(page, page.getByRole('button', { name: 'Sort', exact: true }));
    await wait(1400);
    await still(page, c, 'db-builder');
    await glide(page, page.locator('.sql-actions .btn.primary', { hasText: 'Run' }));
    await wait(3500);
    await still(page, c, 'db-results');
    await rec.stop(join(c.out, 'db-builder.mp4'));
    await context.close();
  },
  // The demo ClickHouse (read-only connection): a query, a refused write, the
  // history across connections and the process list.
  'db-ch': async (c) => {
    if (!c.meta.ids.clickhouse) return console.log('  (no clickhouse)');
    const { context, page } = await open(c, `database/${c.meta.ids.clickhouse}`, { settle: 5000 });
    await tryClick(page.locator('.main-tabs .mt', { hasText: 'Query' }), 'query tab');
    await wait(1200);
    const content = page.locator('.qe-edit .cm-content').first();
    const run = async (sql) => {
      await content.click({ timeout: 15_000 });
      await page.keyboard.press('ControlOrMeta+A');
      await page.keyboard.press('Backspace');
      await typeSlow(page, sql, 18);
      await wait(400);
      await page.keyboard.press('Escape'); // close the completion popup
      await wait(300);
      await page.keyboard.press('ControlOrMeta+Enter');
    };
    const rec = await record(page);
    await wait(500);
    await run("SELECT region, count() AS orders, round(sum(total_cents) / 100) AS revenue\nFROM shopdb.orders WHERE status != 'refunded'\nGROUP BY region ORDER BY revenue DESC");
    await wait(3500);
    await still(page, c, 'db-query');
    await run("ALTER TABLE shopdb.orders DELETE WHERE status = 'refunded'");
    await wait(3000);
    await still(page, c, 'db-readonly');
    await rec.stop(join(c.out, 'db-ch.mp4'));
    if (await tryClick(page.getByRole('tab', { name: 'History', exact: true }).or(page.getByRole('button', { name: 'History', exact: true })), 'history tab')) {
      await wait(1200);
      await page.locator('select.hist-scope').selectOption('true').catch(() => console.log('  (skip: history scope)'));
      await wait(2000);
      await still(page, c, 'db-history');
    }
    try {
      await page.getByRole('button', { name: 'More actions for warehouse · clickhouse' }).first().click({ timeout: 6000 });
      await wait(600);
      if (await tryClick(page.getByText('Processes…', { exact: true }), 'processes')) {
        await wait(3500);
        await still(page, c, 'db-processes');
      }
    } catch {
      console.log('  (skip: connection menu)');
    }
    await context.close();
  },
  'db-mongo': async (c) => {
    if (!c.meta.ids.mongo) return console.log('  (no mongo)');
    const { context, page } = await open(c, `database/${c.meta.ids.mongo}`, { settle: 5000 });
    await tryClick(page.locator('.main-tabs .mt', { hasText: 'Query' }), 'query tab');
    await wait(1200);
    const content = page.locator('.qe-edit .cm-content').first();
    await content.click({ timeout: 15_000 });
    await page.keyboard.press('ControlOrMeta+A');
    await page.keyboard.insertText('db.orders.find({ status: "paid" }).sort({ totalCents: -1 })');
    await wait(500);
    await page.keyboard.press('ControlOrMeta+Enter');
    await wait(4500);
    await still(page, c, 'db-mongo');
    await context.close();
  },
  'db-dashboard': async (c) => {
    if (!c.meta.ids.mysql) return;
    const { context, page } = await open(c, `database/${c.meta.ids.mysql}`, { settle: 4000 });
    await tryClick(page.locator('.main-tabs .mt', { hasText: 'Dashboards' }), 'dashboards tab');
    await wait(5000);
    await still(page, c, 'db-dashboard');
    await context.close();
  },
  brokers: async (c) => {
    const { context, page } = await open(c, c.meta.ids.kafka ? `brokers/${c.meta.ids.kafka}` : 'brokers', { settle: 4000 });
    await tryClick(page.getByText('orders.events').first(), 'topic');
    await wait(2500);
    await tryClick(page.getByRole('tab', { name: /Messages/ }).or(page.getByRole('button', { name: /^Messages/ })), 'messages');
    await wait(3000);
    await still(page, c, 'brokers');
    await context.close();
  },
  aws: route('aws', 'aws', 3500),
  kubernetes: route('kubernetes', 'kubernetes', 3500),
  api: async (c) => {
    const { context, page } = await open(c, 'api', { settle: 3500 });
    await tryClick(page.getByText('Health check', { exact: true }), 'request');
    await wait(1500);
    await tryClick(page.getByRole('button', { name: /^Send/ }), 'send');
    await wait(3000);
    await still(page, c, 'api');
    await context.close();
  },
  browser: async (c) => {
    const { context, page } = await open(c, 'browser', { settle: 3000 });
    // Browser v2 (the default): the address field is labelled "Address".
    const url = page.getByRole('textbox', { name: 'Address' });
    await url.click({ timeout: 15_000 });
    await page.keyboard.type('https://www.rust-lang.org/learn');
    await page.keyboard.press('Enter');
    await wait(7000);
    await still(page, c, 'browser');
    await context.close();
  },
  // One governed MCP server made available in every workspace: the
  // "Available in…" dialog, the share confirm, then the server as another
  // workspace sees it.
  'mcp-scope': async (c) => {
    const { mkdirSync } = await import('node:fs');
    const dir = join(c.meta.home, 'Code', 'acme-mobile');
    mkdirSync(dir, { recursive: true });
    const other = await api(c, 'POST', '/workspaces', { name: 'Acme Mobile', root_path: dir });
    const { context, page } = await open(c, 'mcp/servers', { settle: 3500 });
    const row = page.getByTestId('mcp-server-row').filter({ hasText: 'inventory' }).first();
    await row.waitFor({ timeout: 20_000 });
    await glide(page, row.getByRole('button', { name: 'More actions for inventory' }));
    await wait(600);
    await glide(page, page.getByRole('menuitem', { name: 'Available in…' }));
    const dlg = page.getByRole('dialog').filter({ hasText: 'is available' });
    await dlg.getByLabel('Available in').selectOption('all');
    await wait(900);
    await still(page, c, 'mcp-scope');
    await glide(page, dlg.getByTestId('mcp-scope-save'));
    const confirm = page.getByRole('dialog').filter({ hasText: 'Share MCP server' });
    if (await confirm.isVisible({ timeout: 8000 }).catch(() => false)) {
      await wait(900);
      await still(page, c, 'mcp-scope-confirm');
      await glide(page, confirm.getByRole('button', { name: 'Share', exact: true }));
    }
    await row.getByTestId('mcp-server-scope').filter({ hasText: 'All workspaces' }).waitFor({ timeout: 20_000 }).catch(() => {});
    await wait(1200);
    await still(page, c, 'mcp-scope-all');
    await context.close();
    if (other?.id) {
      const o = await c.newContext({ extra: [{ name: 'otto_workspace', value: other.id }] });
      const p = await o.newPage();
      await p.goto(`${UI}/#/mcp/servers`);
      await p.getByTestId('mcp-server-row').filter({ hasText: 'inventory' }).first().waitFor({ timeout: 30_000 }).catch(() => {});
      await wait(2000);
      await still(p, c, 'mcp-scope-shared');
      await o.close();
    }
  },
  // Check for Updates: the desktop shell is mocked exactly as
  // ui/e2e/desktop-updates.spec.ts does (invoke + the otto://update and
  // otto://menu events); the restart impact is the daemon's real count.
  updates: async (c) => {
    const notes = [
      '### What’s new in 0.7.4',
      '- **Compact ~88 MB build & ~60% leaner WebView memory.** Lazy views, instant cold-load IDE with viewport-first inlay hints and semantic tokens.',
      '- **Security scanner suite.** Opengrep, Trivy, gosec, Gitleaks, govulncheck, static API Routes discovery and OWASP ZAP DAST.',
      '- **Git, Product & Updater.** Git Worktrees, repo tabs and always-visible Pull/Push; 28 bundled Blender 3D skills in Product; smart auto-updater superseding stale staged releases.',
    ].join('\n');
    const AVAILABLE = { phase: 'available', current: '0.7.3', version: '0.7.4', channel: 'release', notes, date: '2026-12-03T08:35:00Z', size: 88 * 1024 * 1024, received: 0, last_check: 1_796_280_000, auto_install: false, skipped: null, release_url: 'https://example.com/releases/0.7.4' };
    const context = await c.newContext({});
    await context.addInitScript((init) => {
      const callbacks = new Map();
      const listeners = new Map();
      let id = 0;
      const fx = { calls: [], state: init, emit(event, payload) { for (const h of listeners.get(event) ?? []) callbacks.get(h)?.({ event, id: 0, payload }); } };
      Object.assign(window, {
        __upd: fx,
        __OTTO_WIN__: 'main',
        __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
        __TAURI_INTERNALS__: {
          metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
          transformCallback(cb) { callbacks.set(++id, cb); return id; },
          unregisterCallback(key) { callbacks.delete(key); },
          convertFileSrc: (p) => p,
          async invoke(command, args = {}) {
            fx.calls.push({ command, args });
            if (command === 'plugin:event|listen') { const ev = String(args.event); listeners.set(ev, [...(listeners.get(ev) ?? []), Number(args.handler)]); return ++id; }
            if (command === 'windows_registry') return ['main'];
            if (command === 'update_state' || command === 'update_download' || command === 'update_check') return fx.state;
            return null;
          },
        },
      });
    }, { phase: 'up_to_date', current: '0.7.3', channel: 'release', last_check: 1_796_280_000 });
    const page = await context.newPage();
    await page.goto(`${UI}/#/agents/${c.meta.ids.sessions[0]}`);
    await page.locator('.navigator').first().waitFor({ timeout: 60_000 }).catch(() => {});
    await wait(3500);
    const emit = (ev, p) => page.evaluate(([e, x]) => window.__upd.emit(e, x), [ev, p]);
    // Otto ▸ Check for Updates… : the shell starts the check and tells the window.
    await emit('otto://update', { phase: 'checking', current: '0.7.3', channel: 'release' });
    await emit('otto://menu', 'check-updates');
    await wait(1200);
    await still(page, c, 'update-checking');
    await page.evaluate((s) => { window.__upd.state = s; }, AVAILABLE);
    await emit('otto://update', AVAILABLE);
    await page.getByTestId('update-dialog').waitFor({ timeout: 10_000 }).catch(() => {});
    await wait(1500);
    await still(page, c, 'update-available');
    const rec = await record(page);
    await wait(400);
    await glide(page, page.getByTestId('update-primary'));
    await wait(500);
    await emit('otto://update', { ...AVAILABLE, phase: 'downloading', received: 37 * 1024 * 1024 });
    await wait(1400);
    await emit('otto://update', { ...AVAILABLE, phase: 'downloading', received: 79 * 1024 * 1024 });
    await wait(900);
    await emit('otto://update', { ...AVAILABLE, phase: 'staged' });
    await page.getByTestId('restart-impact').waitFor({ timeout: 15_000 }).catch(() => console.log('  (no restart impact)'));
    await wait(1800);
    await still(page, c, 'update-staged');
    await rec.stop(join(c.out, 'updates.mp4'));
    await context.close();
  },
  mcp: async (c) => {
    const { context, page } = await open(c, 'mcp/servers', { settle: 3500 });
    await still(page, c, 'mcp');
    await page.goto(`${UI}/#/mcp/activity`);
    await wait(3000);
    await still(page, c, 'mcp-activity');
    await context.close();
  },
  // ── Insight ───────────────────────────────────────────────────────────────
  insights: route('insights', 'insights', 4000),
  usage: async (c) => {
    const { context, page } = await open(c, 'usage', { settle: 3500 });
    await tryClick(page.getByRole('button', { name: 'All', exact: true }), 'all');
    await wait(4000);
    await still(page, c, 'usage');
    await context.close();
  },
  // ── Everywhere ────────────────────────────────────────────────────────────
  channels: route('channels', 'settings/channels', 3000),
  snip: async (c) => {
    // Snips are PNG-only: grab one from the checkout frame in Design Hall.
    let png;
    {
      const { context, page } = await open(c, c.meta.ids.frame ? `design/a/${c.meta.ids.frame}` : 'design', { settle: 4000, dpr: 1 });
      png = (await page.screenshot({ type: 'png', clip: { x: 160, y: 60, width: 1100, height: 520 } })).toString('base64');
      await context.close();
    }
    const s = await api(c, 'POST', '/snips', { data_b64: png, filename: 'checkout.png' });
    const id = s?.id ?? s?.snip?.id;
    if (!id) return console.log('  (snip create failed)');
    const { context, page } = await open(c, `snip/${id}`, { settle: 4000 });
    // Annotate: box the pay button, point an arrow at it.
    const drag = async (x0, y0, x1, y1) => {
      await page.mouse.move(x0, y0);
      await page.mouse.down();
      await page.mouse.move(x1, y1, { steps: 12 });
      await page.mouse.up();
      await wait(400);
    };
    if (await tryClick(page.getByTitle('Rectangle (R)'), 'box tool')) await drag(455, 612, 882, 688);
    if (await tryClick(page.getByTitle('Arrow (A)'), 'arrow tool')) await drag(1060, 790, 900, 668);
    await wait(800);
    await still(page, c, 'snip');
    await context.close();
  },
  // Phone access over a FICTIONAL tailnet (stack.mjs: scripted Tailscale CLI +
  // the serve-like proxy): "Continue on phone" from the runtime thread → pair
  // & open → the phone claims the code → approve on the Mac → the phone opens
  // that same thread, signed in. Real pairing routes, no real tailnet.
  'phone-pair': async (c) => {
    const threads = (await api(c, 'GET', `/workspaces/${c.meta.ids.ws}/runtime-sessions`)) ?? [];
    const tid = threads.find((t) => (t.title ?? '').startsWith('Add a regression test'))?.id;
    if (!tid) return console.log('  (no runtime thread: run threads-runtime first)');
    {
      const { context, page } = await open(c, 'settings/phone-access', { settle: 3500 });
      await still(page, c, 'phone-settings');
      await context.close();
    }
    const { context, page } = await open(c, `threads/${tid}`, {
      settle: 4000,
      extra: [{ name: 'otto_rail_expanded', value: '0' }],
    });
    const phoneBrowser = await c.browser.browserType().launch({ args: [`--host-resolver-rules=MAP ${TAILNET_HOST} 127.0.0.1`, '--use-angle=swiftshader', '--enable-unsafe-swiftshader'] });
    try {
      const rec = await record(page);
      await wait(700);
      // No phone is paired yet, so Continue on phone starts a pairing whose
      // `next` is this thread.
      const created = page.waitForResponse((r) => r.url().endsWith('/phone/pairings') && r.request().method() === 'POST', { timeout: 20_000 });
      created.catch(() => {});
      // The calmer thread header keeps it in the ⋯ menu ("Continue on phone…").
      const direct = page.getByRole('button', { name: /^Continue on phone/ }).first();
      if (await direct.isVisible().catch(() => false)) await glide(page, direct);
      else {
        await glide(page, page.getByRole('button', { name: /^(Thread and view actions|More thread actions)$/ }).first());
        await wait(600);
        await glide(page, page.getByText('Continue on phone…', { exact: true }).first());
      }
      const pairing = await (await created).json();
      await page.locator('canvas.ph-qr').waitFor({ timeout: 15_000 });
      await wait(1600);
      await still(page, c, 'phone-qr');
      // The phone scans it: the same link, through the tailnet.
      const phone = await phoneBrowser.newContext({ ...devices['iPhone 15 Pro'], colorScheme: 'dark' });
      await phone.addInitScript(HIDE_TEMP_PATHS);
      await phone.addInitScript(() => {
        const css = '::-webkit-scrollbar{width:0!important;height:0!important}';
        addEventListener('DOMContentLoaded', () => { const st = document.createElement('style'); st.textContent = css; document.head.appendChild(st); });
      });
      const ph = await phone.newPage();
      ph.on('pageerror', (e) => console.log(`  [phone pageerror] ${e.message.slice(0, 160)}`));
      await ph.goto(`${TAILNET_UI}/${new URL(pairing.url).hash}`);
      await ph.getByText(/\d{3}\s?\d{3}/).first().waitFor({ timeout: 30_000 }).catch(() => {});
      await wait(1800);
      await ph.screenshot({ path: join(c.out, 'phone-pair-code.jpg'), type: 'jpeg', quality: 90 });
      console.log('  still phone-pair-code.jpg');
      await page.getByRole('button', { name: 'Approve', exact: true }).waitFor({ timeout: 20_000 });
      await wait(1500);
      await still(page, c, 'phone-approve');
      await glide(page, page.getByRole('button', { name: 'Approve', exact: true }));
      await wait(2500);
      await rec.stop(join(c.out, 'phone-pair.mp4'));
      await ph.waitForURL(/#\/threads\//, { timeout: 30_000 }).catch(() => {});
      await ph.getByText('Draft PR', { exact: false }).last().waitFor({ timeout: 30_000 }).catch(() => {});
      await wait(3000);
      await ph.screenshot({ path: join(c.out, 'phone-thread.jpg'), type: 'jpeg', quality: 90 });
      console.log('  still phone-thread.jpg');
      await phone.close();
    } finally {
      await phoneBrowser.close();
      await context.close();
    }
  },
  phone: async (c) => {
    const { context, page } = await open(c, 'home', { settle: 6000, viewport: { width: 390, height: 844 }, dpr: 3, mobile: true });
    await still(page, c, 'phone');
    await context.close();
  },
  // The opt-in light version on a phone: five tabs (Workflows among them), one tap back.
  'phone-light': async (c) => {
    const { context, page } = await open(c, 'threads', { settle: 5000, viewport: { width: 390, height: 844 }, dpr: 3, mobile: true });
    await tryClick(page.getByRole('button', { name: /^More/ }), 'more sheet');
    await wait(1200);
    await still(page, c, 'phone-more');
    if (await tryClick(page.getByTestId('light-toggle'), 'light toggle')) {
      await wait(3000);
      await still(page, c, 'phone-light');
      await tryClick(page.getByRole('button', { name: /^Workflows/ }).or(page.getByRole('link', { name: /^Workflows/ })), 'workflows tab');
      await wait(3500);
      await still(page, c, 'phone-light-workflows');
    }
    await context.close();
  },
  // IDE (Beta) on the fictional acme-ledger project (lib/demo-ledger.mjs),
  // shot LAST: its agent chat is a thread that would show in the Threads shots.
  // the tree and the git gutter, a hover, a TypeScript diagnostic, a pytest
  // run in the dock, a breakpoint hit in the Python debugger, then the agent
  // dock proposing a change to the selected function (lib/demo-claude.mjs).
  ide: async (c) => {
    const root = c.meta.ids.ledgerDir;
    if (!root) return console.log('  (no ledger project)');
    const { context, page } = await openIde(c, 'ledger', { extra: [{ name: 'otto_rail_expanded', value: '0' }, { name: 'otto.ide.agent.provider', value: 'claude' }] });
    // The project root's subtitle is the capture's temp path: keep it off camera.
    await page.addStyleTag({ content: '.tree-root-sub,.ws-item-sub,.ws-item-desc,.ws-path{display:none!important}' });
    const editor = page.locator('.ide-editor-area .cm-editor .cm-content').first();
    const lineNo = (n) => page.locator('.ide-editor-area .cm-lineNumbers .cm-gutterElement').filter({ hasText: new RegExp(`^\\s*${n}\\s*$`) }).first();
    await page.getByTestId('ide-project-tree').waitFor({ timeout: 30_000 });
    const rec = await record(page);
    await wait(600);
    await ideFile(page, 'pyapp', 'settlement.py');
    await editor.getByText('MIN_FEE_CENTS = 30').waitFor({ timeout: 15_000 });
    await wait(2500);
    await still(page, c, 'ide-file');
    // The project list keeps the order projects were added in.
    if (await tryClick(page.getByTestId('ide-target-switcher'), 'project switcher')) {
      await wait(1200);
      await still(page, c, 'ide-projects');
      await page.keyboard.press('Escape');
      await wait(500);
    }
    // Hover: the quick-doc of platform_fee, from its call site.
    const call = editor.locator('.cm-line').filter({ hasText: 'fee = max(' }).first();
    const callBox = await call.boundingBox();
    if (callBox) {
      await page.mouse.move(callBox.x + 190, callBox.y + callBox.height / 2, { steps: 20 });
      await wait(2600);
      await page.screenshot({ path: join(c.out, 'ide-hover.jpg'), type: 'jpeg', quality: 90 });
      console.log('  still ide-hover.jpg');
    }
    // A TypeScript diagnostic in the web client.
    await ideFile(page, 'web', 'src', 'totals.ts');
    await wait(6000);
    const bad = editor.locator('.cm-lintRange-error, .cm-ide-diag-error, [class*="lintRange"]').first();
    if (await bad.isVisible().catch(() => false)) {
      const b = await bad.boundingBox();
      await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 16 });
      await wait(1800);
    } else console.log('  (no diagnostic underline)');
    await page.screenshot({ path: join(c.out, 'ide-diagnostic.jpg'), type: 'jpeg', quality: 90 });
    console.log('  still ide-diagnostic.jpg');
    // A restart: the named project comes back with its tabs.
    await page.reload();
    await page.addStyleTag({ content: '.tree-root-sub,.ws-item-sub,.ws-item-desc,.ws-path{display:none!important}' });
    await page.locator('.ide-tab').filter({ hasText: 'settlement.py' }).first().waitFor({ timeout: 30_000 }).catch(() => console.log('  (tabs did not come back)'));
    await wait(3500);
    await still(page, c, 'ide-restored');
    // Run the pytest configuration: output and the test tree in the dock.
    await page.locator('.ide-tab').filter({ hasText: 'settlement.py' }).first().click();
    await wait(800);
    await glide(page, page.getByTestId('ide-run-config-select'));
    await wait(700);
    await glide(page, page.getByTestId('ide-run-config-popover').locator('.run-item').filter({ hasText: 'pytest · settlement' }).first());
    await wait(500);
    await glide(page, page.getByTestId('ide-run-btn'));
    await page.getByTestId('ide-run-panel').getByText(/4 passed/).first().waitFor({ timeout: 40_000 }).catch(() => console.log('  (no "4 passed")'));
    await wait(1800);
    await still(page, c, 'ide-run');
    // Debug: a breakpoint in settle(), the Settle payouts configuration, paused.
    await lineNo(24).waitFor({ timeout: 10_000 });
    await lineNo(24).evaluate((el) => el.scrollIntoView({ block: 'center' }));
    await wait(500);
    const ln = await lineNo(24).boundingBox();
    await page.mouse.move(ln.x + ln.width / 2, ln.y + ln.height / 2, { steps: 18 });
    await wait(300);
    await page.mouse.click(ln.x + ln.width / 2, ln.y + ln.height / 2);
    await wait(700);
    await glide(page, page.getByTestId('ide-run-config-select'));
    await wait(600);
    await glide(page, page.getByTestId('ide-run-config-popover').locator('.run-item').filter({ hasText: 'Settle payouts' }).first());
    await wait(500);
    await glide(page, page.getByTestId('ide-debug-btn'));
    const dbg = page.getByTestId('ide-debugger-panel');
    await dbg.getByText(/Paused/i).first().waitFor({ timeout: 40_000 }).catch(() => console.log('  (debugger never paused)'));
    await dbg.getByText('net', { exact: false }).first().waitFor({ timeout: 15_000 }).catch(() => {});
    await wait(1500);
    const evalBox = dbg.getByLabel('Evaluate expression');
    if (await evalBox.isVisible().catch(() => false)) {
      await evalBox.click();
      await typeSlow(page, 'platform_fee(net)', 60);
      await dbg.getByRole('button', { name: 'Evaluate' }).click();
      await wait(1500);
    }
    await still(page, c, 'ide-debug');
    // Stop the debug session before the agent part.
    await page.getByTestId('ide-stop-btn').click({ timeout: 4000 }).catch(() => {});
    await wait(1200);
    // Typing: a new constant under MIN_FEE_CENTS (then undone).
    await editor.locator('.cm-line').filter({ hasText: 'MIN_FEE_CENTS = 30' }).first().click({ timeout: 8000 }).catch(() => {});
    await page.keyboard.press('End');
    await page.keyboard.press('Enter');
    await typeSlow(page, 'MAX_FEE_CENTS = 2_500  # cap per payout', 45);
    await wait(900);
    await still(page, c, 'ide-typing');
    for (let i = 0; i < 6; i++) await page.keyboard.press('Meta+z');
    await wait(600);
    // Agent: select platform_fee, add it to the agent, ask for a change.
    await page.getByRole('button', { name: 'Collapse bottom dock' }).click({ timeout: 4000 }).catch(() => console.log('  (skip: collapse dock)'));
    await wait(800);
    await lineNo(17).evaluate((el) => el.scrollIntoView({ block: 'center' }));
    await editor.locator('.cm-line').filter({ hasText: 'def platform_fee' }).first().click({ timeout: 8000 });
    await page.keyboard.press('Meta+ArrowLeft');
    await page.keyboard.press('Meta+ArrowLeft');
    for (let i = 0; i < 2; i++) await page.keyboard.press('Shift+ArrowDown');
    await page.keyboard.press('Shift+Meta+ArrowRight');
    await wait(900);
    const add = page.getByTestId('ide-selection-add-agent');
    if (await add.isVisible().catch(() => false)) await glide(page, add);
    else await page.keyboard.press('Meta+Shift+l');
    const composer = page.getByTestId('ide-agent-composer');
    await composer.waitFor({ timeout: 20_000 });
    await wait(900);
    await composer.click();
    await typeSlow(page, 'Round the platform fee to the nearest cent instead of down', 40);
    await wait(500);
    await still(page, c, 'ide-agent-ask');
    await glide(page, page.getByTestId('ide-agent-send'));
    const card = page.getByTestId('ide-agent-proposal').first();
    await card.waitFor({ timeout: 40_000 }).catch(() => console.log('  (no proposal card)'));
    await wait(1800);
    await still(page, c, 'ide-agent');
    const apply = card.getByTestId('ide-agent-apply-proposal');
    if (await apply.isVisible().catch(() => false)) {
      await glide(page, apply);
      await wait(2200);
      await still(page, c, 'ide-agent-applied');
    }
    await rec.stop(join(c.out, 'ide.mp4'));
    await context.close();
  },
  // ── 0.7.4 ─────────────────────────────────────────────────────────────────
  // One sidebar system: the same list pane on Agents, Threads, Git, the IDE
  // and Database; ⋯ › Hide <name> ⌘B, Show <name>; the detail pane (⌥⌘B).
  side: async (c) => {
    const [s0, s1] = c.meta.ids.sessions;
    const pages = [
      ['side-agents', `agents/${s0}`],
      ['side-threads', `threads/${(await runtimeThread(c)) ?? s1 ?? s0}`],
      ['side-git', `git/${c.meta.ids.repo}`],
      ...(c.meta.ids.clickhouse ? [['side-db', `database/${c.meta.ids.clickhouse}`]] : []),
    ];
    pages[0].push([{ name: `otto_pane_view:${s0}`, value: 'chat' }]);
    for (const [name, path, extra = []] of pages) {
      const { context, page } = await open(c, path, { settle: 5000, extra: [{ name: 'otto_rail_expanded', value: '0' }, ...extra] });
      await page.addStyleTag({ content: '.tree-root-sub,.ws-item-sub,.ws-item-desc,.ws-path{display:none!important}' });
      await wait(1500);
      await still(page, c, name);
      await context.close();
    }
    {
      const { context, page } = await openIde(c, 'ledger');
      await ideFile(page, 'pyapp', 'settlement.py');
      await wait(2500);
      await still(page, c, 'side-ide');
      await context.close();
    }
    const tid = await runtimeThread(c);
    const { context, page } = await open(c, `threads/${tid ?? s1 ?? s0}`, { settle: 5000, extra: [{ name: 'otto_rail_expanded', value: '0' }] });
    const rec = await record(page);
    await wait(800);
    await glide(page, page.getByRole('button', { name: 'Threads actions' }).first());
    await wait(900);
    await still(page, c, 'side-menu');
    await glide(page, page.getByRole('menuitem', { name: /^Hide Threads/ }).first());
    await wait(1400);
    await still(page, c, 'side-hidden');
    await glide(page, page.getByTestId('show-list-pane').first());
    await wait(1400);
    await page.keyboard.press('Alt+Meta+b');
    await wait(1800);
    await still(page, c, 'side-detail');
    await rec.stop(join(c.out, 'side.mp4'));
    await context.close();
  },
  // The phone: one header row, ☰, list → item → Back, the Menu drawer.
  'phone-nav': async (c) => {
    const phone = { viewport: { width: 390, height: 844 }, dpr: 3, mobile: true };
    const shot = async (page, name) => {
      // A phone has no pointer: hide the recorder's cursor.
      await page.evaluate(() => { for (const e of document.querySelectorAll('div')) if (e.style.zIndex === '2147483647' || e.style.zIndex === '2147483646') e.style.display = 'none'; }).catch(() => {});
      await wait(400);
      await page.screenshot({ path: join(c.out, `${name}.jpg`), type: 'jpeg', quality: 90 });
      console.log(`  still ${name}.jpg`);
    };
    {
      const { context, page } = await open(c, 'threads', { settle: 5000, ...phone });
      await shot(page, 'pn-list');
      const row = page.getByTestId('threads-sidebar').locator('[data-testid^="thread-row-"] .tr-main').first();
      await row.tap({ timeout: 10_000 }).catch(() => console.log('  (skip: thread row)'));
      await wait(3000);
      await shot(page, 'pn-item');
      await page.getByRole('button', { name: /^Back to / }).first().tap({ timeout: 8000 }).catch(() => console.log('  (skip: phone back)'));
      await wait(2000);
      await shot(page, 'pn-back');
      await page.getByRole('button', { name: 'Open navigator' }).first().tap({ timeout: 8000 }).catch(() => console.log('  (skip: open navigator)'));
      await wait(1500);
      await shot(page, 'pn-drawer');
      await context.close();
    }
    if (c.meta.ids.clickhouse) {
      const { context, page } = await open(c, `database/${c.meta.ids.clickhouse}`, { settle: 5000, ...phone });
      await shot(page, 'pn-db');
      await page.getByRole('button', { name: /^Back to / }).first().tap({ timeout: 8000 }).catch(() => console.log('  (skip: db back)'));
      await wait(2000);
      await shot(page, 'pn-db-list');
      await page.getByTestId('bottomnav-menu').tap({ timeout: 8000 }).catch(() => console.log('  (skip: menu tab)'));
      await wait(1500);
      await shot(page, 'pn-menu');
      await context.close();
    }
  },
  // The language families: Kotlin, C#, Vue and C++ files of acme-polyglot.
  'ide-langs': async (c) => {
    const { context, page } = await openIde(c, 'poly');
    for (const [name, segs] of [
      ['lang-kotlin', ['pricing-kt', 'src', 'main', 'kotlin', 'acme', 'Pricing.kt']],
      ['lang-csharp', ['Refunds', 'RefundPolicy.cs']],
      ['lang-vue', ['storefront-vue', 'src', 'CartTotal.vue']],
      ['lang-cpp', ['native-fees', 'src', 'fees.cpp']],
    ]) {
      try {
        await ideFile(page, ...segs);
        await wait(3500);
        await still(page, c, name);
      } catch (e) {
        console.log(`  (skip: ${name}: ${e.message.split('\n')[0]})`);
      }
    }
    await context.close();
  },
  // Trust project…: zls would run build.zig, so it waits for the person's yes.
  'ide-trust': async (c) => {
    const { context, page } = await openIde(c, 'engine');
    const rec = await record(page);
    await ideFile(page, 'src', 'fees.zig');
    const notice = page.getByTestId('ide-lsp-trust-notice');
    await notice.waitFor({ timeout: 30_000 });
    await wait(1500);
    await still(page, c, 'trust-notice');
    await glide(page, page.getByTestId('ide-lsp-trust-btn'));
    const dlg = page.getByRole('dialog').filter({ hasText: 'Trust project' }).first();
    await dlg.waitFor({ timeout: 10_000 });
    await wait(1200);
    await still(page, c, 'trust-confirm');
    await glide(page, dlg.getByRole('button', { name: 'Trust project', exact: true }));
    await notice.waitFor({ state: 'detached', timeout: 20_000 }).catch(() => console.log('  (notice stayed)'));
    await wait(6000);
    const editor = page.locator('.ide-editor-area .cm-editor .cm-content').first();
    const call = editor.locator('.cm-line').filter({ hasText: 'pub fn platformFee' }).first();
    const box = await call.boundingBox();
    if (box) {
      await page.mouse.move(box.x + 120, box.y + box.height / 2, { steps: 20 });
      await wait(3000);
    }
    await still(page, c, 'trust-done');
    await rec.stop(join(c.out, 'trust.mp4'));
    await context.close();
  },
  // Debug All Tests on the three Zig suites: one step per suite.
  'ide-debug-all': async (c) => {
    const { context, page } = await openIde(c, 'engine');
    await ideFile(page, 'src', 'fees.zig');
    await wait(2500);
    const lineNo = (n) => page.locator('.ide-editor-area .cm-lineNumbers .cm-gutterElement').filter({ hasText: new RegExp(`^\\s*${n}\\s*$`) }).first();
    const ln = await lineNo(5).boundingBox();
    if (ln) await page.mouse.click(ln.x + ln.width / 2, ln.y + ln.height / 2);
    await wait(800);
    const rec = await record(page);
    await glide(page, page.getByTestId('ide-run-config-select'));
    await wait(1200);
    await still(page, c, 'dbgall-popover');
    await glide(page, page.getByTestId('ide-repo-debug-tests-btn').first());
    const steps = page.getByTestId('ide-debug-steps');
    await steps.waitFor({ timeout: 120_000 });
    await page.getByTestId('ide-debugger-panel').getByText(/Paused/i).first().waitFor({ timeout: 120_000 }).catch(() => console.log('  (never paused)'));
    await wait(1500);
    await still(page, c, 'dbgall-step1');
    for (let i = 0; i < 8; i++) {
      const resume = page.getByTestId('ide-debug-resume');
      if (!(await resume.isEnabled().catch(() => false))) break;
      await resume.click().catch(() => {});
      await wait(2500);
      if (i === 2) await still(page, c, 'dbgall-step2');
    }
    await page.getByTestId('ide-debug-step-failed-debug').first().waitFor({ timeout: 120_000 }).catch(() => console.log('  (no failed-test Debug)'));
    await wait(1500);
    await still(page, c, 'dbgall-done');
    await rec.stop(join(c.out, 'dbgall.mp4'));
    await context.close();
  },
  // A notebook on a real ipykernel in the project's .venv.
  'ide-notebook': async (c) => {
    if (!c.meta.ids.projects?.ml) return console.log('  (no notebook project)');
    const { context, page } = await openIde(c, 'ml');
    await ideFile(page, 'notebooks', 'forecast.ipynb');
    await page.getByTestId('ide-notebook-view').waitFor({ timeout: 30_000 });
    await wait(2500);
    await still(page, c, 'nb-open');
    const rec = await record(page);
    await glide(page, page.getByTestId('ide-nb-run-all'));
    await page.locator('img.nb-out-img').first().waitFor({ timeout: 120_000 }).catch(() => console.log('  (no plot)'));
    await page.getByText(/per loop/).first().waitFor({ timeout: 60_000 }).catch(() => console.log('  (no timeit)'));
    await wait(2000);
    await still(page, c, 'nb-run');
    await rec.stop(join(c.out, 'nb.mp4'));
    await context.close();
  },
  // The security scanner suite (Opengrep, Trivy, gosec, Gitleaks, govulncheck,
  // API Routes & OWASP ZAP DAST); captures the SAST run on acme-ledger.
  'ide-security': async (c) => {
    const id = c.meta.ids.projects?.ledger;
    if (!id) return console.log('  (no ledger project)');
    await api(c, 'PUT', `/ide/projects/${encodeURIComponent(id)}/security`, { checks: ['sast'], excludes: [], parallelism: 1, memory_mib: 1024, timeout_secs: 180 });
    const { context, page } = await openIde(c, 'ledger');
    await glide(page, page.getByRole('button', { name: /^Security/ }).first());
    await page.getByTestId('ide-security-page').waitFor({ timeout: 20_000 });
    await wait(1500);
    await still(page, c, 'sec-empty');
    await glide(page, page.getByRole('button', { name: 'Scan now' }).first());
    await wait(4000);
    await still(page, c, 'sec-scanning');
    await page.getByRole('list', { name: 'Security findings' }).waitFor({ timeout: 420_000 }).catch(() => console.log('  (no findings list)'));
    await wait(2500);
    await still(page, c, 'sec-findings');
    await tryClick(page.getByRole('list', { name: 'Security findings' }).getByText('payout_tokens.py').first(), 'finding file');
    await wait(3500);
    await still(page, c, 'sec-gutter');
    // The same findings in Problems.
    await tryClick(page.getByRole('tab', { name: /^Problems/ }).or(page.getByRole('button', { name: /^Problems/ })), 'problems tab');
    await wait(2500);
    await still(page, c, 'sec-problems');
    await context.close();
  },
};

/** The IDE on one of the seeded projects (lib/demo-ide.mjs), its temp path hidden. */
async function openIde(c, key, opts = {}) {
  const name = { ledger: 'acme-ledger', engine: 'acme-engine', poly: 'acme-polyglot', ml: 'acme-ml' }[key];
  const { context, page } = await open(c, 'ide', { settle: 5000, extra: [{ name: 'otto_rail_expanded', value: '0' }], ...opts });
  await page.addStyleTag({ content: '.tree-root-sub,.ws-item-sub,.ws-item-desc,.ws-path{display:none!important}' });
  await page.getByTestId('ide-project-tree').waitFor({ timeout: 30_000 });
  // Pick the project in the switcher (off camera: it lists the temp paths).
  await page.getByTestId('ide-target-switcher').click();
  await page.getByTestId('ide-workspace-popover').getByTestId('ide-named-project-option').filter({ hasText: name }).first().click({ timeout: 10_000 });
  await page.keyboard.press('Escape').catch(() => {});
  await page.getByTestId('ide-project-tree').waitFor({ timeout: 30_000 });
  await wait(2500);
  return { context, page };
}

/** Open a file in the IDE's project tree by its path segments. */
async function ideFile(page, ...segments) {
  const tree = page.getByTestId('ide-project-tree');
  for (let i = 0; i < segments.length; i++) {
    const rel = segments.slice(0, i + 1).join('/');
    const item = tree.locator(`button.tree-item[title="${rel}"], button.tree-item[title$="/${rel}"]`).first();
    await item.waitFor({ timeout: 15_000 });
    if (i === segments.length - 1) await glide(page, item, { click: false }).then(() => item.dblclick());
    else if ((await item.getAttribute('aria-expanded')) !== 'true') await glide(page, item);
    await wait(350);
  }
}

/** The film's runtime thread (made by threads-runtime). */
async function runtimeThread(c) {
  const threads = (await api(c, 'GET', `/workspaces/${c.meta.ids.ws}/runtime-sessions`)) ?? [];
  return threads.find((t) => (t.title ?? '').startsWith('Add a regression test'))?.id ?? null;
}

export { open, still, glide, typeSlow, wait, record };
