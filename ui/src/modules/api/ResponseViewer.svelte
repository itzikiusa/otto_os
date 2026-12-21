<script lang="ts" module>
  import type { ApiResponse } from '../../lib/api/types';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { ResponseDiffHistory } from './responseDiff';
  const LazyResponseDiffView = lazyComponent(() => import('./ResponseDiffView.svelte'));
  const HistoryComparison = lazyComponent(() => import('./ResponseHistoryComparison.svelte'));
  const StreamConsole = lazyComponent(() => import('./StreamConsole.svelte'));
  const diffHistory = new ResponseDiffHistory();
  const lastRespByTab = new Map<string, ApiResponse>();
  const filterByTab = new Map<string, string>();
</script>

<script lang="ts">
  import { untrack, type Snippet } from 'svelte'; import { getDateTimeFormat } from '../../lib/intlCache';
  import { announceShown } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import { downloadBlob, downloadBlobUrl } from '../../lib/downloadBlob';
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import ContextPacketDialog from '../../lib/components/ContextPacketDialog.svelte';
  import StatusChip from './StatusChip.svelte';
  import JsonTree from './JsonTree.svelte';
  import { getBodyCache, getCachedParsed, pruneParsedBodyCache, touchBodyCache } from './responseBodyCache';
  import ResponseFields from './ResponseFields.svelte';
  import GraphqlErrors from './GraphqlErrors.svelte';
  import { exampleMarker } from './exampleSchema';
  import { snapshotFromResponse } from './responseDiff';
  import { formatResponseTextSize, looksBinary, mimeOf } from './responseKind';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { copyTextOrThrow, COPY_FAILED_BODY } from '../../lib/clipboard';
  import { formatBytes, formatSeconds } from '../../lib/metric-format';
  import { parseSetCookies } from '../../lib/api/apiVars';
  import { authedBlobUrl, authedText } from '../../lib/api/client';
  import {
    base64ToBlob,
    searchJsonPath,
    extForContentType,
    filterTextMatches,
    isJsonPathQuery,
    isJsonResponse,
    isXmlOrHtmlResponse,
    PRETTY_SIZE_LIMIT,
    prettyXmlOrHtml,
    respExt,
    safeReindentJson,
  } from './responseSearch';

  interface Props {
    compact?: boolean;
    empty: Snippet;
    /** Open the request's Settings tab (from the error hints). */
    onsettings?: () => void;
    /** Open the request's Scripts tab (from a pre-request script failure). */
    onscripts?: () => void;
  }
  let { compact = false, onsettings, onscripts, empty }: Props = $props();

  let fields = $state<'redact' | 'contract' | null>(null);
  let sendToAgentOpen = $state(false);
  const resp = $derived(apiClient.lastResponse);
  const failure = $derived(apiClient.lastError);
  /** Set when this tab shows a history entry's stored response (not a send). */
  const fromHistory = $derived(apiClient.responseFromHistory);
  const RESP_HIST_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  function historyWhen(at: string): string { const d = new Date(at); return Number.isNaN(d.getTime()) ? at : RESP_HIST_FMT.format(d); }
  // ── Pretty-print: memoized + 1 MB auto ceiling (+ on-demand large format) ──
  let manualFormatted = $state.raw<{ body: string; parsed: unknown; pretty: string } | null>(null);
  let formattingLarge = $state(false);
  const isJsonResp = $derived(!!resp && isJsonResponse(resp.content_type, resp.body));
  const isHtml = $derived(!!resp && /html/i.test(resp.content_type ?? ''));
  const isImage = $derived(!!resp?.content_type && /^image\//i.test(resp.content_type));
  // Bytes the text editor can't show: binary payloads, and images too big for
  // the inline preview (no `body_base64`). Shown as a download notice instead.
  const isBinary = $derived(
    !!resp && !resp.too_large && (isImage ? !resp.body_base64 && mimeOf(resp.content_type) !== 'image/svg+xml' : looksBinary(resp.content_type, resp.body)),
  );
  const respPath = $derived(resp ? `response.${respExt(resp.content_type, resp.body)}` : 'response.txt');
  const respLang = $derived(resp ? respExt(resp.content_type, resp.body) : '');
  const isLargeUnformattedJson = $derived(
    !!resp && isJsonResp && !resp.too_large && resp.body.length > PRETTY_SIZE_LIMIT && manualFormatted?.body !== resp.body,
  );
  // ── Tabs ───────────────────────────────────────────────────────────────────
  type Tab = 'body' | 'headers' | 'cookies' | 'trace' | 'tests' | 'diff';
  let tab: Tab = $state('body');

  type BodyView = 'pretty' | 'raw' | 'tree' | 'preview';
  let bodyView = $state<BodyView>('pretty');
  const needsJsonFormat = $derived(tab === 'body' && (bodyView === 'pretty' || bodyView === 'tree'));
  const parsed = $derived.by(() => {
    if (!resp || !isJsonResp || !needsJsonFormat) return undefined;
    if (resp.body.length <= PRETTY_SIZE_LIMIT) return getCachedParsed(resp);
    return manualFormatted?.body === resp.body ? manualFormatted.parsed : undefined;
  });

  let compareHistory = $state(false);
  function formatLargeJson(): void {
    if (!resp || formattingLarge) return;
    const targetBody = resp.body;
    formattingLarge = true;
    // Yield one macrotask so the "Formatting…" label paints before heavy work.
    setTimeout(() => {
      try {
        const parsedRes = safeJsonParseResult(targetBody);
        if (!parsedRes.ok) return void toasts.error('Couldn’t format JSON', 'The response isn’t valid JSON.');
        const { text: nextPretty } = safeReindentJson(targetBody);
        if (resp?.body === targetBody) manualFormatted = { body: targetBody, parsed: parsedRes.value, pretty: nextPretty };
      } catch { toasts.error('Couldn’t format JSON', 'The response isn’t valid JSON.'); } finally {
        formattingLarge = false;
      }
    }, 0);
  }
  // Keep the view valid for the current response.
  $effect(() => {
    if (tab === 'body' && bodyView === 'tree' && parsed === undefined) bodyView = 'pretty';
    if (bodyView === 'preview' && !isHtml && !isImage) bodyView = 'pretty';
    if (isImage && bodyView !== 'preview') bodyView = 'preview';
  });
  const diffTabKey = $derived(apiClient.draft.tabId ?? apiClient.draft.requestId ?? 'default');
  let filter = $state(''), filterDebounced = $state(''), _filterTimer: ReturnType<typeof setTimeout> | undefined;
  let lastFilterTabKey = '';
  // Scope search filter per tab so switching tabs preserves each tab's query (U34).
  $effect(() => {
    const k = diffTabKey;
    if (k !== lastFilterTabKey) {
      lastFilterTabKey = k;
      fields = null;
      compareHistory = false;
      const saved = filterByTab.get(k) ?? '';
      untrack(() => {
        filter = saved;
        filterDebounced = saved;
      });
    }
  });
  $effect(() => {
    const v = filter;
    filterByTab.set(untrack(() => diffTabKey), v);
    clearTimeout(_filterTimer);
    if (!v) { filterDebounced = ''; return; }
    _filterTimer = setTimeout(() => { filterDebounced = v; }, 150);
    return () => clearTimeout(_filterTimer);
  });
  const isXmlOrHtml = $derived(!!resp && !isJsonResp && isXmlOrHtmlResponse(resp.content_type, resp.body));
  const prettyBody = $derived.by(() => {
    if (!resp || !needsJsonFormat) return '';
    if (manualFormatted?.body === resp.body) return manualFormatted.pretty;
    if (resp.body.length > PRETTY_SIZE_LIMIT) return resp.body;
    const cache = getBodyCache(resp);
    // Valid JSON: re-indent under depth & output-byte caps, so big ints and
    // `1.10` read as sent without quadratic allocations on deep nesting.
    if (parsed !== undefined) {
      if (cache.pretty === undefined) {
        cache.pretty = safeReindentJson(resp.body).text;
        touchBodyCache(resp, cache);
      }
      return cache.pretty;
    }
    // XML / HTML pretty-print on Pretty view (U33).
    if (isXmlOrHtml) {
      if (cache.xmlPretty === undefined) {
        cache.xmlPretty = prettyXmlOrHtml(resp.body);
        touchBodyCache(resp, cache);
      }
      return cache.xmlPretty;
    }
    return resp.body;
  });
  const searchResult = $derived.by(() => {
    if (!resp) return { output: '', badge: '' };
    const base = bodyView === 'raw' ? resp.body : prettyBody;
    const f = filterDebounced.trim();
    if (!f || bodyView === 'tree') return { output: base, badge: '' };
    if (bodyView === 'pretty' && parsed !== undefined && isJsonPathQuery(f)) {
      return searchJsonPath(parsed, f);
    }
    const hit = filterTextMatches(base, f);
    return {
      output: hit.output,
      badge: hit.matchCount === 0 ? 'No matches' : plural(hit.matchCount, 'match', 'matches'),
    };
  });
  const displayBody = $derived(searchResult.output);
  const isBodyFiltered = $derived(
    tab === 'body' && (bodyView === 'raw' || bodyView === 'pretty') && filterDebounced.trim() !== '',
  );
  // The text editor exists whenever the body is showable as text; it is only
  // VISIBLE on the Body tab in Pretty/Raw (see the template).
  const bodyEmpty = $derived(!resp || resp.body.trim() === '');
  const editorEligible = $derived(!!resp && !resp.too_large && !bodyEmpty && !isBinary);
  const showEditor = $derived.by(
    () =>
      editorEligible &&
      tab === 'body' &&
      !(bodyView === 'preview' && ((isImage && !!previewUrl) || isHtml)) &&
      !(bodyView === 'tree' && parsed !== undefined),
  );
  // Soft-wrap whenever the shown text may be one huge line (raw / minified /
  // unformatted large JSON / not JSON). Pretty-printed JSON reads better unwrapped.
  // Users can override per session with the Wrap toggle (U39).
  let wrapOverride = $state<boolean | null>(null);
  const respWrap = $derived.by(
    () => !!resp && (respLang !== 'json' || bodyView === 'raw' || parsed === undefined || isLargeUnformattedJson),
  );
  const effectiveWrap = $derived(searchResult.badge === 'Invalid path' || (wrapOverride ?? respWrap));
  // Live elapsed timer while a request is in flight (U39).
  let sendingElapsedMs = $state(0);
  $effect(() => {
    if (!apiClient.sending) { sendingElapsedMs = 0; return; }
    const startedAt = Date.now();
    sendingElapsedMs = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = (): void => {
      sendingElapsedMs = Date.now() - startedAt;
      timer = setTimeout(tick, 100);
    };
    timer = setTimeout(tick, 100);
    return () => clearTimeout(timer);
  });
  // ── Streams ─────────────────────────────────────────────────────────────────
  const streamKind = $derived(apiClient.draft.kind);
  const isStream = $derived(streamKind === 'sse' || streamKind === 'websocket');
  // ── Response Diffing ────────────────────────────────────────────────────────
  let diffTick = $state(0);
  $effect(() => {
    const k = diffTabKey;
    const r = resp;
    if (!r || lastRespByTab.get(k) === r) return;
    lastRespByTab.set(k, r);
    diffHistory.observe(k, snapshotFromResponse(r, 'Current'), !fromHistory);
    diffTick++;
  });
  // Prune per-tab maps when tabs close so old responses aren't retained in memory.
  $effect(() => {
    const openKeys = new Set(apiClient.tabs.map((t) => t.tabId ?? t.requestId ?? 'default'));
    openKeys.add(diffTabKey);
    untrack(() => {
      for (const k of lastRespByTab.keys()) if (!openKeys.has(k)) lastRespByTab.delete(k);
      for (const k of filterByTab.keys()) if (!openKeys.has(k)) filterByTab.delete(k);
      diffHistory.prune(openKeys);
      const liveResponses = new Set<ApiResponse>(lastRespByTab.values());
      if (resp) liveResponses.add(resp);
      pruneParsedBodyCache(liveResponses);
    });
  });
  const diffState = $derived((void diffTick, { ...diffHistory.get(diffTabKey) }));
  const currentSnap = $derived(resp ? snapshotFromResponse(resp, 'Current') : null);
  const hasDiff = $derived(!!(diffState.pinned || diffState.previous));
  function pinBaseline(): void {
    if (!resp) return;
    diffHistory.pin(diffTabKey, snapshotFromResponse(resp, 'Pinned baseline'));
    diffTick++;
    toasts.success('Pinned as baseline', 'Send again to diff against this response.');
  }
  function unpinBaseline(): void {
    diffHistory.unpin(diffTabKey);
    diffTick++;
  }
  const tests = $derived(apiClient.testResults);
  const scriptLogs = $derived(apiClient.scriptLogs);
  const hasTests = $derived(tests.length > 0 || scriptLogs.length > 0);
  const testsPassed = $derived(tests.filter((t) => t.passed).length);
  const cookies = $derived(resp ? parseSetCookies(resp.headers) : []);
  const tabs = $derived.by(() => {
    const out: { id: Tab; label: string; count?: string }[] = [{ id: 'body', label: 'Body' }];
    if (!resp) return out;
    out.push({ id: 'headers', label: 'Headers', count: String(resp.headers.length) });
    if (cookies.length) out.push({ id: 'cookies', label: 'Cookies', count: String(cookies.length) });
    if (resp.trace?.length) out.push({ id: 'trace', label: 'Timeline' });
    if (hasTests) out.push({ id: 'tests', label: 'Tests', count: tests.length ? `${testsPassed}/${tests.length}` : undefined });
    if (hasDiff) out.push({ id: 'diff', label: 'Diff', count: diffState.pinned ? 'Pinned' : 'Prev' });
    return out;
  });
  $effect(() => {
    if (!tabs.some((t) => t.id === tab)) tab = 'body';
  });
  const previewUrl = $derived(resp && isImage && resp.body_base64 ? `data:${resp.content_type};base64,${resp.body_base64}` : '');
  // ── Actions ─────────────────────────────────────────────────────────────────
  function fileName(): string {
    const cd = resp?.headers.find((h) => h.key.toLowerCase() === 'content-disposition')?.value ?? '';
    const m = /filename\*?=(?:UTF-8'')?["']?([^"';\n]+)/i.exec(cd);
    if (m) { try { return decodeURIComponent(m[1].trim()); } catch { return m[1].trim(); } }
    return `response.${extForContentType(resp?.content_type ?? null)}`;
  }
  async function saveToDisk(): Promise<void> {
    if (!resp) return;
    const r = resp;
    const name = fileName();
    try {
      if (r.body_id && apiClient.wsId()) {
        // Truncated / non-UTF-8 body: the full bytes wait in the daemon's
        // short-lived response cache (never inlined as base64 any more).
        const url = await authedBlobUrl(`/workspaces/${apiClient.wsId()}/api-client/responses/${encodeURIComponent(r.body_id)}/raw`);
        if (!(await downloadBlobUrl(url, name))) return;
      } else {
        const blob = r.body_base64
          ? base64ToBlob(r.body_base64, r.content_type ?? '')
          : new Blob([r.body], { type: r.content_type ?? 'text/plain' });
        if (!(await downloadBlob(blob, name))) return;
      }
      toasts.success('Response downloaded', name);
    } catch (e) {
      if (r.body_id) toastError('Couldn’t save the response', e);
      else toasts.error('Couldn’t save the response', 'The file couldn’t be written.');
    }
  }
  const canDownload = $derived(!!resp && (!!resp.body_id || !!resp.body_base64 || (!!resp.body && !resp.too_large)));
  const MAX_FULL_COPY_BYTES = 10 * 1024 * 1024;
  let copyingBody = $state(false);
  const canFetchFullBody = $derived(!!resp?.truncated && !!resp.body_id && !!apiClient.wsId() && resp.size_bytes <= MAX_FULL_COPY_BYTES);
  const downloadHint = $derived(resp?.truncated && !resp.body_base64 && !(resp.body_id && apiClient.wsId())
    ? 'Only the response preview is available.' : 'For the full body, choose More response actions → Download response…');
  async function copyBody(full = false): Promise<void> {
    if (!resp || copyingBody) return;
    const r = resp, filtered = isBodyFiltered, hint = downloadHint;
    const wantFull = full || (!filtered && bodyView !== 'tree');
    copyingBody = true;
    try {
      if (wantFull && r.truncated) {
        if (r.body_id && canFetchFullBody) {
          let text: string;
          try {
            text = await authedText(`/workspaces/${apiClient.wsId()}/api-client/responses/${encodeURIComponent(r.body_id)}/raw`);
          } catch {
            toasts.error('Couldn’t load the full response', 'Nothing was copied. Try again or download the response from More response actions.');
            return;
          }
          await copyTextOrThrow(text);
          toasts.success('Full response body copied');
          return;
        }
        await copyTextOrThrow(r.body);
        toasts.success('Response preview copied (truncated)', hint);
        return;
      }
      const text = full || (!filtered && bodyView === 'raw') ? r.body : displayBody;
      await copyTextOrThrow(text);
      toasts.success(full ? 'Full response body copied' : filtered ? 'Shown text copied' : 'Response body copied');
    } catch {
      toasts.error('Couldn’t copy', r.truncated || filtered ? 'The clipboard isn’t available here. ' + hint : COPY_FAILED_BODY);
    } finally {
      copyingBody = false;
    }
  }
  // Keep the last displayed editor content while switching away to Headers /
  // Cookies / Trace / Tests / Tree so the hidden CodeMirror document isn't
  // cleared and rebuilt on every tab switch.
  let lastEditorResp: ApiResponse | undefined;
  let lastEditorText = '';
  const editorContent = $derived.by(() => {
    if (!resp) {
      lastEditorResp = undefined;
      lastEditorText = '';
      return '';
    }
    if (showEditor) {
      lastEditorResp = resp;
      lastEditorText = displayBody;
      return displayBody;
    }
    return lastEditorResp === resp ? lastEditorText : '';
  });

  /** Append an example to the draft's Docs. Saving the request keeps it. */
  function addAsExample(): void {
    if (!resp) return;
    const MAX = 20_000;
    const formatted =
      prettyBody ||
      (manualFormatted?.body === resp.body
        ? manualFormatted.pretty
        : isJsonResp && resp.body.length <= PRETTY_SIZE_LIMIT && getCachedParsed(resp) !== undefined
          ? safeReindentJson(resp.body).text
          : resp.body);
    const body = formatted.length > MAX ? `${formatted.slice(0, MAX)}\n… (truncated)` : formatted;
    const lang = respExt(resp.content_type, resp.body);
    const block = `\n\n## Example response\n\n\`${resp.status}${resp.status_text ? ` ${resp.status_text}` : ''}\`${resp.content_type ? ` · ${resp.content_type}` : ''}\n\n\`\`\`${lang === 'txt' ? '' : lang}\n${body}\n\`\`\`\n`;
    const d = apiClient.draft;
    apiClient.draft = { ...d, docs: `${(d.docs ?? '').trimEnd()}${block}\n${exampleMarker(d)}\n`.trimStart() };
    toasts.success('Added to the request’s Docs', 'Save the request to keep it.');
  }

  function moreMenu(e: MouseEvent): void {
    const items: MenuItem[] = [
      { label: diffState.pinned ? 'Replace pinned baseline' : 'Pin as baseline', icon: 'pin', action: pinBaseline, disabled: !resp || resp.too_large || isImage },
      ...(hasDiff ? [{ label: 'Diff vs baseline / previous', icon: 'columns' as const, action: () => (tab = 'diff') }] : []),
      ...(diffState.pinned ? [{ label: 'Clear pinned baseline', icon: 'x' as const, action: unpinBaseline }] : []),
      { separator: true },
      { label: 'Response contract and assertions…', action: () => (fields = 'contract'), disabled: !diffState.pinned && !isJsonResp },
      { label: 'Copy redacted JSON…', icon: 'copy', action: () => (fields = 'redact'), disabled: !isJsonResp || !!resp?.too_large || !!resp?.truncated },
      { label: 'Add to Docs as example', icon: 'note', action: addAsExample, disabled: !resp || resp.too_large || isImage },
      { label: 'Download response…', icon: 'download', action: () => void saveToDisk(), disabled: !canDownload },
    ];
    if (resp && resp.status >= 400) items.unshift({ label: 'Compare with last success in history…', icon: 'columns', action: () => (compareHistory = true) });
    if (resp && isBodyFiltered) {
      const disabled = resp.too_large || isImage || copyingBody;
      const preview = resp.truncated && !canFetchFullBody;
      items.unshift(
        { label: 'Copy shown', icon: 'copy', action: () => void copyBody(false), disabled, title: 'Copy only the filtered lines currently shown' },
        { label: preview ? 'Copy preview' : 'Copy full body', icon: 'copy', action: () => void copyBody(true), disabled, title: preview ? 'Copy the unfiltered preview (full response is truncated)' : 'Copy the full unfiltered response body' },
        { separator: true },
      );
    }
    if (ws.current) items.push({ separator: true }, { label: 'Send to an agent…', icon: 'send', action: () => (sendToAgentOpen = true) });
    ctxMenu.show(e, items);
  }
  // ── Failure hints ("always blocked" = metadata / Otto's own port: allowing private can't help)
  const blockedPrivate = $derived(!!failure && !/always blocked/i.test(failure) && /ssrf|blocked address|private|loopback/i.test(failure));
  const timedOut = $derived(!!failure && /timed? ?out/i.test(failure));
  const isScriptFailure = $derived(!!failure && /script/i.test(failure));
  const failureTitle = $derived(
    blockedPrivate ? 'Blocked: this address is on a private network'
      : timedOut ? 'The request timed out'
      : isScriptFailure ? 'A script failed, so nothing was sent'
      : 'The request didn’t get a response',
  );
  async function allowPrivate(): Promise<void> {
    if (!(await confirmer.ask(
      'API requests will be able to reach localhost and private-network addresses (10.x, 192.168.x, …). Use this for local development servers. Cloud-metadata addresses (169.254.x) and Otto’s own port (7700) stay blocked. Everyone who shares this setting is affected; you can block them again from a request’s Settings tab.',
      { title: 'Allow private addresses?', confirmLabel: 'Allow private addresses', danger: false },
    ))) return;
    try {
      await apiClient.setAllowLocal(true);
      toasts.success('Private addresses allowed', 'Send the request again.');
    } catch (e) {
      toasts.error('Couldn’t allow private addresses', loadErrorText(e) || 'Only an admin can change it.');
    }
  }
</script>

{#snippet historyBanner(h: { at: string; truncated: boolean })}
  <div class="history-banner" role="note">
    <Icon name="clock" size={12} />
    <span><strong>From history</strong> · {historyWhen(h.at)} · Send to run it again{#if h.truncated} · only a partial response was stored{/if}</span>
  </div>
{/snippet}

<div class="viewer" class:compact>
  <span class="sr-only" aria-live="polite">{tab === 'body' && resp ? (searchResult.badge === 'Invalid path' ? searchResult.output : searchResult.badge) : ''}</span>
  {#if isStream}
    <LazyMount lazy={StreamConsole} what="the event console" variant="panel" props={{ streamKind, tabId: apiClient.draft.tabId }} />
  {:else if failure}
    {#if fromHistory}{@render historyBanner(fromHistory)}{/if}
    <div class="failure" use:announceShown={{ text: `${failureTitle}. ${failure}`, assertive: true }}>
      <Icon name="warning" size={16} />
      <div class="f-body">
        <div class="f-title">{failureTitle}</div>
        <p class="f-detail mono">{failure}</p>
        {#if diffState.lastSuccess && !fromHistory}
          {@const success = diffState.lastSuccess}
          <details class="last-success">
            <summary>Last success in this tab · HTTP {success.status} · {formatSeconds(success.duration_ms / 1000)} · {formatBytes(success.size_bytes)}</summary>
            <pre class="console-log mono" dir="ltr">{success.body.slice(0, 4096)}</pre>
            {#if success.truncated || success.body.length > 4096}Partial response{/if}
          </details>
        {/if}
        <div class="f-actions"><button class="btn small" onclick={() => (compareHistory = true)}>Compare with last success in history…</button></div>
        {#if blockedPrivate}
          <p class="f-hint">Otto blocks localhost and private-network addresses by default, so a request can’t reach internal services by accident.</p>
          <div class="f-actions"><button class="btn small" onclick={allowPrivate}>Allow private addresses…</button></div>
        {:else if timedOut}
          <p class="f-hint">Requests give up after 60 seconds unless you set a timeout.</p>
          {#if onsettings}<div class="f-actions"><button class="btn small" onclick={onsettings}>Set a timeout</button></div>{/if}
        {:else if isScriptFailure}
          <p class="f-hint">Fix the pre-request script and send again.</p>
          {#if scriptLogs.length > 0}
            <pre class="console-log mono">{scriptLogs.join('\n')}</pre>
          {/if}
          {#if onscripts}<div class="f-actions"><button class="btn small" onclick={onscripts}>Open Scripts</button></div>{/if}
        {:else}
          <p class="f-hint">Check the URL and the active environment, then send again.</p>
        {/if}
      </div>
    </div>
  {:else if !resp}
    <div class="response-empty">
      {#if apiClient.sending}
        <p use:announceShown={'Sending…'}>Sending… <span class="meta mono num">{(sendingElapsedMs / 1000).toFixed(1)}s</span></p>
      {:else}
        {@render empty()}
      {/if}
    </div>
  {:else}
    {#if fromHistory}{@render historyBanner(fromHistory)}{/if}
    <div class="head">
      <StatusChip status={resp.status} text={resp.status_text} />
      <span class="num" title="Total time">{formatSeconds(resp.duration_ms / 1000)}</span>
      <span class="num" title="Response size">{formatBytes(resp.size_bytes)}</span>
      {#if resp.content_type}<span class="meta mono ct" title={resp.content_type}>{resp.content_type.split(';')[0]}</span>{/if}
      {#if apiClient.sending}<span class="meta mono">Sending again… {(sendingElapsedMs / 1000).toFixed(1)}s</span>{/if}
      <div class="resp-actions">
        <button class="btn small ghost" onclick={hasDiff && tab !== 'diff' ? () => (tab = 'diff') : pinBaseline} disabled={resp.too_large || isImage} title={hasDiff && tab !== 'diff' ? 'Open response diff vs baseline / previous' : 'Pin this response as a diff baseline'}>
          <Icon name={hasDiff && tab !== 'diff' ? 'columns' : 'pin'} size={12} />{hasDiff && tab !== 'diff' ? 'Diff' : 'Pin'}
        </button>
        {#if !isBodyFiltered}
          <button class="btn small ghost" onclick={() => void copyBody(false)} disabled={resp.too_large || isImage || copyingBody} title={resp.too_large ? 'Too large to copy — download it from More response actions' : isImage ? 'Images can’t be copied as text — download it from More response actions' : resp.truncated && !canFetchFullBody ? 'Copy the shown preview (full response is truncated)' : 'Copy the body'}>
            <Icon name="copy" size={12} />{resp.truncated && !canFetchFullBody ? 'Copy preview' : 'Copy'}
          </button>
        {/if}
        <button class="icon-btn" onclick={moreMenu} aria-label="More response actions" title="More response actions"><Icon name="more" size={14} /></button>
      </div>
    </div>
    <!-- The Pretty/Raw/Tree picker sits in Tabs' `trailing` slot, OUTSIDE the
         tablist: a tablist may own only tabs (VoiceOver counted the group). -->
    <Tabs label="Response" {tabs} value={tab} onchange={(id) => (tab = id)} idBase="api-resp">
      {#snippet trailing()}
        {#if tab === 'body' && resp && !resp.too_large && !isBinary}
          <div class="body-tools">
            {#if showEditor && searchResult.badge !== 'Invalid path'}
              <button
                type="button"
                class="pill-toggle small"
                class:on={effectiveWrap}
                aria-pressed={effectiveWrap}
                onclick={() => (wrapOverride = !effectiveWrap)}
                title="Toggle line wrapping"
              >Wrap</button>
            {/if}
            <div class="segmented view" role="group" aria-label="Body view">
              {#if !isImage}
                <button class:active={bodyView === 'pretty'} aria-pressed={bodyView === 'pretty'} onclick={() => (bodyView = 'pretty')}>Pretty</button>
                <button class:active={bodyView === 'raw'} aria-pressed={bodyView === 'raw'} onclick={() => (bodyView = 'raw')}>Raw</button>
              {/if}
              {#if parsed !== undefined}
                <button class:active={bodyView === 'tree'} aria-pressed={bodyView === 'tree'} onclick={() => (bodyView = 'tree')}>Tree</button>
              {/if}
              {#if isHtml || isImage}
                <button class:active={bodyView === 'preview'} aria-pressed={bodyView === 'preview'} onclick={() => (bodyView = 'preview')}>Preview</button>
              {/if}
            </div>
          </div>
        {/if}
      {/snippet}
    </Tabs>

    <div class="rbody" role="tabpanel" id="api-resp-panel-{tab}" aria-labelledby="api-resp-tab-{tab}">
      {#if tab === 'body'}
        {#if resp.truncated && !resp.too_large && !isBinary && !previewUrl}
          <div class="notice warn">
            <Icon name="info" size={14} />
            <span>Partial response · {formatResponseTextSize(resp.body)} of text. {downloadHint}</span>
          </div>
        {/if}
        {#if resp.too_large}
          <div class="notice">
            <Icon name="box" size={16} />
            <div>
              <div class="n-title">This response is {formatBytes(resp.size_bytes)}, too large to show</div>
              <div class="n-sub">Bodies over 25 MB aren’t loaded. Try a smaller page of data.</div>
            </div>
          </div>
        {:else if isBinary}
          <div class="notice">
            <Icon name="box" size={16} />
            <div class="n-body">
              <div class="n-title">Binary response · {formatBytes(resp.size_bytes)}</div>
              <div class="n-sub">
                {isImage ? 'This image is too large to preview here' : `${mimeOf(resp.content_type) || 'Unknown content type'} can’t be shown as text`}{canDownload ? '. Download it to open it in another app.' : '. Send the request again to download it.'}
              </div>
              {#if canDownload}
                <button class="btn small n-action" onclick={() => void saveToDisk()}>
                  <Icon name="download" size={12} /> Download
                </button>
              {/if}
            </div>
          </div>
        {:else if bodyView === 'preview' && isImage && previewUrl}
          <div class="img-wrap"><img class="img-preview" src={previewUrl} alt="Response preview" /></div>
        {:else if bodyView === 'preview' && isHtml}
          <!-- sandbox="" : no scripts, forms, or same-origin access -->
          <iframe class="html-preview" title="HTML preview of the response" sandbox="" srcdoc={resp.body}></iframe>
        {:else if bodyEmpty}
          <p class="empty-line">{resp.truncated ? 'No text to preview.' : 'The response has no body.'}</p>
        {:else}
          {#if isLargeUnformattedJson}
            <div class="notice large-json">
              <Icon name="info" size={14} />
              <span class="grow">Large JSON ({formatResponseTextSize(resp.body)}) — shown raw to stay responsive.</span>
              <button type="button" class="btn small" onclick={formatLargeJson} disabled={formattingLarge}>
                {formattingLarge ? 'Formatting…' : 'Format large JSON'}
              </button>
            </div>
          {/if}
          {#if apiClient.draft.body_mode === 'graphql'}
            <GraphqlErrors value={parsed} onpath={path => { bodyView = 'pretty'; filter = path; }} />
          {/if}
          {#if bodyView !== 'preview'}
            <label class="filter">
              <Icon name="search" size={12} />
              <input dir="ltr"
                class="mono"
                placeholder={bodyView === 'tree' ? 'Find a key or value…' : bodyView === 'pretty' && parsed !== undefined ? 'Search text or JSONPath ($.data[0].id)…' : 'Search response text…'}
                aria-label={bodyView === 'tree' ? 'Find in the response' : bodyView === 'pretty' && parsed !== undefined ? 'Search response text or JSONPath' : 'Search response text'}
                aria-invalid={searchResult.badge === 'Invalid path'}
                bind:value={filter}
                spellcheck="false"
              />
              {#if searchResult.badge}<span class="filter-badge">{searchResult.badge}</span>{/if}
              {#if filter}<button class="icon-btn clear" onclick={() => (filter = '')} aria-label="Clear" title="Clear"><Icon name="x" size={12} /></button>{/if}
            </label>
          {/if}
          {#if bodyView === 'tree' && parsed !== undefined}
            <div class="tree-wrap"><JsonTree value={parsed} query={filterDebounced} /></div>
          {/if}
        {/if}
      {:else if tab === 'headers'}
        <table class="htable">
          <thead><tr><th>Name</th><th>Value</th></tr></thead>
          <tbody>
            {#each resp.headers as h, i (i)}
              <tr><td class="hkey mono">{h.key}</td><td class="hval mono">{h.value}</td></tr>
            {/each}
          </tbody>
        </table>
      {:else if tab === 'cookies'}
        <p class="tab-lead">Cookies this response set. Otto keeps them in the API client’s cookie jar and sends them on later requests to the same site.</p>
        <table class="htable">
          <thead><tr><th>Name</th><th>Value</th><th>Attributes</th></tr></thead>
          <tbody>
            {#each cookies as c, i (i)}
              <tr><td class="hkey mono">{c.name}</td><td class="hval mono">{c.value}</td><td class="hval dim">{c.attributes || '—'}</td></tr>
            {/each}
          </tbody>
        </table>
      {:else if tab === 'trace'}
        <ol class="trace">
          {#each resp.trace as step, i (i)}
            <li class="trace-step {step.level}">
              <span class="trace-dot" aria-hidden="true"></span>
              <span class="trace-label">{step.label}</span>
              <span class="trace-detail mono">{step.detail}</span>
              {#if step.ms != null}<span class="trace-ms">{step.ms} ms</span>{/if}
            </li>
          {/each}
        </ol>
      {:else if tab === 'diff' && currentSnap}
        <LazyMount
          lazy={LazyResponseDiffView}
          what="the response diff"
          variant="panel"
          props={{
            current: currentSnap,
            pinned: diffState.pinned,
            success: currentSnap.status >= 400 && !fromHistory ? diffState.lastSuccess : null,
            previous: diffState.previous,
            oncontract: () => (fields = 'contract'),
            onpin: pinBaseline,
            onunpin: unpinBaseline,
          }}
        />
      {:else}
        <div class="tests-pane">
          {#if resp.truncated || resp.too_large}
            <p class="notice warn">Tests received only {formatResponseTextSize(resp.body)} of text. Body checks may be incomplete.</p>
          {/if}
          {#if tests.length === 0}
            <p class="empty-line">No tests ran. Add <code>pm.test(…)</code> calls to the request’s post-response script.</p>
          {:else}
            <ul class="test-list">
              {#each tests as t, i (i)}
                <li class="test-item {t.passed ? 'pass' : 'fail'}">
                  <span class="test-word">{t.passed ? 'Passed' : 'Failed'}</span>
                  <span class="test-name">{t.name}</span>
                  {#if !t.passed && t.error}<span class="test-err mono">{t.error}</span>{/if}
                </li>
              {/each}
            </ul>
          {/if}
          {#if scriptLogs.length > 0}
            <div class="section-title">Console</div>
            <pre class="console-log mono">{scriptLogs.join('\n')}</pre>
          {/if}
        </div>
      {/if}
      <!-- The text editor stays MOUNTED across Body↔Headers/Cookies/Trace/Tests
           and Pretty/Raw↔Tree/Preview (perf SB-20): hiding it keeps the parsed,
           highlighted doc (up to 512 KB) instead of rebuilding it per toggle.
           It sits after the body tab's notices/filter, so the order is kept. -->
      {#if editorEligible}
        <div class="resp-editor" style:display={showEditor ? null : 'none'}>
          <LazyCodeEditor lsp={false} wrap={effectiveWrap} path={respPath} content={editorContent} root={ws.current?.root_path ?? ''} language={respLang} readOnly={true} />
        </div>
      {/if}
    </div>
  {/if}
</div>

{#if compareHistory && (failure || currentSnap)}
  <LazyMount lazy={HistoryComparison} what="response history" quiet onerror={() => (compareHistory = false)}
    props={{ current: failure ? null : currentSnap, failure, recordedAt: fromHistory?.at,
      requestLine: resp?.trace?.find(t => t.label === 'Request')?.detail, onclose: () => (compareHistory = false) }} />
{/if}
{#if fields && currentSnap}
  {#key currentSnap}
    <ResponseFields current={currentSnap} pinned={diffState.pinned} redact={fields === 'redact'} onclose={() => (fields = null)} {onscripts} />
  {/key}
{/if}

{#if sendToAgentOpen && resp && ws.current}
  <ContextPacketDialog
    workspaceId={ws.current.id}
    sessionId={ws.activeSessionId}
    kind="api"
    payload={{ status: resp.status, content_type: resp.content_type, body: resp.body }}
    onclose={() => (sendToAgentOpen = false)}
  />
{/if}

<style>
  .viewer { container-type: inline-size; overflow: auto; display: flex; flex-direction: column; min-height: 0; height: 100%; }
  .response-empty { flex: 1; display: flex; flex-direction: column; justify-content: safe center; overflow: auto; text-align: center; }
  .empty-line { margin: 0; padding: 8px 2px; font-size: var(--fs-s); color: var(--text-dim); }
  .failure { display: flex; gap: 10px; padding: 14px; margin-top: 4px; border: 1px solid color-mix(in srgb, var(--danger) 35%, transparent); border-radius: var(--radius-m); background: var(--danger-soft); }
  .failure > :global(svg) { color: var(--danger); flex-shrink: 0; margin-top: 1px; }
  .f-body { min-width: 0; display: flex; flex-direction: column; gap: 6px; }
  .f-title { font-weight: 600; color: var(--text); }
  .f-detail { margin: 0; color: var(--text); overflow-wrap: anywhere; }
  .f-hint { margin: 0; font-size: var(--fs-s); color: var(--text); }
  .f-actions { display: flex; gap: 6px; }
  .history-banner { display: flex; align-items: center; gap: 6px; padding: 6px 10px; margin-block-end: 8px; border-radius: var(--radius-s); background: var(--info-soft); color: var(--text); font-size: var(--fs-xs); }
  .history-banner :global(svg) { color: var(--info); flex-shrink: 0; }
  .head { display: flex; align-items: center; gap: 8px; padding: 2px 0 8px; flex-wrap: wrap; border-block-end: 1px solid var(--separator); font-variant-numeric: tabular-nums; }
  .meta { font-size: var(--fs-xs); color: var(--text-dim); }
  .head > .num { color: var(--text-dim); font-size: var(--fs-s); white-space: nowrap; }
  .resp-actions { margin-inline-start: auto; display: flex; align-items: center; }
  @container (max-width: 490px) { .ct { display: none; } }
  @container (max-width: 380px) { .resp-actions :global(.btn) { padding-inline: 6px; gap: 4px; } .head { column-gap: 6px; } }
  .ct { flex: 1 1 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .segmented.view { align-self: center; }
  .body-tools { display: inline-flex; align-items: center; gap: 6px; }
  .rbody { flex: 1; min-height: 0; overflow: auto; padding-top: 8px; display: flex; flex-direction: column; gap: 8px; }
  .filter { display: flex; align-items: center; gap: 6px; height: 32px; padding-block: 0; padding-inline: 8px 4px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); flex-shrink: 0; }
  .filter:focus-within { border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong); }
  .filter:has(input[aria-invalid="true"]) { border-color: var(--danger); background: var(--danger-soft); box-shadow: none; }
  .filter input[aria-invalid="true"] ~ .filter-badge { color: var(--danger); font-weight: 600; }
  .filter input { flex: 1; min-width: 0; border: none; background: transparent; color: var(--text); outline: none; }
  .filter input::placeholder { color: var(--text-dim); opacity: 1; }
  .filter-badge { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; flex-shrink: 0; }
  .large-json { align-items: center; }
  .clear { width: 20px; height: 20px; }
  @media (pointer: coarse), (max-width: 640px) { .filter, .resp-actions button, .body-tools button { min-block-size: 44px; } .resp-actions button { min-inline-size: 44px; } .clear { width: var(--hit-min); height: var(--hit-min); } }
  .resp-editor, .tree-wrap { flex: 1; min-height: 160px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: auto; }
  .resp-editor { overflow: hidden; }
  .resp-editor :global(.code-editor-wrap .cm-editor) { font-size: var(--fs-s); } /* the response reads at 12 px */
  .html-preview { flex: 1; min-height: 240px; width: 100%; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); }
  .htable { width: 100%; border-collapse: collapse; user-select: text; font-size: var(--fs-s); }
  .htable th { position: sticky; top: 0; text-align: start; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); background: var(--bg); padding: 4px 8px; border-bottom: 1px solid var(--border); }
  .htable td { padding: 4px 8px; border-bottom: 1px solid var(--border); vertical-align: top; overflow-wrap: anywhere; }
  .hkey { width: 32%; color: var(--text); font-weight: 500; }
  .hval { color: var(--text); }
  .hval.dim { color: var(--text-dim); }
  .tab-lead { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .notice { display: flex; align-items: flex-start; gap: 8px; padding: 10px 12px; border-radius: var(--radius-m); border: 1px solid var(--border); background: var(--surface-2); font-size: var(--fs-s); color: var(--text); }
  .notice.warn { background: var(--warning-soft); border-color: color-mix(in srgb, var(--warning) 30%, transparent); }
  .n-title { font-weight: 600; }
  .n-action { margin-block-start: 8px; }
  .n-sub { color: var(--text-dim); }
  .img-wrap { padding: 4px 0; }
  .img-preview { max-width: 100%; max-height: 420px; object-fit: contain; border: 1px solid var(--border); border-radius: var(--radius-s); background: repeating-conic-gradient(var(--surface-2) 0% 25%, transparent 0% 50%) 50% / 18px 18px; }
  .trace { list-style: none; margin: 0; padding-block: 4px; padding-inline: 2px 0; display: flex; flex-direction: column; gap: 2px; }
  .trace-step { display: flex; align-items: center; gap: 8px; padding: 4px 8px; border-inline-start: 2px solid var(--border); margin-inline-start: 4px; font-size: var(--fs-s); }
  .trace-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--text-dim); margin-inline-start: -12px; flex-shrink: 0; }
  .trace-step.timing .trace-dot { background: var(--accent); }
  .trace-step.success .trace-dot { background: var(--success); }
  .trace-step.error .trace-dot { background: var(--danger); }
  .trace-step.redirect .trace-dot { background: var(--warning); }
  .trace-label { font-weight: 600; color: var(--text); min-width: 110px; }
  .trace-detail { flex: 1; color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .trace-ms { font-variant-numeric: tabular-nums; color: var(--text); font-weight: 600; font-size: var(--fs-xs); }
  .tests-pane { display: flex; flex-direction: column; gap: 8px; }
  .tests-pane .section-title { margin: 4px 0 0; }
  .test-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }
  .test-item { display: flex; align-items: baseline; gap: 8px; padding: 4px 8px; border-radius: var(--radius-s); font-size: var(--fs-s); }
  .test-item.pass { background: var(--success-soft); }
  .test-item.fail { background: var(--danger-soft); }
  .test-word { font-weight: 600; }
  .test-item.pass .test-word { color: var(--success); }
  .test-item.fail .test-word { color: var(--danger); }
  .test-err { color: var(--danger); }
  .console-log { margin: 0; background: var(--surface-2); border-radius: var(--radius-s); padding: 8px; max-height: 160px; overflow: auto; white-space: pre-wrap; user-select: text; }
  code { font-family: var(--font-mono); }
</style>
