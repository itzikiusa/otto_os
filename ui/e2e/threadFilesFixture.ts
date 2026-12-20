import { expect, type Page } from '@playwright/test';
import { ITEMS, mockThread, TURNS } from './threadsReadingFixture';

// The report must render its content without running the script. Leave enough
// source below it to catch scroll resets even with a wide, unwrapped editor.
const report = `<!doctype html>
<meta name="color-scheme" content="light dark">
<style>
  body { margin: 8%; font: 16px/1.55 system-ui; }
  small { letter-spacing: .12em; }
  h1 { margin: .35em 0; font: 600 2em/1.2 Georgia; }
  h2 { font-size: 1em; margin: 2em 0 .25em; }
  p { margin: .5em 0; }
  table { width: 100%; border-collapse: collapse; }
  td { padding: .6em 0; border-bottom: 1px solid GrayText; }
  td:last-child { text-align: end; }
</style>
<small>HARBOR · OFFLINE NOTES</small>
<h1>Layout review</h1>
<p>Keep unsent edits beside the note title until the device reconnects.</p>
<h2>Reading width</h2>
<table>
  <tr><td>Phone</td><td>One column</td></tr>
  <tr><td>Tablet</td><td>List and editor</td></tr>
  <tr><td>Desktop</td><td>Full history</td></tr>
</table>
<h2>Next check</h2>
<p>Open a long note, switch to another note and return to the same line.</p>
<script>document.body.innerHTML = "unsafe"</script>` + '\n<!-- comment -->'.repeat(640);

export async function setupFileThread(page: Page, workspaceId: string, phone: boolean, preface = ''): Promise<void> {
  const id = 'older-files-thread';
  await page.addInitScript((small) => {
    if (window !== window.top) return;
    localStorage.setItem('otto_scheme', small ? 'dark' : 'light');
    localStorage.setItem('otto_direction', small ? 'rtl' : 'ltr');
    localStorage.setItem('otto_right_open', '1');
    localStorage.setItem('otto_right_tab', 'files');
  }, phone);
  const answer = { ...ITEMS.at(-1), text: preface + 'Review `results/out.html` and `results/notes.md`.' };
  await mockThread(page, workspaceId, id, [ITEMS[0], answer], TURNS);
  // This thread is outside the most recent page. Only its exact lookup works.
  await page.route('**/api/v1/runtime-sessions', (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/fs/resolve', (r) => {
    const { candidates } = r.request().postDataJSON() as { candidates: string[] };
    return r.fulfill({ json: { results: candidates.map((candidate) => ({
      candidate, exists: true, is_dir: false, path: `/tmp/harbor/${candidate}`,
    })) } });
  });
  await page.route('**/api/v1/fs/read?*', (r) => {
    const path = new URL(r.request().url()).searchParams.get('path')!;
    const html = path.endsWith('.html');
    return r.fulfill({ json: {
      path: '/private' + path, language: html ? 'html' : 'markdown', truncated: false,
      content: html ? report : '# Design notes',
    } });
  });
  await page.goto(`/#/threads/${id}`);
  await expect(page.getByTestId(`runtime-thread-${id}`)).toBeVisible({ timeout: 30_000 });
}
