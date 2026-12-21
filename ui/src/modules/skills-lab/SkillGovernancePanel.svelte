<script lang="ts">
  // Skill governance & safety checks for the selected skill (OT-33.12 .. OT-33.17):
  //   - Trigger collision preview against installed library skills
  //   - Interactive rule-based skill selection explainer
  //   - Referenced script verification
  //   - Upgrade tool-permission diff & local vs upstream customization summary
  //   - Obsolete example detector
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { SkillFileEntry } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import {
    detectObsoleteExamples,
    explainSkillSelection,
    summarizeUpstreamCustomizations,
    verifyArchiveScripts,
    type SkillSelectionExplanation,
    type TriggerCollisionReport,
    type UpgradePermissionsDiff,
    type UpstreamCustomizationReport,
  } from './skillGovernance';

  interface Props {
    skillName: string;
    body: string;
    files: SkillFileEntry[];
    isLibrary: boolean;
    hasBundled: boolean;
  }
  let { skillName, body, files, isLibrary, hasBundled }: Props = $props();

  let collisions = $state.raw<TriggerCollisionReport | null>(null);
  let upgradeDiff = $state.raw<UpgradePermissionsDiff | null>(null);
  let upstreamDiff = $state.raw<UpstreamCustomizationReport | null>(null);
  let busy = $state(false);
  let err = $state<string | null>(null);

  let testPrompt = $state('');
  let explanation = $state.raw<SkillSelectionExplanation | null>(null);
  let explaining = $state(false);

  const filePaths = $derived(files.map((f) => f.path));
  const scriptReport = $derived(
    body ? verifyArchiveScripts(skillName, 'current', isLibrary ? 'library' : 'copy', body, filePaths) : null,
  );
  const obsoleteReport = $derived(
    body ? detectObsoleteExamples(skillName, 'current', body, filePaths) : null,
  );
  const upstreamSummary = $derived(
    upstreamDiff ? summarizeUpstreamCustomizations(upstreamDiff) : null,
  );

  let seq = 0;
  let disposed = false;
  onDestroy(() => {
    disposed = true;
    seq++;
  });

  async function refreshChecks(name: string, skillBody: string): Promise<void> {
    if (!name || !skillBody) return;
    const my = ++seq;
    busy = true;
    err = null;
    try {
      const col = await api.post<TriggerCollisionReport>('/library/skills/preview-collisions', {
        name,
        body: skillBody,
      });
      if (disposed || my !== seq) return;
      collisions = col;
      if (hasBundled) {
        const [up, diff] = await Promise.allSettled([
          api.get<UpgradePermissionsDiff>(`/library/skills/${encodeURIComponent(name)}/upgrade-preview`),
          isLibrary
            ? api.get<UpstreamCustomizationReport>(`/library/skills/${encodeURIComponent(name)}/upstream-diff`)
            : Promise.resolve(null),
        ]);
        if (disposed || my !== seq) return;
        upgradeDiff = up.status === 'fulfilled' ? up.value : null;
        upstreamDiff = diff.status === 'fulfilled' ? diff.value : null;
      } else {
        upgradeDiff = null;
        upstreamDiff = null;
      }
    } catch (e) {
      if (!disposed && my === seq) err = loadErrorText(e);
    } finally {
      if (!disposed && my === seq) busy = false;
    }
  }

  $effect(() => {
    const key = `${skillName}:${body.length}:${isLibrary}:${hasBundled}`;
    void key;
    untrack(() => {
      explanation = null;
      if (skillName && body) void refreshChecks(skillName, body);
    });
  });

  async function runExplain(): Promise<void> {
    const q = testPrompt.trim();
    if (!q || !body || explaining) return;
    explaining = true;
    try {
      const serverExp = await api.post<SkillSelectionExplanation>('/library/skills/explain-selection', {
        input_id: 'interactive-task',
        task_prompt: q,
      });
      if (!disposed) explanation = serverExp;
    } catch {
      if (!disposed) {
        explanation = explainSkillSelection('interactive-task', q, [
          { name: skillName, revision_id: 'current', body },
        ]);
      }
    } finally {
      if (!disposed) explaining = false;
    }
  }
</script>

<div class="gov" data-testid="skill-governance-panel">
  <div class="gov-head">
    <span class="section-title">Safety &amp; triggers</span>
    {#if busy}<span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span>{/if}
  </div>

  {#if err}
    <p class="gov-err">{err}</p>
  {/if}

  <div class="gov-flags">
    {#if scriptReport}
      <Badge
        tone={scriptReport.ok ? 'ok' : 'bad'}
        label={scriptReport.ok
          ? `${plural(scriptReport.verified_scripts.length, 'script')} verified`
          : `${plural(scriptReport.missing_scripts.length + scriptReport.escaping_scripts.length, 'script issue')}`}
      />
    {/if}
    {#if obsoleteReport}
      <Badge
        tone={obsoleteReport.obsolete_count === 0 ? 'ok' : 'warn'}
        label={obsoleteReport.obsolete_count === 0
          ? 'Examples current'
          : `${plural(obsoleteReport.obsolete_count, 'obsolete example')}`}
      />
    {/if}
    {#if collisions}
      <Badge
        tone={collisions.has_collisions ? 'warn' : 'ok'}
        label={collisions.has_collisions
          ? `${plural(collisions.collisions.length, 'trigger collision')}`
          : 'No trigger collisions'}
      />
    {/if}
    {#if upgradeDiff && upgradeDiff.added_tools.length > 0}
      <Badge tone="warn" label={`+${plural(upgradeDiff.added_tools.length, 'new tool permission')}`} />
    {/if}
    {#if upstreamDiff?.has_local_customizations && upstreamSummary}
      <Badge tone="info" label={`${plural(upstreamSummary.total_count, 'local customization')}`} />
    {/if}
  </div>

  {#if upstreamDiff?.has_local_customizations && upstreamSummary && upstreamSummary.entries.length > 0}
    <div class="gov-sub" data-testid="upstream-customizations-list">
      <div class="gov-lbl">Local customizations ({upstreamSummary.revision_pair})</div>
      <ul class="gov-list">
        {#each upstreamSummary.entries as entry (`${entry.kind}:${entry.path}`)}
          <li>
            <span class="mono">{entry.path}</span>
            <Badge tone={entry.kind === 'removed_upstream' ? 'warn' : 'info'} label={entry.label} />
          </li>
        {/each}
      </ul>
    </div>
  {/if}

  {#if collisions && collisions.collisions.length > 0}
    <ul class="gov-list" data-testid="trigger-collisions-list">
      {#each collisions.collisions.slice(0, 4) as c (c.existing_skill)}
        <li>
          <span class="mono">{c.existing_skill}</span>
          <span class="gov-dim">({c.severity} · {(c.overlap_score * 100).toFixed(0)}%)</span>
          {#if c.shared_triggers.length > 0}
            <span class="gov-dim">triggers: {c.shared_triggers.slice(0, 2).join(', ')}</span>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  {#if upgradeDiff && upgradeDiff.added_tools.length > 0}
    <div class="gov-sub" data-testid="upgrade-permissions-diff">
      <div class="gov-lbl">Newly requested tools ({upgradeDiff.from_revision} → {upgradeDiff.to_revision})</div>
      <div class="gov-flags">
        {#each upgradeDiff.added_tools as tool (tool)}
          <Badge tone="warn" label={`+${tool}`} />
        {/each}
      </div>
    </div>
  {/if}

  {#if obsoleteReport && obsoleteReport.findings.length > 0}
    <div class="gov-sub" data-testid="obsolete-examples-list">
      <div class="gov-lbl">Obsolete examples</div>
      <ul class="gov-list">
        {#each obsoleteReport.findings.slice(0, 4) as f (`${f.example_location}:${f.stale_reference}`)}
          <li>
            <span class="mono">{f.example_location}</span>
            <span>{f.stale_reference}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}

  <form
    class="gov-explain"
    onsubmit={(e) => {
      e.preventDefault();
      runExplain();
    }}
  >
    <label class="gov-lbl" for="gov-task-input">Explain trigger rule for a task</label>
    <div class="gov-input-row">
      <input
        id="gov-task-input"
        dir="auto"
        class="input"
        bind:value={testPrompt}
        placeholder="Paste a sample task prompt…"
      />
      <button type="submit" class="btn small ghost" disabled={!testPrompt.trim() || explaining}>
        <Icon name="search" size={12} /> {explaining ? 'Checking…' : 'Check'}
      </button>
    </div>
    {#if explanation}
      <div class="gov-exp" data-testid="selection-explanation">
        <div>
          <span class="mono">{explanation.winning_rule}</span>
          {#if explanation.selected_skill}
            <span> · <strong>{explanation.selected_skill}</strong> ({explanation.selected_revision || 'unknown'})</span>
          {/if}
        </div>
        <div>{explanation.summary}</div>
        {#if explanation.winning_evidence.length > 0}
          <div class="gov-dim">Evidence: <span class="mono">{explanation.winning_evidence.join(', ')}</span></div>
        {/if}
      </div>
    {/if}
  </form>
</div>

<style>
  .gov {
    display: flex;
    flex-direction: column;
    gap: 8px;
    border-block-start: 1px solid var(--border);
    padding-block-start: 12px;
  }
  .gov-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .gov-head .section-title {
    margin: 0;
  }
  .gov-flags {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .gov-sub {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .gov-lbl {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .gov-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .gov-list li {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .gov-dim {
    color: var(--text-dim);
  }
  .gov-err {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .gov-explain {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .gov-input-row {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .gov-exp {
    margin: 2px 0 0;
    font-size: var(--fs-xs);
    color: var(--text);
    line-height: 1.4;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
