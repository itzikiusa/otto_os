<script lang="ts">
  // Every broker a message can go to, by type. RabbitMQ and ActiveMQ are kept
  // here; Kafka clusters and AWS accounts are listed from their own pages.
  import { untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { api } from '../../../lib/api/client';
  import { BROKER_LABEL, BROKERS, splitMessageUrl } from '../../../lib/api/messageShape';
  import type { BrokerKind, Id, MessageConnection, TestMessageConnectionResp } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { router } from '../../../lib/router.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { sendConfirmed } from '../../../lib/stores/apiClient/confirmSend';
  import { toastError } from '../../../lib/toastError';
  import { toasts } from '../../../lib/toast.svelte';
  import ConnectionForm from './ConnectionForm.svelte';
  import { messageConnections as connections } from './messageConnections.svelte';

  interface Props { start: { kind: BrokerKind; add: boolean }; onclose: () => void }
  let { start, onclose }: Props = $props();

  let kind = $state<BrokerKind>(untrack(() => start.kind));
  /** The form: a connection to edit, or 'new'. */
  let form = $state.raw<MessageConnection | 'new' | null>(untrack(() => (start.add ? 'new' : null)));
  let testing = $state<Id | null>(null);
  let results = $state.raw<ReadonlyMap<Id, { ok: boolean; text: string }>>(new Map());

  const canEdit = $derived(apiClient.home.canEdit);
  const rows = $derived(connections.of(kind));
  const own = $derived(kind === 'rabbitmq' || kind === 'activemq');
  const home = $derived(kind === 'kafka' ? { page: 'brokers', name: 'Message Brokers', noun: 'clusters' } : { page: 'aws', name: 'AWS', noun: 'accounts' });
  const problem = $derived(connections.error ?? connections.problems.find((p) => p.kind === kind)?.message ?? null);
  const tabs = $derived(BROKERS.map((id) => ({ id, label: BROKER_LABEL[id], count: connections.of(id).length ? String(connections.of(id).length) : undefined })));

  $effect(() => untrack(() => void connections.refresh()));
  useResourceSync({ kinds: ['message_connection'], refetch: () => connections.refresh() });

  const path = (id: Id, rest = '') => `${apiClient.base()}/message-connections/${encodeURIComponent(id)}${rest}`;
  const usedBy = (id: Id): number => apiClient.requests.filter((r) => splitMessageUrl(r.url)?.connection === id).length;

  async function test(c: MessageConnection): Promise<void> {
    if (testing) return;
    testing = c.id;
    let result: { ok: boolean; text: string } | null = null;
    try {
      const got = await sendConfirmed(
        ({ confirm_target }) => api.long.post<TestMessageConnectionResp>(`${apiClient.base()}/message-connections/test`, { kind: c.kind, id: c.id, confirm_target }),
        async () => false,
        () => true,
      );
      if (got) result = { ok: got.ok, text: got.ok ? `${got.message} · ${got.latency_ms} ms` : got.message };
    } catch (e) {
      result = { ok: false, text: loadErrorText(e) };
    } finally {
      testing = null;
    }
    if (result) results = new Map(results).set(c.id, result);
  }

  async function duplicate(c: MessageConnection): Promise<void> {
    try {
      const made = await api.post<MessageConnection>(path(c.id, '/duplicate'), {});
      await connections.refresh();
      form = made;
    } catch (e) {
      toastError('Couldn’t duplicate the connection', e);
    }
  }

  async function remove(c: MessageConnection): Promise<void> {
    const used = usedBy(c.id);
    const ok = await confirmer.ask(
      `Delete the ${BROKER_LABEL[c.kind]} connection “${c.name}”? Its password is removed from the Keychain.${used ? ` ${plural(used, 'saved message')} ${used === 1 ? 'uses' : 'use'} it and can’t be sent until another connection is chosen.` : ''}`,
      { title: 'Delete connection?', confirmLabel: 'Delete', danger: true },
    );
    if (!ok) return;
    try {
      await api.del(path(c.id));
      toasts.success('Connection deleted', c.name);
      await connections.refresh();
    } catch (e) {
      toastError('Couldn’t delete the connection', e);
    }
  }

  function more(e: MouseEvent, c: MessageConnection): void {
    ctxMenu.show(e, [
      { label: 'Duplicate', icon: 'copy', action: () => void duplicate(c) },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void remove(c) },
    ]);
  }

  function saved(c: MessageConnection): void {
    form = null;
    results = new Map([...results].filter(([id]) => id !== c.id));
    toasts.success('Connection saved', c.name);
    void connections.refresh();
  }
  function visit(): void {
    onclose();
    router.go(home.page);
  }
</script>

{#if form}
  <ConnectionForm {kind} connection={form === 'new' ? null : form} onsaved={saved} onback={() => (form = null)} />
{:else}
  <Modal title="Message connections" width={680} {onclose}>
    <div class="switch"><Tabs label="Broker" {tabs} value={kind} onchange={(id) => (kind = id)} idBase="msg-conn" /></div>
    <div class="panel" role="tabpanel" id="msg-conn-panel-{kind}" aria-labelledby="msg-conn-tab-{kind}">
      <LoadState what="the {BROKER_LABEL[kind]} connections" loading={connections.loading} error={problem} empty={rows.length === 0} onretry={() => void connections.refresh()}>
        {#snippet emptyView()}
          {#if own}
            <EmptyState variant="panel" icon="plug" title="No {BROKER_LABEL[kind]} connections yet" body="Add the brokers you send messages to. Everyone who can use this workspace’s API client can use them." />
          {:else}
            <EmptyState variant="panel" icon="plug" title="No {home.noun} yet" body="Messages use the {home.noun} of the {home.name} page." />
          {/if}
        {/snippet}
        <ul>
          {#each rows as c (c.id)}
            {@const result = results.get(c.id)}
            <li>
              <div class="what">
                <div class="name"><span>{c.name}</span><EnvBadge env={c.environment} readOnly={c.read_only} /></div>
                <div class="summary mono" dir="ltr">{c.summary}</div>
                {#if result}<p class={result.ok ? 'good' : 'problem'} use:announceShown={{ text: `${c.name}: ${result.text}`, assertive: !result.ok }}>{result.text}</p>{/if}
              </div>
              <button type="button" class="btn small" disabled={testing !== null} aria-label="Test {c.name}" onclick={() => void test(c)}>{testing === c.id ? 'Testing…' : 'Test'}</button>
              {#if own && canEdit}
                <button type="button" class="btn small" aria-label="Edit {c.name}" onclick={() => (form = c)}>Edit</button>
                <button type="button" class="icon-btn" aria-label="More actions for {c.name}" title="More actions" aria-haspopup="menu" onclick={(e) => more(e, c)}><Icon name="more" size={14} /></button>
              {/if}
            </li>
          {/each}
        </ul>
      </LoadState>
      {#if !own}<p class="where">These are the {home.noun} of the {home.name} page. Add and edit them there. <button type="button" class="btn small ghost" onclick={visit}>Open {home.name}</button></p>{/if}
    </div>
    {#snippet footer()}
      <button type="button" class="btn" onclick={onclose}>Close</button>
      {#if own && canEdit}<button type="button" class="btn primary" onclick={() => (form = 'new')}><Icon name="plus" size={14} />New connection</button>{/if}
    {/snippet}
  </Modal>
{/if}

<style>
  .switch :global(.otabs) { padding-inline: 0; }
  .panel { min-block-size: 220px; padding-block-start: 12px; }
  ul { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-m); }
  li { display: flex; align-items: center; gap: 8px; padding: 10px 12px; flex-wrap: wrap; }
  li + li { border-block-start: 1px solid var(--separator); }
  .what { flex: 1 1 220px; min-inline-size: 0; }
  .name { display: flex; align-items: center; gap: 8px; font-size: var(--fs-m); font-weight: 500; overflow-wrap: anywhere; }
  .summary { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .good, .problem { margin: 4px 0 0; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .good { color: var(--success); }
  .problem { color: var(--danger); }
  .where { margin: 12px 0 0; font-size: var(--fs-s); color: var(--text-dim); }
  @media (max-width: 640px) { .what { flex-basis: 100%; } }
  @media (max-width: 640px), (pointer: coarse) { li button { min-block-size: 44px; min-inline-size: 44px; } }
</style>
