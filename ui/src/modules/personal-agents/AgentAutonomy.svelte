<script lang="ts">
  // An agent's rules and background work (standing goals it works on by
  // itself, read-only, within a daily budget) plus Slack-as-me. Saved as you
  // go (on each change / when a field loses focus), like the tone select — the
  // daemon derives which rules it can enforce. A save sends only the sections
  // that changed; "Main agent" lives in the settings' About and is never sent.
  import { tick, untrack } from 'svelte';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { router } from '../../lib/router.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import AgentSlackAsMe from './AgentSlackAsMe.svelte';
  import type { PersonalAgentAutonomy, PersonalAgentRule, SavePersonalAgentAutonomyReq } from '../../lib/api/types';

  interface Props {
    agentId: string;
    editable: boolean;
    /** May change the OWNER fields — goal texts and rules (PC-3). Defaults to
     *  `editable`; toggles, budget, primary and "Work on it now" stay `editable`. */
    ownerEditable?: boolean;
    /** Shown to an Editor who isn't the owner, under the owner-only sections. */
    ownerNote?: string;
    /** Told after a successful save (the page header shows mode badges). */
    onsaved?: (a: PersonalAgentAutonomy) => void;
  }
  let { agentId, editable, ownerEditable = undefined, ownerNote = '', onsaved }: Props = $props();
  const ownerEdit = $derived(editable && (ownerEditable ?? true));
  /** Prefix for the label↔control ids. */
  const uid = $props.id();

  interface GoalDraft { id?: string; text: string; enabled: boolean; last_run_at: string | null }
  interface RuleDraft { id?: string; text: string; enforce: PersonalAgentRule['enforce'] }

  let loading = $state(true);
  let goalsList = $state<HTMLElement>();
  let rulesList = $state<HTMLElement>();
  let addGoalBtn = $state<HTMLButtonElement>();
  let addRuleBtn = $state<HTMLButtonElement>();

  /** Add an empty goal/rule row and put the caret in it. */
  async function addRow(kind: 'goal' | 'rule'): Promise<void> {
    if (kind === 'goal') goals = [...goals, { text: '', enabled: true, last_run_at: null }];
    else rules = [...rules, { text: '', enforce: null }];
    await tick();
    const inputs = (kind === 'goal' ? goalsList : rulesList)?.querySelectorAll<HTMLInputElement>('input.grow');
    inputs?.[inputs.length - 1]?.focus();
  }

  /** Remove row `i`, then keep focus in the list (the keyed row holding the
   *  focused button is destroyed): the same index's remove button, else the
   *  previous one, else the list's Add button. */
  async function removeRow(kind: 'goal' | 'rule', i: number): Promise<void> {
    if (kind === 'goal') goals = goals.filter((_, j) => j !== i);
    else rules = rules.filter((_, j) => j !== i);
    autosave();
    await tick();
    const btns = (kind === 'goal' ? goalsList : rulesList)?.querySelectorAll<HTMLButtonElement>('button.rm-row');
    (btns?.[i] ?? btns?.[i - 1] ?? (kind === 'goal' ? addGoalBtn : addRuleBtn))?.focus();
  }
  let loadError = $state<string | null>(null);
  let saving = $state(false);
  let saved = $state<PersonalAgentAutonomy | null>(null);
  /** "Saved" shows briefly after an autosave. */
  let justSaved = $state(false);
  let again = false;
  let savedTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => () => clearTimeout(savedTimer));

  let proactiveOn = $state(false);
  let runsPerDay = $state(4);
  let maxMinutes = $state(15);
  let goals = $state<GoalDraft[]>([]);
  let rules = $state<RuleDraft[]>([]);
  /** The daemon's limits (contracts: ≤20 goals, ≤30 rules, ≤500 chars each). */
  const MAX_GOALS = 20, MAX_RULES = 30, MAX_TEXT = 500;


  function apply(a: PersonalAgentAutonomy): void {
    saved = a;
    proactiveOn = a.proactive.enabled;
    runsPerDay = a.proactive.runs_per_day;
    maxMinutes = a.proactive.max_minutes;
    goals = a.goals.map((g) => ({ ...g }));
    rules = a.rules.map((r) => ({ ...r }));
  }

  /** The draft moved on while a save was in flight (a row added or edited):
   *  keep it, and only take the ids / enforcement the server gave the rows
   *  it saved, so the next save updates them instead of adding them again. */
  function adopt(a: PersonalAgentAutonomy): void {
    saved = a;
    for (const g of goals) {
      const m = !g.id && a.goals.find((x) => x.text === g.text.trim() && !goals.some((y) => y.id === x.id));
      if (m) g.id = m.id;
    }
    for (const r of rules) {
      const m = !r.id && a.rules.find((x) => x.text === r.text.trim() && !rules.some((y) => y.id === x.id));
      if (m) {
        r.id = m.id;
        r.enforce = m.enforce;
      }
    }
  }

  let loadSeq = 0;
  async function load(): Promise<void> {
    const seq = ++loadSeq;
    const id = agentId;
    loading = true;
    loadError = null;
    try {
      const next = await personalAgentsApi.autonomy(id);
      if (seq !== loadSeq || id !== agentId) return;
      apply(next);
    } catch (e) {
      if (seq === loadSeq && id === agentId) loadError = loadErrorText(e);
    } finally {
      if (seq === loadSeq && id === agentId) loading = false;
    }
  }
  $effect(() => {
    void agentId;
    untrack(() => void load());
  });

  /** The draft, per section, as the dirty check and the save see it. */
  function draftParts(): { p: string; g: string; r: string } {
    return {
      p: JSON.stringify([proactiveOn, Number(runsPerDay), Number(maxMinutes)]),
      g: JSON.stringify(goals.map((g) => [g.id ?? '', g.text.trim(), g.enabled]).filter((g) => g[1] !== '')),
      r: JSON.stringify(rules.map((r) => [r.id ?? '', r.text.trim()]).filter((r) => r[1] !== '')),
    };
  }
  function savedParts(a: PersonalAgentAutonomy): { p: string; g: string; r: string } {
    return {
      p: JSON.stringify([a.proactive.enabled, a.proactive.runs_per_day, a.proactive.max_minutes]),
      g: JSON.stringify(a.goals.map((g) => [g.id, g.text, g.enabled])),
      r: JSON.stringify(a.rules.map((r) => [r.id, r.text])),
    };
  }
  const draftKey = (): string => JSON.stringify(draftParts());
  const dirty = $derived(!!saved && draftKey() !== JSON.stringify(savedParts(saved)));
  $effect(() => router.guard(() => !saving));
  $effect(() => guardUnsaved(() => dirty, { what: 'this agent’s autonomy settings' }));

  /** Save what changed; a change made while a save is in flight saves after it. */
  function autosave(): void {
    if (!editable) return;
    if (saving) {
      again = true;
      return;
    }
    if (dirty) void save();
  }

  async function save(): Promise<void> {
    if (saving) return;
    const id = agentId;
    saving = true;
    again = false;
    const sent = draftKey();
    const cur = draftParts();
    const was = saved ? savedParts(saved) : { p: '', g: '', r: '' };
    // Only the changed sections: an unrelated save never rewrites another one.
    const body: SavePersonalAgentAutonomyReq = {};
    if (cur.p !== was.p) {
      body.proactive = {
        enabled: proactiveOn,
        runs_per_day: Math.min(24, Math.max(1, Math.round(Number(runsPerDay) || 1))),
        max_minutes: Math.min(60, Math.max(1, Math.round(Number(maxMinutes) || 1))),
      };
    }
    if (cur.g !== was.g) body.goals = goals.map((g) => ({ id: g.id, text: g.text, enabled: g.enabled }));
    if (cur.r !== was.r) body.rules = rules.map((r) => ({ id: r.id, text: r.text }));
    try {
      const next = await personalAgentsApi.saveAutonomy(id, body);
      if (id !== agentId) return;
      if (draftKey() === sent) apply(next);
      else adopt(next);
      onsaved?.(next);
      justSaved = true;
      clearTimeout(savedTimer);
      savedTimer = setTimeout(() => (justSaved = false), 2000);
    } catch (e) {
      if (id === agentId) toasts.error('Couldn’t save the agent’s rules and background work', loadErrorText(e));
    } finally {
      if (id === agentId) saving = false;
    }
    if (again && id === agentId) autosave();
  }

  let workingGoal = $state<string | null>(null);
  async function workNow(goalId: string): Promise<void> {
    workingGoal = goalId;
    try {
      await personalAgentsApi.runGoal(agentId, goalId);
      toasts.info('Working on the goal — read-only. Findings show under Runs.');
      router.go(`personal-agents/${agentId}/activity`);
    } catch (e) {
      toasts.error('Couldn’t start the goal run', loadErrorText(e));
    } finally {
      workingGoal = null;
    }
  }

  function enforceLabel(r: RuleDraft): string {
    if (!r.enforce) return 'Instructions only';
    const terms = r.enforce.terms.map((t) => `“${t}”`).join(', ');
    return r.enforce.kind === 'deny'
      ? `Enforced: blocks actions mentioning ${terms}`
      : `Enforced: asks you before actions mentioning ${terms}`;
  }
</script>

<!-- empty until loaded: no default-valued form a save could write back. -->
<LoadState what="this agent’s autonomy settings" {loading} error={loadError} empty={!saved} rows={4} onretry={() => void load()}>
  <div class="autonomy">
    <p class="meta save-state" aria-live="polite">{!editable ? '' : saving ? 'Saving…' : justSaved ? 'Saved' : ''}</p>
    <section class="pa-panel" aria-labelledby="rules-h">
      <div class="card-head">
        <h2 id="rules-h">Rules</h2>
        {#if ownerEdit}
          <button class="btn small" disabled={saving || rules.length >= MAX_RULES} bind:this={addRuleBtn} onclick={() => void addRow('rule')}>
            <Icon name="plus" size={12} /> Add rule
          </button>
        {/if}
      </div>
      {#if ownerNote}<p class="hint" role="note">{ownerNote}</p>{/if}
      <p class="hint">Plain language, added to the agent’s instructions. “Ask before…” or “Never…” plus a target (prod, a “quoted name”, a #channel) is also enforced on its actions.</p>
      {#if rules.length === 0}
        <p class="muted">No rules. Try “Ask before touching prod”.</p>
      {:else}
        <ul class="list" bind:this={rulesList}>
          {#each rules as r, i (r.id ?? `new-${i}`)}
            <li class="item rule">
              <input dir="auto" class="input grow" maxlength={MAX_TEXT} bind:value={r.text} onchange={autosave} disabled={!ownerEdit} placeholder="e.g. Never post in #general" aria-label={rules.length > 1 ? `Rule ${i + 1}` : 'Rule'} />
              {#if r.id && saved?.rules.some((x) => x.id === r.id && x.text === r.text.trim())}
                <span class="chip" class:pa-enf={!!r.enforce} title="Derived by Otto from the rule’s wording">
                  {#if r.enforce}<Icon name="lock" size={12} />{/if}{enforceLabel(r)}
                </span>
              {:else}
                <span class="meta">Otto checks it once saved</span>
              {/if}
              {#if ownerEdit}
                <button class="icon-btn rm-row" disabled={saving} aria-label={r.text.trim() ? `Remove rule: ${r.text.trim()}` : `Remove rule ${i + 1}`} title="Remove rule" onclick={() => void removeRow('rule', i)}>
                  <Icon name="trash" size={14} />
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </section>

    <section class="pa-panel" aria-labelledby="goals-h">
      <div class="card-head">
        <h2 id="goals-h">Background work</h2>
        {#if ownerEdit}
          <button class="btn small" disabled={saving || goals.length >= MAX_GOALS} bind:this={addGoalBtn} onclick={() => void addRow('goal')}>
            <Icon name="plus" size={12} /> Add goal
          </button>
        {/if}
      </div>
      {#if ownerNote}<p class="hint" role="note">{ownerNote}</p>{/if}
      <p class="hint">Goals it works on by itself, without being asked — read-only (it can look, never send or change anything). Findings show under Runs.</p>
      <label class="chk"><input type="checkbox" bind:checked={proactiveOn} onchange={autosave} disabled={!editable} /> Work on these goals in the background</label>
      {#if proactiveOn}
        <div class="field-row">
          <div class="field">
            <label for="{uid}-runs">At most, runs a day</label>
            <input id="{uid}-runs" class="input" type="number" min="1" max="24" bind:value={runsPerDay} onchange={autosave} disabled={!editable} />
          </div>
          <div class="field">
            <label for="{uid}-minutes">Minutes per run</label>
            <input id="{uid}-minutes" class="input" type="number" min="1" max="60" bind:value={maxMinutes} onchange={autosave} disabled={!editable} />
          </div>
        </div>
      {/if}
      {#if goals.length === 0}
        <p class="muted">No goals. E.g. “Watch the release branch CI and flag new failures”.</p>
      {:else}
        <ul class="list" bind:this={goalsList}>
          {#each goals as g, i (g.id ?? `new-${i}`)}
            <li class="item">
              <input type="checkbox" bind:checked={g.enabled} onchange={autosave} disabled={!editable} aria-label={g.text.trim() ? `Goal enabled: ${g.text.trim()}` : 'Goal enabled'} title="Enabled" />
              <input dir="auto" class="input grow" maxlength={MAX_TEXT} bind:value={g.text} onchange={autosave} disabled={!ownerEdit} placeholder="What should it keep an eye on?" aria-label={g.text.trim() ? `Goal: ${g.text.trim()}` : 'Goal'} />
              <span class="meta">Worked <RelTime long iso={g.last_run_at} fallback="never" /></span>
              {#if editable && g.id}
                <button class="btn small" disabled={workingGoal !== null || dirty || saving} aria-label={g.text.trim() ? `Work on it now: ${g.text.trim()}` : 'Work on it now'} title={dirty ? 'Saving your change first' : 'Start a read-only run on this goal now'} onclick={() => g.id && workNow(g.id)}>Work on it now</button>
              {/if}
              {#if ownerEdit}
                <button class="icon-btn rm-row" disabled={saving} aria-label={g.text.trim() ? `Remove goal: ${g.text.trim()}` : `Remove goal ${i + 1}`} title="Remove goal" onclick={() => void removeRow('goal', i)}>
                  <Icon name="trash" size={14} />
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </section>

    <p class="note" role="note">
      <Icon name="shield" size={12} />
      Account, credential and sharing actions always ask you first — auto-approve rules never skip them.
    </p>

    <!-- Saved on its own (owner only): it lends the owner's Slack identity. -->
    <AgentSlackAsMe {agentId} />

  </div>
</LoadState>

<style>
  .autonomy { display: flex; flex-direction: column; gap: 12px; }
  .pa-panel { border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius-m); padding: 12px 14px; color: var(--text); min-width: 0; }
  .pa-panel h2 { margin: 0 0 6px; font-size: var(--fs-l); font-weight: 600; }
  .card-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; flex-wrap: wrap; }
  .hint, .muted { color: var(--text-dim); font-size: var(--fs-s); margin: 0 0 8px; }
  .note { display: flex; align-items: center; gap: 6px; margin: 10px 0 0; font-size: var(--fs-s); color: var(--text-dim); }
  .list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .item { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .grow { flex: 1; min-width: 16ch; }
  .meta { color: var(--text-dim); font-size: var(--fs-s); }
  .pa-enf { color: var(--accent-text); border-color: var(--accent-line); display: inline-flex; align-items: center; gap: 4px; }
  .field-row { display: flex; gap: 10px; flex-wrap: wrap; }
  .field-row > .field { flex: 1; min-width: 120px; margin-bottom: 0; }
  .chk { display: flex; align-items: center; gap: 6px; font-size: var(--fs-m); }
  .save-state { margin: 0; text-align: end; }
</style>
