<script lang="ts">
  import { cronHuman } from '../../lib/cadence';
  import { ws } from '../../lib/stores/workspace.svelte';
  import EventFilterTest from './EventFilterTest.svelte';
  import { scheduleZoneSummary } from './triggerDelivery';
  import { EVENT_KINDS, EVENT_FIELDS, type TriggerForm, type TriggerFieldErrors } from './triggerForm';
  import { CRON_PRESETS } from './triggerHelpers';

  let { form = $bindable(), fieldErrors }: { form: TriggerForm; fieldErrors: TriggerFieldErrors } = $props();
  const uid = $props.id();
  const errId = (field: keyof TriggerFieldErrors) => fieldErrors[field] ? `${uid}-${field}` : undefined;
</script>

{#if form.kind === 'schedule'}
  <label class="fl">
    <span>Cadence</span>
    <select bind:value={form.cadence}>
      <option value="interval">Interval</option>
      <option value="daily">Daily</option>
      <option value="weekly">Weekly</option>
      <option value="cron">Cron</option>
      <option value="once">Once</option>
    </select>
  </label>
  {#if form.cadence === 'interval'}
    <label class="fl">
      <span>Every (minutes, min 5)</span>
      <input type="number" min="5" max="525600" aria-invalid={fieldErrors.everyMin ? 'true' : undefined} aria-describedby={errId('everyMin')} bind:value={form.everyMin} />
    </label>
    {#if fieldErrors.everyMin}<p class="field-err" id={errId('everyMin')}>{fieldErrors.everyMin}</p>{/if}
  {:else if form.cadence === 'once'}
    <label class="fl"><span>On (in the timezone below)</span><input type="datetime-local" aria-invalid={fieldErrors.runAt ? 'true' : undefined} aria-describedby={errId('runAt')} bind:value={form.runAt} /></label>
    {#if fieldErrors.runAt}<p class="field-err" id={errId('runAt')}>{fieldErrors.runAt}</p>{/if}
  {:else if form.cadence === 'cron'}
    <label class="fl"><span>Cron (5 fields)</span><input dir="ltr" aria-invalid={fieldErrors.cron ? 'true' : undefined} aria-describedby={errId('cron')} bind:value={form.cron} placeholder="0 9 * * 1-5" /></label>
    {#if fieldErrors.cron}<p class="field-err" id={errId('cron')}>{fieldErrors.cron}</p>{/if}
    <div class="preset-row" role="group" aria-label="Cron presets">
      {#each CRON_PRESETS as p (p.expr)}
        <button type="button" class="chip" aria-pressed={form.cron.trim() === p.expr} onclick={() => (form.cron = p.expr)}>{p.label}</button>
      {/each}
    </div>
    {#if !fieldErrors.cron && cronHuman(form.cron)}<p class="hint">{cronHuman(form.cron)}</p>{/if}
  {:else}
    <label class="fl">
      <span>At (HH:MM, in the timezone below)</span>
      <input dir="ltr" type="text" placeholder="09:00" aria-invalid={fieldErrors.atTime ? 'true' : undefined} aria-describedby={errId('atTime')} bind:value={form.atTime} />
    </label>
    {#if fieldErrors.atTime}<p class="field-err" id={errId('atTime')}>{fieldErrors.atTime}</p>{/if}
    {#if form.cadence === 'weekly'}
      <label class="fl">
        <span>Weekday</span>
        <select bind:value={form.weekday}>
          {#each ['Mon','Tue','Wed','Thu','Fri','Sat','Sun'] as d, i (i)}
            <option value={i}>{d}</option>
          {/each}
        </select>
      </label>
    {/if}
  {/if}
  <label class="fl"><span>Timezone (IANA)</span><input dir="auto" aria-invalid={fieldErrors.timezone ? 'true' : undefined} aria-describedby={errId('timezone')} bind:value={form.timezone} placeholder="Asia/Jerusalem" /></label>
  {#if fieldErrors.timezone}<p class="field-err" id={errId('timezone')}>{fieldErrors.timezone}</p>{/if}
  {#if !Object.keys(fieldErrors).length}<p class="hint">{scheduleZoneSummary(form)}</p>{/if}
  <label class="fl"><span>Run prompt</span><textarea dir="auto" bind:value={form.prompt} rows="3"></textarea></label>
{:else if form.kind === 'event'}
  <label class="fl">
    <span>Event kind</span>
    <select bind:value={form.eventKind}>{#each EVENT_KINDS as [value, label] (value)}<option {value}>{label}</option>{/each}</select>
  </label>
  <label class="fl"><span>Match fields (JSON)</span><textarea dir="ltr" rows="3" aria-invalid={fieldErrors.filter ? 'true' : undefined} aria-describedby={errId('filter')} bind:value={form.filter}></textarea></label>
  {#if fieldErrors.filter}<p class="field-err" id={errId('filter')}>{fieldErrors.filter}</p>{/if}
  <p class="hint">All specified fields must match the event. Fields: {(EVENT_FIELDS[form.eventKind] ?? []).join(', ')}.</p>
  {#if form.eventKind === 'review_changed'}
    <p class="hint">Use <code>input.event.review_id</code> and <code>input.event.workspace_id</code> for the exact review.</p>
  {/if}
  {#key form.eventKind}
    <EventFilterTest kind={form.eventKind} filter={form.filter} workspace={ws.currentId} />
  {/key}
  <label class="chk-row"><input type="checkbox" bind:checked={form.queueIfBusy} />Keep events while this workflow is busy</label>
  {#if form.queueIfBusy}
    <p class="hint">Keep up to 16 events. Otto merges duplicates and skips new events when full. Pausing or editing this trigger or workflow clears waiting events.</p>
  {/if}
{:else if form.kind === 'chat'}
  <label class="fl">
    <span>Channel</span>
    <select bind:value={form.chatChannel}>
      <option value="slack">Slack</option>
      <option value="telegram">Telegram</option>
    </select>
  </label>
  <label class="fl">
    <span>Chat id</span>
    <input dir="auto" type="text" placeholder="C0123456 (Slack) / -100987654321 (Telegram)" bind:value={form.chatId} />
  </label>
  <label class="fl">
    <span>Thread (optional)</span>
    <input dir="auto" type="text" placeholder="thread ts — leave blank to match any thread" bind:value={form.chatThread} />
  </label>
  <label class="chk-row" class:disabled={form.chatChannel === 'telegram'}>
    <input
      type="checkbox"
      bind:checked={form.chatMentionOnly}
      disabled={form.chatChannel === 'telegram'}
    />
    <span>Only when the bot is @mentioned{form.chatChannel === 'telegram' ? ' (Slack only)' : ''}</span>
  </label>
  <p class="hint">Any message in this channel/chat starts the workflow — no keyword needed.</p>
  <label class="fl">
    <span>Updates in the chat thread</span>
    <select bind:value={form.chatUpdates} data-testid="trigger-chat-updates">
      <option value="">One live message, plus each step’s file</option>
      <option value="per_step">A message and a file per step, as before</option>
    </select>
  </label>
{/if}
{#if form.kind === 'event' || form.kind === 'schedule'}
  {#if form.kind === 'schedule' || !form.queueIfBusy}
    <label class="chk-row"><input type="checkbox" bind:checked={form.limitQueue} />Limit time waiting to start</label>
  {/if}
  {#if form.limitQueue || (form.kind === 'event' && form.queueIfBusy)}
    <label class="fl"><span>Maximum wait (minutes)</span>
      <input type="number" min="1" max="1440" aria-invalid={fieldErrors.maxQueueMinutes ? 'true' : undefined} aria-describedby={errId('maxQueueMinutes')} bind:value={form.maxQueueMinutes} />
    </label>
    {#if fieldErrors.maxQueueMinutes}<p class="field-err" id={errId('maxQueueMinutes')}>{fieldErrors.maxQueueMinutes}</p>{/if}
    <p class="hint">After this wait, the run expires before its first step. Work already under way can finish.</p>
  {/if}
{/if}

<style>
  .fl {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .fl span {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 600;
  }
  .fl input,
  .fl select,
  .fl textarea {
    font: inherit;
    font-size: var(--fs-m);
    padding: 4px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .chk-row {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text);
    cursor: pointer;
  }
  .chk-row.disabled {
    color: var(--text-dim);
    cursor: default;
  }
  .chk-row input {
    margin: 0;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
    margin: 0;
  }
  .field-err {
    font-size: var(--fs-xs);
    color: var(--danger);
    margin: 0;
  }
  .preset-row { display: flex; flex-wrap: wrap; gap: 4px; }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    background: var(--surface);
    padding: 1px 4px;
    border-radius: var(--radius-s);
  }
</style>
