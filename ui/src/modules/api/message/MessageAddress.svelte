<script lang="ts" module>
  import type { BrokerKind, MessageSettings } from '../../../lib/api/types';
  /** Where a tab's message went on another broker, for this visit. */
  const elsewhere = new Map<string, Pick<MessageSettings, 'target' | 'connection_name'>>();
</script>

<script lang="ts">
  // Where a message goes: broker, connection, destination. Takes the place of
  // the URL in the request bar.
  import { untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { blankMessage, blankTarget, BROKER_LABEL, BROKERS, connectionId, destinationText, splitMessageUrl } from '../../../lib/api/messageShape';
  import { withConnection } from '../../../lib/api/messageModel';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { apiClient, withMessage } from '../../../lib/stores/apiClient.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { messageConnections as connections } from './messageConnections.svelte';

  let { compact = false }: { compact?: boolean } = $props();

  const draft = $derived(apiClient.draft);
  const message = $derived(draft.message ?? blankMessage());
  const target = $derived(message.target);
  const kind = $derived(target.kind);
  const id = $derived(connectionId(target));
  const connection = $derived(connections.find(kind, id));
  /** It was saved with a connection that is gone, or that this person can't see. */
  const unknown = $derived(!!id && !connection && connections.loaded);
  const problem = $derived(connections.error ?? connections.problems.find((p) => p.kind === kind)?.message ?? null);
  const GONE = 'This message’s connection was deleted, or you can’t see it. Choose another one.';
  let picking = $state(false);

  const wid = $derived(apiClient.wsId());
  $effect(() => {
    if (wid) untrack(() => void connections.refresh());
  });
  useResourceSync({ kinds: ['message_connection'], refetch: () => connections.refresh() });

  function set(next: MessageSettings): void {
    apiClient.draft = withMessage(apiClient.draft, next);
  }
  function aim(patch: Record<string, string>): void {
    set({ ...message, target: { ...target, ...patch } as MessageSettings['target'] });
  }

  function chooseBroker(to: BrokerKind): void {
    const key = (k: BrokerKind) => `${draft.tabId}:${k}`;
    elsewhere.set(key(kind), { target, connection_name: message.connection_name });
    const before = elsewhere.get(key(to));
    const next: MessageSettings = {
      ...message, target: before?.target ?? blankTarget(to), connection_name: before?.connection_name,
      // SQS takes text only.
      body_format: to === 'sqs' && message.body_format === 'base64' ? 'text' : message.body_format,
    };
    const only = connections.of(to);
    set(!before && only.length === 1 ? withConnection(next, only[0]) : next);
  }

  function pickConnection(e: MouseEvent): void {
    const rows = connections.of(kind);
    const own = kind === 'rabbitmq' || kind === 'activemq';
    const items: MenuItem[] = rows.map((c) => ({
      label: c.name, checked: c.id === id, hint: c.environment === 'prod' ? 'production' : c.read_only ? 'read-only' : c.environment,
      searchText: c.summary, title: c.summary, action: () => set(withConnection(message, c)),
    }));
    if (rows.length) items.push({ separator: true });
    if (own && apiClient.home.canEdit) items.push({ label: 'New connection…', icon: 'plus', pinned: true, action: () => connections.open(kind, true) });
    items.push({ label: 'Message connections…', icon: 'gear', pinned: true, action: () => connections.open(kind) });
    ctxMenu.show(e, items, { filter: rows.length > 8, filterPlaceholder: 'Search connections', maxVisible: 100 });
  }

  /** Destinations of saved messages on this connection, for a broker that has
   *  no list to give. */
  const used = $derived.by(() => {
    if (!id || (kind !== 'rabbitmq' && kind !== 'activemq')) return [];
    const at = apiClient.requests.filter((r) => r.method === draft.method).map((r) => splitMessageUrl(r.url));
    return [...new Set(at.filter((a) => a?.connection === id && a.destination).map((a) => a!.destination))].sort();
  });
  function aimAtText(text: string): void {
    if (kind === 'activemq') {
      const topic = text.startsWith('topic ');
      aim({ destination_kind: topic ? 'topic' : 'queue', destination: topic ? text.slice(6) : text });
      return;
    }
    const cut = text.indexOf(' / ');
    if (cut >= 0) aim({ exchange: text.slice(0, cut), routing_key: text.slice(cut + 3) });
    else if (text.startsWith('exchange ')) aim({ exchange: text.slice(9), routing_key: '' });
    else aim({ exchange: '', routing_key: text });
  }

  async function pickDestination(e: MouseEvent): Promise<void> {
    const anchor = e.currentTarget as HTMLElement;
    const noun = kind === 'kafka' ? 'topics' : 'queues';
    if (kind === 'rabbitmq' || kind === 'activemq') {
      ctxMenu.showAt(anchor, used.map((text) => ({ label: text, checked: text === destinationText(target), action: () => aimAtText(text) })),
        { filter: used.length > 8, filterPlaceholder: 'Search destinations', maxVisible: 100 });
      return;
    }
    const asked = id, tab = draft.tabId;
    picking = true;
    try {
      const list = await connections.destinations(kind, id, target.kind === 'sqs' ? target.region : '');
      if (asked !== connectionId(target) || tab !== apiClient.draft.tabId) return;
      if (!list?.length) { toasts.info(`No ${noun} found`, `“${connection?.name ?? id}” listed none. You can still type the name.`); return; }
      const field = kind === 'kafka' ? 'topic' : 'queue_url';
      const now = target.kind === 'kafka' ? target.topic : target.kind === 'sqs' ? target.queue_url : '';
      ctxMenu.showAt(anchor, list.map((d) => ({ label: d.label, hint: d.fifo ? 'FIFO' : undefined, checked: d.value === now, action: () => aim({ [field]: d.value }) })),
        { filter: true, filterPlaceholder: `Search ${noun}`, maxVisible: 100 });
    } catch (err) {
      toastError(`Couldn’t list the ${noun}`, err);
    } finally {
      picking = false;
    }
  }
</script>

{#snippet field(label: string, value: string, placeholder: string, write: (v: string) => void)}
  <input class="seg mono where-to" dir="ltr" aria-label={label} title={label} {placeholder} {value} spellcheck="false" autocomplete="off"
    oninput={(e) => write(e.currentTarget.value)} />
{/snippet}
{#snippet choice(label: string, value: string, options: [string, string][], pick: (v: string) => void)}
  <span class="seg menu" style:--chars={options.find(([v]) => v === value)?.[1].length}>
    <select aria-label={label} {value} onchange={(e) => pick(e.currentTarget.value)}>
      {#each options as [v, word] (v)}<option value={v}>{word}</option>{/each}
    </select><Icon name="chevronDown" size={12} />
  </span>
{/snippet}

<!-- No box of its own: every part is a segment of the request bar's one field. -->
<div class="address" class:compact data-testid="message-address">
  {@render choice('Broker', kind, BROKERS.map((b) => [b, BROKER_LABEL[b]]), (v) => chooseBroker(v as BrokerKind))}
  <button type="button" class="seg connection" class:unset={!id} aria-label="Connection" aria-haspopup="menu" title={connection?.summary ?? 'Choose a connection'} onclick={pickConnection}>
    <span class="name">{connection?.name ?? (id ? (message.connection_name || 'Unknown connection') : 'Choose a connection')}</span>
    {#if connection}<EnvBadge env={connection.environment} readOnly={connection.read_only} />{/if}
    <Icon name="chevronDown" size={12} />
  </button>
  {#if target.kind === 'kafka'}
    {@render field('Topic', target.topic, 'Topic', (v) => aim({ topic: v }))}
  {:else if target.kind === 'sqs'}
    {@render field('Queue URL', target.queue_url, 'Queue URL', (v) => aim({ queue_url: v }))}
  {:else if target.kind === 'rabbitmq'}
    {@render field('Exchange', target.exchange, 'Exchange (empty: straight to a queue)', (v) => aim({ exchange: v }))}
    {@render field(target.exchange ? 'Routing key' : 'Queue', target.routing_key, target.exchange ? 'Routing key' : 'Queue', (v) => aim({ routing_key: v }))}
  {:else}
    {@render choice('Destination type', target.destination_kind, [['queue', 'Queue'], ['topic', 'Topic']], (v) => aim({ destination_kind: v }))}
    {@render field(target.destination_kind === 'topic' ? 'Topic' : 'Queue', target.destination, 'Name', (v) => aim({ destination: v }))}
  {/if}
  {#if id && (kind === 'kafka' || kind === 'sqs' || used.length > 0)}
    {@const label = kind === 'kafka' ? 'Choose a topic' : kind === 'sqs' ? 'Choose a queue' : 'Destinations used before'}
    <button type="button" class="seg find" aria-label={label} title={label} aria-haspopup="menu" disabled={picking} aria-busy={picking} onclick={pickDestination}><Icon name="search" size={14} /></button>
  {/if}
  {#if problem}
    <div class="note"><LoadState variant="compact" what={`${BROKER_LABEL[kind]} connections`} loading={connections.loading} error={problem} empty onretry={() => void connections.refresh()} /></div>
  {:else if unknown}
    <p class="note" use:announceShown={GONE}>{GONE}</p>
  {/if}
</div>

<style>
  .address { display: contents; }
  /* The line under a segment shows only where the row below begins: the box
     clips the last one. */
  .seg { box-sizing: border-box; block-size: 35px; margin-block-end: -1px; border: 0; border-inline-end: 1px solid var(--separator); border-block-end: 1px solid var(--separator); border-radius: 0; background: transparent; color: var(--text); font-size: var(--fs-m); }
  .compact .seg { block-size: 31px; font-size: var(--fs-s); }
  .menu { position: relative; flex: none; }
  .menu select { appearance: none; block-size: 100%; inline-size: calc(var(--chars) * 1ch + 40px); padding: 0; padding-inline: 10px 24px; border: 0; background: transparent; color: inherit; font-size: inherit; font-weight: 500; cursor: pointer; }
  .menu > :global(svg) { position: absolute; inset-block-start: calc(50% - 6px); inset-inline-end: 8px; pointer-events: none; }
  .connection { display: inline-flex; align-items: center; gap: 6px; flex: 0 1 auto; min-inline-size: 120px; max-inline-size: 240px; padding-inline: 10px 8px; cursor: pointer; text-align: start; }
  .compact .connection { flex-grow: 1; max-inline-size: none; }
  .connection .name { flex: 1; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .connection.unset .name { color: var(--text-dim); }
  .where-to { flex: 1 1 150px; min-inline-size: 0; padding-inline: 10px; }
  .where-to::placeholder { color: var(--text-dim); }
  .find { display: grid; place-items: center; inline-size: 34px; flex: none; padding: 0; color: var(--text-dim); cursor: pointer; }
  :is(.connection, .find):hover:not(:disabled), .menu:hover { background: var(--surface-2); }
  .seg:last-child { border-inline-end-color: transparent; }
  :is(.connection, .find, .where-to, .menu select):focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .note { flex: 1 1 100%; margin: 0; padding: 6px 10px; font-size: var(--fs-s); line-height: 1.45; color: var(--warning); overflow-wrap: anywhere; }
  @media (max-width: 640px), (pointer: coarse) {
    .seg, .compact .seg { block-size: 45px; }
    .connection { max-inline-size: none; flex: 1 1 140px; }
    .find { inline-size: 44px; }
  }
</style>
