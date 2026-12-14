// Lazy, body-mounted memory review (X7/X8) for the current workspace.
import { mount, unmount } from 'svelte';

let open: ReturnType<typeof mount> | null = null;
export async function openMemoryReview(workspaceId: string, workspaceName: string): Promise<void> {
  if (open) return;
  const { default: Dialog } = await import('./MemoryReview.svelte');
  if (open) return;
  open = mount(Dialog, {
    target: document.body,
    props: { workspaceId, workspaceName, onclose: () => { const app = open; open = null; if (app) void unmount(app); } },
  });
}
