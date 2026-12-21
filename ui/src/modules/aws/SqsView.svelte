<script lang="ts">
  import RedriveMonitor from './RedriveMonitor.svelte';
  import { targetLabel, redriveThreshold, retention, fifoIssue, validMessageDelay } from './operations';
  import { getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  import { safeJsonParse } from '../../lib/safeJson';
  import { rowMenu } from '../../lib/rowMenu';
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  // SQS: queue list with approximate counts → queue detail tabs: Messages
  // (Peek N, JSON-pretty body viewer, delete-message per row [Edit]), Send
  // (body + attributes, FIFO fields only for `.fifo`) [Edit], Attributes,
  // Metrics (CloudWatch via MetricsPanel), Redrive (DLQ → source) [Edit].
  // Purge lives in the ⋯ menu [Edit, typed].
  import { onDestroy, untrack } from 'svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { awsApi, isLoginRequired } from '../../lib/api/aws';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { initialSelection, rememberSelection } from '../../lib/lastSelection';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ContextPacketDialog from '../../lib/components/ContextPacketDialog.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import JsonTree from '../../lib/components/JsonTree.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import ViewToolbar from './ViewToolbar.svelte';
  import MetricsPanel from './MetricsPanel.svelte';
  import RegionPicker from './RegionPicker.svelte';
  import { AWS_COLLATOR, prettyJson, awsErrorText } from './util';
  import { awsLoadText } from './loadText';
  import { buildSqsMessagePacket } from './agentContext';
  import { SqsAttrManager } from './sqsAttrs';
  import type { AwsAccount, SqsMessage, SqsQueue } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  $effect(() => { void resourceAccess.load('aws_account', account.id); });
  const canSend = $derived(resourceAccess.can('aws_account', account.id, 'sqs_send', 'aws_sqs', 'edit'));
  const canDelete = $derived(resourceAccess.can('aws_account', account.id, 'sqs_delete', 'aws_sqs', 'edit'));
  const canPurge = $derived(resourceAccess.can('aws_account', account.id, 'sqs_purge', 'aws_sqs', 'edit'));
  const canRedrive = $derived(resourceAccess.can('aws_account', account.id, 'sqs_redrive', 'aws_sqs', 'edit'));
  // Peek is a receive: it bumps each message's receive count (and can
  // dead-letter it), so the daemon gates it at Edit on its own `sqs_receive`.
  const canReceive = $derived(resourceAccess.can('aws_account', account.id, 'sqs_receive', 'aws_sqs', 'edit'));
  // A-1: queues live per region; the picker restores the last one used.
  // svelte-ignore state_referenced_locally
  let region = $state(account.region);
  /** `''` = the account default (the daemon resolves it), else an override. */
  const rq = $derived(region === account.region ? '' : region);
  const queues = $derived(aws.sqsQueues[`${account.id}:${rq}`] ?? null);
  let loading = $state(false);
  let error = $state('');
  let filter = $state('');
  let auto = $state(false);
  let selectedUrl = $state<string | null>(null);
  const selected = $derived(queues?.find((q) => q.url === selectedUrl) ?? null);
  const attrs = $derived(selectedUrl ? (aws.sqsAttrs[selectedUrl] ?? null) : null);
  let attrStatus = $state.raw<Record<string, { loading: boolean; error: string }>>({});
  const selectedAttrState = $derived(selectedUrl ? (attrStatus[selectedUrl] ?? null) : null);
  const attrMgr = new SqsAttrManager({
    fetch: (id, url, rg) => awsApi.sqsAttributes(id, url, rg || undefined, aws.inventorySignal(id)),
    onCommit: (batch) => aws.commitSqsAttrs(batch, aws.accessRevision),
    onStatusChange: (url, st) => {
      attrStatus = { ...attrStatus, [url]: st };
    },
    formatError: awsLoadText,
  });
  onDestroy(() => { loadSeq++; attrMgr.dispose(); });
  type Tab = 'messages' | 'send' | 'attributes' | 'metrics' | 'redrive';
  let tab = $state<Tab>('messages');
  $effect(() => {
    if (!resourceAccess.get('aws_account', account.id)) return;
    if ((tab === 'messages' && !canReceive) || (tab === 'send' && !canSend) || (tab === 'redrive' && !canRedrive)) tab = 'attributes';
  });

  let queueSort = $state<'name' | 'messages' | 'dlq'>('name');
  const shown = $derived.by(sortedQueues);
  function sortedQueues() {
    const q = filter.trim().toLowerCase();
    const base = queues ?? [];
    const filtered = q ? base.filter((x) => x.name.toLowerCase().includes(q)) : base;
    if (queueSort === 'dlq') {
      const group = (q: SqsQueue) => aws.sqsAttrs[q.url]?.dlq_target_arn || aws.sqsAttrs[q.url]?.attributes.QueueArn || q.name;
      return [...filtered].sort((a,b) => AWS_COLLATOR.compare(group(a), group(b)) || AWS_COLLATOR.compare(a.name,b.name));
    }
    if (queueSort === 'messages') {
      return [...filtered].sort((a, b) => {
        const am = aws.sqsAttrs[a.url]?.approx_messages ?? -1;
        const bm = aws.sqsAttrs[b.url]?.approx_messages ?? -1;
        return bm !== am ? bm - am : AWS_COLLATOR.compare(a.name, b.name);
      });
    }
    return [...filtered].sort((a, b) => AWS_COLLATOR.compare(a.name, b.name));
  }

  // A list/detail page opens on an item, never on an empty "pick one" pane:
  // the remembered queue, else the first. (On a phone the list is the first
  // screen, with that queue marked.)
  function autoSelect(list: readonly SqsQueue[]): void {
    if (selectedUrl) return;
    const url = initialSelection('aws.sqs', list, (q) => q.url);
    const q = list.find((x) => x.url === url);
    if (q) select(q);
  }

  // Region-scoped, latest-wins: a slow region-A reply (or error) that lands
  // after a switch to B must not overwrite B's error, end B's spinner, select
  // an A queue, or fan A's queue URLs out against B's region.
  let loadSeq = 0;
  /** `awaitAttrs` (auto-refresh): resolve only once the attribute fan-out has
   *  settled, so the toolbar's "next tick N s after the previous refresh
   *  SETTLES" gap starts after the last `aws` call — otherwise each tick
   *  restarted the fan-out from queue 0, the CLI never idled and queues past
   *  ~15-20 were never refreshed. */
  async function load(opts: { awaitAttrs?: boolean; force?: boolean } = {}): Promise<void> {
    const seq = ++loadSeq;
    const rg = rq;
    attrMgr.cancel();
    loading = true;
    try {
      const list = await aws.loadSqsQueues(account.id, '', rg);
      if (seq !== loadSeq || rg !== rq) return;
      error = '';
      loading = false;
      autoSelect(list);
      // Prioritize the selected queue and visible filtered rows first; skip
      // fresh / already-in-flight queues so refreshes don't refetch 40 sets blindly.
      const prioritized: string[] = [];
      if (selectedUrl) prioritized.push(selectedUrl);
      for (const q of shown) prioritized.push(q.url);
      for (const q of list) prioritized.push(q.url);
      const fan = attrMgr.fanOut(account.id, prioritized, rg, { force: opts.force });
      if (opts.awaitAttrs) await fan;
    } catch (e) {
      if (seq !== loadSeq || rg !== rq) return;
      error = awsLoadText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  // The open queue vanished (deleted / a reload without it): open the next one.
  $effect(() => {
    if (selected || !queues?.length) return;
    untrack(() => {
      keepDraft();
      selectedUrl = null;
      autoSelect(queues!);
    });
  });

  // Load on mount and whenever the region changes (`rq` is the only dep).
  // Save the current queue's draft before clearing selection so switching
  // regions and back never wipes an unsent message (Codex UX #107).
  $effect(() => {
    void rq;
    untrack(() => {
      loadSeq++; // A cached region starts no new request to supersede the old one.
      loading = false;
      error = '';
      attrMgr.cancel();
      keepDraft();
      selectedUrl = null;
      if (!queues) void load();
      else autoSelect(queues);
    });
  });

  interface QueueDraft {
    body: string;
    delay: number;
    group: string;
    dedup: string;
    attributes: { k: string; v: string }[];
    destination: string;
  }
  const drafts = new Map<string, QueueDraft>();
  function keepDraft(): void {
    if (selectedUrl) drafts.set(selectedUrl, { body: sendBody, delay: sendDelay, group: sendGroup, dedup: sendDedup, attributes: sendAttrs.map(a => ({ ...a })), destination: redriveDest });
  }
  function select(q: SqsQueue): void {
    keepDraft();
    selectedUrl = q.url;
    rememberSelection('aws.sqs', q.url);
    const draft = drafts.get(q.url);
    sendBody = draft?.body ?? '';
    sendDelay = draft?.delay ?? 0;
    sendGroup = draft?.group ?? '';
    sendDedup = draft?.dedup ?? '';
    sendAttrs = draft?.attributes.map(a => ({ ...a })) ?? [];
    redriveDest = draft?.destination ?? '';
    peekVersion++;
    peeking = false;
    openMsg = null;
    messages = [];
    void attrMgr.loadOne(account.id, q.url, rq, { force: !aws.sqsAttrs[q.url] });
  }

  // ── messages ──
  let messages = $state.raw<SqsMessage[]>([]);
  let peekN = $state(10);
  let peeking = $state(false);
  let peekVersion = 0;
  let openMsg = $state<string | null>(null);
  let agentPacket = $state<unknown>(null);

  async function peek(): Promise<void> {
    if (!selectedUrl) return;
    peeking = true;
    const version = ++peekVersion;
    try {
      const r = await awsApi.sqsPeek(account.id, { url: selectedUrl, max: peekN, visibility_timeout: 0 }, rq || undefined, account.target_revision);
      if (version !== peekVersion) return;
      messages = r.messages;
      if (r.messages.length === 0) toasts.info('No messages visible right now');
    } catch (e) {
      if (version !== peekVersion) return;
      toastError('Couldn’t peek', e);
    } finally {
      if (version === peekVersion) peeking = false;
    }
  }

  /** "SQS queue orders-dlq · prod-account · eu-west-1" — the destination line of every confirm. */
  const queueWhere = (name: string): string => `SQS queue ${name} · ${targetLabel(account)} · ${rq || account.region}`;

  async function deleteMessage(m: SqsMessage): Promise<void> {
    if (!selected) return;
    const queue = selected;
    const { id: accountId, target_revision: revision } = account;
    const region = rq;
    const ok = await confirmProd({
      env: account.environment,
      verb: 'Delete message',
      where: queueWhere(queue.name),
      what: `Message ${m.message_id} — this cannot be undone.`,
      danger: true,
    });
    if (!ok) return;
    try {
      await awsApi.sqsDeleteMessage(accountId, queue.url, m.receipt_handle, region || undefined, queue.name, ...(revision ? [revision] : []));
      if (selected?.url === queue.url && account.id === accountId && rq === region) {
        peekVersion++;
        peeking = false;
        if (openMsg === m.message_id) openMsg = null;
        messages = messages.filter((x) => x.message_id !== m.message_id);
      }
      toasts.success('Message deleted');
      void attrMgr.loadOne(accountId, queue.url, region, { force: true, afterWrite: true });
    } catch (e) {
      toastError('Couldn’t delete', e);
    }
  }

  function parsedBody(m: SqsMessage): unknown {
    return safeJsonParse<unknown>(m.body, undefined);
  }

  // ── send ──
  let sendBody = $state('');
  let sendDelay = $state(0);
  let sendGroup = $state('');
  let sendDedup = $state('');
  const SQS_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const SQS_INT_FMT = getNumberFormat();
  function fmtSqsTs(raw: string | undefined): string {
    if (!raw) return '';
    const d = new Date(Number(raw));
    return Number.isNaN(d.getTime()) ? '' : SQS_TIME_FMT.format(d);
  }
  let sendAttrs = $state<{ k: string; v: string }[]>([]);
  let sending = $state(false);
  const SQS_MAX_BYTES = 262_144; // 256 KiB SQS message payload limit
  const utf8Encoder = new TextEncoder();
  const sendBytes = $derived(sendBody ? utf8Encoder.encode(sendBody).length : 0);
  const bodyTooBig = $derived(sendBytes > SQS_MAX_BYTES);
  const validDelay = $derived(validMessageDelay(!!selected?.fifo, sendDelay));

  const fifoError = $derived(selected?.fifo ? fifoIssue(sendGroup, sendDedup, attrs?.attributes.ContentBasedDeduplication) : '');
  async function send(): Promise<void> {
    if (!selected || !sendBody.trim() || !validDelay || bodyTooBig || !!fifoError || sending) return;
    const queue = selected;
    // The region the confirm names is the region the send goes to.
    const region = rq;
    const message_attributes: Record<string, { DataType: string; StringValue: string }> = {};
    for (const a of sendAttrs) if (a.k.trim()) message_attributes[a.k.trim()] = { DataType: 'String', StringValue: a.v };
    const attrNames = Object.keys(message_attributes);
    // Outward write: live consumers act on what lands in the queue — say
    // where it goes and what is sent before it leaves (typed-free; prod gets
    // the PRODUCTION line + danger styling).
    sending = true;
    const ok = await confirmProd({
      env: account.environment,
      verb: 'Send message',
      where: queueWhere(queue.name),
      what: [
        sendBody.trim(),
        attrNames.length ? `Attributes: ${attrNames.join(', ')}` : '',
        !queue.fifo && sendDelay ? `Delay: ${sendDelay}s` : '',
        queue.fifo && sendGroup ? `Group: ${sendGroup}` : '',
      ]
        .filter(Boolean)
        .join(' · '),
    });
    if (!ok || selected?.url !== queue.url) {
      sending = false;
      return;
    }
    try {
      const r = await awsApi.sqsSend(account.id, {
        url: queue.url,
        body: sendBody,
        delay_seconds: queue.fifo ? undefined : sendDelay || undefined,
        group_id: queue.fifo ? sendGroup || undefined : undefined,
        dedup_id: queue.fifo ? sendDedup || undefined : undefined,
        message_attributes: attrNames.length ? message_attributes : undefined,
      }, region || undefined, account.target_revision);
      toasts.success('Message sent', r.message_id);
      void attrMgr.loadOne(account.id, queue.url, region, { force: true, afterWrite: true });
    } catch (e) {
      toastError('Couldn’t send', e);
    } finally {
      sending = false;
    }
  }

  // ── purge / redrive ──
  async function purge(q: SqsQueue): Promise<void> {
    const accountId = account.id, region = rq;
    const ok = await confirmProd({
      env: account.environment, verb: 'Purge', title: 'Purge queue',
      where: queueWhere(q.name), what: 'Deletes ALL messages in the queue. This cannot be undone.',
      typed: q.name, danger: true,
    });
    if (!ok) return;
    try {
      await awsApi.sqsPurge(accountId, q.url, q.name, region || undefined, account.target_revision);
      toasts.success('Purge started', 'SQS empties the queue over the next ~60 s');
      void attrMgr.loadOne(accountId, q.url, region, { force: true, afterWrite: true });
    } catch (e) { toastError('Couldn’t purge', e); }
  }

  let redriveDest = $state('');
  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`Copied ${what}`);
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  function queueMenu(e: MouseEvent | KeyboardEvent, q: SqsQueue): void {
    ctxMenu.show(e, [
      { label: 'Open', icon: 'send', action: () => select(q) },
      { label: 'Refresh counts', icon: 'refresh', action: () => void attrMgr.loadOne(account.id, q.url, rq, { force: true }) },
      { label: 'Copy URL', icon: 'copy', action: () => void copy(q.url, 'queue URL') },
      ...(canPurge ? [{ separator: true }, { label: 'Purge queue…', icon: 'trash', danger: true, action: () => void purge(q) }] : []),
    ]);
  }

  const queueNameByUrl = $derived(new Map((queues ?? []).map((q) => [q.url, q.name])));
  const dlqSource = $derived.by(() => {
    // Queues whose RedrivePolicy targets the selected queue (so Redrive knows
    // this is a DLQ) — O(1) name lookup via Map instead of O(N²) find.
    const arn = attrs?.attributes.QueueArn;
    if (!arn) return [];
    const out: string[] = [];
    for (const [url, a] of Object.entries(aws.sqsAttrs)) {
      if (a.dlq_target_arn === arn && queueNameByUrl.has(url)) out.push(queueNameByUrl.get(url)!);
    }
    return out;
  });

  // Phone: the queues are the page until one is opened ("‹ Queues").
  let phoneOpen = $state(false);
  function openQueue(q: SqsQueue): void {
    select(q);
    phoneOpen = true;
  }
  /** ⌘F text of a queue row (the list is windowed). */
  function queueFindText(q: SqsQueue): string {
    const a = aws.sqsAttrs[q.url];
    return [q.name, a ? `${a.approx_messages} avail · ${a.approx_not_visible} in-flight · ${a.approx_delayed} delayed` : ''].join('\n');
  }
  const loginNeeded = $derived(isLoginRequired(new Error(error)));
</script>

<ViewToolbar
  title="SQS"
  subtitle={queues ? `${plural(queues.length, 'queue')}` : ''}
  bind:filter
  filterPlaceholder="Filter queues…"
  {loading}
  bind:auto
  {region}
  onrefresh={() => load({ awaitAttrs: true, force: true })}
>
  <RegionPicker {account} service="sqs" bind:region />
  <label class="sel">
    <span class="lbl">Sort</span>
    <select bind:value={queueSort} aria-label="Sort queues">
      <option value="name">Name</option>
      <option value="messages">Messages</option>
      <option value="dlq">Dead-letter target</option>
    </select>
  </label>
</ViewToolbar>

<ListDetail
  module="aws"
  pane="sqs"
  name="Queues"
  open={phoneOpen}
  onback={() => { keepDraft(); phoneOpen = false; }}
  empty={!!queues && queues.length === 0}
>
  {#snippet list()}
    <ListPane count={queues ? queues.length : null} loading={loading && !queues} testid="aws-sqs-queues">
      {#if error}
        <LoadState what="queues" error={awsErrorText(error)} empty variant="compact" onretry={() => void load()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary small" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
      {:else if shown.length === 0}
        <div class="no-match">
          No queues match “{filter.trim()}”.
          <button class="btn ghost small" onclick={() => (filter = '')}>Clear filter</button>
        </div>
      {:else}
        <VirtualList items={shown} estimateHeight={45} class="sqs-list" key={(q) => q.url} findText={queueFindText}>
          {#snippet row(q: SqsQueue)}
            {@const a = aws.sqsAttrs[q.url]}
            {@const ast = attrStatus[q.url]}
            <div class="vrow">
              <div class="side-row two-line" class:selected={q.url === selectedUrl}>
                <button use:rowMenu class="side-row-main sqs-row" data-side-row aria-current={q.url === selectedUrl ? 'true' : undefined} title={q.url} onclick={() => openQueue(q)} oncontextmenu={(e) => queueMenu(e, q)}>
                  <Icon name="send" size={14} />
                  <span class="side-row-text">
                    <span class="side-row-title">{q.name}</span>
                    <span class="side-row-meta">{a ? `${a.approx_messages} avail · ${a.approx_not_visible} in-flight · ${a.approx_delayed} delayed` : ast?.error ? 'Couldn’t load counts' : '…'}</span>
                  </span>
                  <span class="side-row-trailing">
                    {#if q.fifo}<Badge tone="accent" label="FIFO" />{/if}
                    {#if a?.dlq_target_arn}<Badge label={queueSort === 'dlq' ? `→ ${a.dlq_target_arn.split(':').pop()}` : 'Has DLQ'} title={`Dead-letter queue: ${a.dlq_target_arn}`} />{/if}
                  </span>
                </button>
              </div>
            </div>
          {/snippet}
        </VirtualList>
      {/if}
    </ListPane>
  {/snippet}

    <div class="detail">
      {#if !selected}
        <!-- Never a "pick a queue" pane: a queue is auto-opened whenever the
             list has one (see autoSelect + the effect below). -->
        {#if queues && queues.length === 0}
          <EmptyState variant="page" icon="send" title="No queues here" body="Queues in this region show here — peek messages, send, inspect attributes or redrive." />
        {/if}
      {:else}
        <div class="dhead">
          <strong class="qname" title={selected.url}>{selected.name}</strong>
          {#if selected.fifo}<Badge tone="accent" label="FIFO" />{/if}
          {#if attrs}<span class="dim counts mono">{attrs.approx_messages} avail · {attrs.approx_not_visible} in-flight · {attrs.approx_delayed} delayed</span>{/if}
          <button class="icon-btn more" onclick={(e) => selected && queueMenu(e, selected)} aria-label="Queue actions" title="Actions"><Icon name="more" size={14} /></button>
        </div>
        <Tabs
          label="Queue details"
          idBase="sqs"
          value={tab}
          onchange={(id) => (tab = id)}
          tabs={([['messages', 'Messages', canReceive], ['send', 'Send', canSend], ['attributes', 'Attributes', true], ['metrics', 'Metrics', true], ['redrive', 'Redrive', canRedrive]] as const).map(([id, label, ok]) => ({ id, label, disabled: !ok, title: ok ? undefined : 'Needs Edit on SQS' }))}
        />

        <div class="tab-body" role="tabpanel" id="sqs-panel-{tab}" aria-labelledby="sqs-tab-{tab}">
          {#if tab === 'messages'}
            <div class="bar">
              <label>Peek <select bind:value={peekN}>{#each [1, 2, 5, 10] as n (n)}<option value={n}>{n}</option>{/each}</select></label>
              <button class="btn primary small" onclick={() => void peek()} disabled={!canReceive || peeking} title={canReceive ? undefined : 'Needs Edit on SQS'}>{peeking ? 'Peeking…' : 'Peek'}</button>
              <span class="dim">Messages stay visible (visibility timeout 0), but each peek raises their receive count — on a queue with a redrive policy, repeated peeks can move them to the dead-letter queue. {redriveThreshold(attrs?.attributes.RedrivePolicy)} {#if attrs?.attributes.VisibilityTimeout}Normal visibility timeout is {attrs.attributes.VisibilityTimeout}s.{/if}</span>
            </div>
            {#if messages.length === 0}
              <p class="dim pad">No messages loaded — press Peek.</p>
            {:else}
              <ul class="msgs">
                {#each messages as m (m.message_id)}
                  {@const open = openMsg === m.message_id}
                  <li class="msg">
                    <div class="msg-head">
                      <button class="msg-toggle" onclick={() => (openMsg = open ? null : m.message_id)} aria-expanded={open}>
                        <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
                        <span class="mono mid">{m.message_id}</span>
                      </button>
                      <span class="dim mono">{fmtSqsTs(m.attributes.SentTimestamp)} · {retention(m.attributes.SentTimestamp, attrs?.attributes.MessageRetentionPeriod)}</span>
                      {#if m.attributes.ApproximateReceiveCount}<Badge title="Approximate receive count" label={`Received ${m.attributes.ApproximateReceiveCount}×`} />{/if}
                      {#if ws.current}
                        <button class="icon-btn" onclick={() => selected && (agentPacket = buildSqsMessagePacket({ account: account.name, environment: account.environment, region: rq || account.region, queueName: selected.name, queueUrl: selected.url, message: m }))} title="Send message to a running agent (scrubbed preview)" aria-label="Send message to agent"><Icon name="send" size={12} /></button>
                      {/if}
                      <button class="icon-btn" onclick={() => void copy(m.body, 'body')} title="Copy body" aria-label="Copy body"><Icon name="copy" size={12} /></button>
                      {#if canDelete}
                        <button class="icon-btn msg-delete" onclick={() => void deleteMessage(m)} title="Delete message" aria-label="Delete message"><Icon name="trash" size={12} /></button>
                      {/if}
                    </div>
                    {#if !open}
                      <pre dir="ltr" class="msg-preview">{m.body.slice(0, 200)}{m.body.length > 200 ? '…' : ''}</pre>
                    {:else}
                      {@const parsed = parsedBody(m)}
                      {#if parsed !== undefined}
                        <div dir="ltr" class="msg-body mono"><JsonTree value={parsed} /></div>
                      {:else}
                        <pre dir="ltr" class="msg-body">{m.body}</pre>
                      {/if}
                      {#if Object.keys(m.message_attributes ?? {}).length}
                        <div dir="ltr" class="msg-body mono"><JsonTree value={m.message_attributes} label="message_attributes" /></div>
                      {/if}
                    {/if}
                  </li>
                {/each}
              </ul>
            {/if}
          {:else if tab === 'send'}
            <div class="form">
              <label class="field">
                <span class="field-head">
                  <span>Body</span>
                  <span class="mono bytes" class:over={bodyTooBig}>{SQS_INT_FMT.format(sendBytes)} / 262,144 B</span>
                </span>
                <textarea dir="ltr" bind:value={sendBody} rows={8} placeholder={'{"event": "…"}'} spellcheck="false" aria-invalid={bodyTooBig}></textarea>
                {#if bodyTooBig}<span class="err">SQS messages cannot exceed 256 KiB (262,144 UTF-8 bytes).</span>{/if}
              </label>
              <div class="row3">
                {#if !selected.fifo}<label class="field"><span>Delay (s)</span><input type="number" min="0" max="900" bind:value={sendDelay} aria-invalid={!validDelay} />{#if !validDelay}<span class="err">Enter a whole number from 0 to 900.</span>{/if}</label>{/if}
                {#if selected.fifo}
                  <label class="field"><span>Message group ID</span><input dir="auto" bind:value={sendGroup} required /></label>
                  <label class="field"><span>Dedup ID {#if attrs?.attributes.ContentBasedDeduplication === 'true'}<em>(optional)</em>{/if}</span><input dir="auto" bind:value={sendDedup} /></label>
                {/if}
              </div>
              <div class="field">
                {#if fifoError}<span class="err">{fifoError}</span>{/if}
                <span>Message attributes (String)</span>
                {#each sendAttrs as a, i (i)}
                  <div class="kv">
                    <input dir="auto" aria-label="Attribute {i + 1} name" placeholder="name" bind:value={a.k} />
                    <input dir="auto" aria-label="Attribute {i + 1} value" placeholder="value" bind:value={a.v} />
                    <button class="icon-btn" onclick={() => (sendAttrs = sendAttrs.filter((_, j) => j !== i))} aria-label="Remove attribute" title="Remove attribute"><Icon name="x" size={12} /></button>
                  </div>
                {/each}
                <button class="btn small self" onclick={() => (sendAttrs = [...sendAttrs, { k: '', v: '' }])}><Icon name="plus" size={12} /> Attribute</button>
              </div>
              <div class="bar">
                <button class="btn small" onclick={() => (sendBody = prettyJson(sendBody))}>Pretty JSON</button>
                <button class="btn primary small" onclick={() => void send()} disabled={!canSend || sending || !validDelay || bodyTooBig || !sendBody.trim() || !!fifoError}>{sending ? 'Sending…' : 'Send message'}</button>
              </div>
            </div>
          {:else if tab === 'attributes'}
            {#if !attrs && selectedAttrState?.error}
              <LoadState
                what="queue attributes"
                error={awsErrorText(selectedAttrState.error)}
                empty
                onretry={() => selected && void attrMgr.loadOne(account.id, selected.url, rq, { force: true })}
              />
            {:else if !attrs}
              <div class="pad"><Skeleton rows={6} label="queue attributes" /></div>
            {:else}
              {#if selectedAttrState?.error}
                <div class="pad">
                  <LoadState
                    variant="compact"
                    what="queue attributes"
                    error={awsErrorText(selectedAttrState.error)}
                    empty={false}
                    onretry={() => selected && void attrMgr.loadOne(account.id, selected.url, rq, { force: true })}
                  />
                </div>
              {/if}
              <table class="tbl kvt">
                <tbody>
                  {#each Object.entries(attrs.attributes).sort(([a], [b]) => AWS_COLLATOR.compare(a, b)) as [k, v] (k)}
                    <tr><th>{k}</th><td class="mono wrap">{k === 'Policy' || k === 'RedrivePolicy' ? prettyJson(v) : v}</td></tr>
                  {/each}
                </tbody>
              </table>
            {/if}
          {:else if tab === 'metrics'}
            {#key `${account.id}/${selected.name}`}
              <MetricsPanel accountId={account.id} namespace="AWS/SQS" dimValue={selected.name} region={rq || undefined} {onsignin} />
            {/key}
          {:else}
            <div class="form">
              <p class="dim">
                Move messages from this queue (typically a dead-letter queue) back to their source. Uses
                <code>start-message-move-task</code>; SQS enforces the DLQ relationship.
              </p>
              <label class="field"><span>Source ARN</span><input dir="ltr" class="mono" value={attrs?.attributes.QueueArn ?? '…'} readonly /></label>
              {#if dlqSource.length}<p class="dim">Known source queues: {dlqSource.join(', ')}</p>{/if}
              {#if attrs?.attributes.QueueArn}
                {@const source = attrs.attributes.QueueArn}
                {@const queue = selected}
                {#key source}
                  <RedriveMonitor {source} {account} {region} bind:destination={redriveDest} depth={attrs.approx_messages}
                    onsettled={() => void attrMgr.loadOne(account.id, queue.url, rq, { force: true, afterWrite: true })} />
                {/key}
              {/if}
            </div>
          {/if}
        </div>
      {/if}
    </div>
</ListDetail>
{#if agentPacket !== null && ws.current}
  <ContextPacketDialog workspaceId={ws.current.id} sessionId={ws.targetAgentId} kind="broker" payload={agentPacket} onclose={() => (agentPacket = null)} />
{/if}

<style>
  /* The windowed queue list: fixed 44 px two-line rows (+1 px gap). */
  :global(.sqs-list) {
    block-size: 100%;
  }
  .vrow {
    block-size: 45px;
    padding-block-end: 1px;
    box-sizing: border-box;
  }
  .sqs-row {
    block-size: 44px;
    min-block-size: 0;
  }
  .no-match {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    padding: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sel {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
  }
  .sel .lbl {
    color: var(--text-dim);
  }
  .sel select {
    height: 26px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    padding: 0 4px;
  }
  .field-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .bytes {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .bytes.over {
    color: var(--danger);
    font-weight: 600;
  }
  .detail {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .pad {
    padding: 12px;
  }
  .tbl {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-m);
  }
  .tbl th {
    position: sticky;
    top: 0;
    z-index: 1;
    background: var(--surface);
    text-align: start;
    font-weight: 600;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }
  .tbl td {
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 320px;
  }
  .kvt th {
    position: static;
    text-transform: none;
    letter-spacing: 0;
    font-size: var(--fs-s);
    width: 34%;
    vertical-align: top;
  }
  .kvt td.wrap {
    white-space: pre-wrap;
    word-break: break-all;
    max-width: none;
  }
  .dim {
    color: var(--text-dim);
  }
  .dhead {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .qname {
    font-size: var(--fs-m);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .counts {
    font-size: var(--fs-s);
  }
  .more {
    margin-inline-start: auto;
  }
  .tab-body {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    flex-wrap: wrap;
    font-size: var(--fs-m);
  }
  .bar select {
    margin-inline-start: 4px;
  }
  .msgs { list-style: none; margin: 0; padding: 0 12px 12px; display: flex; flex-direction: column; gap: 8px; }
  .msg { border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); overflow: hidden; }
  .msg-head { display: flex; align-items: center; gap: 8px; padding: 6px 8px; font-size: var(--fs-s); flex-wrap: wrap; }
  .msg-toggle { display: inline-flex; align-items: center; gap: 4px; border: 0; background: transparent; color: var(--text); cursor: pointer; padding: 0; min-width: 0; }
  .mid { overflow: hidden; text-overflow: ellipsis; max-width: 260px; white-space: nowrap; }
  .msg-preview, .msg-body { margin: 0; padding: 6px 10px 8px; font-family: var(--font-mono); font-size: var(--fs-s); white-space: pre-wrap; word-break: break-word; border-top: 1px solid var(--border); color: var(--text-dim); }
  .msg-body { color: var(--text); max-height: 50vh; overflow: auto; }
  .form { display: flex; flex-direction: column; gap: 10px; padding: 12px; max-width: 760px; }
  .field { display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-s); color: var(--text-dim); }
  .field em { font-style: normal; }
  .field input, .field textarea { border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--bg); color: var(--text); font: inherit; font-size: var(--fs-m); padding: 6px 8px; min-width: 0; }
  .field textarea { font-family: var(--font-mono); resize: vertical; }
  .row3 { display: grid; grid-template-columns: repeat(auto-fit, minmax(160px, 1fr)); gap: 10px; }
  .kv { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) auto; gap: 6px; }
  .self { align-self: flex-start; }
  code { font-family: var(--font-mono); }
  .msg-delete { color: var(--danger); }
</style>
