import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openApiEditor } from './helpers';

test.use({ serviceWorkers: 'block' });

const preview = 'before\n  match Café  \nnot selected\nmatch 京都\nafter\n';
const shown = '  match Café  \nmatch 京都';
const download = 'For the full body, choose More response actions → Download response…';
const unavailable = 'The clipboard isn’t available here. ';

for (const kind of ['complete', 'cached', 'over limit', 'preview only']) {
  test(`response copy keeps the right text and recovery action for a ${kind} response`, async ({ page }) => {
    const { ctx, base } = await apiCtx();
    const wid = await seedWorkspace(ctx, base).finally(() => ctx.dispose());
    const truncated = kind !== 'complete';
    const cached = kind === 'cached';
    const previewOnly = truncated && !cached;
    const full = cached ? preview + 'outside preview\n' : preview;
    const hint = kind === 'preview only' ? 'Only the response preview is available.' : download;
    // Down until the test says otherwise: right after a boot the client itself
    // repeats a GET that answers 503 (lib/daemonReads.ts).
    let executions = 0, reads = 0, refusals = 0, rawDown = cached;
    const unexpected: string[] = [];

    // Local responses only. A rejected full read must never fall back to copying the preview.
    await page.route('**/api-client/**', async route => {
      const req = route.request();
      const path = new URL(req.url()).pathname;
      if (path.endsWith('/execute')) {
        executions++;
        return route.fulfill({ json: {
          status: 200, status_text: 'OK', headers: [], body: preview, body_base64: '',
          body_id: cached || kind === 'over limit' ? 'fixture' : null, truncated, too_large: false,
          size_bytes: truncated ? 10 * 1024 * 1024 + Number(kind === 'over limit') : Buffer.byteLength(preview),
          duration_ms: 1, content_type: 'text/plain', trace: [],
        } });
      }
      if (path.endsWith('/responses/fixture/raw') && cached && req.method() === 'GET') {
        if (rawDown) {
          refusals++;
          return route.fulfill({ status: 503, body: 'synthetic refusal' });
        }
        reads++;
        return route.fulfill({ contentType: 'text/plain; charset=utf-8', body: full });
      }
      if (req.method() === 'GET' && !path.includes('/responses/')) return route.continue();
      unexpected.push(path);
      return route.abort();
    });
    await page.addInitScript(({ wid, scheme }) => {
      localStorage.setItem('otto_workspace', wid);
      localStorage.setItem('otto_scheme', scheme);
      // Block native downloads and mock both clipboard paths, even on failure.
      document.addEventListener('click', e => {
        if (e.target instanceof HTMLAnchorElement && e.target.hasAttribute('download')) {
          e.preventDefault();
          document.body.dataset.download = 'attempted';
        }
      }, true);
      Object.defineProperty(document, 'hasFocus', { value: () => true });
      Object.defineProperty(navigator, 'clipboard', { value: {
        writeText: async (text: string) => {
          document.body.dataset.copied = text;
          if (!document.body.dataset.allowCopy) throw new Error('Fixture refusal');
        },
      } });
      document.execCommand = command => {
        if (command === 'copy') document.body.dataset.fallback = 'attempted';
        return false;
      };
    }, { wid, scheme: process.env.OTTO_TASK_THEME ?? 'light' });

    await openApiEditor(page);
    const button = (name: string) => page.getByRole('button', { name, exact: true });
    const item = (name: string) => page.getByRole('menuitem', { name, exact: true });
    const more = button('More response actions');
    const toast = page.locator('.toasts .toast');
    const body = page.locator('body');
    const result = async (title: string, message: string, text?: string) => {
      await expect(toast).toHaveCount(1);
      await expect(toast.locator('.toast-title')).toHaveText(title);
      if (message) await expect(toast.locator('.toast-body')).toHaveText(message);
      else await expect(toast.locator('.toast-body')).toHaveCount(0);
      expect(await body.getAttribute('data-copied')).toBe(text ?? null);
      expect(await body.getAttribute('data-fallback')).toBe(title === 'Couldn’t copy' ? 'attempted' : null);
      await toast.getByRole('button', { name: 'Dismiss' }).click();
      await expect(toast).toHaveCount(0);
      await body.evaluate(el => { el.removeAttribute('data-copied'); el.removeAttribute('data-fallback'); });
    };
    await page.getByLabel('Request URL', { exact: true }).fill('https://response.example.invalid/fixture');
    await button('Send').click();
    const filter = page.getByRole('textbox', { name: /Search response text/ });
    await button('Search the response').click();
    await expect(filter).toBeFocused();
    const warning = page.locator('.notice.warn');
    if (truncated) {
      // A preview can be shorter than the live cap. Café and 京都 also make
      // the UTF-8 byte length different from the JS string length.
      await expect(warning).toContainText(`Partial response · ${Buffer.byteLength(preview)} B of text. ${hint}`);
    } else {
      await expect(warning).toHaveCount(0);
    }
    const direct = page.locator('.head').filter({ has: more }).getByRole('button', {
      name: previewOnly ? 'Copy preview' : 'Copy', exact: true,
    });
    await direct.click();
    if (cached) {
      await result('Couldn’t load the full response', 'Nothing was copied. Try again or download the response from More response actions.');
      rawDown = false;
      await direct.click();
    }
    await result('Couldn’t copy', unavailable + (truncated ? hint : 'Select the text and copy it manually.'), full);

    await filter.fill('match ');
    await expect(page.locator('.filter-badge')).toHaveText('2 matches');
    await expect(direct).toHaveCount(0);
    await more.press('Enter');
    const action = item('Download response…');
    await expect(action).toBeVisible();
    await expect(action).toBeEnabled();
    await page.keyboard.press('Escape');
    await expect(action).toBeHidden();
    const copy = async (name: string) => { await more.click(); await item(name).click(); };
    await copy('Copy shown');
    await result('Couldn’t copy', unavailable + hint, shown);
    const choice = previewOnly ? 'Copy preview' : 'Copy full body';
    await copy(choice);
    await result('Couldn’t copy', unavailable + hint, full);

    await body.evaluate(el => el.setAttribute('data-allow-copy', 'true'));
    await copy('Copy shown');
    await result('Shown text copied', '', shown);
    await copy(choice);
    await result(previewOnly ? 'Response preview copied (truncated)' : 'Full response body copied', previewOnly ? hint : '', full);
    // One full read for each copy of the whole body, none for "Copy shown".
    expect(reads).toBe(cached ? 3 : 0);
    expect(refusals > 0).toBe(cached);
    expect(executions).toBe(1);
    expect(unexpected).toEqual([]);
    expect(await body.getAttribute('data-download')).toBeNull();
  });
}
