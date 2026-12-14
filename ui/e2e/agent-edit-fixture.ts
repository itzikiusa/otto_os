import type { APIRequestContext, Page } from '@playwright/test';
import { expect } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tempDir } from './seed';

export async function editing(ctx: APIRequestContext, api: string, workspace: string, cwd: string, title: string, mark: string, options?: { file?: string; checkpoint?: boolean; line?: number }) {
  const sessionId = randomUUID();
  const path = join(tempDir('otto-edits-'), sessionId + '.jsonl');
  const created = await ctx.post(`${api}/workspaces/${workspace}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title, cwd, meta: { origin: 'e2e', nested_provider: 'claude', run_id: options?.checkpoint ? 'test-run' : undefined, e2e_transcript_path: path } },
  });
  expect(created.ok(), await created.text()).toBeTruthy();
  const meta = { sessionId, cwd, timestamp: new Date().toISOString() };
  const file = options?.file ?? 'src/version.ts';
  const line = options?.line ?? (options?.checkpoint ? 2 : 20);
  const records = [
    { ...meta, type: 'user', uuid: 'u1', message: { role: 'user', content: 'Review the release label' } },
    { ...meta, type: 'assistant', uuid: 'a', requestId: 'req', message: { id: 'msg', role: 'assistant', content: [
      { type: 'tool_use', id: 'change', name: 'Edit', input: { file_path: file, old_string: 'const label = 1', new_string: mark } },
    ] } },
    { ...meta, type: 'user', uuid: 'u2', message: { role: 'user', content: [
      { type: 'tool_result', tool_use_id: 'change', content: 'ok' },
    ] }, toolUseResult: { filePath: file, structuredPatch: [
      { oldStart: line, oldLines: 3, newStart: line, newLines: 3, lines: [' before', '-const label = 1', '+' + mark, ' after'] },
      ...(options?.checkpoint ? [{ oldStart: 7, oldLines: 1, newStart: 7, newLines: 1, lines: ['-previous', '+other change'] }] : []),
    ] } },
    { ...meta, type: 'assistant', uuid: 'a2', requestId: 'req2', message: { id: 'msg2', role: 'assistant', content: [{ type: 'text', text: 'Finished ' + title }] } },
  ];
  writeFileSync(path, records.map(r => JSON.stringify(r)).join('\n') + '\n');
  return (await created.json()).id as string;
}

export async function prepare(workspace: string, page: Page, ids: string[]) {
  await page.addInitScript(({ ids, workspace }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
    localStorage.setItem('otto_view_mode', 'tabs');
    for (const id of ids) localStorage.setItem('otto_pane_view:' + id, 'chat');
  }, { ids, workspace });
}
