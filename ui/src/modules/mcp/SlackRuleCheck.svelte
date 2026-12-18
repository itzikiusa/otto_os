<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { safeJsonParseObject } from '../../lib/safeJson';
  import { toasts } from '../../lib/toast.svelte';
  import type { McpApproval, McpSlackPreview, RuntimeSession } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';

  interface Props {
    tool: string;
    approval?: McpApproval;
    onsaved?: () => Promise<void>;
  }
  let { tool, approval, onsaved }: Props = $props();
  const source = untrack(() => approval);
  const original: Record<string, unknown> = untrack(() => {
    if (!source) return {};
    const args = { ...safeJsonParseObject<Record<string, unknown>>(source.args_redacted_json, {}) };
    // A stored decision carries the resolved identity. The daemon must
    // establish it again using the signed-in person's credentials.
    delete args.slack_member_id;
    return args;
  });
  const workspace = $derived(source?.workspace_id || ws.currentId || '');
  const label = $derived(ws.workspaceById.get(workspace)?.name || workspace);
  const sessions = $derived(ws.agentSessions.filter((s) => s.workspace_id === workspace));
  let open = $state(false);
  let threads = $state.raw<RuntimeSession[]>([]);
  let sessionError = $state('');
  let sender = $state(typeof original.as === 'string' ? original.as : '');
  let channel = $state(typeof original.channel === 'string' ? original.channel : '');
  let team = $state('');
  let session = $state(source?.requested_by_session_id ?? '');
  let sample = $state('');
  let busy = $state(false);
  let error = $state('');
  let answer = $state.raw<McpSlackPreview | null>(null);
  let generation = 0;
  const reaction = $derived(tool.endsWith('slack_react'));
  const args = $derived({
    ...original, workspace_id: workspace, channel: channel.trim(),
    ...(sender ? { as: sender } : {}),
    ...(sender === 'user' && team.trim() ? { team: team.trim() } : {}),
    ...(sample ? { [reaction ? 'name' : 'text']: sample } : {}),
  });
  const titles: Record<McpSlackPreview['decision'], string> = {
    matched: 'An auto-approve rule applies', denied: 'Blocked by policy', mandatory: 'Approval required',
    ask: 'Will ask for approval', allowed: 'No approval required', unavailable: 'Couldn’t check this call',
  };
  function reset() {
    generation++;
    answer = null;
    busy = false;
    error = '';
  }
  $effect(() => {
    const id = workspace;
    const visible = open;
    reset();
    if (source || !visible || !id) return;
    session = '';
    threads = [];
    sessionError = '';
    const ctl = new AbortController();
    api.get<RuntimeSession[]>(`/workspaces/${encodeURIComponent(id)}/runtime-sessions`, ctl.signal)
      .then((rows) => { if (!ctl.signal.aborted) threads = rows.filter((s) => s.status !== 'closed'); })
      .catch((e) => { if (!ctl.signal.aborted) sessionError = loadErrorText(e); });
    return () => { ctl.abort(); generation++; };
  });
  async function check() {
    reset();
    const ticket = generation;
    busy = true;
    try {
      const result = await mcpCpExtraApi.previewSlack(tool, args, session || undefined);
      if (ticket === generation) answer = result;
    } catch (e) {
      if (ticket === generation) error = loadErrorText(e);
    } finally {
      if (ticket === generation) busy = false;
    }
  }
  async function save() {
    const personal = answer?.decision === 'mandatory' && answer.personal_target;
    const id = personal ? personal.channel : answer?.decision === 'ask' && answer.bot_channel_id;
    if (busy || !workspace || !id) return;
    const ticket = generation;
    const action = reaction ? 'reactions' : 'posts and replies';
    const name = `Slack ${action} · ${personal ? personal.slack_member_id : 'bot'} · ${channel.trim()} (${id})`;
    const target = workspace;
    const senderLabel = personal ? `you (${personal.slack_member_id} in ${personal.team})` : 'the workspace bot';
    const confirmed = await confirmer.ask(
      `Allow any eligible session in ${label} to send all future ${action} as ${senderLabel} in ${channel.trim()} (${id}) without asking? Everyone in the channel can see them. This saves a rule only. Pending requests still need a decision.`,
      { title: personal ? 'Allow this channel as you?' : 'Auto-approve this bot channel?', confirmLabel: 'Create rule', danger: true },
    );
    if (!confirmed || ticket !== generation) return;
    busy = true;
    try {
      await mcpCpExtraApi.createAutoApprove({
        scope: 'workspace', workspace_id: target, target_kind: 'tool', target: tool, name,
        args_match: personal || { slack_bot_channel_id: id },
      });
      toasts.success('Slack rule saved', name);
      if (ticket === generation) {
        answer = null;
        await onsaved?.();
      }
    } catch (e) {
      if (ticket === generation) error = loadErrorText(e);
    } finally {
      if (ticket === generation) busy = false;
    }
  }
</script>

<details bind:open class="check-rule">
  <summary>Check Slack approval rules</summary>
  <div class="body">
    <p>Simulate an agent call in <strong>{label}</strong>. This can look up a channel in Slack. It sends no message and creates no approval.</p>
    {#if source}
      <p>This checks the displayed arguments. A resolved channel ID or a redacted value may differ from the original request.</p>
    {:else}
      <label>Sender
        <select aria-label="Sender" class="input policy-control" bind:value={sender} onchange={reset}>
          <option value="">Bot (sender omitted)</option>
          <option value="bot">Bot (explicit)</option>
          <option value="user">As you</option>
        </select>
      </label>
      {#if sender === 'user'}
        <label>Slack workspace (optional)
          <input dir="ltr" class="input policy-control" bind:value={team} placeholder="Team ID or default workspace" oninput={reset} />
        </label>
      {/if}
      <label>Channel
        <input dir="ltr" class="input policy-control" placeholder="#daily or channel ID" bind:value={channel} oninput={reset} />
      </label>
      <label>Session
        <select class="input policy-control" bind:value={session} onchange={reset}>
          <option value="">No session rule</option>
          {#each sessions as s (s.id)}<option value={s.id}>{s.title} · {s.id.slice(-6)}</option>{/each}
          {#each threads as t (t.id)}<option value={t.id}>Thread · {t.title} · {t.id.slice(-6)}</option>{/each}
        </select>
      </label>
      {#if sessionError}<p class="error">Couldn’t load threads. {sessionError}</p>{/if}
      <label>{reaction ? 'Emoji name' : 'Message text'} (optional)
        <input dir="auto" class="input policy-control" bind:value={sample} oninput={reset} />
      </label>
    {/if}
    <button type="button" class="btn small" disabled={busy || !workspace || !channel.trim()} onclick={check}>
      {busy ? 'Checking…' : 'Check policy'}
    </button>
    <div role="status">
      {#if error}<p class="error">{error}</p>{/if}
      {#if answer}
        <strong>{titles[answer.decision]}</strong>
        <p>{answer.reason}</p>
        {#if answer.decision === 'ask' && answer.bot_channel_id}
          <button type="button" class="btn small" disabled={busy} onclick={() => void save()}>Allow this bot channel…</button>
        {:else if answer.decision === 'mandatory' && answer.personal_target}
          <button type="button" class="btn small" disabled={busy} onclick={() => void save()}>Allow this channel as you…</button>
        {/if}
      {/if}
    </div>
  </div>
</details>

<style>
  .check-rule { border-block-start: 1px solid var(--border); margin-block-start: var(--sp-4); font-size: var(--fs-m); }
  summary { padding-block: var(--sp-4); cursor: pointer; color: var(--accent-text); }
  .body { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-4); overflow-wrap: anywhere; }
  label { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-2); }
  .policy-control { inline-size: 100%; min-inline-size: 0; }
  p { margin: 0; color: var(--text-dim); }
  .error { color: var(--danger); }
  button { justify-self: start; }
  [role="status"] button { margin-block-start: var(--sp-3); }
  @media (pointer: coarse) { .policy-control, button { min-block-size: 44px; } }
</style>
