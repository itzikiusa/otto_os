import { expect, test, type Page } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

// Search for instructions inside the articles rather than their titles. A
// title-only fallback cannot satisfy these queries if the full text fails.
const journeys = [
  { id: 'api', title: 'API client', query: 'reconnect', line: 'To reconnect after', labels: ['Disconnect', 'Disconnected', 'Connection error', 'Connect'] },
  { id: 'git', title: 'Git', query: 'View report', line: 'If a commit fails', labels: ['View report', 'Commit failed', 'Back to draft'] },
  { id: 'browser', title: 'Browser', query: 'Reload file', line: 'rereads a Mac path', labels: ['Reload file', 'Open file…', 'Back to browser'] },
  { id: 'ide', title: 'IDE', query: 'go.sum', capture: 'go-sum', line: 'To check a missing', labels: ['Files', 'Preview Go Mod Tidy…'] },
  { id: 'ide', title: 'IDE', query: 'saved report', capture: 'saved-report', line: 'To open a saved report', labels: ['project', 'Security', 'Files', '⋯ → Security'] },
  { id: 'connections', title: 'Connections', query: 'Open sessions', line: 'return from the workbench', labels: ['All connections', 'Open', 'Open sessions', 'Current', 'Draft'] },
  { id: 'database', title: 'Database Explorer', query: 'Use for queries', line: 'Double-click a database or schema', labels: ['Use for queries', 'In use'] },
  { id: 'database', title: 'Database Explorer', query: 'BLOB', line: 'Double-click a BLOB', labels: ['Pretty JSON', 'Source', 'Hex'] },
  { id: 'database', title: 'Database Explorer', query: 'Stage change', line: 'To change an editable value', labels: ['Edit', 'Format JSON', 'Stage change', 'Review & apply'] },
  { id: 'agents', title: 'Agents', query: 'Broadcast message', line: 'To choose recipients', labels: ['Broadcast message', 'Sessions'] },
  { id: 'git', title: 'Git', query: 'Works (good)', capture: 'bisect', line: 'During a bisect', labels: ['Recovery tools', 'Works (good)', 'Broken (bad)', 'Can’t test (skip)'] },
  { id: 'browser', title: 'Browser', query: 'Downloads from web pages', capture: 'download-settings', line: 'lets an admin choose', labels: ['Downloads from web pages', 'Keep in quarantine', 'Block'] },
  { id: 'ide', title: 'IDE', query: 'Apply to lines', capture: 'wrap', line: 'To add a prefix or suffix', labels: ['Multi-cursor & column editing', 'Wrap', 'Before each line', 'After each line', 'Apply to lines'] },
  { id: 'kubernetes', title: 'Kubernetes', query: 'Remove cluster', line: 'The card menu includes', labels: ['Open', 'Test connection', 'Refresh capabilities', 'Manage access…', 'Edit…', 'Remove cluster…', 'Update kubeconfig…'] },
  { id: 'mcp', title: 'MCP', query: 'Connect from outside', line: 'show only the tools of one profile', labels: ['Profile menu', 'Manage profiles…', 'Make default', 'Connect from outside', '.mcp.json', 'HTTP', 'Codex'] },
];

// The first-use destinations the F7-187 audit names (IDE, Agents,
// Connections): "Open ‹guide›" really leaves Help for them, and Back must
// bring the same guide, search and reading position back. Every other guide
// keeps the trial click: its module is outside that audit.
const arrives: Record<string, (page: Page, narrow: boolean) => Promise<void>> = {
  ide: page => expect(page.getByRole('heading', { level: 1, name: 'IDE', exact: true })).toBeVisible(),
  connections: page => expect(page.getByRole('heading', { level: 1, name: 'Connections', exact: true })).toBeVisible(),
  // Agents has no page title wide (the tab strip is its row): its list
  // is the landmark, plus the Navigator's current page where it shows.
  agents: async (page, narrow) => {
    await expect(page.getByRole('complementary', { name: 'Agents', exact: true })).toBeVisible();
    if (!narrow) await expect(page.getByRole('navigation', { name: 'Navigator' }).locator('[data-nav-id="agents"]')).toHaveAttribute('aria-current', 'page');
    else await expect(page.getByRole('heading', { level: 1, name: 'Agents', exact: true })).toBeVisible();
  },
};

// Help and the pages it opens stay in the app: no other origin in the tab, no
// popup, and no request or socket to a host other than this machine. The
// page's tour-film stubs take precedence over this context route, so only the
// film (which they abort as offline) is exempt; anything else external fails.
async function stayLocal(page: Page) {
  const external: string[] = [];
  const local = (url: URL) =>
    !/^(https?|wss?):$/.test(url.protocol) || ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  await page.context().route(url => !local(url), r => {
    external.push(r.request().url());
    return r.abort('blockedbyclient');
  });
  page.on('websocket', ws => { if (!local(new URL(ws.url()))) external.push(ws.url()); });
  page.context().on('page', p => { if (p !== page) external.push('popup ' + p.url()); });
  let origin = '';
  return () => {
    origin ||= new URL(page.url()).origin;
    expect(new URL(page.url()).origin).toBe(origin);
    expect(external, external.join('\n')).toEqual([]);
  };
}

for (const narrow of [false, true]) test.describe(narrow ? 'phone' : 'desktop', () => {
  test.use({ hasTouch: narrow, serviceWorkers: 'block', viewport: narrow ? { width: 390, height: 844 } : { width: 1280, height: 840 } });
  test('Help from the navigator finds current request, commit, file and connection instructions', async ({ page }) => {
    await taskTheme(page);
    await page.addInitScript(() => {
      localStorage.setItem('otto_mock', '1');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_rail_expanded', '1');
      localStorage.setItem('otto_bar_pref', 'hidden');
    });
    const local = await stayLocal(page);
    await page.route('**/walkthroughs/resolve**', r => r.fulfill({ status: 502, json: {} }));
    await page.route(/otto-tour[^/]*\.(mp4|jpg|vtt)(\?(?!import)|$)/, r => r.abort('internetdisconnected'));
    await page.goto('/#/home');
    local();
    if (narrow) await page.getByRole('button', { name: 'Open navigator', exact: true }).tap();
    const help = page.getByRole('navigation', { name: 'Navigator' }).getByRole('button', { name: 'Help', exact: true });
    if (narrow) await help.tap();
    else await help.press('Enter');
    const search = page.getByRole('searchbox', { name: 'Filter guides' });
    const article = page.getByTestId('guide-article');
    for (const { id, title, query, line, labels, capture } of journeys) await test.step(title, async () => {
      await search.fill(query);
      const match = page.getByTestId('guide-row').filter({ has: page.getByText(title, { exact: true }) });
      await expect(match).toBeVisible();
      if (narrow) await match.tap();
      else await match.press('Enter');
      await expect(article).toHaveAttribute('data-guide-id', id);
      await expect(page).toHaveURL(new RegExp('#/walkthroughs/' + id + '$'));
      await expect(article.getByRole('heading', { name: title, exact: true })).toBeVisible();
      if (id === 'git') {
        const tabs = article.getByRole('listitem').filter({ hasText: 'The PR page opens with' });
        await expect(tabs.locator('strong')).toHaveText(['Conversation', 'Commits', 'Files', 'AI review']);
        await expect(article).toContainText('Open on GitHub');
      }
      if (id === 'browser') {
        await expect(article).toContainText('Some content may be missing');
        await expect(article).toContainText('Allow agent sessions to autofill this credential');
      }
      const instruction = article.getByRole('listitem').filter({ hasText: line });
      await expect(instruction.locator('strong')).toHaveText(labels);
      // The activation itself must reveal the result, even for a different
      // query in the already-open guide. No test-side scrolling.
      await expect(instruction).toHaveAttribute('data-guide-match', '');
      await expect(instruction).toBeInViewport({ ratio: 0.99 });
      await expectFullyInViewport(page, instruction, title + ' instructions');
      const open = page.getByRole('button', { name: 'Open ' + title, exact: true });
      await expect(open).toBeEnabled();
      await expectFullyInViewport(page, open, title + ' shortcut');
      const name = id === 'database' ? query.toLowerCase().replaceAll(' ', '-') : id;
      await taskEvidence(page, capture ?? name);
      const arrive = arrives[id];
      if (!arrive) {
        // Check the hit target without leaving Help or starting module loads.
        if (narrow) await open.tap({ trial: true });
        else await open.click({ trial: true });
      } else {
        if (narrow) await open.tap();
        else await open.click();
        await expect(page).toHaveURL(new RegExp('#/' + id + '(?:/|$)'));
        await expect(article).toBeHidden();
        await arrive(page, narrow);
        local();
        // Wide, Agents reopens the most recent session on arrival as its own
        // history entry (router.go, AgentsPage's auto-open): Back steps out of
        // that session to Agents first. A phone never auto-opens one.
        if (id === 'agents' && !narrow) {
          await expect(page).toHaveURL(/#\/agents\/[^/]+$/);
          await page.goBack();
          await expect(page).toHaveURL(/#\/agents$/);
          await arrive(page, narrow);
        }
        // Browser Back: the guide, its search and the revealed instruction
        // come back without another search or test-side scrolling.
        await page.goBack();
        await expect(page).toHaveURL(new RegExp('#/walkthroughs/' + id + '$'));
        await expect(article).toHaveAttribute('data-guide-id', id);
        await expect(article.getByRole('heading', { name: title, exact: true })).toBeVisible();
        if (!narrow) await expect(search).toHaveValue(query);
        await expect(instruction).toBeInViewport({ ratio: 0.99 });
        await expect(open).toBeEnabled();
      }
      local();
      if (narrow) {
        await page.getByRole('button', { name: 'Back to Guides' }).tap();
        await expect(search).toHaveValue(query);
      }
    });
  });
});

for (const narrow of [false, true]) test.describe(narrow ? 'phone keys' : 'desktop keys', () => {
  test.use({ hasTouch: narrow, serviceWorkers: 'block', viewport: narrow ? { width: 375, height: 812 } : { width: 1280, height: 840 } });
  test('Help guide rows leave composing arrows alone and still handle normal arrows', async ({ page }) => {
    await taskTheme(page);
    await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
    const local = await stayLocal(page);
    await page.route('**/walkthroughs/resolve**', r => r.fulfill({ status: 502, json: {} }));
    await page.route(/otto-tour[^/]*\.(mp4|jpg|vtt)(\?(?!import)|$)/, r => r.abort('internetdisconnected'));
    await page.goto('/#/walkthroughs');
    local();
    const search = page.getByTestId('guide-search');
    await search.fill('imported report');
    const rows = page.getByTestId('guide-row');
    await expect(rows.first()).toHaveAttribute('data-guide', 'ide');
    const next = rows.nth(1);
    await expect(next).toBeVisible();
    const nextId = await next.getAttribute('data-guide');
    const initial = page.url();
    await rows.first().focus();
    for (const legacy of [false, true]) {
      const accepted = await rows.first().evaluate((row, legacy) => {
        const event = new KeyboardEvent('keydown', {
          key: 'ArrowDown', bubbles: true, cancelable: true, isComposing: !legacy,
        });
        if (legacy) Object.defineProperty(event, 'keyCode', { value: 229 });
        return row.dispatchEvent(event);
      }, legacy);
      expect(accepted).toBe(true);
      await expect(rows.first()).toBeFocused();
      await expect(page).toHaveURL(initial);
    }
    await page.keyboard.press('ArrowDown');
    await expect(next).toBeFocused();
    if (narrow) {
      await expect(page).toHaveURL(initial);
      await page.keyboard.press('Enter');
    }
    await expect(page.getByTestId('guide-article')).toHaveAttribute('data-guide-id', nextId!);
    if (narrow) {
      await page.getByRole('button', { name: 'Back to Guides' }).press('Enter');
      await expect(search).toHaveValue('imported report');
      await expect(next).toBeFocused();
    }
    local();
  });
});
