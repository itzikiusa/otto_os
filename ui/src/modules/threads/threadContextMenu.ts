import { ctxMenu } from '../../lib/contextmenu.svelte';
import { toastError } from '../../lib/toastError';
import type { ContextMeter } from './runtime/contextMeter';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { runtimeViews } from './runtime/runtimeView.svelte';

export function compactCommand(threadId: string | null | undefined): string | null {
  return threadId
    ? runtimeViews.projections[threadId]?.commands.find((c) => c.name === 'compact')?.name ?? null
    : null;
}

export function showThreadContextMenu(
  e: MouseEvent,
  threadId: string | null | undefined,
  ctxMeter: ContextMeter | null,
  ctxCompact: string | null,
): void {
  if (!ctxMeter || !threadId) return;
  const id = threadId;
  const cmd = ctxCompact;
  ctxMenu.showAt(e.currentTarget as HTMLElement, [
    { label: `Context · ${ctxMeter.text}`, disabled: true },
    ...(cmd
      ? [
          {
            label: 'Compact the conversation',
            icon: 'fold' as const,
            hint: `/${cmd}`,
            title: 'Summarize the conversation so far and free context window',
            action: () => {
              void runtimeThreads.prompt(id, { text: `/${cmd}`, delivery: 'queue' }).catch((err) => toastError('Couldn’t compact conversation', err));
            },
          },
        ]
      : []),
  ]);
}
