<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { announce } from '../../lib/announce.svelte'; import { formatNumber } from '../../lib/intlCache'; import { safeJsonParseArray, safeJsonParseResult } from '../../lib/safeJson';
  import Badge from '../../lib/components/Badge.svelte';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { tick, untrack } from 'svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { api } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { formatBytes } from '../../lib/metric-format';
  import { loadErrorText } from '../../lib/loadError';
  import { pollWhileVisible } from '../../lib/poll';
  import { INT_FMT, fmtLocalDateTime } from '../../lib/dateFmt'; import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { adaptiveCadence } from '../../lib/pollBackoff';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import ConfigComparison from './ConfigComparison.svelte';
  import SampleInspection from './SampleInspection.svelte';
  import MaskedCopy from './MaskedCopy.svelte';
  import { timestampLabel, retentionChange } from './inspection';
  import TopicPartitions from './TopicPartitions.svelte';
  import { correlation, reconcile } from './schemaInspection';
  import type { BrokerSchemaPin, BrokerRecordCheck } from '../../lib/api/types';
  import { copySelectedAsJson, exportPeek } from './messageExport';
  import type { BrokerCluster, ConsumeReq, ConsumeResp, KafkaMessage, MessageHeader,
    ProduceReq, StartPosition, TopicDetail, ValueFormat } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import JsonTree from '../../lib/components/JsonTree.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import { brokersTopicPort } from '../../lib/uiCommands/brokers';
  import ConsumeScanNote from './ConsumeScanNote.svelte';
  import { buildKcatSnippet } from './cliSnippet';
  import { buildProducePrefill, mergePartitionRanges, offsetPct, rangePct, type ReplayPrefill } from './messagePrefill';
  import {
    base64ByteLength,
    cloneProduceDraft,
    formatHexDump,
    getProduceJsonState,
    isScopedProduceShortcut,
    parseSelectedJson,
    produceDraftMatches,
    tailCoversSelection,
    validateConsumeInputs,
  } from './topicDetailHelpers';
  import type { BrokersConsumeResp, TopicJumpTarget } from './types';

  const ContextPacketDialogLazy = lazyComponent(() => import('../../lib/components/ContextPacketDialog.svelte'));

  // ── Send-to-agent dialog (B2a) ─────────────────────────────────────────────
  let sendToAgentOpen = $state(false);

  interface Props {
    cluster: BrokerCluster;
    topic: string;
    onback: () => void;
    ondeleted: () => void;
    onreplayfrom?: (prefill: ReplayPrefill) => void;
    /** Cross-tab jump from Consumer Groups to a specific partition & offset. */
    jumpTarget?: TopicJumpTarget | null;
  }
  let { cluster, topic, onback, ondeleted, onreplayfrom, jumpTarget = null }: Props = $props();

  const guarded = $derived(cluster.read_only || cluster.environment === 'prod');

  type Tab = 'messages' | 'partitions' | 'config' | 'produce';
  const TOPIC_TABS: TabItem<Tab>[] = [
    { id: 'messages', label: 'Messages' },
    { id: 'partitions', label: 'Partitions' },
    { id: 'config', label: 'Config' },
    { id: 'produce', label: 'Produce' },
  ];
  let tab = $state<Tab>('messages');

  // Raw: topic detail (hundreds of partitions / configs) is replaced wholesale.
  let detail = $state.raw<TopicDetail | null>(null);
  let detailErr = $state<string | null>(null);
  let detailLoading = $state(false);

  // ---- consume state ----
  let startMode = $state<'latest' | 'beginning' | 'offset' | 'timestamp'>('latest');
  let startOffset = $state(0);
  let startTs = $state('');
  let partition = $state<number | ''>('');
  let limit = $state(50);
  let decode = $state<ValueFormat>('auto');
  let keyFilter = $state('');
  let keyFromBeginning = $state(false);
  let valueFilter = $state('');
  /** When true, message key/value/headers are redacted server-side before returning. */
  let maskPayloads = $state(false);
  let consuming = $state(false);
  // Raw (not deep-proxied): a peek is up to 5000 messages / 16 MiB of payload,
  // replaced wholesale on every peek or tail tick.
  let result = $state.raw<BrokersConsumeResp | null>(null);
  let peekError = $state<string | null>(null);
  let failedPeekArgs = $state.raw<ConsumeReq | null>(null);
  let selected = $state.raw<KafkaMessage | null>(null);
  type InspectorView = 'pretty' | 'tree' | 'raw' | 'hex';
  let viewMode = $state<InspectorView>('pretty');
  type TsMode = 'local' | 'utc' | 'epoch';
  let tsMode = $state<TsMode>('local');
  // The message Detail pane: inline beside the list while there is room, a
  // sheet otherwise (always on a phone). ⌥⌘B reopens the last message.
  let msgSheet = $state(false);
  let lastMsg: KafkaMessage | null = null;
  $effect(() => void (selected && (lastMsg = selected)));
  const selKey = $derived(selected ? `${selected.partition}-${selected.offset}` : '');
  // Window the message table (SC-08): a 5000-message peek mounts only the
  // visible slice between two spacer rows. The partition ranges are indexed
  // once per result so each visible row's position bar is an O(1) lookup.
  const messages = $derived(result?.messages ?? []);
  const selectedIdx = $derived(
    selected ? messages.findIndex((m) => m.partition === selected!.partition && m.offset === selected!.offset) : -1,
  );
  const rangeByPartition = $derived(new Map((result?.partitions ?? []).map((r) => [r.partition, r])));
  const tw = new TableWindow();
  const win = $derived(tw.range(messages.length));
  let msgListEl = $state<HTMLDivElement>();
  $effect(() => {
    void win;
    tw.measure(msgListEl);
  });

  // Partitions tab: skew math + TableWindow virtualization.
  const partitionsList = $derived(detail?.partitions ?? []);
  // Config tab: filter + overridden-only toggle + TableWindow virtualization.
  let cfgQuery = $state('');
  let cfgOverriddenOnly = $state(false);
  const filteredConfigs = $derived.by(() => {
    const list = detail?.configs ?? [];
    const q = cfgQuery.trim().toLowerCase();
    return list.filter((c) => {
      if (cfgOverriddenOnly && c.is_default) return false;
      if (q && !c.name.toLowerCase().includes(q) && !(c.value ?? '').toLowerCase().includes(q)) return false;
      return true;
    });
  });
  const cfgTw = new TableWindow();
  const cfgWin = $derived(cfgTw.range(filteredConfigs.length));
  let cfgEl = $state<HTMLDivElement>();
  $effect(() => {
    void cfgWin;
    cfgTw.measure(cfgEl);
  });
  $effect(() => {
    void cfgQuery;
    void cfgOverriddenOnly;
    cfgTw.reset(cfgEl);
  });

  // Parsed JSON + lazy pretty / hex views for the selected message value.
  const selectedJson = $derived(parseSelectedJson(selected?.value?.text));
  // Pretty-print lazily only while the Pretty tab is active (never eagerly on
  // multi-MB messages inspected in Tree, Raw, or Hex mode).
  const selectedPretty = $derived.by<string | null>(() => {
    if (viewMode !== 'pretty' || !selectedJson.ok) return null;
    return JSON.stringify(selectedJson.value, null, 2);
  });

  function stepMessage(delta: -1 | 1) {
    if (messages.length === 0) return;
    const nextIdx = selectedIdx < 0 ? 0 : Math.min(messages.length - 1, Math.max(0, selectedIdx + delta));
    if (nextIdx !== selectedIdx) selectMessage(messages[nextIdx]);
  }
  // ⌘F over every peeked message ROW (what the table shows — the value lives
  // in the inspector), not just the mounted slice.
  $effect(() =>
    tw.findRows(
      () => msgListEl,
      () => messages,
      (m) =>
        [
          m.partition,
          m.offset,
          rangePct(m, rangeByPartition.get(m.partition)) === null ? '—' : '',
          m.key?.text ?? '∅',
          fmtTs(m.timestamp_ms),
          m.size_bytes,
        ].join('\n'),
    ),
  );
  /** The request behind `result` (exports re-read it in full when previews were cut). */
  let lastReq = $state.raw<ConsumeReq | null>(null);
  /** Full-value fetch for a selected message whose list preview was truncated. */
  let fullLoading = $state(false);
  let fullErr = $state<string | null>(null);
  let fullCtl: AbortController | null = null;
  const consumeUrl = () => `/brokers/clusters/${encodeURIComponent(cluster.id)}/topics/${encodeURIComponent(topic)}/consume`;

  // A mask switch is a new read boundary, even on the same topic. Stop the
  // previous peek, live read, full-value lookup and any export hydration.
  let reads = new AbortController();
  function changeMask(mask: boolean) {
    reads.abort();
    reads = new AbortController();
    maskPayloads = mask;
    consuming = exporting = false;
    clearMessages();
    openingPeek = consume();
  }

  function clearMessages() {
    fullCtl?.abort();
    fullLoading = false;
    fullErr = null;
    result = selected = lastMsg = null;
    peekError = failedPeekArgs = lastReq = null;
    sendToAgentOpen = false;
    pausedBuffer = [];
    pausedPartitions = [];
    tailError = tailLastSuccess = null;
    tailAdded = 0;
    tailOffsets = new Map();
    tailSeededPartition = null;
  }

  async function readMessages(req: ConsumeReq, signal: AbortSignal) {
    const response = await api.post<ConsumeResp>(consumeUrl(), req, signal);
    signal.throwIfAborted();
    if (req.mask && !response.masked) throw new Error('The server did not confirm masking. No messages were loaded.');
    return response;
  }

  async function closeMessage() {
    const index = selectedIdx;
    const key = selKey;
    selected = null;
    fullCtl?.abort();
    await tick();
    if (msgListEl && index >= 0 && (index < win.start || index >= win.end)) {
      msgListEl.scrollTop = Math.max(0, index * tw.rowH - tw.viewH / 2);
      tw.scrollTop = msgListEl.scrollTop;
      await tick();
    }
    const trigger = msgListEl?.querySelector<HTMLButtonElement>(`[data-message-key="${key}"] .message-open`);
    trigger?.focus({ preventScroll: true });
    trigger?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }

  /** Open a message; fetch its full value when the list only holds a preview. */
  function messageMenu(m: KafkaMessage): MenuItem[] {
    const items: MenuItem[] = [];
    if (m.value?.raw_base64) {
      items.push({
        label: viewMode === 'raw' ? 'Show decoded' : 'Show raw',
        icon: 'code',
        action: () => (viewMode = viewMode === 'raw' ? 'pretty' : 'raw'),
      });
    }
    items.push({ label: 'Copy as kcat', icon: 'terminal', action: () => copyKcat(m) });
    if (!cluster.read_only) {
      items.push({
        label: 'Edit & Produce copy…',
        icon: 'edit',
        disabled: !!m.value?.truncated,
        title: m.value?.truncated ? 'Waiting for the full message value' : 'Copy into the Produce tab to edit before sending',
        action: () => void editAndProduceCopy(m),
      });
      if (onreplayfrom) {
        items.push({
          label: 'Replay to topic…',
          icon: 'send',
          title: 'Open the Replay tab for this partition and offset',
          action: () => replayFromMessage(m),
        });
      }
    }
    if (ws.current) items.push({ label: 'Send to agent…', icon: 'send', disabled: !!m.value?.truncated, title: 'Send message to a running agent (redacted preview)', action: () => (sendToAgentOpen = true) });
    return items;
  }

  function selectMessage(m: KafkaMessage) {
    selected = m;
    fullErr = null;
    fullCtl?.abort();
    fullCtl = null;
    fullLoading = false;
    if (!m.value?.truncated) return;
    const ctl = new AbortController();
    fullCtl = ctl;
    fullLoading = true;
    void fetchFull(m, ctl.signal)
      .then((full) => {
        if (ctl.signal.aborted || selected !== m) return;
        if (full) selected = full;
        else fullErr = 'The message is no longer available (retention or compaction).';
      })
      .catch((e) => {
        if (!ctl.signal.aborted) fullErr = loadErrorText(e);
      })
      .finally(() => {
        if (fullCtl === ctl) {
          fullLoading = false;
          fullCtl = null;
        }
      });
  }

  /** One message at (partition, offset), decoded in full with the peek's options. */
  async function fetchFull(m: KafkaMessage, signal: AbortSignal): Promise<KafkaMessage | null> {
    const r = await readMessages(
      {
        partition: m.partition,
        start: { type: 'offset', offset: m.offset },
        limit: 1,
        decode: lastReq?.decode ?? decode,
        ...(result?.masked ? { mask: true } : {}),
      } satisfies ConsumeReq,
      signal,
    );
    return r.messages.find((x) => x.partition === m.partition && x.offset === m.offset) ?? null;
  }

  // Keep the full row as a pointer target without changing table semantics.
  // O(1) lookup via `data-row-idx` instead of linear scan over up to 5000 rows.
  function inspectRow(event: PointerEvent) {
    if (event.button !== 0 || !(event.target instanceof Element) || event.target.closest('button')) return;
    // Finishing a text drag should leave the selection available to copy.
    if (window.getSelection()?.isCollapsed === false) return;
    const row = event.target.closest<HTMLTableRowElement>('tr[data-row-idx]');
    if (!row) return;
    const idx = Number(row.dataset.rowIdx);
    const message = Number.isInteger(idx) ? messages[idx] : undefined;
    if (message && message !== selected) selectMessage(message);
  }

  // ---- incremental live-tail state ----
  // Tracks the max offset seen per partition so each poll only fetches new messages.
  let tailOffsets = $state<Map<number, number>>(new Map());
  let tailSeededPartition = $state<number | '' | null>(null);
  // Capped ring buffer so the in-memory list does not grow unbounded.
  const TAIL_CAP = 500;
  // Auto-refresh (live-tail). Each tick re-uses the offsets accumulated so far;
  // toggling off clears them. Adaptive cadence: 3 s while ticks keep returning
  // new messages, doubling to 15 s while the topic is idle (each tick is a
  // consume through the daemon, possibly over an SSH tunnel).
  let autoPoll = $state(false);
  let tailPaused = $state(false);
  let pausedBuffer = $state.raw<KafkaMessage[]>([]);
  let pausedPartitions = $state.raw<ConsumeResp['partitions']>([]);
  const TAIL_MIN_MS = 3000;
  const TAIL_MAX_MS = 15_000;
  /** Messages the last tail tick appended (inline badge — no per-tick toast). */
  let tailAdded = $state(0);
  let tailError = $state<string | null>(null);
  let tailLastSuccess = $state<number | null>(null);
  /** Bumped whenever a tail tick appends messages (drives the adaptive cadence;
   *  `tailAdded` alone can't tell a failed tick from an empty one). */
  let tailSeq = 0;

  function resumeLiveTail() {
    tailPaused = false;
    if (pausedBuffer.length > 0) {
      const prev = result;
      result = {
        messages: capRing([...(prev?.messages ?? []), ...pausedBuffer]),
        partitions: mergePartitionRanges(prev?.partitions ?? [], pausedPartitions),
        truncated: prev?.truncated ?? false,
        masked: prev?.masked ?? false,
      };
      tailAdded = pausedBuffer.length;
      pausedBuffer = [];
      pausedPartitions = [];
    }
  }

  // ---- produce state ----
  type ProduceKeyMode = 'absent' | 'value' | 'empty';
  type ProduceValueMode = 'payload' | 'empty' | 'tombstone';
  let pKeyMode = $state<ProduceKeyMode>('absent');
  let pKey = $state('');
  let pValueMode = $state<ProduceValueMode>('payload');
  let pValue = $state('');
  let pPartition = $state<number | ''>('');
  let pKeyBase64 = $state(false);
  let pValueBase64 = $state(false);
  let pKeepInputs = $state(false);
  // Extra headers for produce: list of {key, value} pairs.
  let pHeaders = $state<{ key: string; value: string }[]>([]);
  let producing = $state(false);
  /** Inline field error for the produce form (shown under Value, not a toast). */
  let pValueErr = $state<string | null>(null);
  let produceError = $state<string | null>(null);
  let checkSchema = $state(true);
  let checkedSchema = $state.raw<BrokerSchemaPin | null>(null);
  let uncertain = $state.raw<ProduceReq | null>(null);
  let lookup = $state('');
  let looking = $state(false);

  async function checkDelivery() {
    const pending = uncertain, current = captureTopic();
    if (!pending || looking) return;
    looking = true;
    try {
      const r = await readMessages({ start: { type: 'latest' }, limit: 500, partition: pending.partition, headers_only: true }, reads.signal);
      if (current() && pending === uncertain) lookup = reconcile(pending, r.messages);
    } catch (e) {
      if (current() && pending === uncertain) lookup = 'Unresolved. ' + loadErrorText(e);
    } finally {
      looking = false;
    }
  }

  async function validateRecord(req: ProduceReq, current: () => boolean) {
    const url = `/brokers/clusters/${encodeURIComponent(cluster.id)}/topics/${encodeURIComponent(topic)}/validate`;
    try {
      const result = await api.post<BrokerRecordCheck>(url, {
        value: req.value, value_base64: req.value_base64, schema_pin: req.schema_pin ?? checkedSchema ?? undefined,
      }, reads.signal);
      if (!current() || !checkSchema) return false;
      if (!Number.isInteger(result.pin?.id) || !Number.isInteger(result.pin?.version) || result.pin.version < 1) {
        throw new Error('Missing registry version.');
      }
      checkedSchema = result.pin;
      if (result.issue !== null) {
        pValueErr = result.issue || 'Review this schema before sending.';
        return false;
      }
      req.schema_pin = result.pin;
      pValueErr = null;
      return true;
    } catch (e) {
      if (current()) pValueErr = 'Schema Registry check failed. ' + loadErrorText(e);
      return false;
    }
  }
  let pKeyEl = $state<HTMLInputElement>();
  let pValueEl = $state<HTMLTextAreaElement>();

  // Saved produce templates in localStorage (scoped per cluster + topic).
  interface ProduceTemplate {
    name: string;
    keyMode: ProduceKeyMode;
    key: string;
    keyBase64: boolean;
    valueMode: ProduceValueMode;
    value: string;
    valueBase64: boolean;
    partition: number | '';
    headers: MessageHeader[];
  }
  const tplStorageKey = $derived(`otto.kafka.produceTemplates.${cluster.id}.${topic}`);
  let templates = $state.raw<ProduceTemplate[]>([]);
  $effect(() => {
    const key = tplStorageKey;
    try {
      templates = safeJsonParseArray<ProduceTemplate>(localStorage.getItem(key), []);
    } catch {
      templates = [];
    }
  });
  function persistTemplates(next: ProduceTemplate[]) {
    templates = next;
    try {
      localStorage.setItem(tplStorageKey, JSON.stringify(next));
    } catch {
      // storage quota / private mode
    }
  }
  async function saveProduceTemplate() {
    const name = await confirmer.promptText('Template name', {
      title: 'Save produce template',
      confirmLabel: 'Save',
      placeholder: 'e.g. Order created event',
    });
    if (!name?.trim()) return;
    const trimmed = name.trim();
    const entry: ProduceTemplate = {
      name: trimmed,
      keyMode: pKeyMode,
      key: pKey,
      keyBase64: pKeyBase64,
      valueMode: pValueMode,
      value: pValue,
      valueBase64: pValueBase64,
      partition: pPartition,
      headers: pHeaders.map((h) => ({ key: h.key, value: h.value })),
    };
    const next = [...templates.filter((t) => t.name !== trimmed), entry];
    persistTemplates(next);
    toasts.success(`Saved template "${trimmed}"`);
  }
  function applyProduceTemplate(tpl: ProduceTemplate) {
    pKeyMode = tpl.keyMode;
    pKey = tpl.key;
    pKeyBase64 = tpl.keyBase64;
    pValueMode = tpl.valueMode;
    pValue = tpl.value;
    pValueBase64 = tpl.valueBase64;
    pPartition = tpl.partition;
    pHeaders = tpl.headers.map((h) => ({ key: h.key, value: h.value }));
    pValueErr = null;
    produceError = null;
  }
  function openTemplatesMenu(e: MouseEvent) {
    const items: MenuItem[] = [
      { label: 'Save current as template…', icon: 'plus', action: () => void saveProduceTemplate() },
    ];
    if (templates.length > 0) {
      items.push({ separator: true });
      for (const tpl of templates) {
        items.push({
          label: tpl.name,
          icon: 'file',
          action: () => applyProduceTemplate(tpl),
        });
      }
      items.push({ separator: true });
      for (const tpl of templates) {
        items.push({
          label: `Delete "${tpl.name}"`,
          icon: 'trash',
          danger: true,
          action: () => persistTemplates(templates.filter((t) => t.name !== tpl.name)),
        });
      }
    }
    ctxMenu.show(e, items);
  }

  // Live JSON syntax validity for produce value (when in payload mode & not base64).
  const produceJsonState = $derived(getProduceJsonState(pValueMode, pValueBase64, pValue));
  function formatProduceJson() {
    if (pValueMode !== 'payload' || pValueBase64 || !pValue.trim()) return;
      const parsedVal = safeJsonParseResult(pValue);
      if (!parsedVal.ok) { pValueErr = parsedVal.error instanceof Error ? `Invalid JSON: ${parsedVal.error.message}` : 'Invalid JSON'; return; }
      pValue = JSON.stringify(parsedVal.value, null, 2);
      pValueErr = null;
  }
  function onProduceKeydown(e: KeyboardEvent) {
    if (!isScopedProduceShortcut(e, true)) return;
    e.preventDefault();
    e.stopPropagation();
    if (!cluster.read_only && !producing) void produce();
  }
  function produceKeyScope(node: HTMLElement) {
    node.addEventListener('keydown', onProduceKeydown);
    return { destroy: () => node.removeEventListener('keydown', onProduceKeydown) };
  }

  // Agent UI control (lib/uiCommands/brokers.ts): the agent's peek runs in
  // THIS form (the user sees the options and the grid), and a produce is
  // prefilled here while the user confirms it.
  $effect(() =>
    brokersTopicPort.bind({
      clusterId: cluster.id,
      topic,
      async peek(o) {
        await openingPeek; tab = 'messages'; // `consume` won't start while the opening peek runs
        startMode = o.start ?? 'latest';
        partition = o.partition ?? '';
        limit = o.limit ?? 50;
        keyFilter = o.key_filter ?? '';
        valueFilter = o.value_filter ?? '';
        result = null;
        // The agent reads the values it asked for — full, not list previews.
        await consume(false);
        return result;
      },
      showProduce(o) {
        if (cluster.read_only) return;
        tab = 'produce';
        pKey = o.key ?? '';
        pKeyMode = o.key != null ? (o.key === '' ? 'empty' : 'value') : 'absent';
        pValue = o.value;
        pValueMode = o.value === '' ? 'tombstone' : 'payload';
        pPartition = o.partition ?? '';
      },
      produced() {
        pValue = '';
        pKey = '';
        pKeyMode = 'absent';
        pValueMode = 'payload';
        loadDetail(true);
      },
    }),
  );

  // ---- config editing ----
  let cfgName = $state('');
  let cfgValue = $state('');
  let cfgSaving = $state(false);

  let detailSeq = 0, configSeq = 0;
  /** `keep` refreshes in place (after a produce) instead of blanking the
   *  header counts, the partitions table and the partition pickers. */
  function loadDetail(keep = false) {
    const seq = ++detailSeq, config = configSeq;
    if (!keep) detail = null;
    detailErr = null;
    detailLoading = true;
    void api
      .get<TopicDetail>(`/brokers/clusters/${encodeURIComponent(cluster.id)}/topics/${encodeURIComponent(topic)}`)
      .then((d) => {
        if (seq === detailSeq) detail = config !== configSeq && detail ? { ...d, configs: detail.configs } : d;
      })
      .catch((e) => { if (seq === detailSeq) detailErr = loadErrorText(e); })
      .finally(() => { if (seq === detailSeq) detailLoading = false; });
  }

  let openingPeek: Promise<void> | null = null;
  let lastAppliedJumpSeq = 0;
  $effect(() => {
    void topic; // re-run when topic changes
    if (reads.signal.aborted) reads = new AbortController();
    consuming = exporting = false;
    clearMessages();
    tab = 'messages';
    autoPoll = false;
    tailPaused = false;
    const jt = untrack(() => jumpTarget);
    if (jt && jt.topic === topic && jt.seq !== lastAppliedJumpSeq) {
      lastAppliedJumpSeq = jt.seq;
      partition = jt.latest ? '' : jt.partition;
      startMode = jt.latest ? 'latest' : 'offset';
      startOffset = jt.offset;
    }
    loadDetail();
    openingPeek = untrack(() => consume()); // open on the newest messages
    return () => { reads.abort(); fullCtl?.abort(); };
  });

  // Handle subsequent jump targets arriving while the same topic is already open.
  $effect(() => {
    if (jumpTarget && jumpTarget.topic === topic && jumpTarget.seq !== lastAppliedJumpSeq) {
      lastAppliedJumpSeq = jumpTarget.seq;
      tab = 'messages';
      partition = jumpTarget.latest ? '' : jumpTarget.partition;
      startMode = jumpTarget.latest ? 'latest' : 'offset';
      startOffset = jumpTarget.offset;
      autoPoll = false;
      void untrack(() => consume());
    }
  });

  // Each tick appends past each partition cursor, buffering while paused.
  $effect(() => {
    if (!autoPoll) {
      tailPaused = false;
      pausedBuffer = [];
      pausedPartitions = [];
      return;
    }
    // Seed on enable, then chained ticks (paused while hidden, stopped on leave).
    untrack(() => void consumeWithTail(false));
    const cadence = adaptiveCadence({ min: TAIL_MIN_MS, max: TAIL_MAX_MS });
    const poller = pollWhileVisible(async () => {
      if (consuming) return;
      const before = tailSeq;
      await untrack(() => consumeWithTail(true));
      cadence.record(tailSeq !== before);
    }, { get ms() { return cadence.ms; }, immediate: false });
    const stopPauseSync = syncPollerWithPageActive(poller, isPageActive);
    return () => { stopPauseSync(); poller.stop(); };
  });

  function fmtTs(ms: number | null): string {
    if (ms === null) return '—';
    if (tsMode === 'epoch') return String(ms);
    const dt = new Date(ms);
    return Number.isNaN(dt.getTime()) ? String(ms) : tsMode === 'utc' ? dt.toISOString().replace('T', ' ').replace('Z', ' UTC') : fmtLocalDateTime(dt);
  }

  function applyTsPreset(minutesAgo: number) {
    const d = new Date(Date.now() - minutesAgo * 60_000);
    const pad = (n: number) => String(n).padStart(2, '0');
    startTs = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
    void consume();
  }

  function onConsumeInputKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.isComposing) {
      e.preventDefault();
      void consume();
    }
  }

  function peekPartition(partId: number) {
    partition = partId;
    startMode = 'latest';
    autoPoll = false;
    tab = 'messages';
    void consume();
  }

  const consumeError = $derived(validateConsumeInputs(limit, startMode, startOffset, startTs));

  /** Build a start position appropriate for a fresh (non-tail) peek. */
  function buildStart(): StartPosition {
    if (startMode === 'beginning') return { type: 'beginning' };
    if (startMode === 'offset') return { type: 'offset', offset: Number(startOffset) };
    if (startMode === 'timestamp')
      return { type: 'timestamp', timestamp_ms: new Date(startTs).getTime() };
    return { type: 'latest' };
  }

  /** Update tailOffsets from a batch of returned messages (and optional high
   *  watermarks when not truncated). `next` = the server's continuation
   *  cursors: a scan that stopped early resumes there, and every other scanned
   *  partition was read to its high watermark — so a filtered tail that matched
   *  nothing in a capped range still moves on instead of rescanning it. */
  function updateTailOffsets(
    msgs: KafkaMessage[],
    partitions?: ConsumeResp['partitions'],
    advanceEmptyToHigh = false,
    next?: ConsumeResp['next_offsets'],
  ) {
    for (const m of msgs) {
      const prev = tailOffsets.get(m.partition) ?? -1;
      if (m.offset > prev) tailOffsets.set(m.partition, m.offset);
    }
    const resume = next?.length ? new Map(next.map((s) => [s.partition, s.offset])) : null;
    if ((advanceEmptyToHigh || resume) && partitions) {
      for (const p of partitions) {
        const latestExisting = (resume?.get(p.partition) ?? p.high) - 1;
        const prev = tailOffsets.get(p.partition) ?? -1;
        if (!tailOffsets.has(p.partition) || latestExisting > prev) tailOffsets.set(p.partition, latestExisting);
      }
    }
    // Trigger reactivity: reassign the map reference.
    tailOffsets = new Map(tailOffsets);
  }

  /** Cap the messages ring at TAIL_CAP (drop oldest). */
  function capRing(msgs: KafkaMessage[]): KafkaMessage[] {
    return msgs.length > TAIL_CAP ? msgs.slice(msgs.length - TAIL_CAP) : msgs;
  }

  /** Append from each partition cursor using the filters of the last successful Peek. */
  async function consumeWithTail(incremental: boolean) {
    if (consuming) return;
    const { signal } = reads;
    const scope = consumeUrl();
    const active = () => !signal.aborted && scope === consumeUrl();
    const covered = tailCoversSelection(partition, tailOffsets, tailSeededPartition, detail?.partitions);

    if (!incremental || tailOffsets.size === 0) return consume();
    if (!covered) return;

    // Incremental pass: ONE request for every partition with a known cursor,
    // honoring the applied key & value filters.
    consuming = true;
    try {
      const parts = partition !== '' ? [Number(partition)] : [...tailOffsets.keys()];
      const starts = parts.flatMap((p) => {
        const cursor = tailOffsets.get(p);
        return cursor === undefined ? [] : [{ partition: p, offset: cursor + 1 }];
      });
      if (starts.length === 0) return;
      const appliedKeyFilter = lastReq ? lastReq.key_filter : (keyFilter.trim() || null);
      const appliedValueFilter = lastReq ? lastReq.value_filter : (valueFilter.trim() || null);
      const reqLimit = Math.min(5000, 50 * starts.length);
      const req: ConsumeReq = {
        start_offsets: starts,
        limit: reqLimit,
        decode: lastReq?.decode ?? decode,
        preview: true,
        key_filter: appliedKeyFilter,
        value_filter: appliedValueFilter,
        ...(maskPayloads ? { mask: true } : {}),
      };
      let r: BrokersConsumeResp;
      try {
        r = await readMessages(req, signal);
      } catch (e) {
        if (!active() || !autoPoll) return;
        tailError = loadErrorText(e);
        tailAdded = 0;
        return; // Preserve the last good buffer; polling retries automatically.
      }
      if (!active() || !autoPoll) return;
      tailError = null;
      tailLastSuccess = Date.now();
      // Advance cursors even when filters match 0 rows so non-matching messages aren't re-scanned.
      updateTailOffsets(r.messages, r.partitions, !r.truncated && !r.scan_capped && !r.next_offsets?.length && r.messages.length < reqLimit, r.next_offsets);
      tailAdded = r.messages.length;
      if (r.messages.length > 0) {
        tailSeq += 1;
        if (tailPaused) {
          pausedBuffer = capRing([...pausedBuffer, ...r.messages]);
          pausedPartitions = mergePartitionRanges(pausedPartitions, r.partitions);
        } else {
          const prev = result;
          result = {
            messages: capRing([...(prev?.messages ?? []), ...r.messages]),
            partitions: mergePartitionRanges(prev?.partitions ?? [], r.partitions),
            truncated: prev?.truncated ?? false,
            // A mixed buffer must never claim every payload was masked.
            masked: (prev?.masked ?? r.masked) === true && r.masked === true,
          };
        }
      }
    } finally {
      if (active()) consuming = false;
    }
  }

  async function consume(preview = true, startOffsets?: ConsumeReq['start_offsets'], retry?: ConsumeReq) {
    if (consuming || (!retry && !startOffsets && consumeError)) return;
    const { signal } = reads;
    const req: ConsumeReq = retry ?? (startOffsets && lastReq ? { ...lastReq, start_offsets: startOffsets } : {
      partition: partition === '' ? null : Number(partition),
      start: buildStart(),
      limit: Number(limit),
      decode,
      key_filter: keyFilter.trim() || null,
      find_from_beginning: keyFilter.trim() || valueFilter.trim() ? keyFromBeginning : false,
      value_filter: valueFilter.trim() || null,
      ...(startOffsets ? { start_offsets: startOffsets } : {}),
      // Server-side PII masking: redacts key/value/headers before they leave
      // the server. Only sent when the toggle is explicitly on.
      ...(maskPayloads ? { mask: true } : {}),
      // The list renders one-line snippets; big values are fetched on open.
      ...(preview ? { preview: true } : {}),
    });
    consuming = true;
    const prev = selected;
    tailAdded = 0;
    try {
      const next = await readMessages(req, signal);
      if (signal.aborted) return;
      fullCtl?.abort();
      result = next;
      peekError = null;
      failedPeekArgs = null;
      tailError = null;
      tailLastSuccess = Date.now();
      lastReq = req;
      tw.reset(msgListEl);
      // Reset tail cursors: a manual peek replaces the view and reseeds offsets.
      tailOffsets = new Map();
      tailSeededPartition = req.partition ?? '';
      pausedBuffer = [];
      pausedPartitions = [];
      updateTailOffsets(next.messages, next.partitions, !next.truncated && !next.scan_capped, next.next_offsets);
      // Never land on an empty "Pick a message" pane when there are messages
      // (layout.md): keep the previous message if it is still in range, else
      // open the first — only while the Detail pane sits inline.
      if (!msgSheet && next.messages.length) {
        const keep = prev && next.messages.find((m) => m.partition === prev.partition && m.offset === prev.offset);
        selectMessage(keep ?? next.messages[0]);
      } else {
        selected = lastMsg = null;
      }
      // An empty range renders inline ("No messages in the selected range.");
      // no toast for what is already on screen.
    } catch (e) {
      if (signal.aborted) return;
      // Keep the previously inspected message and rows visible (labeled stale) with Retry.
      const msg = loadErrorText(e);
      if (autoPoll) tailError = msg;
      else {
        peekError = msg;
        failedPeekArgs = req;
      }
    } finally {
      if (!signal.aborted) consuming = false;
    }
  }
  function retryFailedPeek() {
    if (failedPeekArgs) void consume(true, undefined, failedPeekArgs);
  }

  function addHeader() {
    pHeaders = [...pHeaders, { key: '', value: '' }];
  }
  function removeHeader(i: number) {
    pHeaders = pHeaders.filter((_, idx) => idx !== i);
  }

  function captureTopic() {
    const { signal } = reads;
    const key = () => JSON.stringify([topic, cluster.id, cluster.bootstrap_servers, cluster.ssh,
      cluster.security_protocol, cluster.sasl_mechanism, cluster.sasl_username, cluster.environment, cluster.read_only, cluster.schema_registry_url]);
    const reviewed = key();
    return () => !signal.aborted && key() === reviewed;
  }

  async function produce() {
    if (producing || cluster.read_only || uncertain) return;
    const current = captureTopic();
    produceError = null;
    if (pValueMode === 'payload' && !pValue) {
      pValueErr = 'Enter a value, or switch to Empty (0 bytes) or Tombstone (null).';
      return;
    }
    pValueErr = null;

    // Freeze the exact outgoing payload & summary BEFORE opening any confirm dialog
    // so concurrent edits while the dialog is open cannot alter what gets sent.
    const frozenUrl = `/brokers/clusters/${encodeURIComponent(cluster.id)}/topics/${encodeURIComponent(topic)}/produce`;
    const frozenHeaders: MessageHeader[] = pHeaders
      .filter((h) => h.key.trim())
      .map((h) => ({ key: h.key, value: h.value }));
    const frozenKey = pKeyMode === 'absent' ? null : pKeyMode === 'empty' ? '' : pKey;
    const frozenKeyBase64 = pKeyMode === 'value' ? pKeyBase64 : false;
    // Backend contract: empty text + value_base64=false -> tombstone (None);
    // empty text + value_base64=true -> present 0-byte payload (Some([])).
    const frozenValue = pValueMode === 'payload' ? pValue : '';
    const frozenValueBase64 =
      pValueMode === 'tombstone' ? false : pValueMode === 'empty' ? true : pValueBase64;
    const frozenReq: ProduceReq = {
      partition: pPartition === '' ? null : Number(pPartition),
      key: frozenKey,
      value: frozenValue,
      headers: frozenHeaders.length ? frozenHeaders : undefined,
      key_base64: frozenKeyBase64,
      value_base64: frozenValueBase64,
      confirm: guarded,
    };

    const currentDraftSnapshot = () =>
      cloneProduceDraft({
        keyMode: pKeyMode,
        key: pKey,
        keyBase64: pKeyBase64,
        valueMode: pValueMode,
        value: pValue,
        valueBase64: pValueBase64,
        partition: pPartition,
        headers: pHeaders,
      });
    const submittedDraft = currentDraftSnapshot();
    const validating = !!cluster.schema_registry_url && checkSchema && pValueMode !== 'tombstone';
    if (validating) {
      producing = true;
      try {
        if (!(await validateRecord(frozenReq, current)) || !produceDraftMatches(submittedDraft, currentDraftSnapshot())) return;
      } finally { producing = false; }
    }

    if (guarded) {
      const valueDesc =
        pValueMode === 'tombstone'
          ? 'null (tombstone)'
          : pValueMode === 'empty'
            ? '0 B (present empty)'
            : formatBytes(
                frozenValueBase64
                  ? base64ByteLength(frozenValue)
                  : new TextEncoder().encode(frozenValue).length,
              );
      const keyDesc =
        pKeyMode === 'absent' ? '(absent / null)' : pKeyMode === 'empty' ? '(empty 0 B)' : frozenKey;
      const ok = await confirmProd({
        env: cluster.environment,
        verb: 'Produce',
        title: cluster.environment === 'prod' ? 'Produce to production?' : 'Produce to guarded cluster?',
        where: `Topic ${topic} · ${cluster.name}${cluster.read_only ? ' (read-only cluster)' : ''}`,
        what: [
          `Key: ${keyDesc}`,
          `Value: ${valueDesc}`,
          `Partition: ${frozenReq.partition === null ? 'chosen by the producer' : frozenReq.partition}`,
        ].join(' · '),
        danger: true,
      });
      if (!ok || !current() || producing) return;
    }

    producing = true;
    try {
      if (guarded && validating && !(await validateRecord(frozenReq, current))) return;
      if (!current() || !produceDraftMatches(submittedDraft, currentDraftSnapshot())) return;
      const r = await api.post<{ partition: number; offset: number }>(frozenUrl, frozenReq);
      if (!current()) return;
      toasts.success(`Produced to partition ${r.partition} @ offset ${r.offset}`);
      if (!pKeepInputs && produceDraftMatches(submittedDraft, currentDraftSnapshot())) {
        pValue = '';
        pKey = '';
        pKeyMode = 'absent';
        pValueMode = 'payload';
        pHeaders = [];
      }
      loadDetail(true);
    } catch (e) {
      if (!current()) return;
      if (validating && e && typeof e === 'object' && 'status' in e && e.status === 400) {
        pValueErr = loadErrorText(e);
        return;
      }
      produceError = loadErrorText(e);
      if (!(e && typeof e === 'object' && 'status' in e && [400, 401, 403, 404].includes(Number(e.status)))) {
        const id = correlation(frozenReq);
        uncertain = { partition: frozenReq.partition, headers: id ? [id] : [], value: '' };
        lookup = id ? '' : 'No unique correlation ID was supplied.';
      }
    } finally {
      producing = false;
    }
  }

  async function setConfig() {
    if (cfgSaving || cluster.read_only || !cfgName.trim()) return;
    const current = captureTopic(), name = cfgName.trim(), value = cfgValue, id = cluster.id, target = topic;
    if (guarded) {
      const ok = await confirmProd({
        env: cluster.environment,
        verb: 'Apply config',
        title: cluster.environment === 'prod' ? 'Alter config on production?' : 'Alter config on guarded cluster?',
        where: `Topic ${topic} · ${cluster.name}`,
        what: `${name} = ${value}`,
        danger: true,
      });
      if (!ok || !current() || cluster.read_only || cfgName.trim() !== name || cfgValue !== value) return;
    }
    cfgSaving = true;
    try {
      const configs = await api.put<TopicDetail['configs']>(`/brokers/clusters/${encodeURIComponent(id)}/topics/${encodeURIComponent(target)}/configs`,
        { configs: [{ name, value }], confirm: guarded });
      if (!current()) return;
      configSeq++;
      if (detail) detail = { ...detail, configs };
      toasts.success(`Set ${name}`);
      if (cfgName.trim() === name && cfgValue === value) [cfgName, cfgValue] = ['', ''];
    } catch (e) {
      toastError("Couldn’t update the config", e);
    } finally {
      cfgSaving = false;
    }
  }

  async function deleteTopic() {
    const current = captureTopic(), targetClusterId = cluster.id;
    const targetClusterName = cluster.name;
    const targetEnv = cluster.environment;
    const targetTopic = topic;
    const targetGuarded = guarded;
    const ok = await confirmProd({
      env: targetEnv,
      verb: 'Delete topic',
      title: `Delete topic "${targetTopic}"`,
      where: `Cluster ${targetClusterName} (${targetEnv}) · topic ${targetTopic}`,
      what: 'Deleting a topic permanently removes its partitions and messages.',
      typed: targetTopic,
      danger: true,
    });
    if (!ok || !current() || cluster.read_only) return;
    try {
      await api.del(
        `/brokers/clusters/${encodeURIComponent(targetClusterId)}/topics/${encodeURIComponent(targetTopic)}?confirm=${targetGuarded}`,
      );
      toasts.success(`Deleted ${targetTopic}`);
      if (current()) ondeleted();
    } catch (e) {
      toastError("Couldn’t delete the topic", e);
    }
  }

  // ---- export helpers -------------------------------------------------------

  let exporting = $state(false);
  async function exportMessages(fmt: 'json' | 'csv') {
    if (!result || !result.messages.length || exporting) return;
    const { signal } = reads;
    exporting = true;
    try {
      await exportPeek(fmt, topic, result, lastReq?.decode ?? decode, readMessages, signal);
    } catch (e) {
      if (!signal.aborted) toastError('Couldn’t export the messages', e);
    } finally {
      if (!signal.aborted) exporting = false;
    }
  }

  function copyKcat(msg?: KafkaMessage, mode: 'consume' | 'produce' = 'consume') {
    const part = msg
      ? msg.partition
      : mode === 'produce'
        ? (pPartition === '' ? undefined : Number(pPartition))
        : (partition === '' ? undefined : Number(partition));
    const offset = msg
      ? msg.offset
      : mode === 'consume' && startMode === 'offset'
        ? Number(startOffset)
        : undefined;
    void copyWithToast(buildKcatSnippet(cluster, { topic, partition: part, offset, mode }), 'kcat command');
  }

  async function editAndProduceCopy(msg: KafkaMessage) {
    if (cluster.read_only) return;
    const { signal } = reads;
    let src = msg;
    if (src.value?.truncated) {
      try {
        const full = await fetchFull(src, signal);
        if (signal.aborted) return;
        if (!full) {
          toasts.warn('Message unavailable', 'This message is no longer available (retention or compaction).');
          return;
        }
        src = full;
      } catch (e) {
        if (!signal.aborted) toastError('Couldn’t load the full message', e);
        return;
      }
    }
    const pre = buildProducePrefill(src);
    pKey = pre.key;
    pKeyBase64 = pre.keyBase64;
    pKeyMode = src.key === null ? 'absent' : pre.key === '' && !pre.keyBase64 ? 'empty' : 'value';
    pValue = pre.value;
    pValueBase64 = pre.valueBase64;
    pValueMode = pre.tombstone
      ? 'tombstone'
      : pre.value === '' && !pre.valueBase64
        ? 'empty'
        : 'payload';
    pPartition = pre.partition;
    pHeaders = pre.headers;
    pValueErr = null;
    produceError = null;
    tab = 'produce';
    await tick();
    if (pValueMode !== 'payload') pKeyEl?.focus();
    else pValueEl?.focus();
  }

  function replayFromMessage(msg: KafkaMessage) {
    if (cluster.read_only || !onreplayfrom) return;
    onreplayfrom({ sourceTopic: topic, partition: msg.partition, offset: msg.offset });
  }

  function openMessageMenu(e: MouseEvent, m: KafkaMessage) {
    if (cluster.read_only) {
      ctxMenu.show(e, [{ label: 'Copy as kcat', icon: 'terminal', action: () => copyKcat(m) }]);
      return;
    }
    ctxMenu.show(e, [
      {
        label: 'Edit & Produce copy…',
        icon: 'edit',
        title: 'Copy into the Produce tab to edit before sending',
        action: () => void editAndProduceCopy(m),
      },
      {
        label: 'Replay to topic…',
        icon: 'send',
        disabled: !onreplayfrom,
        title: 'Open the Replay tab for this partition and offset',
        action: () => replayFromMessage(m),
      },
      { separator: true },
      { label: 'Copy as kcat', icon: 'terminal', action: () => copyKcat(m) },
    ]);
  }
  $effect(() => { if (detailErr) announce(`Couldn’t load topic details. ${detailErr}`, { assertive: true }); });
  $effect(() => { if (consumeError) announce(consumeError, { assertive: true }); });
  $effect(() => { if (produceError) announce(produceError, { assertive: true }); });
  $effect(() => { if (autoPoll && tailError) announce(`Live tail interrupted — retrying. ${tailError}`, { assertive: true }); });
  // A derived flag, so a tail tick (a new offsets map) doesn't re-announce.
  const tailCovered = $derived(
    tailCoversSelection(partition, tailOffsets, tailSeededPartition, detail?.partitions),
  );
  const tailActive = $derived(autoPoll && !tailError && !tailPaused && tailCovered);
  const tailNeedsPeek = $derived(autoPoll && !tailError && !tailPaused && tailOffsets.size > 0 && !tailCovered);
  $effect(() => { if (tailActive) announce('Live tail active — appending new messages.'); });
  $effect(() => { if (selected?.value?.truncated && fullErr) announce(`${fullErr} Showing the first 2 KiB.`, { assertive: true }); });
  const decodeChoices: [ValueFormat, string][] = [
    ['auto', 'Auto'], ['json', 'JSON'], ['utf8', 'UTF-8'], ['protobuf', 'Protobuf'],
    ['avro', 'Avro'], ['hex', 'Hex'], ['base64', 'Base64'],
  ];
  function readOptions(e: MouseEvent) {
    ctxMenu.show(e, [
      { label: 'Decode value as', children: decodeChoices.map(([value, label]) => ({
        label, checked: decode === value, action: () => { decode = value; },
      })) },
      { label: 'Timestamp format', children: (['local', 'utc', 'epoch'] as const).map((value, i) => ({
        label: ['Local', 'UTC', 'Epoch'][i], checked: tsMode === value, action: () => { tsMode = value; },
      })) },
      { separator: true },
      { label: 'Copy as kcat', icon: 'terminal', action: () => copyKcat() },
      { label: 'Export all as JSON', icon: 'download', disabled: exporting || !messages.length, action: () => void exportMessages('json') },
      { label: 'Export all as CSV', icon: 'download', disabled: exporting || !messages.length, action: () => void exportMessages('csv') },
      ...(cluster.read_only ? [{ separator: true }, { label: 'Read-only cluster · writes disabled', disabled: true }] : []),
    ]);
  }

  function onWindowKeydown(e: KeyboardEvent) {
    if (e.defaultPrevented || e.isComposing) return;
    if (tab === 'messages' && selected) {
      if (e.target instanceof HTMLElement && ['INPUT', 'TEXTAREA', 'SELECT'].includes(e.target.tagName)) return;
      if (e.key === 'ArrowUp' && e.altKey) {
        e.preventDefault();
        stepMessage(-1);
      } else if (e.key === 'ArrowDown' && e.altKey) {
        e.preventDefault();
        stepMessage(1);
      }
    }
  }
</script>

<svelte:window onkeydown={onWindowKeydown} />

<div class="td">
  <header>
    <div class="title">
      <button type="button" class="btn small ghost" onclick={onback} aria-label="Back to topics" title="Back to topics"><Icon name="chevronLeft" size={13} /> Topics</button>
      <span class="name" title={topic}>{topic}</span>
      <button
        type="button"
        class="icon-btn"
        onclick={() => void copyWithToast(topic, 'topic name')}
        aria-label="Copy topic name"
        title="Copy topic name"
      >
        <Icon name="copy" size={12} />
      </button>
      {#if detail}<span class="muted">· {detail.partitions.length}p · {formatNumber(detail.message_count)} msgs</span>{/if}
    </div>
    <div class="head-actions">
      <button
        type="button"
        class="icon-btn"
        onclick={() => loadDetail(true)}
        disabled={detailLoading}
        aria-label="Refresh topic metadata"
        title="Refresh topic metadata"
      >
        <Icon name="refresh" size={13} />
      </button>
      {#if !cluster.read_only}<button type="button" class="btn small danger" onclick={deleteTopic}>Delete topic</button>{/if}
    </div>
  </header>

  <!-- The topic's main view switch: a real tablist (S19-302), so VoiceOver
       says which view is open; arrow keys / RTL come from <Tabs>. -->
  <div class="subtabs">
    <Tabs label="Topic view" idBase="topic" tabs={cluster.read_only ? TOPIC_TABS.filter((t) => t.id !== 'produce') : TOPIC_TABS} value={tab} onchange={(id) => (tab = id)} />
  </div>

  {#if detailErr}
    <LoadState variant="compact" what="topic details" error={detailErr} empty={detail === null} onretry={() => loadDetail(detail !== null)} />
  {/if}

  <div class="tpanel" role="tabpanel" id="topic-panel-{tab}" aria-labelledby="topic-tab-{tab}">
  {#if tab === 'messages'}
    <div class="consume-bar">
      <select bind:value={startMode} aria-label="Start position" title="Start position">
        <option value="latest">Latest</option>
        <option value="beginning">From beginning</option>
        <option value="offset">From offset</option>
        <option value="timestamp">From time</option>
      </select>
      {#if startMode === 'offset'}
        <input class="sm" type="number" bind:value={startOffset} placeholder="offset" aria-label="Start offset" onkeydown={onConsumeInputKeydown} />
      {/if}
      {#if startMode === 'timestamp'}
        <input class="sm ts-input" type="datetime-local" bind:value={startTs} aria-label="Start time" onkeydown={onConsumeInputKeydown} />
        <div class="ts-presets" role="group" aria-label="Time presets">
          <button type="button" class="chip-btn" onclick={() => applyTsPreset(15)} title="15 minutes ago">-15m</button>
          <button type="button" class="chip-btn" onclick={() => applyTsPreset(60)} title="1 hour ago">-1h</button>
          <button type="button" class="chip-btn" onclick={() => applyTsPreset(1440)} title="24 hours ago">-24h</button>
        </div>
      {/if}
      <select bind:value={partition} aria-label="Partition" title="Partition">
        <option value="">All partitions</option>
        {#each partitionsList as p (p.id)}
          <option value={p.id}>P{p.id}</option>
        {/each}
      </select>
      <input class="sm" type="number" bind:value={limit} min="1" max="5000" title="Max messages" aria-label="Max messages" onkeydown={onConsumeInputKeydown} />
      <div class="filter-group">
        <input dir="ltr" class="grow" bind:value={keyFilter} placeholder="filter key…" aria-label="Filter by key" title="Server-side key filter (case-insensitive substring). Press Enter to peek." onkeydown={onConsumeInputKeydown} />
        {#if keyFilter.trim() || valueFilter.trim()}
          <label class="chk-small" title="Search from the oldest message (up to 50,000 scanned) instead of only the latest">
            <input type="checkbox" bind:checked={keyFromBeginning} /> From start
          </label>
        {/if}
      </div>
      <input dir="ltr" class="grow" bind:value={valueFilter} placeholder="filter value…" aria-label="Filter by value" title="Server-side value filter. Press Enter to peek." onkeydown={onConsumeInputKeydown} />
      <label class="auto" class:on={autoPoll} title="Append new messages every 3 s, backing off to 15 s while none arrive (incremental, capped at {TAIL_CAP})">
        <input type="checkbox" bind:checked={autoPoll} disabled={!!consumeError && !autoPoll} /> Live
      </label>
      {#if autoPoll}
        <button
          type="button"
          class="btn small"
          class:paused-btn={tailPaused}
          onclick={() => (tailPaused ? resumeLiveTail() : (tailPaused = true))}
          title={tailPaused ? 'Resume live tail and merge buffered messages' : 'Pause live tail (buffer incoming messages)'}
        >
          <Icon name={tailPaused ? 'play' : 'pause'} size={12} />
          {#if tailPaused}
            Paused{pausedBuffer.length > 0 ? ` (+${pausedBuffer.length} buffered)` : ''}
          {:else}
            Pause
          {/if}
        </button>
      {/if}
      <label
        class="auto"
        class:on={maskPayloads}
        title="Mask PII/prod — server redacts sensitive values (emails, tokens, keys) before returning messages"
      >
        <input type="checkbox" checked={maskPayloads} onchange={(e) => changeMask(e.currentTarget.checked)} />
        <Icon name="lock" size={12} /> Mask
      </label>
      <button type="button" class="btn primary small" onclick={() => consume()} disabled={consuming || !!consumeError}>
        {consuming ? 'Reading…' : 'Peek'}
      </button>
      <button type="button" class="icon-btn" onclick={readOptions} aria-haspopup="menu" title="Decode and export messages" aria-label="Decode and export messages"><Icon name="more" size={14} /></button>
    </div>

    {#if consumeError}<p class="field-err pad-err">{consumeError}</p>{/if}

    <SampleInspection scope={JSON.stringify([ws.currentId, cluster.id, topic])} {messages} mask={maskPayloads} read={readMessages} />
    <div class="msg-layout">
      <div
        class="msg-list"
        class:windowed={tw.active(messages.length)}
        bind:this={msgListEl}
        bind:clientHeight={tw.viewH}
        onscroll={tw.onscroll}
      >
        {#if peekError && !autoPoll}
          <LoadState
            variant="compact"
            what="messages"
            errorTitle={result ? 'Last Peek failed — showing stale rows' : 'Couldn’t read messages'}
            error={peekError}
            loading={consuming}
            empty={!result}
            onretry={retryFailedPeek}
          />
        {/if}
        <table>
          <thead>
            <tr><th>P</th><th>Offset</th><th>Pos</th><th>Key</th><th>Time</th><th>Size</th></tr>
          </thead>
          <tbody onpointerup={inspectRow}>
            {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="6" style="height:{win.top}px"></td></tr>{/if}
            {#each messages.slice(win.start, win.end) as m, i (m.partition + '-' + m.offset)}
              {@const pct = rangePct(m, rangeByPartition.get(m.partition))}
              <tr
                class:sel={selKey === `${m.partition}-${m.offset}`}
                data-message-key={`${m.partition}-${m.offset}`}
                data-row-idx={win.start + i}
                oncontextmenu={(e) => openMessageMenu(e, m)}
              >
                <td>{m.partition}</td>
                <td class="mono"><button type="button" class="message-open" aria-label={`Inspect partition ${m.partition} offset ${m.offset}`} title={`Inspect partition ${m.partition} offset ${m.offset}`} aria-pressed={selKey === `${m.partition}-${m.offset}`} onclick={() => selectMessage(m)}>{m.offset}</button></td>
                <td class="pos-cell">
                  {#if pct !== null}
                    <div class="pos-bar-wrap" title="offset {m.offset} — {pct.toFixed(1)}% through partition">
                      <div class="pos-bar" style="width:{pct}%"></div>
                    </div>
                  {:else}
                    <span class="muted">—</span>
                  {/if}
                </td>
                <td class="key" title={m.key?.text ?? undefined}>{m.key?.text ?? '∅'}</td>
                <td class="muted nowrap">{fmtTs(m.timestamp_ms)}</td>
                <td class="muted">{m.size_bytes}</td>
              </tr>
            {/each}
            {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="6" style="height:{win.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
        {#if !result && !consuming && !peekError}
          <p class="muted pad">Pick a start position and press <strong>Peek</strong> to read messages.</p>
        {:else if result && result.messages.length === 0}
          <p class="muted pad">No messages in the selected range.</p>
        {/if}
        <ConsumeScanNote
          {result}
          fromStart={lastReq?.find_from_beginning ?? false}
          continuing={consuming}
          oncontinue={(nextOffsets) => void consume(true, nextOffsets)}
        />
        {#if result?.masked}
          <p class="masked-note pad small">PII masked — sensitive values were redacted server-side.</p>
        {/if}
        {#if autoPoll && tailError}
          <LoadState
            variant="compact"
            what="live tail"
            errorTitle="Live tail interrupted — retrying"
            error={`${tailError}${tailLastSuccess ? ` Last received successfully at ${fmtTs(tailLastSuccess)}.` : ''}`}
            loading={consuming}
            empty
            onretry={() => consumeWithTail(true)}
          />
        {:else if autoPoll && tailPaused}
          <p class="muted pad small tail-note">
            Live tail paused{pausedBuffer.length > 0 ? ` — ${pausedBuffer.length} buffered` : ''}.
          </p>
        {:else if tailNeedsPeek}
          <p class="muted pad small tail-note">
            Live tail paused — partition changed.
            <button type="button" class="btn small" onclick={() => void consumeWithTail(false)}>Start a new Peek</button>
          </p>
        {:else if tailActive}
          <p class="muted pad small tail-note">
            Live tail active — appending new messages (cap {TAIL_CAP}){tailAdded > 0 ? ` · +${tailAdded} new` : ''}.
          </p>
        {/if}
      </div>

      <DetailPane
        module="brokers"
        pane="message"
        title={selected ? `P${selected.partition} · offset ${selected.offset}` : 'Message'}
        open={!!selected}
        onclose={closeMessage}
        ontoggle={() => selected ? void closeMessage() : lastMsg && selectMessage(lastMsg)}
        bind:sheet={msgSheet}
        minContent={320}
        menu={selected ? () => (selected ? messageMenu(selected) : []) : undefined}
        testid="message-detail"
      >
        {#snippet action()}
          {#if messages.length > 1 && selectedIdx >= 0}
            <div class="stepper" role="group" aria-label="Step messages">
              <button
                type="button"
                class="icon-btn"
                onclick={() => stepMessage(-1)}
                disabled={selectedIdx <= 0}
                aria-label="Previous message"
                title="Previous message (↑)"
              >
                <Icon name="chevronUp" size={13} />
              </button>
              <span class="step-pos mono">{selectedIdx + 1}/{messages.length}</span>
              <button
                type="button"
                class="icon-btn"
                onclick={() => stepMessage(1)}
                disabled={selectedIdx >= messages.length - 1}
                aria-label="Next message"
                title="Next message (↓)"
              >
                <Icon name="chevronDown" size={13} />
              </button>
            </div>
          {/if}
          <button type="button" class="icon-btn" onclick={() => void copySelectedAsJson(selected)} disabled={!!selected?.value?.truncated} aria-label="Copy message as JSON" title="Copy message as JSON">
            <Icon name="copy" size={14} />
          </button>
        {/snippet}
        {#if selected}
          {@const msg = selected}
          <div class="msg-detail">
            {#if msgSheet}<div class="msg-source"><bdi>{cluster.name}</bdi> / <bdi>{topic}</bdi></div>{/if}
            <div class="md-head">
              {#if msg.timestamp_ms !== null}
                <button
                  type="button"
                  class="ts-copy mono"
                  onclick={() => void copyWithToast(fmtTs(msg.timestamp_ms), 'timestamp')}
                  title="Click to copy timestamp ({tsMode.toUpperCase()})"
                >
                  {fmtTs(msg.timestamp_ms)}
                  <Icon name="copy" size={12} />
                </button>
              {:else}
                <span class="muted">—</span>
              {/if}
              {#if msg.value?.format}
                <Badge tone="accent" label={`${msg.value.format}${msg.value.schema_id != null ? ` #${msg.value.schema_id}` : ''}`} />
              {/if}
              {#if msg.headers.length > 0}
                <Badge label={plural(msg.headers.length, 'header')} />
              {/if}
              {#if result}
                {@const pct = offsetPct(msg, result.partitions)}
                {#if pct !== null}
                  <Badge label={`${pct.toFixed(1)}%`} title="Offset position within partition watermarks" />
                {/if}
              {/if}
            </div>

            <p class="muted small">{timestampLabel(msg.timestamp_type)}</p>
            {#if msg.key}
              <div class="sec-bar">
                <h5>Key <span class="muted">({msg.key.format})</span></h5>
                <button
                  type="button"
                  class="icon-btn"
                  onclick={() => void copyWithToast(msg.key?.text ?? '', 'key')}
                  aria-label="Copy key"
                  title="Copy key"
                >
                  <Icon name="copy" size={12} />
                </button>
              </div>
              <pre class="payload key">{msg.key.text || '∅'}</pre>
            {/if}

            <div class="sec-bar">
              <h5>Value</h5>
              <div class="seg" role="group" aria-label="Value view mode">
                <button type="button" class="seg-btn" class:active={viewMode === 'pretty'} aria-pressed={viewMode === 'pretty'} onclick={() => (viewMode = 'pretty')}>Pretty</button>
                <button type="button" class="seg-btn" class:active={viewMode === 'tree'} aria-pressed={viewMode === 'tree'} disabled={!selectedJson.ok} title={selectedJson.ok ? 'Interactive JSON tree' : 'Value is not JSON'} onclick={() => (viewMode = 'tree')}>Tree</button>
                <button type="button" class="seg-btn" class:active={viewMode === 'raw'} aria-pressed={viewMode === 'raw'} onclick={() => (viewMode = 'raw')}>Raw</button>
                <button type="button" class="seg-btn" class:active={viewMode === 'hex'} aria-pressed={viewMode === 'hex'} onclick={() => (viewMode = 'hex')}>Hex</button>
              </div>
              <button
                type="button"
                class="icon-btn"
                onclick={() =>
                  void copyWithToast(
                    viewMode === 'raw'
                      ? (msg.value?.raw_base64 ?? msg.value?.text ?? '')
                      : viewMode === 'hex'
                        ? formatHexDump(msg)
                        : selectedJson.ok
                          ? (selectedPretty ?? JSON.stringify(selectedJson.value, null, 2))
                          : (msg.value?.text ?? ''),
                    'value',
                  )}
                aria-label="Copy value"
                title="Copy value"
              >
                <Icon name="copy" size={12} />
              </button>
            </div>
            {#if selectedJson.ok && msg.value && !msg.value.truncated}
              {#key selKey}<MaskedCopy text={msg.value.text} />{/key}
            {/if}
            {#if msg.value?.notice}<p class="muted small schema-notice">{msg.value.notice}</p>{/if}
            {#if msg.value?.truncated}
              {#if fullErr && !fullLoading}
                <LoadState
                  variant="compact"
                  what="the full value"
                  error={`${fullErr} Showing the first 2 KiB.`}
                  loading={fullLoading}
                  empty
                  onretry={() => selected && selectMessage(selected)}
                />
              {:else}
                <p class="muted small">
                  {#if fullLoading}Loading the full value… (showing the first 2 KiB){:else}Showing the first 2 KiB.{/if}
                </p>
              {/if}
            {/if}
            {#if viewMode === 'tree' && selectedJson.ok}
              <div class="payload tree-box" dir="ltr">
                <JsonTree value={selectedJson.value} />
              </div>
            {:else if viewMode === 'hex'}
              <pre class="payload" dir="ltr">{formatHexDump(msg)}</pre>
            {:else if viewMode === 'raw'}
              <pre class="payload" dir="ltr">{msg.value?.raw_base64 ?? msg.value?.text ?? '∅'}</pre>
            {:else}
              <pre class="payload" dir="ltr">{selectedPretty ?? (msg.value?.text ?? '∅')}</pre>
            {/if}

            {#if msg.headers.length > 0}
              <div class="sec-bar">
                <h5>Headers</h5>
                <button
                  type="button"
                  class="icon-btn"
                  onclick={() =>
                    void copyWithToast(
                      JSON.stringify(Object.fromEntries(msg.headers.map((h) => [h.key, h.value])), null, 2),
                      'headers',
                    )}
                  aria-label="Copy all headers as JSON"
                  title="Copy all headers as JSON"
                >
                  <Icon name="copy" size={12} />
                </button>
              </div>
              <table class="headers">
                <tbody>
                  {#each msg.headers as h, i (i)}
                    <tr>
                      <td class="mono">{h.key}</td>
                      <td>{h.value}</td>
                      <td class="hdr-act">
                        <button
                          type="button"
                          class="icon-btn"
                          onclick={() => void copyWithToast(`${h.key}: ${h.value}`, `header ${h.key}`)}
                          aria-label="Copy header {h.key}"
                          title="Copy header"
                        >
                          <Icon name="copy" size={12} />
                        </button>
                      </td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            {/if}
          </div>
        {/if}
      </DetailPane>
    </div>
  {:else if tab === 'partitions'}
    {#if !detail && !detailErr}
      <div class="pad"><Skeleton rows={4} label="partitions" /></div>
    {:else if detail}
      <TopicPartitions {partitionsList} {peekPartition} />
    {/if}
  {:else if tab === 'config'}
    {#if !cluster.read_only}
    <div class="cfg-set">
      <input dir="ltr" class="grow" bind:value={cfgName} placeholder="retention.ms" aria-label="Config name" />
      <input dir="ltr" class="grow" bind:value={cfgValue} placeholder="604800000" aria-label="Config value" />
      <button type="button" class="btn small" onclick={setConfig} disabled={cluster.read_only || cfgSaving || !cfgName.trim()} title={cluster.read_only ? 'Read-only cluster — config changes are disabled' : cfgName.trim() ? `Set ${cfgName.trim()}` : 'Enter a config name first'}>{cfgSaving ? 'Setting…' : 'Set'}</button>
    </div>
    {/if}
    {#if !cluster.read_only && cfgValue.trim()}
      {@const impact = retentionChange(detail?.configs ?? [], cfgName.trim(), cfgValue.trim(), messages, Date.now())}
      {#if impact}<p class="muted small pad">{impact}</p>{/if}
    {/if}
    {#if detail}<ConfigComparison clusterId={cluster.id} {detail} />{/if}
    <div class="cfg-filter">
      <input
        dir="ltr"
        type="search"
        class="cfg-search"
        bind:value={cfgQuery}
        placeholder="Filter config entries…"
        aria-label="Filter topic configs"
      />
      <label class="chk-opt">
        <input type="checkbox" bind:checked={cfgOverriddenOnly} />
        Overridden only
      </label>
      <span class="muted small">{filteredConfigs.length} / {detail?.configs.length ?? 0}</span>
    </div>
    {#if !detail && !detailErr}
      <div class="pad"><Skeleton rows={6} label="config" /></div>
    {:else if detail}
      <div
        class="tw-table-wrap"
        class:windowed={cfgTw.active(filteredConfigs.length)}
        bind:this={cfgEl}
        bind:clientHeight={cfgTw.viewH}
        onscroll={cfgTw.onscroll}
      >
        <table class="grid full">
          <thead><tr><th>Name</th><th>Value</th><th>Source</th></tr></thead>
          <tbody>
            {#if cfgWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style="height:{cfgWin.top}px"></td></tr>{/if}
            {#each filteredConfigs.slice(cfgWin.start, cfgWin.end) as c (c.name)}
              <tr
                class="cfg-row"
                class:overridden={!c.is_default}
                tabindex="0"
                title="Click to load into the config editor above"
                onclick={() => {
                  cfgName = c.name;
                  cfgValue = c.is_sensitive ? '' : (c.value ?? '');
                }}
                onkeydown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    cfgName = c.name;
                    cfgValue = c.is_sensitive ? '' : (c.value ?? '');
                  }
                }}
              >
                <td class="mono">{c.name}</td>
                <td>{c.is_sensitive ? '••••••' : (c.value ?? '')}</td>
                <td class="muted small">{c.source}</td>
              </tr>
            {/each}
            {#if cfgWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style="height:{cfgWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
        {#if filteredConfigs.length === 0}
          <p class="muted pad">No config entries match the current filter.</p>
        {/if}
      </div>
    {/if}
  {:else if tab === 'produce'}
    <form class="produce" use:produceKeyScope onsubmit={(e) => e.preventDefault()}>
      <div class="produce-top">
        <div class="produce-opts">
          <div class="mode-group">
            <span class="dim-label">Key</span>
            <div class="seg" role="group" aria-label="Key mode">
              <button type="button" class="seg-btn" class:active={pKeyMode === 'absent'} aria-pressed={pKeyMode === 'absent'} onclick={() => (pKeyMode = 'absent')} title="Omit key (null)">Absent</button>
              <button type="button" class="seg-btn" class:active={pKeyMode === 'value'} aria-pressed={pKeyMode === 'value'} onclick={() => (pKeyMode = 'value')} title="Send string or base64 key">Value</button>
              <button type="button" class="seg-btn" class:active={pKeyMode === 'empty'} aria-pressed={pKeyMode === 'empty'} onclick={() => (pKeyMode = 'empty')} title="Send present 0-byte key">Empty</button>
            </div>
          </div>
          <div class="mode-group">
            <span class="dim-label">Value</span>
            <div class="seg" role="group" aria-label="Value mode">
              <button type="button" class="seg-btn" class:active={pValueMode === 'payload'} aria-pressed={pValueMode === 'payload'} onclick={() => (pValueMode = 'payload')}>Payload</button>
              <button type="button" class="seg-btn" class:active={pValueMode === 'empty'} aria-pressed={pValueMode === 'empty'} onclick={() => { pValueMode = 'empty'; pValueErr = null; }} title="Present zero-byte payload (not a tombstone)">Empty (0 B)</button>
              <button type="button" class="seg-btn" class:active={pValueMode === 'tombstone'} aria-pressed={pValueMode === 'tombstone'} onclick={() => { pValueMode = 'tombstone'; pValueErr = null; }} title="Null value (Kafka delete marker)">Tombstone</button>
            </div>
          </div>
          {#if pKeyMode === 'value'}
            <label class="chk-opt"><input type="checkbox" bind:checked={pKeyBase64} /> Key Base64</label>
          {/if}
          {#if pValueMode === 'payload'}
            <label class="chk-opt"><input type="checkbox" bind:checked={pValueBase64} /> Value Base64</label>
          {/if}
        </div>
        <button
          type="button"
          class="btn small"
          onclick={openTemplatesMenu}
          title="Save or load local produce templates for this topic"
        >
          Templates ({templates.length}) ▾
        </button>
      </div>

      {#if pKeyMode === 'value'}
        <label class="field">
          <span>Key{pKeyBase64 ? ' — base64' : ''}</span>
          <input dir="auto" bind:this={pKeyEl} bind:value={pKey} placeholder={pKeyBase64 ? 'base64-encoded bytes' : 'string key'} />
        </label>
      {:else}
        <div class="field">
          <span>Key</span>
          <div class="mode-note">
            {pKeyMode === 'absent' ? 'Absent (null key — partitioner picks partition)' : 'Present empty key (0 bytes)'}
          </div>
        </div>
      {/if}

      <label class="field">
        <span>Partition (optional)</span>
        <select bind:value={pPartition}>
          <option value="">Auto</option>
          {#each partitionsList as p (p.id)}<option value={p.id}>P{p.id}</option>{/each}
        </select>
      </label>

      {#if pValueMode === 'payload'}
        <div class="field grow">
          <div class="val-head">
            <label for="td-produce-val">Value{pValueBase64 ? ' — base64' : ''}</label>
            <div class="val-tools">
              {#if produceJsonState === 'valid'}
                <Badge tone="ok" label="Valid JSON" />
              {:else if produceJsonState === 'invalid'}
                <Badge tone="bad" label="Invalid JSON" />
              {/if}
              {#if !pValueBase64}
                <button
                  type="button"
                  class="btn small"
                  onclick={formatProduceJson}
                  disabled={!pValue.trim()}
                  title="Format JSON payload"
                >
                  <Icon name="format" size={12} /> Format JSON
                </button>
              {/if}
            </div>
          </div>
          <textarea
            id="td-produce-val"
            dir="ltr"
            bind:this={pValueEl}
            bind:value={pValue}
            rows="6"
            placeholder={pValueBase64 ? 'base64-encoded bytes' : '{ "hello": "world" }'}
            aria-invalid={pValueErr ? 'true' : undefined}
            oninput={() => (pValueErr = null)}
          ></textarea>
          {#if pValueErr}<span class="field-err">{pValueErr}</span>{/if}
        </div>
      {:else}
        <div class="mode-note">
          {#if pValueMode === 'tombstone'}
            Tombstone: sends a <strong>null</strong> value (used by log compaction to delete the key).
          {:else}
            Present empty payload: sends <strong>0 bytes</strong> (not a tombstone).
          {/if}
        </div>
      {/if}

      <div class="headers-section">
        <div class="headers-title">
          <span class="dim-label">Headers</span>
          <button type="button" class="btn small" onclick={addHeader}><Icon name="plus" size={12} /> Add</button>
        </div>
        {#each pHeaders as h, i (i)}
          <div class="header-row">
            <input dir="ltr" bind:value={h.key} placeholder="key" class="header-key" aria-label="Header {i + 1} key" />
            <input dir="ltr" bind:value={h.value} placeholder="value" class="header-val" aria-label="Header {i + 1} value" />
            <button
              type="button"
              class="icon-btn danger-tiny"
              onclick={() => removeHeader(i)}
              aria-label="Remove header {i + 1}"
              title="Remove header"
            >
              <Icon name="x" size={12} />
            </button>
          </div>
        {/each}
      </div>
      {#if cluster.schema_registry_url && pValueMode !== 'tombstone'}
        {#if pValueMode === 'empty' && pValueErr}<span class="field-err">{pValueErr}</span>{/if}
        <label class="chk-opt">
          <input type="checkbox" disabled={producing} bind:checked={checkSchema} onchange={() => { pValueErr = null; }} />
          Check {topic}-value before sending{checkedSchema ? ' · last checked v' + checkedSchema.version : ''}
        </label>
        <span class="muted small">Checks JSON fields or Base64 Protobuf bytes. A schema change stops the send for review. The original bytes are preserved.</span>
      {/if}
      {#if uncertain}
        <div use:announceShown={lookup || 'Delivery unconfirmed'}>
          <p class="field-err">Delivery unconfirmed. Sending again could create a duplicate.</p>
          {#if correlation(uncertain)}
            <button type="button" class="btn small" onclick={checkDelivery} disabled={looking}>{looking ? 'Checking…' : 'Check latest 500 headers'}</button>
          {/if}
          {lookup}
          <button type="button" class="btn small" disabled={looking} onclick={() => { uncertain = null; lookup = ''; }}>Dismiss and allow a new send</button>
        </div>
      {/if}
      {#if produceError}<p class="field-err">{produceError}</p>{/if}
      <div class="produce-actions">
        <button
          type="button"
          class="btn primary"
          onclick={produce}
          disabled={cluster.read_only || producing || !!uncertain}
          title={cluster.read_only ? 'Read-only cluster — producing is disabled' : 'Produce message (⌘↵)'}
        >
          {producing
            ? 'Producing…'
            : pValueMode === 'tombstone'
              ? 'Produce tombstone'
              : pValueMode === 'empty'
                ? 'Produce empty message'
                : 'Produce message'}
        </button>
        <label class="chk-opt" title="Keep key, value, and headers after sending so you can tweak and send again">
          <input type="checkbox" bind:checked={pKeepInputs} /> Keep inputs after send
        </label>
        <button type="button" class="btn small" onclick={() => copyKcat(undefined, 'produce')} title="Copy kcat produce command for this topic">
          <Icon name="terminal" size={12} /> Copy as kcat
        </button>
      </div>
    </form>
  {/if}
  </div>
</div>

{#if sendToAgentOpen && selected && ws.current}
  <LazyMount
    lazy={ContextPacketDialogLazy}
    what="agent dialog"
    quiet
    onerror={() => (sendToAgentOpen = false)}
    props={{
      workspaceId: ws.current.id,
      sessionId: ws.targetAgentId,
      kind: 'broker',
      payload: {
        cluster: cluster.name,
        topic,
        partition: selected.partition,
        offset: selected.offset,
        key: selected.key?.text ?? null,
        value: selected.value?.text ?? null,
        headers: selected.headers,
        timestamp_ms: selected.timestamp_ms,
      },
      onclose: () => (sendToAgentOpen = false),
    }}
  />
{/if}

<style>
  .td { container-type: inline-size; display: flex; flex-direction: column; height: 100%; min-height: 0; }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border);
  }
  header .title {
    display: flex;
    align-items: center;
    gap: 6px;
    /* Long topic names truncate instead of shoving actions off-screen. */
    min-width: 0;
  }
  header .title > button, header .title > .muted { flex: none; white-space: nowrap; }
  @container (max-width: 500px) {
    header .title > .muted { display: none; }
  }
  header .name {
    font-weight: 600;
    font-family: var(--font-mono);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .head-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }
  .msg-source { overflow-wrap: anywhere; color: var(--text-dim); font-size: var(--fs-s); }
  .subtabs { padding: 0 12px; border-bottom: 1px solid var(--border); }
  .tpanel { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; }
  .consume-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 10px 12px;
    align-items: center;
    border-bottom: 1px solid var(--border);
  }
  .consume-bar select,
  .consume-bar input,
  .cfg-set input,
  .cfg-search,
  .header-key,
  .header-val {
    padding: 4px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .sm { width: 110px; }
  .ts-input { width: 175px; }
  .ts-presets {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .chip-btn {
    padding: 2px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .chip-btn:hover {
    color: var(--text);
    background: var(--hover);
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .seg-btn {
    padding: 2px 8px;
    border: none;
    border-inline-end: 1px solid var(--border);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    white-space: nowrap;
  }
  .seg-btn:last-child { border-inline-end: none; }
  .seg-btn:hover:not(:disabled) { color: var(--text); background: var(--hover); }
  .seg-btn.active {
    background: var(--accent-soft);
    color: var(--accent-text);
    font-weight: 600;
  }
  .seg-btn:disabled { opacity: var(--disabled-opacity); cursor: not-allowed; }
  .paused-btn {
    border-color: var(--warning);
    color: var(--warning);
    background: var(--warning-soft);
  }
  .filter-group { display: flex; align-items: center; gap: 4px; flex: 1; min-width: 100px; }
  .filter-group input:not([type='checkbox']) { flex: 1; }
  .chk-small,
  .auto {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    cursor: pointer;
  }
  .auto.on { color: var(--accent-text); }
  .masked-note { color: var(--accent-text); font-weight: 600; }
  .grow { flex: 1; min-width: 100px; }
  .pad-err { margin: 4px 12px; font-size: var(--fs-xs); color: var(--danger); }
  /* A guaranteed height so the list/detail never shrink to a sliver on a short
     viewport (a phone in landscape): the detail overflows into the brokers tab
     body, which scrolls, instead of compressing behind the header. */
  .msg-layout { display: flex; flex: 1; min-height: 180px; }
  .msg-list { flex: 1; min-width: 0; overflow: auto; }
  .msg-detail { padding: 12px 14px; }
  .stepper {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .step-pos {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    padding: 0 4px;
  }
  .ts-copy {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 2px 6px;
    cursor: pointer;
  }
  .ts-copy:hover {
    color: var(--text);
    background: var(--hover);
    border-color: var(--border);
  }
  .sec-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 12px 0 4px;
  }
  .sec-bar h5 {
    margin: 0;
    margin-inline-end: auto;
  }
  table { width: 100%; border-collapse: collapse; font-size: var(--fs-m); }
  th {
    text-align: start;
    font-weight: 500;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 6px 10px;
    position: sticky;
    top: 0;
    background: var(--surface);
  }
  tbody td { padding: 4px 10px; border-top: 1px solid var(--border); }
  .message-open {
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    padding: 2px 4px;
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  .msg-list tbody tr { cursor: pointer; }
  tr.tw-spacer { cursor: default; }
  tr.tw-spacer td { padding: 0; border: 0; }
  .msg-list tbody tr:not(.tw-spacer):hover { background: color-mix(in srgb, var(--text-dim) 8%, transparent); }
  .msg-list tbody tr.sel { background: var(--accent-soft); }
  .key { max-width: 180px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
  .nowrap { white-space: nowrap; }
  .pos-cell { width: 56px; padding: 4px 8px; }
  .pos-bar-wrap {
    width: 48px;
    height: 6px;
    background: color-mix(in srgb, var(--text-dim) 18%, transparent);
    border-radius: var(--radius-s);
    overflow: hidden;
  }
  .pos-bar { height: 100%; background: var(--accent); border-radius: var(--radius-s); min-width: 2px; }
  .tail-note { padding-top: 4px; padding-bottom: 6px; color: var(--accent-text); opacity: 0.75; }
  .tw-table-wrap {
    flex: 1 1 auto;
    min-height: 0;
    overflow: auto;
  }
  table.grid.full {
    width: 100%;
    display: table;
  }
  .cfg-filter {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 12px;
    border-bottom: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .cfg-search {
    width: 220px;
  }
  tr.cfg-row { cursor: pointer; }
  tr.cfg-row:hover { background: var(--hover); }
  tr.cfg-row.overridden td { color: var(--text); font-weight: 500; }
  .md-head { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-bottom: 8px; }
  h5 {
    margin: 12px 0 4px;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .payload { margin: 0; padding: 10px; background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-s); font-family: var(--font-mono); font-size: var(--fs-s); white-space: pre-wrap; word-break: break-word; max-height: 40vh; overflow: auto; }
  .payload.tree-box { white-space: normal; }
  .payload.key { max-height: 120px; }
  table.headers td { border: none; padding-block: 2px; padding-inline: 0 8px; font-size: var(--fs-s); }
  table.headers td.hdr-act { width: 28px; text-align: end; padding-inline-end: 0; }
  .cfg-set { display: flex; gap: 6px; padding: 10px 12px; border-bottom: 1px solid var(--border); }
  .produce { display: flex; flex-direction: column; gap: 10px; padding: 14px; overflow: auto; }
  .produce-top { display: flex; align-items: center; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
  .produce-opts { display: flex; gap: 12px; flex-wrap: wrap; align-items: center; padding: 4px 0; }
  .mode-group { display: inline-flex; align-items: center; gap: 6px; }
  .mode-note { padding: 6px 10px; border-radius: var(--radius-s); background: var(--surface); border: 1px solid var(--border); font-size: var(--fs-xs); color: var(--text-dim); }
  .val-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .val-head label { font-size: var(--fs-s); color: var(--text-dim); }
  .val-tools { display: inline-flex; align-items: center; gap: 6px; }
  .produce-actions { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .chk-opt { display: flex; align-items: center; gap: 4px; font-size: var(--fs-s); color: var(--text-dim); cursor: pointer; white-space: nowrap; }
  .headers-section { display: flex; flex-direction: column; gap: 4px; }
  .headers-title { display: flex; align-items: center; gap: 8px; }
  .dim-label { font-size: var(--fs-s); color: var(--text-dim); }
  .header-row { display: flex; gap: 4px; align-items: center; }
  .header-key { width: 140px; }
  .header-val { flex: 1; }
  .danger-tiny { color: var(--danger); }
  .field .field-err { font-size: var(--fs-xs); color: var(--danger); }
  .field { display: flex; flex-direction: column; gap: 4px; }
  .field span { font-size: var(--fs-s); color: var(--text-dim); }
  .field input,
  .field select,
  .field textarea {
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-m);
    font-family: inherit;
  }
  .field textarea { font-family: var(--font-mono); resize: vertical; }
  .mono { font-family: var(--font-mono); }
  .muted { color: var(--text-dim); }
  .small { font-size: var(--fs-xs); }
  .pad { padding: 14px; }

  /* Phone (≤640px): finger-sized offsets; the message detail is a sheet (DetailPane). */
  @media (max-width: 640px) {
    .message-open { min-width: 36px; min-height: 36px; }
    .td { height: auto; min-height: 100%; }
    .msg-list { min-height: 200px; }
    .msg-list.windowed { max-height: 60vh; }
    .consume-bar select, .consume-bar .sm { flex: 1 1 auto; min-width: 0; }
    .key { max-width: 120px; }
    .cfg-set { flex-wrap: wrap; }
  }
</style>
