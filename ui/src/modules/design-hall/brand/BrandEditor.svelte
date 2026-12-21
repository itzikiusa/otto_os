<script lang="ts">
  import { announceShown } from '../../../lib/announce.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { plural } from '../../../lib/plural';
  import { loadErrorText } from '../../../lib/loadError'; import { safeJsonParseObject } from '../../../lib/safeJson';
  // Brand Kit editor (`#/design/brand/<id>`): one `otto-brand/1` kit.
  //
  //   left  — Colors (live contrast) · Typography · Spacing & radius · Logos ·
  //           Imagery · Voice · Used in
  //   right — "Applied to": a landing hero, a social tile and a 3D card swatch
  //           re-tinting as you edit (CSS custom properties, no save needed)
  //
  // Saving is explicit and never blind (proposal §3.3): while there are unsaved
  // token changes a banner says how many designs in how many studios they
  // reach (`POST …/brand/impact`, debounced); "Save as vN" opens the impact
  // preview first when designs use the kit, then commits a NAMED version with
  // `base_version` (409 → the same "save mine / load theirs" choice as the
  // artifact view). Consumers follow the APPROVED kit, so a saved version rolls
  // out only when a person approves it — the header offers that explicitly.
  import { untrack } from 'svelte';
  import { newerHeadAfterTypedLoad } from '../model';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Skeleton from '../../../lib/components/Skeleton.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { router } from '../../../lib/router.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { designBus } from '../../../lib/events.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { ApiError } from '../../../lib/api/client';
  import * as api from '../../../lib/api/design';
  import { downloadText } from '../../../lib/components/exporters';
  import type {
    BrandDoc,
    BrandExportFormat,
    BrandImpactResp,
    DesignArtifact,
    DesignLearnedRule,
    DesignSaveResult,
    DesignSearchHit,
    DesignVersion,
  } from '../../../lib/api/types';
  import StatusPill from '../StatusPill.svelte';
  import AppliedPreview from './AppliedPreview.svelte';
  import DetailPane from '../../../lib/components/side/DetailPane.svelte';
  import { DetailOpen } from '../../../lib/components/side/detailOpen.svelte';
  import { scrollBehavior } from '../../../lib/motion';
  import ColorsSection from './ColorsSection.svelte';
  import TypeSection from './TypeSection.svelte';
  import SpaceSection from './SpaceSection.svelte';
  import LogosSection from './LogosSection.svelte';
  import ProseSection from './ProseSection.svelte';
  import UsedIn from './UsedIn.svelte';
  import ImpactModal from './ImpactModal.svelte';
  import { brandExport, brandImpact, getLearned } from './api';
  import { copyWithToast } from '../../../lib/clipboard';
  import { diffTokens, normalizeBrandDoc, parseBrandDoc, rulesForKit, serializeBrandDoc, validateBrandDoc } from './tokens';
  import { guardUnsaved } from '../../../lib/leaveGuard';
  import LoadState from '../../../lib/components/LoadState.svelte';

  interface Props {
    id: string;
    kits: DesignSearchHit[];
    onnew: () => void;
  }
  let { id, kits, onnew }: Props = $props();
  const isPageActive = usePageActive();

  const errText = loadErrorText;

  // ── Load ──────────────────────────────────────────────────────────────────
  let phase = $state<'loading' | 'ready' | 'error' | 'gone' | 'invalid'>('loading');
  let loadError = $state<string | null>(null);
  let artifact = $state.raw<DesignArtifact | null>(null);
  let head = $state.raw<DesignVersion | null>(null);
  let approved = $state.raw<DesignVersion | null>(null);
  /** The saved kit, normalized + serialized (what "dirty" compares with). */
  let baseText = $state('');
  let baseVersionId = $state<string | null>(null);
  let doc = $state<BrandDoc>(normalizeBrandDoc({}));
  /** A newer head saved elsewhere while this copy had unsaved edits. */
  let newerHead = $state<string | null>(null);
  let saving = $state(false);

  /** Only the newest load (for the current kit) may assign (S18-09). */
  let loadSeq = 0;
  let metaSeq = 0;
  let usageSeq = 0, rulesSeq = 0;
  let alive = true;
  $effect(() => () => { alive = false; });

  async function load(): Promise<void> {
    const my = ++loadSeq;
    const target = id;
    const current = () => my === loadSeq && target === id;
    // Edits typed WHILE this load is in flight (a live event or a resync
    // triggered it) win: the fetched head becomes "a newer version" instead.
    const sameKit = artifact?.id === target && phase === 'ready';
    const typedAt = sameKit ? serializeBrandDoc(doc) : null;
    if (phase !== 'ready') phase = 'loading';
    loadError = null;
    try {
      const d = await api.getArtifact(target, { content: true });
      if (!current()) return;
      artifact = d.artifact;
      head = d.head;
      approved = d.approved;
      if (d.artifact.format !== 'otto-brand') {
        phase = 'invalid';
        return;
      }
      let text = d.content;
      if (text == null || d.content_truncated) text = (await api.fetchContent(target, { asText: true })).text ?? '{}';
      if (!current()) return;
      if (typedAt !== null && serializeBrandDoc(doc) !== typedAt) {
        newerHead = newerHeadAfterTypedLoad(d.content_version_id ?? d.head?.id ?? null, baseVersionId);
        phase = 'ready';
        return;
      }
      const parsed = parseBrandDoc(text, d.artifact.title) ?? normalizeBrandDoc({}, d.artifact.title);
      doc = parsed;
      baseText = serializeBrandDoc(parsed);
      baseVersionId = d.content_version_id ?? d.head?.id ?? null;
      newerHead = null;
      phase = 'ready';
      void loadUsage();
      void loadRules(d.artifact.workspace_id);
    } catch (e) {
      if (!current()) return;
      if (e instanceof ApiError && e.status === 404) phase = 'gone';
      else {
        loadError = errText(e);
        phase = 'error';
      }
    }
  }

  async function refreshMeta(): Promise<void> {
    const my = ++metaSeq;
    const target = id;
    try {
      const d = await api.getArtifact(target);
      if (!alive || my !== metaSeq || target !== id) return;
      artifact = d.artifact;
      head = d.head;
      approved = d.approved;
    } catch {
      /* the next full load reports it */
    }
  }

  $effect(() => {
    void id;
    untrack(() => void load());
  });

  // ── Derived editing state ─────────────────────────────────────────────────
  const draftText = $derived(serializeBrandDoc(doc));
  const dirty = $derived(phase === 'ready' && draftText !== baseText);
  // Leaving the editor (sidebar, link, back) with unsaved token edits asks first.
  $effect(() => guardUnsaved(() => dirty, { what: 'the brand kit' }));
  const baseDoc = $derived(parseBrandDoc(baseText) ?? normalizeBrandDoc({}));
  const localChanges = $derived(dirty ? diffTokens(baseDoc, doc) : []);
  const issues = $derived(validateBrandDoc(doc));
  const canEdit = $derived(auth.can('design', 'edit'));
  const readonly = $derived(!canEdit);
  const nextSeq = $derived((head?.seq ?? 0) + 1);
  const needsApproval = $derived(!!head && !!artifact && head.id !== artifact.approved_version_id);

  // ── Used in (a plain impact listing) ──────────────────────────────────────
  let usage = $state.raw<BrandImpactResp | null>(null);
  let usageLoading = $state(false);
  let usageError = $state<string | null>(null);
  let usageTimer: ReturnType<typeof setTimeout> | null = null;

  async function loadUsage(): Promise<void> {
    const my = ++usageSeq;
    const target = id;
    const current = () => alive && my === usageSeq && target === id;
    usageLoading = true;
    usageError = null;
    try {
      const u = await brandImpact(target);
      if (!current()) return;
      usage = u;
    } catch (e) {
      if (current()) usageError = errText(e);
    } finally {
      if (current()) usageLoading = false;
    }
  }
  function usageSoon(): void {
    if (usageTimer) clearTimeout(usageTimer);
    usageTimer = setTimeout(() => void loadUsage(), 400);
  }
  $effect(() => () => {
    if (usageTimer) clearTimeout(usageTimer);
  });

  // ── Learned rules that talk about the brand ───────────────────────────────
  let rules = $state.raw<DesignLearnedRule[]>([]);
  async function loadRules(workspaceId: string): Promise<void> {
    const seq = ++rulesSeq;
    try {
      const next = (await getLearned(workspaceId)).active;
      if (alive && seq === rulesSeq && artifact?.workspace_id === workspaceId) rules = next;
    } catch {
      if (alive && seq === rulesSeq && artifact?.workspace_id === workspaceId) rules = []; // optional garnish — never an error state
    }
  }
  const kitRules = $derived(rulesForKit(rules, doc));

  // ── Live impact of the unsaved changes (debounced) ────────────────────────
  let draftImpact = $state.raw<BrandImpactResp | null>(null);
  let impactFor = $state('');
  let impactLoading = $state(false);
  let impactError = $state<string | null>(null);
  let ctrl: AbortController | null = null;

  async function runImpact(text: string): Promise<void> {
    ctrl?.abort();
    const c = new AbortController();
    ctrl = c;
    impactLoading = true;
    impactError = null;
    try {
      const parsed = safeJsonParseObject<BrandDoc | null>(text, null); if (!parsed) return;
      const r = await brandImpact(id, parsed, c.signal);
      if (c.signal.aborted) return;
      draftImpact = r;
      impactFor = text;
    } catch (e) {
      if (!c.signal.aborted) impactError = errText(e);
    } finally {
      if (ctrl === c) impactLoading = false;
    }
  }
  $effect(() => {
    const text = draftText;
    if (!dirty || issues.length > 0) return;
    const t = setTimeout(() => untrack(() => void runImpact(text)), 450);
    return () => clearTimeout(t);
  });
  $effect(() => () => ctrl?.abort());
  const impactFresh = $derived(!!draftImpact && impactFor === draftText);
  /** What the unsaved-changes banner says once it has an answer (spoken by
   *  `announceShown`; the transient “Checking …” line stays quiet). */
  const bannerNote = $derived.by(() => {
    if (localChanges.length === 0) return 'Unsaved changes to logos, imagery or voice.';
    if (impactFresh && draftImpact) {
      const what = localChanges.length === 1 ? 'a token' : `${localChanges.length} tokens`;
      if (draftImpact.affected_count > 0) return `Changing ${what} affects ${plural(draftImpact.affected_count, 'artifact')} in ${plural(draftImpact.affected_studio_count, 'studio')}.`;
      if (draftImpact.artifact_count > 0) return `${localChanges.length === 1 ? 'This change doesn’t' : 'These changes don’t'} reach any of the ${draftImpact.artifact_count} designs that use this kit.`;
      return 'No designs use this kit yet — nothing else changes.';
    }
    return impactError ? 'Couldn’t check which designs use these tokens.' : '';
  });

  // ── Impact preview sheet ──────────────────────────────────────────────────
  let showImpact = $state(false);
  function openImpact(): void {
    showImpact = true;
    if (!impactFresh && issues.length === 0) void runImpact(draftText);
  }

  // ── Save ──────────────────────────────────────────────────────────────────
  function commitMessage(): string {
    const ch = localChanges;
    if (ch.length === 1) {
      const c = ch[0];
      return c.change === 'changed' ? `Brand: ${c.token} ${c.before} → ${c.after}` : `Brand: ${c.change} ${c.token}`;
    }
    if (ch.length > 1) {
      const names = ch.slice(0, 4).map((c) => c.token).join(', ');
      return `Brand: ${ch.length} token changes (${names}${ch.length > 4 ? ', …' : ''})`;
    }
    return 'Brand: updated logos, imagery or voice';
  }

  /** "Save as vN": preview the impact first whenever designs use this kit or usage is not yet known. */
  async function requestSave(): Promise<void> {
    if (!dirty || saving || readonly) return;
    if (issues.length) {
      toasts.warn('Fix the kit before saving', issues[0]);
      return;
    }
    const usageUnknown = usage === null || usageLoading || !!usageError;
    if ((usageUnknown || (usage?.artifact_count ?? 0) > 0) && localChanges.length > 0 && !showImpact) {
      openImpact();
      return;
    }
    await save();
  }

  async function save(base: string | null = baseVersionId): Promise<void> {
    if (saving) return;
    saving = true;
    const text = draftText;
    const changes = localChanges;
    const message = commitMessage();
    try {
      let res: DesignSaveResult;
      try {
        res = await api.commitVersion(id, { content: text, base_version: base ?? '', message });
      } catch (e) {
        if (!(e instanceof ApiError) || e.status !== 409) throw e;
        const retryBase = await resolveConflict();
        if (!retryBase) return;
        res = await api.commitVersion(id, { content: text, base_version: retryBase, message });
      }
      applySaved(res, text);
      showImpact = false;
      if (!res.created) {
        toasts.info('No changes to save', 'The kit matches the current version.');
        return;
      }
      const followers = usage?.consumers.filter((c) => c.policy === 'follow_approved').length ?? 0;
      toasts.success(
        `Saved ${artifact?.title ?? 'the kit'} v${res.version.seq}`,
        followers ? `${followers} ${followers === 1 ? 'design follows' : 'designs follow'} the approved kit — accept v${res.version.seq} to roll it out.` : undefined,
      );
      if (changes.length) {
        api.captureSignal({
          artifact_id: id,
          kind: 'brand_correction',
          version_id: res.version.id,
          payload: { source: 'brand_kit', tokens: changes.slice(0, 20).map((c) => ({ token: c.token, change: c.change, before: c.before, after: c.after })) },
        });
      }
    } catch (e) {
      toasts.error('Couldn’t save the brand kit', errText(e));
    } finally {
      saving = false;
    }
  }

  function applySaved(res: DesignSaveResult, text: string): void {
    baseText = text;
    baseVersionId = res.version.id;
    artifact = res.artifact;
    head = res.version;
    newerHead = null;
    draftImpact = null;
    impactFor = '';
    if (res.links.broken.length) {
      toasts.warn('Saved with link problems', `${plural(res.links.broken.length, 'logo reference')} ${res.links.broken.length === 1 ? 'points' : 'point'} at a missing design.`);
    }
    void loadUsage();
  }

  async function resolveConflict(): Promise<string | null> {
    const target = id;
    let latest: DesignVersion | null = null;
    try { latest = (await api.getArtifact(target)).head; } catch { /* unknown author */ }
    if ((typeof alive === 'boolean' && !alive) || id !== target) return null;
    const who = latest ? `v${latest.seq}${latest.author_kind === 'agent' ? ' by Otto' : ''}` : 'a newer version';
    const { value } = await confirmer.choose(`Someone saved ${who} of this kit while you were editing. Your changes aren’t saved yet.`, {
      title: 'This brand kit changed',
      options: [
        { label: 'Save mine on top', value: 'mine', kind: 'primary' },
        { label: `Load ${latest ? `v${latest.seq}` : 'latest'} (discard my edits)`, value: 'theirs', kind: 'danger' },
      ],
    });
    if ((typeof alive === 'boolean' && !alive) || id !== target) return null;
    if (value === 'theirs') await load();
    else if (value === 'mine' && latest) return latest.id;
    else if (value === 'mine') toasts.error('Couldn’t read the current version', 'Your edits are kept. Try Save again to retry.');
    return null;
  }

  async function revert(): Promise<void> {
    const target = id;
    const ok = await confirmer.ask('Discard your unsaved changes to this kit?', { title: 'Revert changes', danger: true, confirmLabel: 'Discard changes' });
    if (!ok || (typeof alive === 'boolean' && !alive) || id !== target) return;
    const parsed = parseBrandDoc(baseText);
    if (parsed) doc = parsed;
  }

  // ── Approve ───────────────────────────────────────────────────────────────
  let approving = false;
  async function approve(): Promise<void> {
    if (!artifact || !head || dirty || (typeof approving === 'boolean' && approving) || (typeof alive === 'boolean' && !alive)) return;
    // Approval belongs to the version the person sees in this sheet. Live content updates may move head while open.
    const target = id, version = head;
    const followers = usage?.consumers.filter((c) => c.policy === 'follow_approved').length ?? 0;
    const ok = await confirmer.ask(
      `Accept v${version.seq} of “${artifact.title}”?` +
        (followers ? ` ${followers} ${followers === 1 ? 'design that follows' : 'designs that follow'} the approved kit will switch to v${version.seq}.` : ''),
      { title: 'Accept brand kit', confirmLabel: `Accept v${version.seq}`, danger: false },
    );
    if (!ok || (typeof approving === 'boolean' && approving) || (typeof alive === 'boolean' && !alive) || id !== target) return;
    if (typeof approving === 'boolean') approving = true;
    try {
      const next = await api.approveArtifact(target, version.id);
      if ((typeof alive === 'boolean' && !alive) || id !== target) return;
      artifact = next;
      approved = version;
      toasts.success(`Accepted v${version.seq}`, followers ? 'Following designs re-tint now; pinned ones get an update prompt.' : undefined);
      void loadUsage();
    } catch (e) {
      if (!(typeof alive === 'boolean' && !alive)) toasts.error('Couldn’t accept the brand kit', errText(e));
    } finally { if (typeof approving === 'boolean') approving = false; }
  }

  // ── Exports ───────────────────────────────────────────────────────────────
  const EXPORTS: { fmt: BrandExportFormat; label: string }[] = [
    { fmt: 'css', label: 'CSS variables' },
    { fmt: 'tailwind', label: 'Tailwind @theme' },
    { fmt: 'dtcg', label: 'DTCG tokens (JSON)' },
  ];
  async function doExport(fmt: BrandExportFormat, how: 'copy' | 'download'): Promise<void> {
    try {
      const r = await brandExport(id, fmt);
      const label = EXPORTS.find((x) => x.fmt === fmt)?.label ?? fmt;
      if (how === 'copy') await copyWithToast(r.text, label);
      else if (!(await downloadText(r.text, r.fileName, r.mime))) return;
      if (dirty && head) toasts.info(`Exported the saved v${head.seq}`, 'Save to include your unsaved changes.');
    } catch (e) {
      toasts.error('Couldn’t export the kit', errText(e));
    }
  }
  function exportsMenu(e: MouseEvent): void {
    const items: MenuItem[] = [
      ...EXPORTS.map((x) => ({ label: `Copy ${x.label}`, icon: 'copy', action: () => void doExport(x.fmt, 'copy') })),
      { separator: true },
      ...EXPORTS.map((x) => ({ label: `Download ${x.label}`, icon: 'download', action: () => void doExport(x.fmt, 'download') })),
    ];
    ctxMenu.show(e, items);
  }

  // ── Kit switcher ──────────────────────────────────────────────────────────
  function kitMenu(e: MouseEvent): void {
    const items: MenuItem[] = kits.map((h) => ({
      label: h.artifact.title,
      checked: h.artifact.id === id,
      icon: 'palette',
      action: () => router.go(`design/brand/${encodeURIComponent(h.artifact.id)}`),
    }));
    items.push({ separator: true, pinned: true }, { label: 'New brand kit…', icon: 'plus', pinned: true, disabled: !canEdit, action: onnew });
    ctxMenu.show(e, items, kits.length > 8 ? { filter: true, filterPlaceholder: 'Find a kit' } : undefined);
  }

  // ── Navigation within the page ────────────────────────────────────────────
  const SECTIONS: [string, string][] = [
    ['brand-colors', 'Colors'],
    ['brand-type', 'Typography'],
    ['brand-space', 'Spacing & radius'],
    ['brand-logos', 'Logos'],
    ['brand-imagery', 'Imagery'],
    ['brand-voice', 'Voice'],
  ];
  function jump(target: string): void {
    document.getElementById(target)?.scrollIntoView({ behavior: scrollBehavior(), block: 'start' });
  }
  // "Applied to" is the Detail pane: inline it starts open, as a sheet on request.
  const preview = new DetailOpen();

  function onKey(e: KeyboardEvent): void {
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 's') {
      e.preventDefault();
      void requestSave();
    }
  }

  // ── Live updates ──────────────────────────────────────────────────────────
  let seen = designBus.seq;
  $effect(() => {
    const now = designBus.seq;
    untrack(() => {
      const evs = designBus.since(seen);
      seen = now;
      let usageDirty = false;
      for (const ev of evs) {
        if (ev.type === 'design_artifact_updated' && ev.artifact_id === id) {
          if (ev.change === 'deleted') phase = 'gone';
          else if (ev.change === 'content' || ev.change === 'created') {
            if (ev.version_id && ev.version_id === baseVersionId) continue; // our own save
            if (dirty) newerHead = ev.version_id;
            else void load();
          } else void refreshMeta();
        } else if (ev.type === 'design_link_updated' && ev.target_artifact_id === id) {
          usageDirty = true;
        } else if (ev.type === 'design_artifact_updated' && usage?.consumers.some((c) => c.artifact.id === ev.artifact_id)) {
          usageDirty = true;
        }
      }
      if (usageDirty) usageSoon();
    });
  });
  $effect(() => {
    const t = designBus.resyncTick;
    if (t === 0) return;
    untrack(() => {
      if (!dirty) void load();
      else void refreshMeta();
    });
  });
</script>

{#snippet brandBack()}
  {#if viewport.isPhone}
    <button class="icon-btn" onclick={() => router.go('design')} aria-label="Back to Design Hall" title="Back to Design Hall"><Icon name="chevronLeft" size={16} /></button>
  {/if}
{/snippet}

<svelte:window onkeydown={(e) => { if (isPageActive()) onKey(e); }} />

{#if phase === 'loading'}
  <PageHeader title="Brand Kit" leading={brandBack} crumbs={viewport.isPhone ? [] : [{ label: 'Design Hall', onclick: () => router.go('design') }]} />
  <PageBody><Skeleton rows={3} height={160} /></PageBody>
{:else if phase === 'error'}
  <PageHeader title="Brand Kit" leading={brandBack} crumbs={viewport.isPhone ? [] : [{ label: 'Design Hall', onclick: () => router.go('design') }]} />
  <PageBody>
    <LoadState variant="compact" what="the brand kit" error={loadError || 'No details were reported.'} empty onretry={() => void load()} />
  </PageBody>
{:else if phase === 'gone'}
  <PageHeader title="Brand Kit" leading={brandBack} crumbs={viewport.isPhone ? [] : [{ label: 'Design Hall', onclick: () => router.go('design') }]} />
  <PageBody>
    <EmptyState variant="page" icon="palette" title="This brand kit is gone" body="It was deleted, or you no longer have access to its workspace." actionLabel="All brand kits" onaction={() => router.go('design/brand')} />
  </PageBody>
{:else if phase === 'invalid' && artifact}
  <PageHeader title={artifact.title} leading={brandBack} crumbs={viewport.isPhone ? [] : [{ label: 'Design Hall', onclick: () => router.go('design') }]} />
  <PageBody>
    <EmptyState variant="page" icon="palette" title="This design isn’t a brand kit" body="Open this design in its studio instead." actionLabel="Open the design" onaction={() => router.go(`design/a/${encodeURIComponent(id)}`)} />
  </PageBody>
{:else if artifact}
  <PageHeader title={artifact.title} leading={brandBack} crumbs={viewport.isPhone ? [] : [{ label: 'Design Hall', onclick: () => router.go('design') }, { label: 'Brand Kit', onclick: () => router.go('design/brand') }]}>
    {#snippet titleContent()}
      <button class="switcher" onclick={kitMenu} aria-haspopup="menu" title="Switch brand kit" data-testid="brand-switcher">
        <span class="kit-tile" aria-hidden="true"><Icon name="palette" size={12} /></span>
        <span class="kit-name">{artifact?.title}</span>
        <Icon name="chevronDown" size={12} />
      </button>
    {/snippet}
    {#snippet badge()}
      {#if head}<span class="vbadge mono" title="Current version">v{head.seq}</span>{/if}
      <StatusPill status={needsApproval && artifact?.status === 'approved' ? 'draft' : (artifact?.status ?? 'draft')} />
    {/snippet}
    {#snippet actions()}
      <button class="icon-btn" class:on={preview.open} aria-pressed={preview.open} aria-label="Applied to — live preview" title={preview.open ? 'Hide the live preview (⌥⌘B)' : 'Show the live preview: the kit applied to a sample (⌥⌘B)'} onclick={() => preview.toggle()} data-icon="eye" data-keep data-testid="brand-preview-toggle"><Icon name="eye" size={14} /></button>
      <button class="btn small" data-overflow="2" onclick={() => jump('brand-used')} data-testid="brand-used-btn" data-icon="link">
        <Icon name="link" size={12} /> Used in {usage ? usage.artifact_count : '…'}
      </button>
      <button class="btn small" data-overflow="1" onclick={exportsMenu} aria-haspopup="menu" data-testid="brand-exports" data-icon="download">
        <Icon name="download" size={12} /> Export <Icon name="chevronDown" size={12} />
      </button>
      <button class="btn small" data-overflow="0" onclick={() => router.go(`design/a/${encodeURIComponent(id)}`)} title="Versions, compare and the JSON source" data-icon="file">
        <Icon name="file" size={12} /> Versions &amp; source
      </button>
      {#if needsApproval && !dirty && canEdit}
        <button class="btn small" data-overflow="3" onclick={approve} data-testid="brand-approve" data-icon="check"><Icon name="check" size={12} /> Accept v{head?.seq}</button>
      {/if}
      {#if canEdit}
        <button class="btn small primary" onclick={() => void requestSave()} disabled={!dirty || saving || issues.length > 0} data-testid="brand-save" title="Save as a new version (⌘S)">
          {saving ? 'Saving…' : `Save as v${nextSeq}`}
        </button>
      {/if}
    {/snippet}
  </PageHeader>

  <PageBody fill padded={false}>
    <div class="brand-row"><div class="brand-scroll">
    <div class="brand-grid" data-testid="brand-editor">
      <div class="main">
        <nav class="bnav" aria-label="Brand sections">
          {#each SECTIONS as [target, label] (target)}
            <button class="chip navchip" onclick={() => jump(target)}>{label}</button>
          {/each}
        </nav>

        {#if readonly}
          <p class="banner neutral"><Icon name="eye" size={14} /> You can view this kit but not edit it. Ask a workspace admin for Design Hall edit access.</p>
        {/if}

        {#if newerHead}
          <div class="banner warn" use:announceShown={'A newer version of this kit was saved while you were editing.'}>
            <Icon name="warning" size={14} />
            <span>A newer version of this kit was saved while you were editing.</span>
            <span class="grow"></span>
            <button class="btn small" onclick={() => void load()}>Load it (discard mine)</button>
          </div>
        {/if}

        {#if dirty && issues.length > 0}
          <div class="banner bad" data-testid="brand-issues" use:announceShown={`Fix ${issues.length === 1 ? 'this' : `${issues.length} problems`} before saving: ${issues[0]}`}>
            <Icon name="warning" size={14} />
            <span>Fix {issues.length === 1 ? 'this' : `${issues.length} problems`} before saving: <span class="mono">{issues[0]}</span></span>
            <span class="grow"></span>
            <button class="btn small ghost" onclick={() => void revert()}>Revert</button>
          </div>
        {:else if dirty}
          <div class="banner info" data-testid="brand-banner" use:announceShown={bannerNote}>
            <Icon name="info" size={14} />
            <span>
              {#if localChanges.length === 0}
                Unsaved changes to logos, imagery or voice.
              {:else if impactFresh && draftImpact}
                {#if draftImpact.affected_count > 0}
                  Changing {localChanges.length === 1 ? 'a token' : `${localChanges.length} tokens`} affects
                  <b>{draftImpact.affected_count} {draftImpact.affected_count === 1 ? 'artifact' : 'artifacts'} in {draftImpact.affected_studio_count} {draftImpact.affected_studio_count === 1 ? 'studio' : 'studios'}</b>.
                {:else if draftImpact.artifact_count > 0}
                  {localChanges.length === 1 ? 'This change doesn’t' : 'These changes don’t'} reach any of the {draftImpact.artifact_count} designs that use this kit.
                {:else}
                  No designs use this kit yet — nothing else changes.
                {/if}
              {:else if impactError}
                Couldn’t check which designs use these tokens.
              {:else}
                Checking which designs use {localChanges.length === 1 ? 'this token' : 'these tokens'}…
              {/if}
            </span>
            <span class="grow"></span>
            {#if localChanges.length > 0}
              <button class="btn small" onclick={openImpact} data-testid="brand-preview-impact">Preview impact</button>
            {/if}
            <button class="btn small" onclick={() => void requestSave()} disabled={saving} data-testid="brand-banner-save">Save as v{nextSeq}</button>
            <button class="btn small ghost" onclick={() => void revert()}>Revert</button>
          </div>
        {:else if needsApproval && head && canEdit}
          <div class="banner neutral" data-testid="brand-approval">
            <Icon name="info" size={14} />
            <span>
              v{head.seq} is saved but not approved. Designs that follow the approved kit
              {approved ? `still use v${approved.seq}` : 'pick it up once you accept it'}.
            </span>
            <span class="grow"></span>
            <button class="btn small" onclick={approve}>Accept v{head.seq}</button>
          </div>
        {/if}

        <ColorsSection bind:doc {readonly} rules={kitRules} />
        <TypeSection bind:doc {readonly} />
        <SpaceSection bind:doc {readonly} />
        <LogosSection bind:doc {readonly} workspaceId={artifact.workspace_id} projectId={artifact.project_id} />
        <ProseSection bind:doc group="imagery" {readonly} />
        <ProseSection bind:doc group="voice" {readonly} />
        <UsedIn usage={usage} loading={usageLoading} error={usageError} kitId={id} onretry={() => void loadUsage()} />
      </div>
    </div></div>
    <DetailPane module="design" pane="brand-preview" title="Applied to — live preview" control={preview} testid="brand-preview">
      <div class="preview-body"><AppliedPreview {doc} /></div>
    </DetailPane>
    </div>
  </PageBody>

  {#if showImpact}
    <ImpactModal
      impact={impactFresh ? draftImpact : null}
      loading={impactLoading}
      error={impactError}
      {nextSeq}
      approvedSeq={approved?.seq ?? null}
      canSave={dirty && issues.length === 0 && canEdit}
      {saving}
      onclose={() => (showImpact = false)}
      onsave={() => void save()}
      onretry={() => void runImpact(draftText)}
    />
  {/if}
{/if}

<style>
  /* The editor scrolls; the live preview is the Detail pane at the row's end. */
  .brand-row {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  .brand-scroll {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding-block: 20px 32px;
    padding-inline: 24px;
  }
  .brand-grid {
    max-width: 1024px;
  }
  .preview-body {
    padding-block: 12px 16px;
    padding-inline: 16px;
  }
  .main {
    display: flex;
    flex-direction: column;
    gap: 32px;
    min-width: 0;
  }
  .bnav {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    margin-block-end: -16px;
  }
  .navchip {
    cursor: pointer;
    color: var(--text);
  }
  .navchip:hover {
    background: var(--hover);
  }
  .banner {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    flex-wrap: wrap;
    font-size: var(--fs-m);
    margin-block-end: -16px;
  }
  .banner.info {
    background: var(--info-soft);
    border: 1px solid color-mix(in srgb, var(--info) 30%, transparent);
  }
  .banner.info > :global(svg) {
    color: var(--info);
  }
  .banner.bad {
    background: var(--danger-soft);
    border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent);
  }
  .banner.bad > :global(svg) {
    color: var(--danger);
  }
  .banner.warn {
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 30%, transparent);
  }
  .banner.warn > :global(svg) {
    color: var(--warning);
  }
  .banner.neutral {
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text);
  }
  .banner.neutral > :global(svg) {
    color: var(--text-dim);
  }
  .banner b {
    font-weight: 600;
  }
  .banner .mono {
    font-size: var(--fs-s);
  }
  .grow {
    flex: 1;
  }
  .switcher {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    padding: 2px 6px;
    margin-inline-start: -6px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-weight: 600;
    cursor: pointer;
    min-width: 0;
  }
  .switcher:hover {
    background: var(--hover);
  }
  .kit-tile {
    width: 18px;
    height: 18px;
    border-radius: var(--radius-s);
    display: grid;
    place-items: center;
    background: var(--studio-brand);
    color: var(--studio-glyph);
    flex: none;
  }
  .kit-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .vbadge {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  @media (max-width: 640px) {
    .brand-scroll {
      padding: 14px;
    }
  }
</style>
