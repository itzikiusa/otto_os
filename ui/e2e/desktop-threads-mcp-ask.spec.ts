import { test } from '@playwright/test';
import { checkMcpAsk, checkPersonalSlackAsk, checkSlackUpload } from './threads-mcp-ask-fixture';

// An app's (MCP) approval in a thread's dock, at 1600 wide (threads-mcp-ask-fixture.ts).
test('an app approval reads as a sentence; its arguments are details', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.setViewportSize({ width: 1600, height: 900 });
  await checkMcpAsk(page, '1600');
});

test('a personal Slack approval only offers one-time decisions', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await checkPersonalSlackAsk(page);
});

test('Slack upload shows the file and destination before approval', async ({ page }, info) => {
  test.skip(!['desktop-browser'].includes(info.project.name), 'representative screen sizes');
  await checkSlackUpload(page, info.project.name);
});
