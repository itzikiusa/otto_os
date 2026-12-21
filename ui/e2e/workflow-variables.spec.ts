import { expect, test } from '@playwright/test';
import { openEditor, openStartForm, selectStep } from './workflowsUi';
import type { WorkflowGraph } from '../src/lib/api/types';

// All endpoints are fixtures, including the saved request. The test never
// runs a workflow, contacts an API host or launches an agent.
test.use({ serviceWorkers: 'block', storageState: { cookies: [], origins: [] }, reducedMotion: 'reduce' });

for (const scheme of ['light', 'dark']) {
  test('workflow variable sources and API path preview · ' + scheme, async ({ page }) => {
    const workspace = { id: 'sample', name: 'Sample', my_role: 'admin', settings: {} };
    const user = { id: 'sam', username: 'sam', display_name: 'Sam', is_root: true };
    const request = { id: 'item', workspace_id: 'sample', name: 'Get item', method: 'GET', url: 'https://sample.invalid/item/{{id}}', body_mode: 'none', updated_at: '2025-01-02T03:04:05Z' };
    const graph: WorkflowGraph = {
      nodes: [
        { id: 'start', name: 'Start', kind: 'manual_trigger', x: 80, y: 0, params: { inputs: [{ key: 'id', label: 'Item ID' }] } },
        { id: 'read', name: 'Read item', kind: 'api_run', x: 80, y: 150,
          params: { request_id: request.id, method: request.method, request_updated_at: request.updated_at, path_bindings: { id: 'input.id' } } },
        { id: 'draft', name: 'Draft', kind: 'agent_prompt', x: 80, y: 300, params: { prompt: 'Summarize the item.' } },
        { id: 'review', name: 'Review', kind: 'agent_prompt', x: 80, y: 450, params: { prompt: 'For {input.id}, {steps.draft.output.reply}' } },
      ],
      edges: [
        { id: 'first', source: 'start', target: 'read' },
        { id: 'second', source: 'read', target: 'draft' },
        { id: 'third', source: 'draft', target: 'review' },
      ],
    };
    const workflow = { id: 'demo', graph, workspace_id: 'sample', name: 'Item review', version: 1,
      created_by: user.id, instructions: '', description: '', created_at: request.updated_at, updated_at: request.updated_at };
    const data: Record<string, unknown> = {
      '/meta': { version: '1.0', api_version: 1, needs_onboarding: false, network_listener: false, tools: [], providers: ['shell'] },
      '/auth/me': { user, real_user: user, impersonating: false },
      '/workspaces': [workspace], '/settings': {}, '/capabilities': { capabilities: {} },
      '/workspaces/sample/workflows': [workflow], '/workflows/demo': workflow,
      '/machine/status': { queued: [], running: [], pressure_floor: null },
      '/workspaces/sample/api-client/requests/summaries': [request],
      '/workspaces/sample/api-client/requests/item': request,
      '/workflows/node-types': graph.nodes.slice(0, 3).map(({ kind }) => ({ kind, label: kind, category: 'Flow', inputs: 1, outputs: 1 })),
    };
    const sends: string[] = [];
    await page.addInitScript((scheme) => {
      localStorage.setItem('otto_token', 'fixture');
      localStorage.setItem('otto_base', location.origin);
      localStorage.setItem('otto_workspace', 'sample');
      localStorage.setItem('otto_scheme', scheme);
    }, scheme);
    await page.routeWebSocket('**/ws/**', () => {});
    await page.route('**/api/v1/**', route => {
      const req = route.request();
      const path = new URL(req.url()).pathname.slice('/api/v1'.length);
      if (req.method() !== 'GET' && /workflows|api-client/.test(path)) sends.push(path);
      return route.fulfill({ json: data[path] ?? [] });
    });
    await openEditor(page, 'demo');
    const desktop = (page.viewportSize()?.width ?? 0) > 1024;
    if (desktop) {
      await selectStep(page, 'review');
      const prompt = page.getByLabel('Prompt', { exact: true });
      await prompt.fill('For ');
      const insert = page.getByRole('button', { name: /Insert variable/ });
      await insert.click();
      await page.getByRole('menuitem', { name: /input.id/ }).click();
      await expect(prompt).toHaveValue('For {input.id}');
      await prompt.press('End');
      await prompt.pressSequentially(', ');
      await insert.click();
      await page.getByRole('menuitem', { name: /steps.draft.output.reply/ }).click();
      await expect(prompt).toHaveValue('For {input.id}, {steps.draft.output.reply}');
      await page.getByLabel('Sample for input.id').fill('A');
      await page.getByLabel('Sample for steps.draft.output.reply').fill('verify the title');
      await expect(page.locator('.vp pre')).toHaveText('For A, verify the title');
      await page.getByRole('button', { name: 'Draft', exact: true }).last().click();
      await expect(page.getByTestId('wf-step-inspector')).toHaveAttribute('data-node-id', 'draft');
      await selectStep(page, 'read');
      await expect(page.getByText('Get item', { exact: true })).toBeVisible();
      await page.getByLabel('Sample for input.id').fill('A / B');
      await expect(page.locator('.vp pre')).toHaveText('GET https://sample.invalid/item/A%20%2F%20B');
    }
    const form = await openStartForm(page);
    await expect(form.locator('.sr-preview').first()).toContainText('Missing {input.id}');
    await page.getByTestId('wf-start-run').click();
    await expect(page.getByTestId('wf-start-error')).toContainText('Missing {input.id}');
    const field = form.getByTestId('wf-start-field-id');
    for (const id of ['100', '200']) {
      await field.fill(id);
      await expect(form.locator('.sr-preview pre').first()).toHaveText('GET https://sample.invalid/item/' + id);
      await expect(form.locator('.sr-preview pre').last()).toContainText('For ' + id + ', ‹Draft · at run time›');
    }
    expect(sends).toEqual([]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    const dir = process.env.OTTO_WORKFLOW_EVIDENCE;
    if (dir) await page.screenshot({ path: dir + '/variables-' + test.info().project.name + '-' + scheme + '.png' });
  });
}
