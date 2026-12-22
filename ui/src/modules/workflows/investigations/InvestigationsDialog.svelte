<script module lang="ts">
  import { getDateTimeFormat } from '../../../lib/intlCache';
  const INV_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
  const fmtInvTime = (t: string | number): string => {
    if (typeof t === 'number' && !Number.isFinite(t)) return '';
    const d = new Date(t);
    return Number.isNaN(d.getTime()) ? String(t) : INV_FULL_FMT.format(d);
  };
</script>

<script lang="ts">
  // Saved investigations (X5) and their handoff (X6), local to this person and
  // workspace. Evidence is only what the person adds here, explicitly; an
  // observation is frozen when added, a live link points back into Otto, a
  // hypothesis stays editable and attributed. The handoff is previewed for its
  // audience and only ever copied — nothing is posted, shared or sent.
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyText } from '../../../lib/clipboard';
  import { newId } from '../../../lib/id';
  import { router } from '../../../lib/router.svelte';
  import { taskTargets } from '../../../lib/taskTargets.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { loadInvestigations, saveInvestigations } from './investigations.svelte';
  import {
    AUDIENCES, ENVIRONMENTS, EVIDENCE_KINDS, RELATED_KINDS, addEvidence, defaultSummary, handoffText, isOutward, missingLink,
    newInvestigation, outsideRange, permitted, withheld,
    type Audience, type Env, type EvidenceKind, type Investigation, type RelatedKind,
  } from './investigationModel.ts';
  import { JOIN_FIELDS, SCOPE_FIELDS, checkScope, defaultsFrom, joinReport, pinConnection, scopeLine, scopeOf, type Scope } from './scope.ts';

  interface Props { userId: string; workspaceId: string; onclose: () => void }
  let { userId, workspaceId, onclose }: Props = $props();

  let list = $state.raw<Investigation[]>([]);
  let loaded = false;
  $effect.pre(() => { if (!loaded) { loaded = true; list = loadInvestigations(userId, workspaceId); } });
  let view = $state<'list' | 'detail' | 'handoff'>('list');
  let currentId = $state('');
  const current = $derived(list.find((i) => i.id === currentId) ?? null);
  let message = $state('');
  /** The one in-dialog result line. Each action replaces it (toasts stacked
   *  over the form and Prepare handoff on a phone). Errors stay inline. */
  let notice = $state('');
  // Feedback belongs to what produced it: moving to another view or
  // investigation starts without it.
  $effect(() => { void view; void currentId; notice = ''; });

  const inScope = () => ws.currentId === workspaceId && auth.me?.id === userId;
  function commit(next: Investigation): void {
    if (!inScope()) { message = 'This investigation belongs to another workspace. Switch back to it to edit.'; return; }
    list = list.some((i) => i.id === next.id) ? list.map((i) => (i.id === next.id ? next : i)) : [next, ...list];
    saveInvestigations(userId, workspaceId, list);
  }
  const touch = (inv: Investigation, patch: Partial<Investigation>) => commit({ ...inv, ...patch, updatedAt: Date.now() });

  // --- new investigation ----------------------------------------------------
  function localInput(t: number): string {
    const base = new Date(t);
    if (Number.isNaN(base.getTime())) return '';
    const d = new Date(t - base.getTimezoneOffset() * 60_000);
    return Number.isNaN(d.getTime()) ? '' : d.toISOString().slice(0, 16);
  }
  let nq = $state('');
  let nenv = $state<Env>('staging');
  let nfrom = $state(localInput(Date.now() - 24 * 3600_000));
  let nto = $state(localInput(Date.now()));
  // An untouched "To" means "now": take the minute of creation, not of opening
  // the dialog, or evidence added a minute later reads as outside the range.
  let ntoTouched = false;
  function create(): void {
    message = '';
    if (!nq.trim()) { message = 'Write the question you are investigating.'; return; }
    const to = ntoTouched ? nto : localInput(Date.now());
    if (Date.parse(nfrom) > Date.parse(to)) { message = 'The time range ends before it starts.'; return; }
    const inv = newInvestigation(newId(), nq, nenv, nfrom, to, Date.now());
    commit(inv);
    nq = '';
    nto = to; ntoTouched = false;
    currentId = inv.id;
    // Evidence defaults (time, environment, cues) belong to this investigation, now.
    resetEvidence(inv);
    view = 'detail';
  }

  // --- evidence --------------------------------------------------------------
  let ekind = $state<EvidenceKind>('ci');
  let emode = $state<'observation' | 'live'>('observation');
  let esource = $state('');
  let eenv = $state<Env>('staging');
  let eat = $state(localInput(Date.now()));
  let eexcerpt = $state('');
  let eroute = $state('');
  let erestricted = $state(false);
  let ewarn = $state('');
  let escope = $state<Scope>({});
  function resetEvidence(inv: Investigation): void {
    esource = ''; eexcerpt = ''; eroute = ''; eenv = inv.environment; eat = localInput(Date.now());
    erestricted = inv.environment === 'prod';
    escope = defaultsFrom(inv.connection);
  }
  function useOpenBuild(): void {
    const b = taskTargets.ci?.(workspaceId) ?? null;
    if (!b) { ewarn = 'No CI build is open in this workspace. Open the build in CI/CD first.'; return; }
    ekind = 'ci'; emode = 'live'; esource = b.label; eroute = 'ci'; ewarn = '';
  }
  function add(inv: Investigation): void {
    ewarn = ''; notice = '';
    const scope = scopeOf(escope);
    const check = checkScope(inv, scope);
    if (!check.ok) { ewarn = check.error; return; }
    const res = addEvidence(inv, {
      kind: ekind, mode: emode, source: esource.trim(), environment: eenv, observedAt: eat,
      ...(emode === 'observation' ? { excerpt: eexcerpt } : { route: eroute.trim() }), restricted: erestricted,
      ...(scope ? { scope } : {}),
    }, newId(), Date.now());
    if (!res.ok) { ewarn = res.error; return; }
    commit(res.inv);
    notice = ['Added “' + esource.trim() + '”.', res.outside ? 'It is outside the time range and marked so.' : '', check.notes.length ? 'Kept apart: ' + check.notes.join(' ') : '']
      .filter(Boolean).join(' ');
    resetEvidence(res.inv);
  }

  // --- pinned connection (E4) ---------------------------------------------
  let connOpen = $state(false);
  let conn = $state<{ name: string; environment: Env; account: string; region: string; cluster: string; namespace: string }>({ name: '', environment: 'staging', account: '', region: '', cluster: '', namespace: '' });
  let connErr = $state('');
  function openConn(inv: Investigation): void {
    const c = inv.connection;
    conn = { name: c?.name ?? '', environment: inv.environment, account: c?.account ?? '', region: c?.region ?? '', cluster: c?.cluster ?? '', namespace: c?.namespace ?? '' };
    connErr = ''; connOpen = true;
  }
  function pin(inv: Investigation): void {
    notice = '';
    const res = pinConnection(inv, conn, Date.now());
    if (!res.ok) { connErr = res.error; return; }
    commit(res.inv);
    connOpen = false; connErr = '';
    escope = defaultsFrom(res.inv.connection);
    const n = res.invalidated.length;
    notice = 'Pinned to ' + (res.inv.connection?.name ?? '') + '.' + (n ? ' ' + n + (n === 1 ? ' item from the previous connection is' : ' items from the previous connection are') + ' now marked stale.' : '');
  }

  // --- related, hypotheses, questions -------------------------------------
  let rkind = $state<RelatedKind>('deployment');
  let rref = $state('');
  let rat = $state('');
  let htext = $state('');
  let hagent = $state('');
  let qtext = $state('');

  // --- delete -------------------------------------------------------------
  let confirmDelete = $state(false);
  function remove(inv: Investigation): void {
    if (!inScope()) return;
    list = list.filter((i) => i.id !== inv.id);
    saveInvestigations(userId, workspaceId, list);
    confirmDelete = false;
    view = 'list';
  }

  // --- handoff (X6) -----------------------------------------------------------
  let summary = $state('');
  let excluded = $state.raw<string[]>([]);
  let audience = $state<Audience>('workspace');
  let reconfirm = $state(false);
  const exSet = $derived(new Set(excluded));
  const text = $derived(current ? handoffText(current, summary, exSet, audience) : '');
  function startHandoff(inv: Investigation): void {
    summary = defaultSummary(inv);
    excluded = inv.evidence.filter((e) => e.restricted).map((e) => e.id);
    audience = 'workspace';
    reconfirm = false;
    view = 'handoff';
  }
  async function copyHandoff(): Promise<void> {
    notice = ''; message = '';
    if (await copyText(text)) notice = 'Handoff copied. ' + (isOutward(audience) ? 'Paste it where it belongs. Otto sent nothing.' : 'Nothing was sent.');
    else message = 'Couldn’t copy the handoff. Select the preview text and copy it instead.';
    reconfirm = false;
  }
  const when = fmtInvTime;
</script>

<Modal title={view === 'handoff' ? 'Prepare handoff' : 'Investigations'} width={760} onclose={onclose}>
  <div class="iv" data-testid="wf-inv">
    {#if message}<p class="iv-err" data-testid="wf-inv-error" use:announceShown={{ text: message, assertive: true }}>{message}</p>{/if}

    {#if view === 'list' || !current}
      <p class="iv-dim">Saved on this device for you, in this workspace only. Add evidence yourself; nothing is collected in the background.</p>
      <section class="iv-new" aria-labelledby="iv-new-h">
        <h3 id="iv-new-h">New investigation</h3>
        <label class="iv-f"><span>Question</span><input type="text" dir="auto" bind:value={nq} placeholder="Why did the Menu build start failing?" data-testid="wf-inv-question" /></label>
        <div class="iv-row">
          <label class="iv-f"><span>Environment</span>
            <select bind:value={nenv} data-testid="wf-inv-env">{#each ENVIRONMENTS as e (e)}<option value={e}>{e}</option>{/each}</select></label>
          <label class="iv-f"><span>From</span><input type="datetime-local" dir="ltr" bind:value={nfrom} /></label>
          <label class="iv-f"><span>To</span><input type="datetime-local" dir="ltr" bind:value={nto} oninput={() => (ntoTouched = true)} /></label>
        </div>
        <button type="button" class="btn primary" onclick={create} data-testid="wf-inv-create">Save investigation</button>
      </section>
      <ul class="iv-list" data-testid="wf-inv-list">
        {#each list as inv (inv.id)}
          <li><button type="button" class="iv-open" onclick={() => { currentId = inv.id; resetEvidence(inv); view = 'detail'; }}>
            <strong>{inv.question}</strong>
            <span class="iv-dim">{inv.environment} · {inv.evidence.length} evidence · updated {fmtInvTime(inv.updatedAt)}</span>
          </button></li>
        {:else}
          <li class="iv-dim">No saved investigations yet.</li>
        {/each}
      </ul>
    {:else if view === 'detail'}
      {@const inv = current}
      <button type="button" class="btn small ghost iv-back" onclick={() => (view = 'list')}><Icon name="arrow" size={12} /> All investigations</button>
      <h3 class="iv-q" data-testid="wf-inv-title">{inv.question}</h3>
      <p class="iv-dim">Environment <strong>{inv.environment}</strong> · {when(inv.from)} → {when(inv.to)}</p>

      <section aria-labelledby="iv-scope-h" data-testid="wf-inv-scope">
        <h3 id="iv-scope-h">Scope</h3>
        <div class="iv-line">
          {#if inv.connection}
            <span class="iv-tag">Pinned</span><strong data-testid="wf-inv-conn">{inv.connection.name}</strong>
            <span class="iv-dim">{inv.connection.environment}{scopeLine({ ...inv.connection, connection: undefined }) ? ' · ' + scopeLine({ ...inv.connection, connection: undefined }) : ''}</span>
          {:else}
            <span class="iv-dim">Not pinned to a connection. Pin one so evidence from another account, cluster or connection can’t slip in.</span>
          {/if}
          <span class="iv-grow"></span>
          {#if !connOpen}<button type="button" class="btn small" onclick={() => openConn(inv)} data-testid="wf-inv-conn-change">{inv.connection ? 'Change connection…' : 'Pin a connection…'}</button>{/if}
        </div>
        {#if connOpen}
          <div class="iv-row">
            <label class="iv-f iv-wide"><span>Connection</span><input type="text" dir="ltr" bind:value={conn.name} placeholder="staging-eks" data-testid="wf-inv-conn-name" /></label>
            <label class="iv-f"><span>Environment</span><select bind:value={conn.environment} data-testid="wf-inv-conn-env">{#each ENVIRONMENTS as e (e)}<option value={e}>{e}</option>{/each}</select></label>
          </div>
          <div class="iv-row">
            {#each SCOPE_FIELDS as k (k)}<label class="iv-f"><span class="iv-cap">{k}</span><input type="text" dir="ltr" bind:value={conn[k]} data-testid={'wf-inv-conn-' + k} /></label>{/each}
          </div>
          {#if connErr}<p class="iv-err" data-testid="wf-inv-conn-error" use:announceShown={{ text: connErr, assertive: true }}>{connErr}</p>{/if}
          <div class="iv-row"><span class="iv-grow"></span>
            <button type="button" class="btn" onclick={() => { connOpen = false; connErr = ''; }} data-testid="wf-inv-conn-cancel">Cancel</button>
            <button type="button" class="btn primary" onclick={() => pin(inv)} data-testid="wf-inv-conn-pin">Pin connection</button></div>
        {/if}
        {#if joinReport(inv).length}
          <ul class="iv-items" data-testid="wf-inv-joins">{#each joinReport(inv) as j (j)}<li class="iv-dim">{j}</li>{/each}</ul>
        {/if}
      </section>

      <section aria-labelledby="iv-ev-h">
        <h3 id="iv-ev-h">Evidence</h3>
        <ul class="iv-items" data-testid="wf-inv-evidence">
          {#each inv.evidence as e (e.id)}
            <li class="iv-item" data-mode={e.mode}>
              <div class="iv-line">
                <span class="iv-tag" class:live={e.mode === 'live'}>{e.mode === 'observation' ? 'Observation · frozen' : 'Live link'}</span>
                <strong>{e.source}</strong>
                <span class="iv-dim">{e.kind} · observed {when(e.observedAt)}{outsideRange(inv, e) ? ' · outside the time range' : ''}{e.restricted ? ' · restricted' : ''}</span>
                {#if e.staleFrom}<span class="iv-tag missing" data-testid="wf-inv-stale">Stale · from {e.staleFrom}</span>{/if}
                <span class="iv-grow"></span>
                {#if e.mode === 'live' && e.route}<button type="button" class="btn small" disabled={!!e.staleFrom} title={e.staleFrom ? 'Recorded on ' + e.staleFrom + ', not the pinned connection' : 'Open in Otto'} onclick={() => { onclose(); router.go(e.route!); }}>Open live</button>{/if}
                <button type="button" class="btn small ghost" aria-label={'Remove ' + e.source} title="Remove" onclick={() => touch(inv, { evidence: inv.evidence.filter((x) => x.id !== e.id) })}><Icon name="x" size={12} /></button>
              </div>
              {#if e.scope}<p class="iv-dim" dir="ltr" data-testid="wf-inv-cues">{scopeLine(e.scope)}</p>{/if}
              {#if e.excerpt}<pre class="iv-pre" dir="ltr">{e.excerpt}</pre>{/if}
              {#if e.mode === 'live'}<p class="iv-dim">May have changed since it was added.</p>{/if}
            </li>
          {:else}
            <li class="iv-dim">No evidence yet. Add what you looked at.</li>
          {/each}
        </ul>
        <details class="iv-add" data-testid="wf-inv-add-evidence">
          <summary>Add evidence</summary>
          <div class="iv-row">
            <label class="iv-f"><span>Kind</span><select bind:value={ekind}>{#each EVIDENCE_KINDS as k (k)}<option value={k}>{k === 'ci' ? 'CI build' : k === 'api' ? 'API response' : k}</option>{/each}</select></label>
            <label class="iv-f"><span>Type</span><select bind:value={emode} data-testid="wf-inv-ev-mode"><option value="observation">Observation (frozen excerpt)</option><option value="live">Live link into Otto</option></select></label>
            <label class="iv-f"><span>Environment</span><select bind:value={eenv} data-testid="wf-inv-ev-env">{#each ENVIRONMENTS as e (e)}<option value={e}>{e}</option>{/each}</select></label>
          </div>
          <div class="iv-row">
            <label class="iv-f iv-wide"><span>Source</span><input type="text" dir="auto" bind:value={esource} placeholder="Kitchen CI · Menu #5" data-testid="wf-inv-ev-source" /></label>
            <label class="iv-f"><span>Observed at</span><input type="datetime-local" dir="ltr" bind:value={eat} data-testid="wf-inv-ev-at" /></label>
          </div>
          {#if emode === 'observation'}
            <label class="iv-f"><span>Excerpt (paste only what matters)</span><textarea dir="ltr" class="grow" bind:value={eexcerpt} data-testid="wf-inv-ev-excerpt"></textarea></label>
          {:else}
            <label class="iv-f"><span>Otto page</span><input type="text" dir="ltr" bind:value={eroute} placeholder="ci" data-testid="wf-inv-ev-route" /></label>
          {/if}
          <details class="iv-add" data-testid="wf-inv-ev-scope">
            <summary>Scope cues (connection, account, region, cluster, namespace, deployment, revision)</summary>
            <div class="iv-row">
              <label class="iv-f"><span>Connection</span><input type="text" dir="ltr" bind:value={escope.connection} data-testid="wf-inv-ev-connection" /></label>
              {#each [...SCOPE_FIELDS, ...JOIN_FIELDS] as k (k)}<label class="iv-f"><span class="iv-cap">{k}</span><input type="text" dir="ltr" bind:value={escope[k]} data-testid={'wf-inv-ev-' + k} /></label>{/each}
            </div>
          </details>
          <label class="iv-check"><input type="checkbox" bind:checked={erestricted} data-testid="wf-inv-ev-restricted" /> Hide from restricted observers and anyone outside Otto</label>
          {#if ewarn}<p class="iv-err" data-testid="wf-inv-ev-error" use:announceShown={{ text: ewarn, assertive: true }}>{ewarn}</p>{/if}
          <div class="iv-row">
            <button type="button" class="btn" onclick={useOpenBuild} data-testid="wf-inv-use-build">Use the open CI build</button>
            <button type="button" class="btn primary" onclick={() => add(inv)} data-testid="wf-inv-ev-add">Add evidence</button>
          </div>
        </details>
      </section>

      <section aria-labelledby="iv-rel-h">
        <h3 id="iv-rel-h">Related</h3>
        <ul class="iv-items" data-testid="wf-inv-related">
          {#each inv.related as r (r.id)}
            <li class="iv-line">
              <span class="iv-tag" class:missing={missingLink(r)}>{missingLink(r) ? 'Missing link' : r.kind}</span>
              <span>{r.kind} {r.ref || '(no reference)'}</span>
              <span class="iv-dim">{r.sourceAt ? 'source time ' + when(r.sourceAt) : 'no source time'}</span>
              <span class="iv-grow"></span>
              <button type="button" class="btn small ghost" aria-label={'Remove ' + r.kind} title="Remove" onclick={() => touch(inv, { related: inv.related.filter((x) => x.id !== r.id) })}><Icon name="x" size={12} /></button>
            </li>
          {:else}<li class="iv-dim">Nothing linked yet.</li>{/each}
        </ul>
        <div class="iv-row">
          <label class="iv-f"><span>Kind</span><select bind:value={rkind}>{#each RELATED_KINDS as k (k)}<option value={k}>{k}</option>{/each}</select></label>
          <label class="iv-f iv-wide"><span>Reference</span><input type="text" dir="ltr" bind:value={rref} placeholder="commit sha, PAY-12, deploy id" data-testid="wf-inv-rel-ref" /></label>
          <label class="iv-f"><span>Source time</span><input type="datetime-local" dir="ltr" bind:value={rat} data-testid="wf-inv-rel-at" /></label>
          <button type="button" class="btn" data-testid="wf-inv-rel-add" onclick={() => { touch(inv, { related: [...inv.related, { id: newId(), kind: rkind, ref: rref.trim().slice(0, 200), sourceAt: rat || null, note: '' }] }); rref = ''; rat = ''; }}>Link</button>
        </div>
      </section>

      <section aria-labelledby="iv-hyp-h">
        <h3 id="iv-hyp-h">Hypotheses</h3>
        <ul class="iv-items" data-testid="wf-inv-hypotheses">
          {#each inv.hypotheses as h (h.id)}
            <li class="iv-line">
              <span class="iv-tag hyp">Hypothesis</span>
              <span>{h.text}</span>
              <span class="iv-dim">{h.author.kind === 'agent' ? 'Agent suggestion · ' + h.author.name : 'You'}</span>
              <span class="iv-grow"></span>
              <select aria-label="Status" value={h.status} onchange={(e) => touch(inv, { hypotheses: inv.hypotheses.map((x) => (x.id === h.id ? { ...x, status: e.currentTarget.value as typeof h.status } : x)) })}>
                <option value="open">open</option><option value="supported">supported</option><option value="rejected">rejected</option>
              </select>
              <button type="button" class="btn small ghost" aria-label="Remove hypothesis" title="Remove" onclick={() => touch(inv, { hypotheses: inv.hypotheses.filter((x) => x.id !== h.id) })}><Icon name="x" size={12} /></button>
            </li>
          {:else}<li class="iv-dim">No hypotheses yet.</li>{/each}
        </ul>
        <div class="iv-row">
          <label class="iv-f iv-wide"><span>Hypothesis</span><input type="text" dir="auto" bind:value={htext} data-testid="wf-inv-hyp-text" /></label>
          <label class="iv-f"><span>From an agent (name)</span><input type="text" dir="auto" bind:value={hagent} placeholder="leave empty if yours" data-testid="wf-inv-hyp-agent" /></label>
          <button type="button" class="btn" data-testid="wf-inv-hyp-add" disabled={!htext.trim()} onclick={() => { touch(inv, { hypotheses: [...inv.hypotheses, { id: newId(), text: htext.trim().slice(0, 600), author: hagent.trim() ? { kind: 'agent', name: hagent.trim().slice(0, 80) } : { kind: 'person' }, status: 'open' }] }); htext = ''; hagent = ''; }}>Add</button>
        </div>
      </section>

      <section aria-labelledby="iv-q-h">
        <h3 id="iv-q-h">Unanswered questions</h3>
        <ul class="iv-items">
          {#each inv.questions as q, i (i)}
            <li class="iv-line"><span>{q}</span><span class="iv-grow"></span>
              <button type="button" class="btn small ghost" aria-label="Remove question" title="Remove" onclick={() => touch(inv, { questions: inv.questions.filter((_, j) => j !== i) })}><Icon name="x" size={12} /></button></li>
          {/each}
        </ul>
        <div class="iv-row">
          <label class="iv-f iv-wide"><span>Question</span><input type="text" dir="auto" bind:value={qtext} data-testid="wf-inv-open-q" /></label>
          <button type="button" class="btn" disabled={!qtext.trim()} onclick={() => { touch(inv, { questions: [...inv.questions, qtext.trim().slice(0, 600)] }); qtext = ''; }}>Add</button>
        </div>
      </section>
    {:else}
      {@const inv = current}
      {@const hidden = withheld(inv, exSet, audience)}
      <p class="iv-dim">Edit the summary, choose what to include and who it is for. The preview is exactly what they get. Otto sends nothing — you copy it.</p>
      <label class="iv-f"><span>Summary</span><textarea dir="auto" class="grow" style:--min-rows={5} bind:value={summary} data-testid="wf-inv-summary"></textarea></label>
      <fieldset class="iv-fs">
        <legend>Audience</legend>
        {#each AUDIENCES as a (a.id)}
          <label class="iv-check"><input type="radio" name="iv-aud" value={a.id} bind:group={audience} onchange={() => (reconfirm = false)} data-testid={'wf-inv-aud-' + a.id} /> {a.label}</label>
        {/each}
      </fieldset>
      <section aria-labelledby="iv-inc-h">
        <h3 id="iv-inc-h">Include</h3>
        <ul class="iv-items">
          {#each inv.evidence as e (e.id)}
            <li><label class="iv-check"><input type="checkbox" checked={!exSet.has(e.id)} onchange={(ev) => { excluded = ev.currentTarget.checked ? excluded.filter((x) => x !== e.id) : [...excluded, e.id]; }} />
              {e.mode === 'observation' ? 'Observation' : 'Live link'} · {e.source}{e.restricted ? ' (restricted)' : ''}</label></li>
          {/each}
        </ul>
      </section>
      {#if hidden.length}
        <section aria-labelledby="iv-wh-h">
          <h3 id="iv-wh-h">Withheld from this audience</h3>
          <ul class="iv-items" data-testid="wf-inv-withheld">{#each hidden as e (e.id)}<li class="iv-dim">{e.source} — {exSet.has(e.id) ? 'you excluded it' : 'restricted'}</li>{/each}</ul>
        </section>
      {/if}
      <section aria-labelledby="iv-pv-h">
        <h3 id="iv-pv-h">Preview as {AUDIENCES.find((a) => a.id === audience)?.label}</h3>
        <p class="iv-dim">{permitted(inv, exSet, audience).length} of {inv.evidence.length} evidence items visible.</p>
        <pre class="iv-pre" dir="auto" data-testid="wf-inv-preview">{text}</pre>
      </section>
    {/if}
  </div>
  {#snippet footer()}
    <p class="iv-status" class:iv-status-empty={!notice} role="status" aria-live="polite" data-testid="wf-inv-notice">{notice}</p>
    {#if view === 'detail' && current}
      {#if confirmDelete}
        <span class="iv-dim">Delete this investigation from this device?</span><span class="iv-grow"></span>
        <button type="button" class="btn" onclick={() => (confirmDelete = false)}>Keep</button>
        <button type="button" class="btn danger-solid" onclick={() => remove(current)}>Delete</button>
      {:else}
        <button type="button" class="btn ghost" onclick={() => (confirmDelete = true)}><Icon name="trash" size={13} /> Delete…</button>
        <span class="iv-grow"></span>
        <button type="button" class="btn" onclick={onclose}>Close</button>
        <button type="button" class="btn primary" onclick={() => startHandoff(current)} data-testid="wf-inv-handoff">Prepare handoff…</button>
      {/if}
    {:else if view === 'handoff'}
      {#if reconfirm}
        <span class="iv-dim" data-testid="wf-inv-reconfirm">This leaves Otto when you paste it. Otto creates no ticket and sends no message.</span><span class="iv-grow"></span>
        <button type="button" class="btn" onclick={() => (reconfirm = false)} data-testid="wf-inv-reconfirm-cancel">Cancel</button>
        <button type="button" class="btn primary" onclick={copyHandoff} data-testid="wf-inv-reconfirm-copy">Copy for sharing</button>
      {:else}
        <button type="button" class="btn ghost" onclick={() => (view = 'detail')}>Back</button>
        <span class="iv-grow"></span>
        <button type="button" class="btn" onclick={onclose} data-testid="wf-inv-handoff-cancel">Cancel</button>
        {#if isOutward(audience)}
          <button type="button" class="btn primary" onclick={() => (reconfirm = true)} data-testid="wf-inv-share">Share outside Otto…</button>
        {:else}
          <button type="button" class="btn primary" onclick={copyHandoff} data-testid="wf-inv-copy">Copy handoff</button>
        {/if}
      {/if}
    {:else}
      <span class="iv-grow"></span>
      <button type="button" class="btn" onclick={onclose}>Close</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .iv-status { flex: 1 0 100%; margin: 0; font-size: var(--fs-s); color: var(--text); overflow-wrap: anywhere; }
  .iv-status-empty { display: none; }
  .iv { display: flex; flex-direction: column; gap: var(--sp-4); min-inline-size: 0; }
  h3 { margin: 0 0 var(--sp-2); font-size: var(--fs-m); font-weight: 600; }
  .iv-q { margin: 0; font-size: var(--fs-l); overflow-wrap: anywhere; }
  .iv-dim { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .iv-err { margin: 0; color: var(--danger); font-size: var(--fs-s); }
  .iv-new { display: flex; flex-direction: column; align-items: flex-start; gap: var(--sp-3); }
  .iv-new > * { max-inline-size: 100%; }
  .iv-new > .iv-f { align-self: stretch; }
  .iv-new > h3 { margin: 0; }
  .iv-row { display: flex; flex-wrap: wrap; align-items: flex-end; gap: var(--sp-3); }
  .iv-f { display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; font-size: var(--fs-s); }
  .iv-cap::first-letter { text-transform: uppercase; }
  .iv-cap { display: block; }
  .iv-wide { flex: 1 1 220px; }
  .iv-f input, .iv-f select, .iv-f textarea {
    min-inline-size: 0; padding: 6px 8px; border: 1px solid var(--control-border); border-radius: var(--radius-s);
    background: var(--surface-2); color: var(--text); font: inherit; font-size: var(--fs-m);
  }
  .iv-f select, .iv-line select { block-size: 30px; }
  .iv-check { display: flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-s); }
  .iv-fs { display: flex; flex-wrap: wrap; gap: var(--sp-3); margin: 0; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .iv-list, .iv-items { display: flex; flex-direction: column; gap: var(--sp-2); margin: 0; padding: 0; list-style: none; }
  .iv-open { display: flex; flex-direction: column; gap: 2px; inline-size: 100%; padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m);
    background: var(--surface); color: var(--text); text-align: start; cursor: pointer; overflow-wrap: anywhere; }
  .iv-open:hover { background: var(--surface-2); }
  .iv-item { display: flex; flex-direction: column; gap: var(--sp-1); padding: var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-m); }
  .iv-line { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .iv-tag { padding: 1px 8px; border-radius: var(--radius-s); background: var(--info-soft); font-size: var(--fs-s); white-space: nowrap; }
  .iv-tag.live { background: var(--accent-soft); }
  .iv-tag.hyp { background: var(--warning-soft); }
  .iv-tag.missing { background: var(--danger-soft); }
  .iv-pre { max-block-size: 240px; margin: 0; padding: var(--sp-3); overflow: auto; border-radius: var(--radius-s); background: var(--surface-2);
    font-family: var(--font-mono); font-size: var(--fs-s); white-space: pre-wrap; overflow-wrap: anywhere; }
  .iv-add summary { cursor: pointer; font-size: var(--fs-s); font-weight: 600; }
  .iv-add[open] { display: flex; flex-direction: column; gap: var(--sp-3); }
  .iv-back { align-self: flex-start; }
  .iv-grow { flex: 1; }
</style>
