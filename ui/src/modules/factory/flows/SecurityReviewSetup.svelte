<script lang="ts">
  // Security Review › Set up review: the owner's three steps (scope, targets,
  // accounts) and one outward-facing confirmation of what goes where. Targets
  // and accounts are saved as the person edits them (person-only routes); a
  // target is confirmed here by resolving its host and binding the addresses.
  // Secrets are write-only: the fields start empty, "Replace" re-enters.
  // The wizard is kept as the person leaves it (keptSetup), and every failure
  // shows inline where it happened.
  import { onMount, untrack } from 'svelte';
  import {
    confirmSecurityTarget, createSecurityProfile, createSecurityTarget, deleteSecurityProfile, deleteSecurityTarget,
    listSecurityTargets, resolveSecurityTarget, testSecurityProfile, updateSecurityProfile, updateSecurityTarget,
  } from '../../../lib/api/security-review';
  import type { LoginTestResult, SecurityResolveResult, SecurityRunConfig, SecurityTarget } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import PathField from '../../../lib/components/PathField.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import {
    CHECKS, LANES, defaultRunConfig, followDraft, hostOf, isConfirmed, keepSetup, keptSetup, methodsLabel, outwardLines, profileDraft,
    profileProblem, profileState, profileUpsert, repoFolders, runConfig, startBlock, targetDraft, targetProblem, targetState, targetUpsert,
    typedHostOk, type FormNote, type ProfileDraft, type TargetDraft,
  } from './securityReview';

  interface Props {
    workspaceId: string;
    /** Open on this step (Launch opens Confirm); else where the person left it. */
    startStep?: number | null;
    /** The last step's button: "Use this set-up" where nothing starts yet. */
    doneLabel?: string;
    onclose: () => void;
    /** The confirmed set-up. */
    onstart: (cfg: SecurityRunConfig) => void;
  }
  let { workspaceId, startStep = null, doneLabel = 'Start review', onclose, onstart }: Props = $props();

  const STEPS = ['Scope', 'Targets', 'Accounts', 'Confirm'] as const;
  // Kept per workspace; edits reach the run only through Start review.
  const kept = untrack(() => keptSetup(workspaceId));
  let step = $state(untrack(() => startStep) ?? kept?.step ?? 0);
  let cfg = $state<SecurityRunConfig>(kept?.cfg ?? defaultRunConfig());
  let reposFromTargets = $state(kept?.reposFromTargets ?? false);
  let targets = $state.raw<SecurityTarget[]>([]);
  let loading = $state(true);
  let error = $state('');
  let busy = $state(false);
  /** The last failed action, shown inline where it happened (`at`). */
  let failure = $state<{ at: string; text: string } | null>(null);
  let targetForm = $state<TargetDraft | null>(kept?.targetForm ?? null);
  let profileForm = $state<{ targetId: string; draft: ProfileDraft } | null>(kept?.profileForm ?? null);
  $effect(() => keepSetup(workspaceId, $state.snapshot({ step, cfg, reposFromTargets, targetForm, profileForm })));
  /** A repository may be in any of the person's workspaces; Browse… opens in this one's folder. */
  const root = $derived((ws.workspaces.find((w) => w.id === workspaceId) ?? (ws.scratch?.id === workspaceId ? ws.scratch : null))?.root_path ?? '');
  const folders = $derived(repoFolders(root, ws.workspaces));
  let confirming = $state<{ target: SecurityTarget; res: SecurityResolveResult; allowPrivate: boolean; typed: string } | null>(null);
  let tests = $state.raw<Record<string, LoginTestResult>>({});

  /** The open form's target or account was changed or deleted in another window. */
  let formNote = $state<FormNote>(null);
  /** Picked targets that were deleted in another window, by name. */
  let gone = $state('');

  const picked = $derived(cfg.targets.map((rt) => ({ rt, t: targets.find((t) => t.id === rt.target_id) })).filter((x): x is { rt: typeof x.rt; t: SecurityTarget } => !!x.t));
  const final = $derived(runConfig(cfg, targets, reposFromTargets));
  const block = $derived(loading ? 'Loading targets…' : startBlock(final, targets));
  const lines = $derived(outwardLines(final, targets));
  const formProblem = $derived(targetForm ? targetProblem(targetForm) : profileForm ? profileProblem(profileForm.draft) : null);

  let loadReqId = 0;
  async function load(): Promise<void> {
    const reqId = ++loadReqId;
    followSeq++;
    loading = true;
    error = '';
    try {
      const next = await listSecurityTargets(workspaceId);
      if (reqId !== loadReqId) return;
      targets = next;
      // A target deleted elsewhere leaves the set-up.
      const targetIdSet = new Set(next.map((t) => t.id));
      cfg.targets = cfg.targets.filter((rt) => targetIdSet.has(rt.target_id));
    } catch (e) {
      if (reqId === loadReqId) error = loadErrorText(e);
    } finally {
      if (reqId === loadReqId) loading = false;
      if (!loading && owed) void follow();
    }
  }
  onMount(() => void load());

  // Another window saved, confirmed, tested or deleted one: read again with no
  // loading state. Picks, typed text and the step stay; a change under an
  // action here waits for its end.
  let followSeq = 0;
  let owed = false;
  let actions = 0;
  useResourceSync({ kinds: ['security_target'], workspaceId: () => workspaceId, ignoreOwn: true, refetch: () => follow() });
  async function follow(): Promise<void> {
    owed = busy || loading;
    if (owed) return;
    const seq = ++followSeq;
    const acted = actions;
    let next: SecurityTarget[];
    try {
      next = await listSecurityTargets(workspaceId);
    } catch {
      return; // the list stays; the next change or Retry reads it
    }
    if (seq !== followSeq) return; // a newer read is on its way
    if (acted === actions) apply(next);
    else if (busy) owed = true;
    else await follow(); // begun before an action here: it would undo its result
  }
  function apply(next: SecurityTarget[]): void {
    const was = targets;
    targets = next;
    error = '';
    const lost = cfg.targets.filter((rt) => !next.some((t) => t.id === rt.target_id));
    if (lost.length) {
      gone = lost.map((rt) => was.find((t) => t.id === rt.target_id)?.name ?? 'A target').join(', ');
      cfg.targets = cfg.targets.filter((rt) => !lost.includes(rt));
    }
    if (targetForm?.id) {
      const id = targetForm.id;
      const saved = (list: SecurityTarget[]): TargetDraft | null => { const t = list.find((x) => x.id === id); return t ? targetDraft(t) : null; };
      const f = followDraft(targetForm, formNote, saved(was), saved(next));
      targetForm = f.draft;
      formNote = f.note;
    } else if (profileForm) {
      const { targetId, draft } = profileForm;
      const saved = (list: SecurityTarget[]): ProfileDraft | null => { const p = list.find((x) => x.id === targetId)?.profiles.find((x) => x.id === draft.id); return p ? profileDraft(p) : null; };
      const f = followDraft(draft, formNote, saved(was), saved(next));
      // Made again, an account needs its secret again.
      if (f.note === 'deleted') f.draft = { ...f.draft, has_secret: false, username_hint: null };
      if (!next.some((t) => t.id === targetId)) profileForm = null; // its target is gone, as `gone` says
      else if (f.draft !== draft) profileForm = { targetId, draft: f.draft };
      formNote = profileForm ? f.note : null;
    }
    // The addresses under review belong to the host as it was.
    const open = confirming?.target;
    const now = open && next.find((t) => t.id === open.id);
    if (open && (!now || isConfirmed(now) || now.base_url !== open.base_url || now.environment !== open.environment || now.unsafe_methods_ok !== open.unsafe_methods_ok)) confirming = null;
  }
  function showSaved(): void {
    const tf = targetForm;
    const pf = profileForm;
    if (tf) targetForm = targetDraft(targets.find((t) => t.id === tf.id));
    else if (pf) profileForm = { targetId: pf.targetId, draft: profileDraft(targets.find((t) => t.id === pf.targetId)?.profiles.find((p) => p.id === pf.draft.id)) };
    formNote = null;
  }

  const replace = (t: SecurityTarget): void => {
    targets = targets.some((x) => x.id === t.id) ? targets.map((x) => (x.id === t.id ? t : x)) : [...targets, t];
  };
  const isPicked = (id: string): boolean => cfg.targets.some((rt) => rt.target_id === id);
  function togglePick(t: SecurityTarget): void {
    gone = '';
    if (isPicked(t.id)) cfg.targets = cfg.targets.filter((rt) => rt.target_id !== t.id);
    else {
      const primary = t.profiles.find((p) => p.role === 'primary')?.id ?? null;
      const secondary = t.profiles.find((p) => p.role === 'secondary')?.id ?? null;
      cfg.targets = [...cfg.targets, { target_id: t.id, primary, secondary }];
    }
  }
  function toggle<T extends string>(list: T[], key: T): T[] {
    return list.includes(key) ? list.filter((k) => k !== key) : [...list, key];
  }

  /** Runs a daemon action; a failure stays on screen at `at` until the next action. */
  async function act(at: string, what: string, fn: () => Promise<void>): Promise<void> {
    busy = true;
    actions++;
    failure = null;
    try {
      await fn();
    } catch (e) {
      failure = { at, text: `${what}: ${loadErrorText(e).replace(/^(invalid|conflict|not found):\s*/i, '')}` };
    } finally {
      busy = false;
      if (owed) void follow();
    }
  }
  function editTarget(t?: SecurityTarget): void {
    failure = null;
    formNote = null;
    targetForm = targetDraft(t);
  }
  function editProfile(targetId: string, draft: ProfileDraft): void {
    failure = null;
    formNote = null;
    profileForm = { targetId, draft };
  }

  const saveTarget = (d: TargetDraft): Promise<void> =>
    act('target-form', 'Couldn’t save the target', async () => {
      const req = targetUpsert(d);
      const t = d.id ? await updateSecurityTarget(d.id, req) : await createSecurityTarget(workspaceId, req);
      replace(t);
      if (!d.id) togglePick(t);
      targetForm = null;
      formNote = null;
    });

  async function removeTarget(t: SecurityTarget): Promise<void> {
    const ok = await confirmer.ask(`Delete ${t.name} and its accounts? The saved passwords and tokens are removed from the Keychain.`, { title: 'Delete target?' });
    if (!ok) return;
    await act(`target:${t.id}`, 'Couldn’t delete the target', async () => {
      await deleteSecurityTarget(t.id);
      targets = targets.filter((x) => x.id !== t.id);
      cfg.targets = cfg.targets.filter((rt) => rt.target_id !== t.id);
    });
  }

  const review = (t: SecurityTarget): Promise<void> =>
    act(`target:${t.id}`, 'Couldn’t resolve the host', async () => {
      const res = await resolveSecurityTarget(t.id);
      confirming = { target: t, res, allowPrivate: false, typed: '' };
    });

  const confirmTarget = (c: NonNullable<typeof confirming>): Promise<void> =>
    act(`target:${c.target.id}`, 'Couldn’t confirm the target', async () => {
      const typed_host = c.target.environment === 'production' ? c.typed.trim() : null;
      replace(await confirmSecurityTarget(c.target.id, { addresses: c.res.addresses, allow_private: c.allowPrivate, acknowledged: true, typed_host }));
      confirming = null;
      toasts.success(`${c.target.name} confirmed`, `Requests may go to ${c.res.addresses.join(', ')} for 30 days.`);
    });

  const saveProfile = (targetId: string, d: ProfileDraft): Promise<void> =>
    act(`profile-form:${targetId}`, 'Couldn’t save the account', async () => {
      const req = profileUpsert(d);
      const p = d.id ? await updateSecurityProfile(d.id, req) : await createSecurityProfile(targetId, req);
      const t = targets.find((x) => x.id === targetId);
      if (t) replace({ ...t, profiles: t.profiles.some((x) => x.id === p.id) ? t.profiles.map((x) => (x.id === p.id ? p : x)) : [...t.profiles, p] });
      const rt = cfg.targets.find((x) => x.target_id === targetId);
      if (rt && !d.id) rt[p.role] ??= p.id;
      profileForm = null;
      formNote = null;
    });

  async function removeProfile(t: SecurityTarget, id: string, name: string): Promise<void> {
    if (!(await confirmer.ask(`Delete the account ${name}? Its secret is removed from the Keychain.`, { title: 'Delete account?' }))) return;
    await act(`profile:${id}`, 'Couldn’t delete the account', async () => {
      await deleteSecurityProfile(id);
      replace({ ...t, profiles: t.profiles.filter((p) => p.id !== id) });
      for (const rt of cfg.targets) {
        if (rt.primary === id) rt.primary = null;
        if (rt.secondary === id) rt.secondary = null;
      }
    });
  }

  const testLogin = (t: SecurityTarget, id: string): Promise<void> =>
    act(`profile:${id}`, 'Couldn’t test the login', async () => {
      const r = await testSecurityProfile(id);
      tests = { ...tests, [id]: r };
      // The daemon recorded the attempt on the profile: reflect it so the gate sees a failure.
      replace({ ...t, profiles: t.profiles.map((p) => (p.id === id ? { ...p, last_login: { at: new Date().toISOString(), ok: r.ok, status: r.status, detail: r.detail } } : p)) });
    });

  function expIso(exp: number | null | undefined): string | false {
    if (typeof exp !== 'number' || !Number.isFinite(exp)) return false;
    const dt = new Date(exp * 1000);
    return Number.isNaN(dt.getTime()) ? false : `expires ${dt.toISOString()}`;
  }
  function testLine(r: LoginTestResult): string {
    return r.ok
      ? [`Logged in (${r.status ?? '—'})`, r.token_found_in && `token in ${r.token_found_in}`, r.token_kind, r.length && `${r.length} chars`, r.jwt && `alg ${r.jwt.alg}`, expIso(r.jwt?.exp)]
          .filter(Boolean).join(' · ')
      : `Login failed${r.status ? ` (${r.status})` : ''}${r.detail ? `: ${r.detail}` : ''}`;
  }

  function start(): void {
    if (block) return;
    onstart(final);
  }
</script>

{#snippet fail(at: string)}
  {#if failure?.at === at}<p class="srs-err" dir="auto" use:announceShown={{ text: failure.text, assertive: true }} data-testid="srs-error">{failure.text}</p>{/if}
{/snippet}

{#snippet elsewhere(what: string)}
  {#if formNote === 'deleted'}
    <Notice title="{what} was deleted elsewhere" testid="saved-elsewhere">Your edits are kept. Add it again, or cancel.</Notice>
  {:else if formNote}
    <Notice title="{what} was changed elsewhere" testid="saved-elsewhere" action={{ label: 'Show saved version', onclick: showSaved, disabled: busy }}>
      Your edits are kept. Showing the saved version discards them.
    </Notice>
  {/if}
{/snippet}

<Modal title="Set up security review" width={680} height={620} {onclose} dismissable={!busy}>
  <ol class="srs-steps" aria-label="Steps">
    {#each STEPS as s, i (s)}
      <li><button type="button" class="srs-step" aria-current={i === step ? 'step' : undefined} onclick={() => (step = i)} data-testid="srs-step-{i}">{i + 1}. {s}</button></li>
    {/each}
  </ol>

  <div class="srs" data-testid="security-review-setup">
    {#if gone}<Notice tone="warn" title="{gone}: deleted elsewhere" testid="srs-gone">No longer part of this review.</Notice>{/if}
    {#if step === 0}
      <fieldset class="srs-group">
        <legend>Checks</legend>
        {#each CHECKS as c (c.key)}
          <label class="srs-check">
            <input type="checkbox" checked={cfg.checks.includes(c.key)} onchange={() => (cfg.checks = toggle(cfg.checks, c.key))} data-testid="srs-check-{c.key}" />
            {c.label}{#if c.live}<span class="srs-dim">{' · '}needs a target</span>{/if}
          </label>
        {/each}
      </fieldset>
      <fieldset class="srs-group">
        <legend>Agent pentest lanes <span class="srs-dim">(with targets)</span></legend>
        {#each LANES as l (l.key)}
          <label class="srs-check">
            <input type="checkbox" checked={cfg.lanes.includes(l.key)} onchange={() => (cfg.lanes = toggle(cfg.lanes, l.key))} />
            {l.label}{#if l.off}<span class="srs-dim">{' · '}state-changing, needs unsafe methods</span>{/if}
          </label>
        {/each}
      </fieldset>
      <fieldset class="srs-group">
        <legend>Source to scan</legend>
        <label class="srs-check"><input type="radio" name="srs-repos" checked={!reposFromTargets} onchange={() => (reposFromTargets = false)} /> This folder</label>
        <label class="srs-check"><input type="radio" name="srs-repos" checked={reposFromTargets} onchange={() => (reposFromTargets = true)} /> The targets’ repositories</label>
      </fieldset>
      <fieldset class="srs-group">
        <legend>After the review</legend>
        <label class="srs-check"><input type="radio" name="srs-fix" checked={!cfg.fix} onchange={() => (cfg.fix = false)} /> Report only</label>
        <label class="srs-check"><input type="radio" name="srs-fix" checked={cfg.fix} onchange={() => (cfg.fix = true)} /> Fix confirmed findings</label>
      </fieldset>
    {:else if step === 1}
      <LoadState what="security targets" {loading} {error} empty={targets.length === 0 && !targetForm} onretry={() => void load()}>
        {#snippet emptyView()}
          <EmptyState title="No targets yet" body="A target is a base URL you own and the repository it runs. Nothing is sent until you confirm it." actionLabel="Add target" onaction={() => editTarget()} />
        {/snippet}
        <ul class="srs-list" aria-label="Targets">
          {#each targets as t (t.id)}
            <li class="srs-row" data-testid="srs-target-{t.id}">
              <label class="srs-check srs-grow">
                <input type="checkbox" checked={isPicked(t.id)} onchange={() => togglePick(t)} aria-label="Include {t.name}" />
                <span class="srs-name">{t.name}</span>
                <span class="srs-dim mono ellipsis" title={t.base_url}>{t.base_url}</span>
              </label>
              <FlowBadge meta={targetState(t)} testid="srs-target-state-{t.id}" />
              {#if !isConfirmed(t)}
                <button type="button" class="btn small" disabled={busy} onclick={() => void review(t)} data-testid="srs-review-{t.id}">Review and confirm</button>
              {/if}
              <button type="button" class="btn small ghost" disabled={busy} onclick={() => editTarget(t)}>Edit</button>
              <button type="button" class="btn small ghost" disabled={busy} onclick={() => void removeTarget(t)}>Delete</button>
            </li>
            {#if confirming?.target.id !== t.id}{@render fail(`target:${t.id}`)}{/if}
            {#if confirming?.target.id === t.id}
              {@const c = confirming}
              <li class="srs-panel" data-testid="srs-confirm-panel">
                <!-- A private host's refusal is lifted by allowing private addresses below. -->
                <p><strong>{hostOf(t.base_url)}</strong> resolves to <span class="mono">{c.res.addresses.join(', ')}</span>. Confirming lets this review send {methodsLabel(t)} requests there, at {t.rate_rps} req/s, for 30 days; any other address is refused.</p>
                {#if c.res.private}
                  <label class="srs-check"><input type="checkbox" bind:checked={c.allowPrivate} /> These are private (VPN / office) addresses; allow them</label>
                {/if}
                {#if t.environment === 'production'}
                  <label class="srs-field">
                    <span>Production: type <span class="mono">{hostOf(t.base_url)}</span> to confirm (safe methods, 1 req/s, no Nuclei/ZAP)</span>
                    <input class="input" dir="ltr" bind:value={c.typed} autocomplete="off" />
                  </label>
                {/if}
                <div class="srs-actions">
                  <button type="button" class="btn small ghost" onclick={() => (confirming = null)}>Cancel</button>
                  <button type="button" class="btn small primary" data-testid="srs-confirm"
                    disabled={busy || (c.res.private && !c.allowPrivate) || !typedHostOk(t, c.typed)}
                    onclick={() => void confirmTarget(c)}>Confirm {hostOf(t.base_url)}</button>
                </div>
                {@render fail(`target:${t.id}`)}
              </li>
            {/if}
          {/each}
        </ul>
      </LoadState>
      {#if targetForm}
        {@const d = targetForm}
        <form class="srs-panel" data-testid="srs-target-form" onsubmit={(e) => { e.preventDefault(); if (!formProblem) void saveTarget(d); }}>
          {@render elsewhere('This target')}
          <div class="srs-grid">
            <label class="srs-field"><span>Name</span><input class="input" dir="auto" bind:value={d.name} placeholder="svc-gateway" /></label>
            <label class="srs-field"><span>Base URL</span><input class="input" dir="ltr" bind:value={d.base_url} placeholder="https://api.example.com" /></label>
            <label class="srs-field"><span>Environment</span>
              <select class="input" bind:value={d.environment}>
                <option value="local">Local</option><option value="staging">Staging</option><option value="production">Production</option>
              </select>
            </label>
            <label class="srs-field"><span>Requests per second</span>
              {#if d.environment === 'production'}<input class="input" dir="ltr" value="1" disabled />{:else}<input class="input" type="number" min="1" max="20" bind:value={d.rate_rps} />{/if}
            </label>
          </div>
          <div class="srs-field"><span>Repository<span class="srs-dim">{' · '}a folder in any of your workspaces</span></span>
            <PathField bind:value={d.repo_path} start={root}><input class="input" dir="ltr" list="srs-repo-folders" bind:value={d.repo_path} aria-label="Repository folder" placeholder={root ? `${root}/…` : ''} /></PathField>
            <datalist id="srs-repo-folders">{#each folders as f (f)}<option value={f}></option>{/each}</datalist>
          </div>
          {#if d.environment === 'production'}
            <p class="srs-dim" data-testid="srs-production-rule">Production: GET, HEAD and OPTIONS only, at 1 req/s, no Nuclei or ZAP. You confirm it by typing its host name.</p>
          {:else}
            <label class="srs-check srs-warn">
              <input type="checkbox" bind:checked={d.unsafe_methods_ok} /> Allow state-changing requests (POST, PUT, PATCH, DELETE): agents may change data on this host
            </label>
          {/if}
          <div class="srs-grid">
            <label class="srs-field"><span>Never request (one glob per line)</span><textarea class="input" rows="3" dir="ltr" bind:value={d.path_excludes}></textarea></label>
            <label class="srs-field"><span>Expected by design (e.g. HEAD 405 session guard)</span><textarea class="input" rows="3" dir="ltr" bind:value={d.expected}></textarea></label>
          </div>
          {#if formProblem}<p class="srs-dim">{formProblem}</p>{/if}
          {@render fail('target-form')}
          <div class="srs-actions">
            <button type="button" class="btn small ghost" onclick={() => { targetForm = null; formNote = null; failure = null; }}>Cancel</button>
            <button type="submit" class="btn small primary" disabled={busy || !!formProblem} data-testid="srs-target-save">{d.id ? 'Save (needs confirming again)' : 'Add target'}</button>
          </div>
        </form>
      {:else if targets.length > 0}
        <button type="button" class="btn small srs-add" onclick={() => editTarget()} data-testid="srs-add-target">Add target</button>
      {/if}
    {:else if step === 2}
      {#if picked.length === 0}
        <EmptyState title="No targets picked" body="Accounts belong to a target. Pick or add one first, or run a static review without accounts." actionLabel="Pick targets" onaction={() => (step = 1)} />
      {/if}
      {#each picked as { rt, t } (t.id)}
        <section class="srs-group" aria-label="{t.name} accounts">
          <h4>{t.name} <span class="srs-dim mono">{t.base_url}</span></h4>
          <div class="srs-grid">
            <label class="srs-field"><span>Main account</span>
              <select class="input" bind:value={rt.primary} data-testid="srs-primary-{t.id}">
                <option value={null}>None (unauthenticated)</option>
                {#each t.profiles as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
              </select>
            </label>
            <label class="srs-field"><span>Second account (cross-account checks)</span>
              <select class="input" bind:value={rt.secondary}>
                <option value={null}>None</option>
                {#each t.profiles as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
              </select>
            </label>
          </div>
          <ul class="srs-list">
            {#each t.profiles as p (p.id)}
              <li class="srs-row" data-testid="srs-profile-{p.id}">
                <span class="srs-name srs-grow">{p.name} <span class="srs-dim">{p.kind === 'login' ? 'login' : 'static token'}{p.username_hint ? ` · ${p.username_hint}` : ''}</span></span>
                <FlowBadge meta={profileState(p)} testid="srs-profile-state-{p.id}" />
                {#if p.kind === 'login'}<button type="button" class="btn small" disabled={busy || !isConfirmed(t)} title={isConfirmed(t) ? 'Log in once and show what came back' : 'Confirm the target first'} onclick={() => void testLogin(t, p.id)}>Test login</button>{/if}
                <button type="button" class="btn small ghost" disabled={busy} onclick={() => editProfile(t.id, profileDraft(p))}>Edit</button>
                <button type="button" class="btn small ghost" disabled={busy} onclick={() => void removeProfile(t, p.id, p.name)}>Delete</button>
              </li>
              {@render fail(`profile:${p.id}`)}
              {#if tests[p.id]}<li class="srs-dim" data-testid="srs-test-{p.id}">{testLine(tests[p.id])}</li>{/if}
            {/each}
          </ul>
          {#if profileForm?.targetId === t.id}
            {@const d = profileForm.draft}
            <form class="srs-panel" data-testid="srs-profile-form" onsubmit={(e) => { e.preventDefault(); if (!formProblem) void saveProfile(t.id, d); }}>
              {#if !targetForm}{@render elsewhere('This account')}{/if}
              <div class="srs-grid">
                <label class="srs-field"><span>Name</span><input class="input" dir="auto" bind:value={d.name} placeholder="alice" /></label>
                <label class="srs-field"><span>Kind</span>
                  <select class="input" bind:value={d.kind}><option value="login">Login request</option><option value="static">Static token or header</option></select>
                </label>
                <label class="srs-field"><span>Role</span>
                  <select class="input" bind:value={d.role}><option value="primary">Main</option><option value="secondary">Second (cross-account)</option></select>
                </label>
              </div>
              {#if d.kind === 'login'}
                <div class="srs-grid">
                  <label class="srs-field srs-method"><span>Method</span><input class="input" dir="ltr" bind:value={d.method} /></label>
                  <label class="srs-field"><span>Login path</span><input class="input" dir="ltr" bind:value={d.path} placeholder={'/v1/{{tenant}}/login'} /></label>
                  <label class="srs-field"><span>Body type</span>
                    <select class="input" bind:value={d.content_type}><option value="application/json">JSON</option><option value="application/x-www-form-urlencoded">Form</option></select>
                  </label>
                </div>
                <label class="srs-field"><span>Body ({'{{username}}'} and {'{{password}}'} are filled in by Otto)</span><textarea class="input mono grow" style:--min-rows={3} dir="ltr" bind:value={d.body_template}></textarea></label>
                <div class="srs-grid">
                  <label class="srs-field"><span>Other values (name=value per line)</span><textarea class="input grow" style:--min-rows={3} dir="ltr" bind:value={d.vars}></textarea></label>
                  <label class="srs-field"><span>Token comes back in</span>
                    <select class="input" bind:value={d.extract_from}><option value="json">JSON body</option><option value="header">Header</option><option value="cookie">Cookie</option></select>
                    <input class="input" dir="ltr" bind:value={d.extract_name} aria-label="JSON path, header or cookie name" placeholder="$.data.token" />
                  </label>
                </div>
                <div class="srs-grid">
                  <label class="srs-field"><span>Username{d.has_secret && d.username_hint ? ` (saved: ${d.username_hint})` : ''}</span>
                    <input class="input" dir="ltr" autocomplete="off" bind:value={d.username} placeholder={d.has_secret ? 'Leave empty to keep' : ''} data-testid="srs-username" />
                  </label>
                  <label class="srs-field"><span>Password</span>
                    <input class="input" type="password" dir="ltr" autocomplete="new-password" bind:value={d.password} placeholder={d.has_secret ? 'Saved · type to replace' : ''} data-testid="srs-password" />
                  </label>
                </div>
              {:else}
                <label class="srs-field"><span>Token or header value</span>
                  <input class="input" type="password" dir="ltr" autocomplete="new-password" bind:value={d.value} placeholder={d.has_secret ? 'Saved · type to replace' : ''} data-testid="srs-secret-value" />
                </label>
              {/if}
              <div class="srs-grid">
                <label class="srs-field"><span>Send it as</span>
                  <select class="input" bind:value={d.inject_as}><option value="bearer">Authorization: Bearer</option><option value="header">Header</option><option value="cookie">Cookie</option></select>
                </label>
                {#if d.inject_as !== 'bearer'}
                  <label class="srs-field"><span>{d.inject_as === 'header' ? 'Header' : 'Cookie'} name</span><input class="input" dir="ltr" bind:value={d.inject_name} placeholder="x-auth-token" /></label>
                {/if}
              </div>
              <p class="srs-dim">Kept in the macOS Keychain. Agents see the account’s name only; Otto adds the credential to each request.</p>
              {#if formProblem}<p class="srs-dim">{formProblem}</p>{/if}
              {@render fail(`profile-form:${t.id}`)}
              <div class="srs-actions">
                <button type="button" class="btn small ghost" onclick={() => { profileForm = null; formNote = null; failure = null; }}>Cancel</button>
                <button type="submit" class="btn small primary" disabled={busy || !!formProblem} data-testid="srs-profile-save">{d.id ? 'Save account' : 'Add account'}</button>
              </div>
            </form>
          {:else}
            <button type="button" class="btn small srs-add" onclick={() => editProfile(t.id, profileDraft(null, t.profiles.some((p) => p.role === 'primary') ? 'secondary' : 'primary'))}>Add account</button>
          {/if}
        </section>
      {/each}
    {:else}
      <section class="srs-group" data-testid="srs-summary">
        <h4>What will be sent where</h4>
        {#if lines.length}
          <ul class="srs-out">{#each lines as l (l)}<li class="mono">{l}</li>{/each}</ul>
          <p class="srs-dim">Every request carries <span class="mono">X-Otto-Security-Review</span> and goes through Otto’s scope guard; agents never see passwords or tokens.</p>
        {:else}
          <p>Nothing: a static review of the source only.</p>
        {/if}
        <p>Checks: {final.checks.map((k) => CHECKS.find((c) => c.key === k)?.label ?? k).join(', ') || 'none'}</p>
        {#if final.lanes.length}<p>Agent lanes: {final.lanes.map((k) => LANES.find((l) => l.key === k)?.label ?? k).join(', ')}</p>{/if}
        <p>{final.fix ? 'Confirmed findings go to the fix loop.' : 'Report only: nothing in the code changes.'}</p>
      </section>
      {#if block}<p class="srs-err" data-testid="srs-block">{block}</p>{/if}
    {/if}
  </div>

  {#snippet footer()}
    <button type="button" class="btn" disabled={step === 0} onclick={() => (step -= 1)}>Back</button>
    {#if step < STEPS.length - 1}
      <button type="button" class="btn primary" onclick={() => (step += 1)} data-testid="srs-next">Next</button>
    {:else}
      <button type="button" class="btn primary" disabled={!!block || busy} title={block ?? ''} onclick={start} data-testid="srs-start">{doneLabel}</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .srs-steps {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin: 0 0 10px;
    padding: 0;
    list-style: none;
  }
  .srs-step {
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .srs-step[aria-current='step'] {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .srs {
    display: flex;
    flex-direction: column;
    gap: 10px;
    font-size: var(--fs-s);
  }
  .srs p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .srs-group {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .srs-group legend,
  .srs-group h4 {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .srs-check {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .srs-warn {
    color: var(--warning);
  }
  .srs-dim {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .srs-err {
    color: var(--danger);
  }
  .srs-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .srs-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .srs-grow {
    flex: 1;
    min-inline-size: 0;
  }
  .srs-name {
    font-weight: 500;
  }
  .srs-panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-m);
    background: var(--surface);
    list-style: none;
  }
  .srs-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 8px;
  }
  .srs-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .srs-add {
    align-self: flex-start;
  }
  .srs-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .srs-out {
    margin: 0;
    padding-inline-start: 16px;
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  @media (max-width: 1024px) {
    .srs input,
    .srs select,
    .srs textarea {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
  /* Phone: 44 px finger targets (the owner sets reviews up from his phone). */
  @media (pointer: coarse) {
    .srs input:not([type='checkbox']):not([type='radio']),
    .srs select,
    .srs :global(.btn) {
      min-block-size: 44px;
    }
  }
</style>
