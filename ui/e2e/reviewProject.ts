// Open a security-review fixture project in the IDE without depending on
// which workspace other specs on the shared daemon made current: the project
// gets its own workspace (same root) and this page pins it. Every wait is
// bounded, so a missing project fails with a message instead of the test
// timeout.
import { expect, type APIRequestContext, type Page } from '@playwright/test';

const pinned = new WeakMap<Page, string>();

export async function openReviewProject(page: Page, ctx: APIRequestContext, base: string,
  project: { id: string; root: string }, name: string): Promise<string> {
  let workspace = pinned.get(page);
  if (!workspace) {
    // A distinct name: the switcher must end on the named project, not this workspace.
    const created = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Fixture workspace ' + project.id.slice(-6), root_path: project.root } });
    await expect(created, 'create the fixture workspace').toBeOK();
    workspace = (await created.json()).id as string;
    pinned.set(page, workspace);
    // Seed the IDE's named-project cache with the daemon's own record so the
    // first attach finds the active project without waiting on the backend
    // sync: no switcher race and no reload, one deterministic navigation.
    const listed = await ctx.get(base + '/api/v1/ide/projects');
    await expect(listed, 'list IDE projects').toBeOK();
    const body = await listed.json() as { projects?: { id: string }[] } | { id: string }[];
    const record = (Array.isArray(body) ? body : body.projects ?? []).find((p) => p.id === project.id);
    expect(record, 'the daemon lists project ' + project.id).toBeTruthy();
    await page.addInitScript(([pid, wid, rec]) => {
      localStorage.setItem('otto_workspace', wid);
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto.ide.agentOpen', '0');
      localStorage.setItem('otto.ide.activeProjectId.v1', pid);
      localStorage.setItem('otto.ide.projects.v1', JSON.stringify([JSON.parse(rec)]));
    }, [project.id, workspace, JSON.stringify(record)]);
  }
  // Wait for the IDE's one backend project sync so its re-render lands before the test interacts.
  const synced = page.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/api/v1/ide/projects') && r.request().method() === 'GET', { timeout: 30_000 });
  await page.goto('/#/ide');
  await within(synced, 31_000, 'the IDE project sync');
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 30_000 });
  if (!(await switcher.textContent())?.includes(name)) {
    const option = page.getByTestId('ide-named-project-option').filter({ hasText: name }).first();
    // The seeded cache should have made it the target already; fall back to the switcher, never a reload.
    await switcher.click({ timeout: 10_000 });
    await expect(option, 'project "' + name + '" is missing from the IDE switcher').toBeVisible({ timeout: 15_000 });
    await option.click({ timeout: 10_000 });
  }
  await expect(switcher).toContainText(name, { timeout: 20_000 });
  // Security exists only for a named project.
  await expect(page.getByRole('button', { name: 'Security', exact: true }), 'the named project "' + name + '" is not the IDE target')
    .toBeVisible({ timeout: 20_000 });
  return workspace;
}

/** Resolve `promise` or fail with `what` after `ms` — never wait on the test timeout. */
export async function within<T>(promise: Promise<T>, ms: number, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([promise, new Promise<never>((_, fail) => { timer = setTimeout(() => fail(new Error(what + ' (after ' + ms + ' ms)')), ms); })]);
  } finally {
    clearTimeout(timer);
  }
}
