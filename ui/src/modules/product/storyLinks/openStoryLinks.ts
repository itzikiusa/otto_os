// Lazy, body-mounted development links for a Jira story (E1/E2). Opening for
// another story replaces the open dialog instead of keeping the old one.
import { mount, unmount } from 'svelte';
import type { JiraBranch, JiraPr } from './storyLinkModel.ts';

let open: ReturnType<typeof mount> | null = null;
let seq = 0;
function close(app: ReturnType<typeof mount> | null): void {
  if (app && open === app) open = null;
  if (app) void unmount(app);
}
export async function openStoryLinks(p: { storyId: string; storyKey: string; storyTitle: string; branches: JiraBranch[]; prs: JiraPr[] }): Promise<void> {
  const mine = ++seq;
  const { default: Dialog } = await import('./StoryLinks.svelte');
  if (mine !== seq) return;
  close(open);
  let app: ReturnType<typeof mount> | null = null;
  app = mount(Dialog, { target: document.body, props: { ...p, onclose: () => close(app) } });
  open = app;
}
