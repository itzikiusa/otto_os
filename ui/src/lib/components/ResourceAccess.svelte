<script lang="ts">
  import AccessHistory from './AccessHistory.svelte';
  import AccessDecision from './AccessDecision.svelte';
  import AccessRuleReview from './AccessRuleReview.svelte';
  import SelfAccess from './SelfAccess.svelte';
  import { presetStatus, subjectName, unreviewableGrants } from '../accessReview';
  import { newId } from '../id';
  import { loadErrorText } from '../loadError';
  import { confirmer } from '../confirm.svelte';
  import { announce, announceShown } from '../announce.svelte';
  import Skeleton from './Skeleton.svelte';
  import { toasts } from '../toast.svelte';
  import { untrack } from 'svelte';
  import { accessApi } from '../api/access';
  import { api } from '../api/client';
  import { ws } from '../stores/workspace.svelte';
  import { auth } from '../stores/auth.svelte';
  import { resourceAccess } from '../stores/resource-access.svelte';
  import { accessOperations, operationLabel, scopeHint } from '../access-options';
  import { safeJsonClone, safeJsonParse } from '../safeJson';
  import type {
    ResourceKind,
    AccessPolicy,
    AccessSubjects,
    AccessRule,
    AccessPreview,
    EffectiveAccess,
    Connection,
  } from '../api/types';
  let { kind, resourceId, selfOnly = false }: { kind: ResourceKind; resourceId: string; selfOnly?: boolean } = $props();
  let policy = $state<AccessPolicy | null>(null);
  let original = $state('');
  let originalMode = $state<AccessPolicy['mode'] | ''>('');
  let subjects = $state<AccessSubjects>({ users: [], groups: [], roles: [] });
  let credentials = $state.raw<Connection[]>([]);
  const rolesForKind = $derived(subjects.roles.filter((r) => r.kind === kind));
  const otherCredentials = $derived(credentials.filter((c) => c.id !== resourceId));
  const credentialIdSet = $derived(new Set(credentials.map((c) => c.id)));
  let preview = $state.raw<AccessPreview | null>(null);
  let previewSnapshot = $state('');
  let error = $state('');
  let notice = $state('');
  let busy = $state(false);
  let loading = $state(true);
  let tab = $state<'rules' | 'effective'>('rules');
  let userId = $state('');
  let child = $state('');
  let compareId = $state('');
  let compared = $state.raw<EffectiveAccess | null>(null);
  let checking = $state(false);
  let lastDestination = $state('');
  const savedPolicy = $derived(safeJsonParse<AccessPolicy | null>(original, null));
  const future = $derived((policy?.rules ?? []).flatMap((rule, i) => rule.children === null
    ? [`Rule ${i + 1} · ${subjectName(rule, subjects)} · ${rule.effect === 'allow' ? 'Allow' : 'Deny'} · ${rule.operations.map(operationLabel).join(', ')}`]
    : []));
  function clearResults() {
    effectiveGeneration++;
    effective = null;
    compared = null;
    checking = false;
  }
  let effective = $state.raw<EffectiveAccess | null>(null);
  let generation = 0;
  let effectiveGeneration = 0;
  const dirty = $derived(policy !== null && JSON.stringify(policy) !== original);
  const previewCurrent = $derived(preview !== null && JSON.stringify(policy) === previewSnapshot);
  async function load(k: ResourceKind, id: string) {
    const g = ++generation;
    loading = true;
    policy = null;
    error = '';
    preview = null;
    effective = null;
    subjects = { users: [], groups: [], roles: [] };
    credentials = [];
    try {
      const [p, s] = await Promise.all([accessApi.policy(k, id), accessApi.subjects(k, id)]);
      if (g !== generation) return;
      policy = p;
      original = JSON.stringify(p);
      originalMode = p.mode;
      subjects = s;
      userId = s.users[0]?.id ?? '';
      if (k === 'connection' && auth.isRoot) {
        try {
          const profiles = await api.get<Connection[]>(`/workspaces/${encodeURIComponent(ws.currentId ?? '')}/connections`);
          if (g === generation && auth.isRoot) credentials = profiles;
        } catch {
          if (g === generation) credentials = [];
        }
      }
    } catch (e) {
      if (g === generation) error = loadErrorText(e);
    } finally {
      if (g === generation) loading = false;
    }
  }
  $effect(() => {
    if (selfOnly) return;
    const k = kind,
      id = resourceId;
    untrack(() => {
      clearResults();
      compareId = '';
      lastDestination = '';
      void load(k, id);
    });
    return () => {
      generation++;
      effectiveGeneration++;
      busy = false;
    };
  });
  async function reload() {
    if (busy) return;
    const g = generation;
    if (
      dirty &&
      !(await confirmer.ask('Discard unsaved access edits and reload the saved policy?', {
        title: 'Reload access',
        confirmLabel: 'Reload saved access',
      }))
    )
      return;
    if (g !== generation || busy) return;
    clearResults();
    compareId = '';
    await load(kind, resourceId);
  }
  $effect(() => {
    if (selfOnly) return;
    const k = kind, id = resourceId;
    return resourceAccess.subscribe((change) => {
      if (change.type === 'reset' && change.identity) {
        clearResults();
        compareId = '';
        lastDestination = '';
        void load(k, id);
      }
    });
  });

  function addRule() {
    if (!policy) return;
    policy.rules.push({
      id: newId(),
      subject_kind: 'group',
      subject_id: subjects.groups[0]?.id ?? '',
      effect: 'allow',
      operations: [],
      children: null,
      grantable_operations: [],
      credential_connection_id: null,
    });
  }
  function toggle(
    rule: AccessRule,
    field: 'operations' | 'grantable_operations',
    op: string,
    checked: boolean,
  ) {
    if (field === 'operations' && op === 'change_execute' && !checked && rule.metadata) rule.metadata.change_freeze = false;
    rule[field] = checked ? [...rule[field], op] : rule[field].filter((x) => x !== op);
  }
  function applyRole(rule: AccessRule, roleId: string) {
    const role = subjects.roles.find((r) => r.id === roleId);
    if (!role) return;
    rule.metadata = { ...rule.metadata, preset_id: role.id, change_freeze: !!rule.metadata?.change_freeze && role.operations.includes('change_execute') };
    rule.operations = [...role.operations];
    rule.grantable_operations = rule.effect === 'allow' ? [...role.grantable_operations] : [];
  }
  async function review() {
    if (!policy || busy) return;
    const g = generation;
    busy = true;
    error = '';
    notice = '';
    preview = null;
    const snapshot = JSON.stringify(policy);
    try {
      const result = await accessApi.preview(safeJsonParse<AccessPolicy>(snapshot, safeJsonClone(policy)));
      if (g !== generation) return;
      if (snapshot === JSON.stringify(policy)) {
        preview = result;
        previewSnapshot = snapshot;
      }
    } catch (e) {
      if (g === generation) error = loadErrorText(e);
    } finally {
      if (g === generation) busy = false;
    }
  }
  async function save() {
    if (!policy || busy || !previewCurrent || !preview?.token || preview.issues.length) return;
    const g = generation;
    busy = true;
    error = '';
    try {
      const saved = await accessApi.save(safeJsonClone(policy), preview.token);
      if (g !== generation) return;
      policy = saved;
      lastDestination = '';
      original = JSON.stringify(saved);
      if (typeof originalMode === 'string') originalMode = saved.mode;
      preview = null;
      notice = 'Access saved.';
      announce(notice);
      toasts.success('Access saved');
      resourceAccess.invalidate();
    } catch (e) {
      if (g === generation) {
        lastDestination = preview?.destination ?? '';
        error = String(e);
        preview = null;
      }
    } finally {
      if (g === generation) busy = false;
    }
  }
  async function inspect() {
    clearResults();
    const g = effectiveGeneration;
    const resourceGeneration = generation;
    error = '';
    if (!userId) return;
    checking = true;
    try {
      const scope = child.trim() || undefined;
      const [first, second] = await Promise.all([
        accessApi.effective(kind, resourceId, userId, scope),
        compareId && compareId !== userId ? accessApi.effective(kind, resourceId, compareId, scope) : null,
      ]);
      if (g !== effectiveGeneration || resourceGeneration !== generation) return;
      effective = first;
      compared = second;
    } catch (e) {
      if (g === effectiveGeneration && resourceGeneration === generation) error = String(e);
    } finally {
      if (g === effectiveGeneration) checking = false;
    }
  }
  function changedOperations(
    before: EffectiveAccess['operations'],
    after: EffectiveAccess['operations'],
  ) {
    return Object.keys({ ...before, ...after }).filter(
      (op) => before[op]?.allowed !== after[op]?.allowed,
    );
  }
</script>

{#if selfOnly}
  {#key resourceId}<SelfAccess {kind} {resourceId} />{/key}
{:else}
<section class="access-editor" aria-label="Resource access">
  <header>
    <div>
      <h3>Access</h3>
      <p>Page access, resource visibility, then allowed operations. Deny rules always win.</p>
    </div>
    <button class="btn small" disabled={busy || loading} onclick={reload}
      >Reload saved access</button
    >
  </header>
  {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  <!-- Spoken through announce() where it's set (a status inserted with its
       text is silent in VoiceOver); this line is the visible copy. -->
  {#if notice}<p>{notice}</p>{/if}
  {#if loading}<Skeleton rows={2} height={28} label="access" />
  {:else if policy}
    <nav aria-label="Access views">
      <button class="btn" class:primary={tab === 'rules'} onclick={() => (tab = 'rules')}
        >Rules</button
      ><button
        class="btn"
        class:primary={tab === 'effective'}
        onclick={() => {
          tab = 'effective';
          void inspect();
        }}>Effective access</button
      >
    </nav>
    {#if tab === 'rules'}
      <label class="mode"
        >Access mode<select
          aria-label="Access mode"
          bind:value={policy.mode}
          disabled={!auth.isRoot || auth.isImpersonating || busy}
          ><option value="legacy">Legacy feature permissions</option><option value="enforced"
            >Enforced resource permissions</option
          ></select
        ></label
      >
      <p class="hint">
        {policy.mode === 'legacy'
          ? 'Legacy mode uses existing feature permissions. Configure rules and review the comparison before activation.'
          : 'Only matching grants allow access. Root is the owner exception. Feature, workspace, token and native permissions still apply.'}
      </p>
      {#if future.length}
        <details>
          <summary>Includes future children · {future.length} {future.length === 1 ? 'rule' : 'rules'}</summary>
          {#each future as item}<p class="hint">{item}</p>{/each}
        </details>
      {/if}
      {#if auth.isImpersonating}<p class="hint">Impersonation uses the selected person’s permissions. It cannot authorize an independent review or change access here. Exit impersonation to edit.</p>{/if}
      <fieldset disabled={busy || auth.isImpersonating}>
        {#each policy.rules as rule, i (rule.id)}
          <article class="rule" aria-label={`Rule ${i + 1}`}>
            <div class="rule-head">
              <strong>Rule {i + 1}</strong><button
                class="btn small"
                onclick={() => {
                  if (policy) policy.rules = policy.rules.filter((r) => r.id !== rule.id);
                }}>Remove rule</button
              >
            </div>
            <div class="fields">
              <label
                >Subject type<select
                  aria-label="Subject type"
                  bind:value={rule.subject_kind}
                  onchange={() => (rule.subject_id = '')}
                  ><option value="group">Group</option><option value="user">User</option></select
                ></label
              >
              <label
                >Subject<select aria-label="Subject" bind:value={rule.subject_id}
                  ><option value="">Choose {rule.subject_kind}</option
                  >{#if rule.subject_kind === 'group'}{#each subjects.groups as g}<option
                        value={g.id}>{g.name}</option
                      >{/each}{:else}{#each subjects.users as u}<option value={u.id}
                        >{u.display_name} (@{u.username})</option
                      >{/each}{/if}</select
                ></label
              >
              <label
                >Effect<select
                  aria-label="Effect"
                  bind:value={rule.effect}
                  onchange={() => {
                    if (rule.effect === 'allow' && rule.metadata) rule.metadata.change_freeze = false;
                    if (rule.effect === 'deny') {
                      rule.grantable_operations = [];
                      rule.credential_connection_id = null;
                      if (rule.metadata) rule.metadata.expires_at = null;
                    }
                  }}><option value="allow">Allow</option><option value="deny">Deny</option></select
                ></label
              >
            </div>
            <label
              >Scope<select
                aria-label="Scope"
                value={rule.children === null ? 'all' : 'selected'}
                onchange={(e) => (rule.children = e.currentTarget.value === 'all' ? null : [])}
                ><option value="all">All children, including future children</option><option
                  value="selected">Only named children</option
                ></select
              ></label
            >
            {#if rule.children !== null}<label
                >Named children<textarea dir="auto"
                  rows="3"
                  value={rule.children.join('\n')}
                  onchange={(e) =>
                    (rule.children = [
                      ...new Set(
                        e.currentTarget.value
                          .split('\n')
                          .map((x) => x.trim())
                          .filter(Boolean),
                      ),
                    ])}
                  placeholder={scopeHint[kind]}></textarea></label
              >
              <p class="hint">{scopeHint[kind]} New children are excluded.</p>{/if}
            <label
              >Copy role preset<select
                aria-label="Copy role preset"
                value=""
                onchange={(e) => {
                  applyRole(rule, e.currentTarget.value);
                  e.currentTarget.value = '';
                }}
                ><option value="">Choose preset…</option
                >{#each rolesForKind as role}<option
                    value={role.id}>{role.name}</option
                  >{/each}</select
              ></label
            >
            <p class="hint">
              Unchecked operations inherit other rules. Use a Deny rule to restrict access. Presets
              copy operations; later preset edits do not change this rule.
            </p>
            {#if rule.metadata?.preset_id}<p class="hint">{presetStatus(rule, rolesForKind)}</p>{/if}
            {#if auth.isRoot && !auth.isImpersonating}
              <AccessRuleReview {rule} onupdate={(changes) => { rule.metadata = { ...rule.metadata, ...changes }; }} />
            {:else if rule.metadata?.note || rule.metadata?.review_on || rule.metadata?.expires_at}
              <details>
                <summary>Exception details · Read only</summary>
                <p>Only the owner can edit a rule with an exception note, review date or expiry.</p>
                {#if rule.metadata.expires_at}<p>Expires {rule.metadata.expires_at}</p>{/if}
                {#if rule.metadata.review_on}<p>Review on {rule.metadata.review_on}</p>{/if}
                {#if rule.metadata.note}<p dir="auto">{rule.metadata.note}</p>{/if}
              </details>
            {/if}
            <div class="operations">
              {#each accessOperations[kind] as op}<label
                  ><input
                    type="checkbox"
                    checked={rule.operations.includes(op)}
                    onchange={(e) => toggle(rule, 'operations', op, e.currentTarget.checked)}
                  />{operationLabel(op)}</label
                >{/each}
            </div>
            {#if rule.effect === 'allow'}
              <details>
                <summary>Delegation ceiling</summary>
                <p class="hint">
                  Operations this subject may grant to others within this rule’s scope. This does
                  not grant the operation itself.
                </p>
                <div class="operations">
                  {#each accessOperations[kind] as op}<label
                      ><input
                        type="checkbox"
                        checked={rule.grantable_operations.includes(op)}
                        onchange={(e) =>
                          toggle(rule, 'grantable_operations', op, e.currentTarget.checked)}
                      />{operationLabel(op)}</label
                    >{/each}
                </div>
              </details>
              {#if kind === 'connection'}<label
                  >Native credential profile<select
                    aria-label="Native credential profile"
                    bind:value={rule.credential_connection_id}
                    disabled={!auth.isRoot}
                    ><option value={null}>Connection’s saved credentials</option
                    >{#each otherCredentials as c}<option value={c.id}
                        >{c.name}</option
                      >{/each}{#if rule.credential_connection_id && !credentialIdSet.has(rule.credential_connection_id)}<option
                        value={rule.credential_connection_id}>Assigned profile</option
                      >{/if}</select
                  ></label
                >
                <p class="hint">
                  {#if rule.credential_connection_id && subjects.missing_profiles?.includes(rule.credential_connection_id)}
                    <strong class="error">The assigned profile was removed. Choose a replacement before saving.</strong>
                  {/if}
                  Use a saved connection with restricted database credentials for this scope. Native
                  privileges are verified before execution.
                </p>{/if}
            {/if}
          </article>
        {/each}
        {#if policy.rules.length === 0}<p>
            No rules. Enforced mode allows only root until grants are added.
          </p>{/if}
        <button class="btn" onclick={addRule}>Add rule</button>
      </fieldset>
      <div class="actions">
        <button class="btn" disabled={busy || auth.isImpersonating || (!dirty && kind !== 'mcp_server' && kind !== 'connection')} onclick={review}>{dirty ? 'Review changes' : kind === 'connection' ? 'Review credentials' : 'Review recent access'}</button
        ><button
          class="btn primary"
          disabled={busy || auth.isImpersonating || !dirty || !previewCurrent || !preview?.token || !!preview.issues.length}
          onclick={save}
          >{policy.mode === 'enforced' && originalMode === 'legacy'
            ? 'Activate enforced access'
            : 'Save access'}</button
        >
      </div>
      {#if previewCurrent && preview}<section class="preview" aria-label="Access comparison">
          <h4>Review access changes</h4>
          {#if preview.destination}
            {#if lastDestination && lastDestination !== preview.destination}
              <p class="error">Destination changed. Previous target · {lastDestination}</p>
            {/if}
            <p class="hint">Current target and configuration · {preview.destination}</p>
          {/if}
          {#if kind === 'connection' && policy.mode === 'enforced' && policy.rules.some(rule => rule.effect === 'allow' && rule.operations.includes('change_submit'))}
            {#each unreviewableGrants(preview.changes) as gap}
              <p class="error">{gap.name} has no independent approver for database changes · {gap.child ?? 'Whole resource'}</p>
            {/each}
          {/if}
          {#if preview.credential_scope?.length}
            <details>
              <summary>Verified native permissions</summary>
              <p class="hint">Observed database grants by operation. Named grants cannot prove coverage for future databases. Execution checks these permissions again.</p>
              {#each preview.credential_scope as proof}
                <p>Rule {policy.rules.findIndex(rule => rule.id === proof.rule_id) + 1} · {operationLabel(proof.operation)}
                  · {proof.covered} of {proof.requested ?? 'all'} databases verified</p>
              {/each}
            </details>
          {/if}
          {#if kind === 'connection' && policy.rules.some(rule => rule.effect === 'allow' && rule.operations.some(op => op.startsWith('db_') && !preview?.credential_scope?.some(p => p.rule_id === rule.id && p.operation === op)))}
            <p class="hint">Some database operations have no verified native scope. Skipped checks and failed checks do not prove coverage.</p>
          {/if}
          {#if preview.history?.length}
            <AccessHistory events={preview.history} {subjects} rules={policy.rules} />
          {:else if kind === 'mcp_server' && auth.isRoot}
            <p class="hint">No recorded outbound calls to replay from the last 30 days.</p>
          {/if}
          {#if kind === 'mcp_server' && originalMode === 'legacy' && policy.mode === 'enforced'}
            <p>Stop active clients before activation. Restart direct MCP clients through the governed gateway after saving.</p>
          {/if}
          {#each preview.changes as change}
            {#if change.reduced?.length}<p>{change.display_name} loses delegation · {change.reduced.map(operationLabel).join(', ')}</p>{/if}
            {#each change.children ?? [] as scope}
              {#if scope.reduced?.length}<p>{change.display_name} · {scope.child} loses delegation · {scope.reduced.map(operationLabel).join(', ')}</p>{/if}
            {/each}
          {/each}
          {#each preview.issues as issue}<p class="error">{issue}</p>{/each}
          <p class="hint">
            Comparison includes existing users and every named child scope in the policy.
          </p>
          {#each preview.changes as change}{@const ops = changedOperations(
              change.before,
              change.after,
            )}{#if ops.length}<div>
                <strong>{change.display_name}</strong>
                <ul>
                  {#each ops as op}<li>
                      {operationLabel(op)}: {change.before[op]?.allowed ? 'Allowed' : 'Denied'} → {change
                        .after[op]?.allowed
                        ? 'Allowed'
                        : 'Denied'}
                    </li>{/each}
                </ul>
              </div>{/if}{#each change.children ?? [] as scope}{@const childOps = changedOperations(
                scope.before,
                scope.after,
              )}{#if childOps.length}<div>
                  <strong>{change.display_name} · {scope.child}</strong>
                  <ul>
                    {#each childOps as op}<li>
                        {operationLabel(op)}: {scope.before[op]?.allowed ? 'Allowed' : 'Denied'} → {scope
                          .after[op]?.allowed
                          ? 'Allowed'
                          : 'Denied'}
                      </li>{/each}
                  </ul>
                </div>{/if}{/each}{/each}{#if preview.changes.every((c) => changedOperations(c.before, c.after).length === 0 && (c.children ?? []).every((s) => changedOperations(s.before, s.after).length === 0))}<p
            >
              No effective operation changes for existing users.
            </p>{/if}
        </section>{/if}
    {:else}
      <div class="fields">
        <label>User
          <select aria-label="User" bind:value={userId} onchange={(e) => { if (e.currentTarget.value === compareId) compareId = ''; clearResults(); }}>
            <option value="">Choose user</option>
            {#each subjects.users as u}<option value={u.id}>{u.display_name} (@{u.username})</option>{/each}
          </select>
        </label>
        <label>Compare with
          <select bind:value={compareId} onchange={clearResults}>
            <option value="">No comparison</option>
            {#each subjects.users as u}<option value={u.id} disabled={u.id === userId}>{u.display_name} (@{u.username})</option>{/each}
          </select>
        </label>
        <label>Child scope
          <input dir="auto" bind:value={child} oninput={clearResults} placeholder={scopeHint[kind]} />
        </label>
        <button class="btn" disabled={!userId || checking} onclick={inspect}>{checking ? 'Checking…' : 'Check access'}</button>
      </div>
      <p class="hint">Saved permissions for this scope. Credentials and approvals are checked again at execution.</p>
      {#if effective && savedPolicy}
        {#each [effective, compared] as entry}
          {#if entry?.membership}<p>{subjects.users.find(u => u.id === entry.user_id)?.display_name} · {entry.membership}</p>{/if}
        {/each}
        {#each Object.keys(effective.operations) as op}
          <div class="decision">
            <strong>{operationLabel(op)}</strong>
            <AccessDecision result={effective} {op} {subjects} policy={savedPolicy} />
            {#if compared}<AccessDecision result={compared} {op} {subjects} policy={savedPolicy} />{/if}
          </div>
        {/each}
      {/if}
    {/if}
  {/if}
</section>
{/if}

<style>
  .access-editor {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
    padding: 16px;
    color: var(--text);
  }
  header {
    display: flex;
    align-items: start;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
  }
  h3,
  h4,
  p {
    margin: 0;
  }
  h3 {
    font-size: var(--fs-xl);
  }
  header p,
  .hint {
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.5;
    max-width: 78ch;
  }
  nav,
  .actions,
  .rule-head {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  .rule-head {
    justify-content: space-between;
  }
  fieldset {
    border: 0;
    padding: 0;
    margin: 0;
    min-width: 0;
  }
  .rule {
    border-block-start: 1px solid var(--border);
    padding: 16px 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .fields {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    align-items: end;
  }
  .fields > label {
    flex: 1;
    min-width: 140px;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-s);
  }
  input,
  select,
  textarea {
    max-width: 100%;
    min-width: 0;
    background: var(--surface-2);
    color: var(--text);
    border: 1px solid var(--border);
    padding: 8px;
    border-radius: var(--radius-s);
  }
  textarea {
    resize: vertical;
    width: 100%;
    box-sizing: border-box;
  }
  .operations {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
    gap: 8px;
  }
  .operations label {
    flex-direction: row;
    align-items: center;
  }
  .operations input {
    flex-shrink: 0;
  }
  .error {
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .preview {
    padding: 12px;
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .decision {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    border-block-end: 1px solid var(--border);
    padding: 12px 0;
    font-size: var(--fs-s);
  }
  .decision > strong { flex-basis: 100%; }
  .hint, .preview { overflow-wrap: anywhere; }
  details summary {
    cursor: pointer;
    font-size: var(--fs-s);
  }
  details[open] {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .mode {
    max-width: 360px;
  }
</style>
