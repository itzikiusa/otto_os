<script lang="ts">
  // The parts of a message: the body with what the broker needs beside it, the
  // headers, the options and the docs.
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import LazyCodeEditor from '../../../lib/components/LazyCodeEditor.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { blankMessage } from '../../../lib/api/messageShape';
  import { changedOptions, FIELDS, isFifo, MAX_COPIES, messageVars } from '../../../lib/api/messageModel';
  import { varNames } from '../../../lib/api/apiVars';
  import type { MessageBodyFormat, MessageSettings } from '../../../lib/api/types';
  import { reindentJson } from '../../../lib/jsonReindent';
  import { safeJsonParseResult } from '../../../lib/safeJson';
  import { apiClient, withMessage } from '../../../lib/stores/apiClient.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import MissingVariable from '../MissingVariable.svelte';
  import HeaderPresets from '../saved/HeaderPresets.svelte';
  import MessageFields from './MessageFields.svelte';
  import MessageOptions from './MessageOptions.svelte';

  let { compact = false, root = '' }: { compact?: boolean; root?: string } = $props();
  const Docs = lazyComponent(() => import('../ApiDocsTab.svelte'));
  const uid = $props.id();

  type Part = 'message' | 'fields' | 'options' | 'docs';
  let part = $state<Part>('message');
  const draft = $derived(apiClient.draft);
  const m = $derived(draft.message ?? blankMessage());
  const kind = $derived(m.target.kind);
  const fields = $derived(FIELDS[kind]);
  const live = $derived(m.headers.filter((h) => h.enabled && h.key.trim()).length);
  const changed = $derived(changedOptions(m));
  const tabs = $derived([
    { id: 'message' as Part, label: 'Message' },
    { id: 'fields' as Part, label: fields.tab, count: live ? String(live) : undefined },
    ...(kind === 'kafka' ? [] : [{ id: 'options' as Part, label: 'Options', count: changed ? String(changed) : undefined }]),
    { id: 'docs' as Part, label: 'Docs' },
  ]);
  const shown = $derived(tabs.some((t) => t.id === part) ? part : 'message');
  // The body is scanned on its own: it can be long, and most edits aren't in it.
  const bodyNames = $derived(varNames(draft.body));
  const missing = $derived(messageVars(m, bodyNames, apiClient.runtimeVars, apiClient.activeEnv).filter((v) => v.kind === 'missing'));

  // A field the queue has no use for hides, unless it holds something.
  const fifo = $derived(isFifo(m));
  const showGroup = $derived(fifo !== false || !!m.group_id || !!m.dedup_id);
  const showDelay = $derived(fifo !== true || m.delay_seconds !== null);

  function set(patch: Partial<MessageSettings>): void {
    apiClient.draft = withMessage(apiClient.draft, { ...m, ...patch });
  }
  function setBody(body: string): void {
    apiClient.draft = { ...apiClient.draft, body };
  }
  const num = (v: string): number | null => (v === '' || !Number.isFinite(Number(v)) ? null : Math.max(0, Math.trunc(Number(v))));

  function format(): void {
    if (!draft.body.trim()) return;
    if (safeJsonParseResult(draft.body).ok) setBody(reindentJson(draft.body));
    else toasts.error('Couldn’t format the body', 'The body isn’t valid JSON.');
  }
</script>

{#snippet text(key: 'key' | 'partition' | 'group_id' | 'dedup_id', label: string, placeholder: string)}
  <div class="field">
    <label for="{uid}-{key}">{label}</label>
    <input id="{uid}-{key}" class="input mono" dir="ltr" value={m[key]} {placeholder} spellcheck="false" autocomplete="off" oninput={(e) => set({ [key]: e.currentTarget.value })} />
  </div>
{/snippet}

<div class="message" class:compact data-testid="message-editor">
  <MissingVariable blocks {missing} env={apiClient.activeEnv} canEdit={apiClient.home.canEdit} />
  <Tabs variant="pill" label="Message parts" {tabs} value={shown} onchange={(id) => (part = id)} idBase="api-msg">
    <!-- Beside the parts, as the tools of a response's body: the row below has no room for it. -->
    {#snippet trailing()}
      {#if shown === 'message' && m.body_format === 'json'}<button type="button" class="btn ghost small format" onclick={format}>Format JSON</button>{/if}
    {/snippet}
  </Tabs>
  <div class="body" role="tabpanel" id="api-msg-panel-{shown}" aria-labelledby="api-msg-tab-{shown}">
    {#if shown === 'message'}
      {#if kind === 'kafka'}
        <div class="grid">{@render text('key', 'Key', 'None')}{@render text('partition', 'Partition', 'Chosen from the key')}</div>
      {:else if kind === 'sqs'}
        <div class="grid">
          {#if showGroup}{@render text('group_id', 'Group ID', fifo ? 'Needed by a FIFO queue' : 'None')}{@render text('dedup_id', 'Deduplication ID', 'From the body, if the queue does that')}{/if}
          {#if showDelay}
            <div class="field">
              <label for="{uid}-delay">Delay (seconds)</label>
              <input id="{uid}-delay" class="input" type="number" min="0" max="900" step="1" value={m.delay_seconds ?? ''} placeholder="The queue’s own" oninput={(e) => set({ delay_seconds: num(e.currentTarget.value) })} />
            </div>
          {/if}
        </div>
      {/if}
      <div class="bar">
        <span class="pair"><label for="{uid}-format">Format</label>
          <select id="{uid}-format" class="input fit" style:--chars={m.body_format === 'base64' ? 22 : 4} value={m.body_format} onchange={(e) => set({ body_format: e.currentTarget.value as MessageBodyFormat })}>
            <option value="json">JSON</option><option value="text">Text</option>{#if kind !== 'sqs'}<option value="base64">Base64 (sent as bytes)</option>{/if}
          </select>
        </span>
        {#if kind === 'activemq'}
          <span class="pair"><label for="{uid}-jms">Arrives as</label>
            <select id="{uid}-jms" class="input" value={m.jms_type} onchange={(e) => set({ jms_type: e.currentTarget.value as 'text' | 'bytes' })}>
              <option value="text">TextMessage</option><option value="bytes">BytesMessage</option>
            </select>
          </span>
        {/if}
        <span class="pair" title={'{{$index}} is the number of the copy, from 1'}><label for="{uid}-copies">Copies</label>
          <input id="{uid}-copies" class="input copies" type="number" min="1" max={MAX_COPIES} step="1" value={m.count} oninput={(e) => set({ count: num(e.currentTarget.value) ?? 1 })} />
        </span>
      </div>
      {#if m.count > 1}<p class="help">Sends {m.count} copies, one after the other, and stops at the first one that isn’t confirmed. Use <code>{'{{$index}}'}</code> for the number of the copy.</p>{/if}
      {#if compact}
        <textarea dir="ltr" class="input mono area" aria-label="Message body" value={draft.body} spellcheck="false" oninput={(e) => setBody(e.currentTarget.value)}></textarea>
      {:else}
        <div class="editor"><LazyCodeEditor tokens lsp={false} wrap highlightLineLimit={20000} path={m.body_format === 'json' ? 'message.json' : 'message.txt'} content={draft.body} {root} language={m.body_format === 'json' ? 'json' : ''} readOnly={false} onchange={setBody} /></div>
      {/if}
    {:else if shown === 'fields'}
      <p class="help">{fields.hint}</p>
      <HeaderPresets some={live > 0}><MessageFields noun={fields.one} typed={kind === 'sqs'} rows={m.headers} onchange={(headers) => set({ headers })} /></HeaderPresets>
    {:else if shown === 'options'}
      <MessageOptions message={m} onchange={set} />
    {:else}
      <LazyMount lazy={Docs} what="the docs editor" variant="compact" props={{ docs: draft.docs ?? '', compact, root, onchange: (docs: string) => { apiClient.draft = { ...apiClient.draft, docs }; } }} />
    {/if}
  </div>
</div>

<style>
  .message, .body { display: flex; flex-direction: column; gap: 10px; min-inline-size: 0; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(180px, 100%), 1fr)); gap: 0 12px; }
  .grid :global(.field) { margin-block-end: 0; }
  .bar { display: flex; align-items: center; gap: 8px 12px; flex-wrap: wrap; }
  .pair { display: inline-flex; align-items: center; gap: 8px; font-size: var(--fs-s); color: var(--text-dim); }
  .pair > :is(select, input) { inline-size: auto; }
  /* As wide as the chosen word, not as the longest option. */
  .pair > .fit { inline-size: calc(var(--chars) * 1ch + 48px); }
  .pair > .copies { inline-size: 72px; }
  .help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .area { inline-size: 100%; min-block-size: 120px; font-size: var(--fs-s); }
  .editor { block-size: 240px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  @media (max-width: 640px), (pointer: coarse) { .bar :is(select, input), .grid input, .format { min-block-size: 44px; } }
</style>
