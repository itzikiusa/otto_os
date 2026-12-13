import { test, expect } from '@playwright/test';

test.use({ serviceWorkers: 'block' });

test('changing the log file and read mode keeps Live polling the selected file', async ({ page }) => {
  const files = ['ottod.log.2026-01-20', 'ottod.log.2026-01-21'];
  const reads: string[] = [];
  await page.route('**/logs/daemon?*', route => {
    const params = new URL(route.request().url()).searchParams;
    const selected = params.get('file') ?? files[1];
    const mode = params.get('mode');
    const offset = Number(params.get('offset') || 0);
    const first = selected === files[0] ? 'Day one\n' : 'Day two\n';
    const data = first + 'Additional line\n';
    if (mode !== 'since') reads.push(`${selected} ${mode}`);
    const content = mode === 'since' ? data.slice(offset) : first;
    return route.fulfill({ json: {
      log_dir: '/tmp/sample-logs', files: files.map(name => ({ name, size: data.length, modified_ms: 1 })),
      selected, mode, content, offset, next_offset: offset + content.length, truncated: false,
    } });
  });
  await page.goto('/#/settings/logs');
  const view = page.getByRole('textbox', { name: 'Daemon log' });
  await expect(view).toContainText('Day two');
  await page.getByRole('combobox', { name: 'File' }).selectOption(files[0]);
  await expect(view).toContainText('Day one');
  await page.getByRole('combobox', { name: 'Read' }).selectOption('tail');
  await expect(page.getByRole('button', { name: 'Refresh', exact: true })).toBeEnabled();
  await expect(view).toContainText('Additional line');
  await expect(view).not.toContainText('Day two');
  expect(reads).toEqual([`${files[1]} all`, `${files[0]} all`, `${files[0]} tail`]);
});
