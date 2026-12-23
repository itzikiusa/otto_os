// MCP → Tools, "For every tool" (EveryTool.svelte) rendered for given props.
import { renderComponent } from './renderComponent.ts';

const MCP = new URL('../src/modules/mcp/', import.meta.url);
const render = await renderComponent(new URL('EveryTool.svelte', MCP), {
  '../../lib/components/LoadState.svelte':
    `<script>let p = $props();</script><i data-what={p.what} data-state={p.error ? 'error' : p.loading ? 'loading' : 'ready'} data-variant={p.variant}>{p.error}</i>`,
  '../../lib/clipboard': 'export const copyWithToast = () => {};',
  '../../lib/stores/workspace.svelte': "export const ws = { current: { name: 'Shop' } };",
  './sessionAttach': new URL('sessionAttach.ts', MCP),
});

export function everyTool(props: Record<string, unknown>) {
  const html = render({
    wsId: 'w1', status: null, isMcpAdmin: true, saving: false, attach: null, attachState: 'loading', attachError: null,
    attachBusy: false, sessionMode: false, workspaceMode: 'inherit', gatewayTools: [], gatewayLoading: false, gatewayError: null,
    ...props,
  });
  return {
    html,
    /** The words, without tags and hydration comments. */
    text: html.replace(/<!--.*?-->|<[^>]+>/g, '').replace(/\s+/g, ' '),
    /** The attach checkbox: ticked or not, null while there is none. */
    attachTick: (() => {
      const box = html.match(/<input[^>]*data-testid="mcp-session-attach"[^>]*>/)?.[0];
      return box ? /\schecked\b/.test(box) : null;
    })(),
    /** 'loading' | 'error' placeholders on screen, by what they stand for. */
    placeholder: (what: string) => html.match(new RegExp(`data-what="${what}" data-state="(\\w+)" data-variant="compact"`))?.[1] ?? null,
  };
}
