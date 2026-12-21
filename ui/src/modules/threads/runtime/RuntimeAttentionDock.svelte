<script lang="ts">
  // "The agent is waiting for you", docked directly above the composer: what
  // it wants in one line (who, what, when), and the answer controls right
  // there — Decline / Approve / More for an approval (⌘↵ / ⌘⌫ while the
  // composer is empty or the dock has focus), the question form with Send
  // answer kept in view, or the secret field. Several pending requests step
  // through "1 of 3". The live controls exist only here; the timeline keeps
  // the record ("Waiting for your approval · Answer"), and its Answer brings
  // that request up here. The dock's height is capped to a share of its own
  // pane (a Grid pane, a phone with the keyboard up), never the window, and
  // always leaves the composer room.
  import { announceEdge, announceShown } from '../../../lib/announce.svelte';
  import { api, authedResponse, daemonOrigin } from '../../../lib/api/client';
  import { onDestroy, untrack } from 'svelte';
  import { currentPhoneDevice } from '../../../lib/api/phoneDevice';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { router } from '../../../lib/router.svelte';
  import type { HandoffBinding } from '../../../lib/phone/pairState';
  import { phoneHandoff as handoffSheet } from '../../../lib/stores/phoneHandoff.svelte';
  import { questionAnswerError } from './questions';
  import {
    desktopHandoff, dockHandoff, draftAnswers, eligibleThread, matchesHandoff,
    mobileApprovalDecision, newlyAccepted, textAnswers,
  } from './runtimePhoneHandoff';
  import { phoneApi } from '../../../lib/api/phone';
  import type { ApprovalDecision, QuestionAnswer, RuntimeRequest } from '../../../lib/api/types';
  import type { PhoneAnswerOutcome, PhoneHandoffSnapshot } from '../../../lib/api/types/phone-operations';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { isTouchFirst } from '../../../lib/enterSends';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { isMacPlatform } from '../../../lib/keys';
  import { loadErrorText } from '../../../lib/loadError';
  import { rel } from '../../../lib/stores/now.svelte';
  import type { SecretRequest } from '../../../lib/stores/secretRequests.svelte';
  import MobileApprovalCard from '../../../lib/phone/MobileApprovalCard.svelte';
  import { trackLocalEdits } from '../../../lib/pwaEdits';
  import { createRemoteActionGuard, machineIdentityHeaders, sameMachineIdentity, verifyReconnectIdentity, type MachineIdentity } from '../../../lib/remoteComputer';
  import {
    attentionHeadline, attentionKeyboardAnnouncement, attentionOriginCounts, attentionOriginLabel,
    classifyAttentionOrigin, currentIndex, dockKeyAction, keyDecision, nextItemIdByOrigin, stepId,
    type AttentionItem,
  } from './attentionDock';
  import RuntimeApprovalRow from './RuntimeApprovalRow.svelte';
  import { isMcpAsk } from './mcpAsks';
  import { QuestionCardView } from '../threadLazy.svelte';
  import RuntimeSecretCard from './RuntimeSecretCard.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import type { PendingApproval } from './timeline';

  interface Props {
    sessionId: string;
    cwd?: string | null;
    requests: RuntimeRequest[];
    approvals: ReadonlyMap<string, PendingApproval>;
    /** Pending child clarification questions keyed by dock composite ID (`child:<childId>:<reqId>`). */
    childQuestions?: ReadonlyMap<string, { childId: string; childTitle: string; question: RuntimeRequest }>;
    secret: SecretRequest | null;
    /** "Claude", "Codex" — who asks. */
    agent: string;
    onrespond: (requestId: string, decision: ApprovalDecision) => Promise<void>;
    /** After an answer: focus goes back to the composer. */
    onanswered: () => void;
    /** Scroll the timeline to this request's row. */
    onjump?: (requestId: string) => void;
    /** What waits, in order (attentionDock.ts `attentionItems`; the host
     *  also uses it for the follow pill, the placeholder and Stop's weight). */
    items: AttentionItem[];
  }
  let { sessionId, cwd, requests, approvals, childQuestions, secret, agent, onrespond, onanswered, onjump, items: list }: Props = $props();
  let folderFor = $state<string | null>(null);
  let picked = $state<string | null>(null);
  const idx = $derived(currentIndex(list, picked));
  const cur = $derived(idx >= 0 ? list[idx] : null);
  const curOrigin = $derived(cur ? classifyAttentionOrigin(cur) : 'agent');
  const originCounts = $derived(attentionOriginCounts(list));
  const mixedOrigins = $derived((originCounts.agent > 0 ? 1 : 0) + (originCounts.child > 0 ? 1 : 0) + (originCounts.mcp > 0 ? 1 : 0) > 1);
  const approval = $derived(cur?.kind === 'approval' ? (approvals.get(cur.id) ?? null) : null);
  const childQuestionEntry = $derived(cur?.kind === 'question' ? (childQuestions?.get(cur.id) ?? null) : null);
  const question = $derived(cur?.kind === 'question' ? (childQuestionEntry?.question ?? requests.find((r) => r.id === cur.id) ?? null) : null);
  const questionSessionId = $derived(childQuestionEntry?.childId ?? sessionId);
  const questionAgent = $derived(childQuestionEntry?.childTitle ?? agent);
  const headline = $derived(cur ? attentionHeadline(cur, curOrigin === 'child' && cur.childTitle ? cur.childTitle : agent) : '');
  const mac = isMacPlatform();
  const hover = !isTouchFirst();

  // OT-36.01/.04/.12/.13/.14: Narrow/coarse viewports or active phoneHandoff
  // mount MobileApprovalCard with verified machine identity, draft sync, and
  // press-and-hold confirmation aborted across reconnects.
  const actionGuard = createRemoteActionGuard();
  const ownerId = $derived(auth.isImpersonating ? undefined : auth.me?.id);
  const routeTarget = $derived(router.phoneHandoff?.entityId === sessionId ? router.phoneHandoff : null);
  const liveThread = $derived(curOrigin === 'agent' && cur?.kind !== 'secret'
    ? eligibleThread(ownerId, runtimeThreads.get(sessionId), requests, cur?.id) : null);
  const lookupKey = $derived(!router.phoneHandoff && liveThread && !phoneDevice.isPairedPhone
    ? JSON.stringify([ownerId, sessionId, liveThread.workspace_id, liveThread.last_sequence, cur?.id]) : '');
  let lookup = $state.raw<{ key: string; target: HandoffBinding | null; error?: string } | null>(null);
  const checking = $derived(!!lookupKey && lookup?.key !== lookupKey);
  const lookupError = $derived(lookupKey && lookup?.key === lookupKey ? lookup.error : undefined);
  const target = $derived(routeTarget ?? (lookupKey && lookup?.key === lookupKey ? lookup.target : null));
  const phoneHandoff = $derived(dockHandoff(target, ownerId, liveThread, requests, cur?.id));
  const useMobileCard = $derived(!!phoneHandoff || (!!approval && (viewport.isPhone || !hover || phoneDevice.isPairedPhone)));
  const draftKey = $derived(JSON.stringify([ownerId, sessionId, cur?.id, phoneHandoff?.handoffId, phoneHandoff?.revision]));
  const decisionKey = $derived(phoneHandoff ? `${phoneHandoff.handoffId}:${phoneHandoff.revision}` : `${sessionId}:${cur?.id}`);
  let verifiedMachine = $state.raw<MachineIdentity | null>(null);
  let reconnectEpoch = $state(0);
  let mobileDrafts = $state<Record<string, string>>({});
  let savedMobileDrafts = $state<Record<string, string>>({});
  let mobileDraftSaving = $state<Record<string, boolean>>({});
  let mobileDraftNotice = $state<Record<string, string>>({});
  let mobileDivergentNotice = $state<Record<string, string | null>>({});
  let mobileBusy = $state(false);
  let mobileMachineError = $state('');
  let readyKey = $state('');
  let retryLoad = $state(0);
  let reselectRequested = false;
  function retryVerification(): void {
    reselectRequested = true;
    retryLoad += 1;
  }
  let disposed = false;
  onDestroy(() => { disposed = true; });

  const isTextOnlyHandoffQuestion = $derived(
    !!phoneHandoff && !!question?.questions?.length && question.questions.every(q => q.kind === 'text'),
  );
  // The QR sheet may have created a handoff while the dock stayed mounted.
  // Re-resolve on close, without storing any private draft in the lookup state.
  $effect(() => {
    const key = lookupKey;
    const sheet = handoffSheet.request?.route === `threads/${sessionId}`;
    void retryLoad;
    if (!key || sheet) { lookup = null; return; }
    const thread = untrack(() => liveThread)!;
    const controller = new AbortController();
    const signal = controller.signal;
    lookup = null;
    void (async () => {
      try {
        await phoneDevice.ensure();
        if (signal.aborted || phoneDevice.isPairedPhone) return;
        const snap = await phoneApi.handoffByEntity({
          entity_kind: 'thread', entity_id: thread.id, revision: String(thread.last_sequence),
        }, signal);
        if (!signal.aborted) lookup = { key, target: snap ? desktopHandoff(snap, thread) : null };
      } catch (error) {
        if (!signal.aborted) lookup = { key, target: null, error: loadErrorText(error) };
      }
    })();
    return () => controller.abort();
  });

  $effect(() => {
    if (!useMobileCard) return;
    return trackLocalEdits('Mobile approval draft', () => ({
      dirty: Object.entries(mobileDrafts).some(([id, v]) => v !== (savedMobileDrafts[id] ?? '')),
      saving: Object.values(mobileDraftSaving).some(Boolean),
      pending: mobileBusy,
    }));
  });

  async function verifyMobileMachine(reselect = false): Promise<MachineIdentity> {
    const target = phoneHandoff;
    const epoch = reconnectEpoch;
    const key = draftKey;
    const current = () => !disposed && key === draftKey && epoch === reconnectEpoch && target === phoneHandoff;
    try {
      const machine = await verifyReconnectIdentity(actionGuard, async () => {
        // Native shells have no web origin. Use the daemon's configured serving
        // URL on a local desktop, never a destination supplied by a deep link.
        const local = location.protocol === 'tauri:' || location.protocol === 'file:'
          || (location.origin === daemonOrigin() && location.hostname === '127.0.0.1');
        const origin = local && !phoneDevice.isPairedPhone
          ? (await phoneApi.status()).serving?.url ?? daemonOrigin() : location.origin;
        const verified = await phoneApi.identity(origin);
        if (target && verified.machineId !== target.machineId) throw new Error('Reopen the request on the original Mac.');
        if (reselect && current() && actionGuard.requiresReselection
          && (!verifiedMachine || sameMachineIdentity(verifiedMachine, verified))) actionGuard.reselectMachine(verified);
        return verified;
      });
      if (!current()) throw new Error('The request changed.');
      verifiedMachine = machine;
      mobileMachineError = '';
      return machine;
    } catch (error) {
      if (current()) { readyKey = ''; mobileMachineError = loadErrorText(error); }
      throw error;
    }
  }

  $effect(() => {
    if ((!useMobileCard && !lookupKey) || typeof window === 'undefined') return;
    const onConnection = (): void => {
      reconnectEpoch += 1;
      if (lookupKey) retryLoad += 1;
    };
    window.addEventListener('offline', onConnection);
    window.addEventListener('online', onConnection);
    return () => {
      window.removeEventListener('offline', onConnection);
      window.removeEventListener('online', onConnection);
    };
  });

  $effect(() => {
    if (!useMobileCard || checking || lookupError || (routeTarget && !phoneHandoff && curOrigin === 'agent')) return;
    const target = phoneHandoff;
    const key = draftKey;
    const epoch = reconnectEpoch;
    void retryLoad;
    mobileMachineError = '';
    readyKey = '';
    let canceled = false;
    void (async () => {
      try {
        const retry = reselectRequested;
        reselectRequested = false;
        await verifyMobileMachine(retry);
        if (canceled) return;
        if (!target?.handoffId) { readyKey = key; return; }
        const [snap, { device }] = await Promise.all([
          api.bg.get<PhoneHandoffSnapshot>(`/phone/handoffs/${encodeURIComponent(target.handoffId)}`),
          currentPhoneDevice(),
        ]);
        if (canceled || key !== draftKey || epoch !== reconnectEpoch) return;
        if (!matchesHandoff(snap, target)) throw new Error('The handoff changed. Open a new link.');
        if (snap.accepted_answer) throw new Error('This request already has an answer. Refresh the thread.');
        const draft = device ? snap.phone_draft : snap.desktop_draft;
        if (draft && draft.base_revision !== target.revision) throw new Error('This draft belongs to another revision.');
        const initial = draft?.text ?? '';
        if (mobileDrafts[key] === undefined) {
          mobileDrafts[key] = initial;
          savedMobileDrafts[key] = initial;
        }
        mobileDivergentNotice[key] = snap.has_divergent_drafts ? 'Desktop and phone drafts differ. Review before sending.' : null;
        readyKey = key;
      } catch (e) {
        if (!canceled) mobileMachineError = loadErrorText(e);
      }
    })();
    return () => { canceled = true; };
  });

  async function saveMobileDraft(itemId: string, note: string): Promise<void> {
    const target = phoneHandoff;
    const key = draftKey;
    const epoch = reconnectEpoch;
    if (!target?.handoffId || readyKey !== key || cur?.id !== itemId || mobileBusy || mobileDraftSaving[key]) return;
    mobileDraftSaving[key] = true;
    mobileDraftNotice[key] = '';
    try {
      const machine = await verifyMobileMachine();
      if (disposed || key !== draftKey || epoch !== reconnectEpoch || target !== phoneHandoff) return;
      // Leave surface selection to the server's authenticated credential.
      await authedResponse(`/phone/handoffs/${encodeURIComponent(target.handoffId)}/draft`, {
        method: 'POST',
        headers: machineIdentityHeaders(machine),
        contentType: 'application/json',
        body: JSON.stringify({ text: note, base_revision: target.revision }),
      });
      savedMobileDrafts[key] = note;
      mobileDraftNotice[key] = 'Draft saved.';
    } catch (e) {
      mobileDraftNotice[key] = `Draft kept on this device. ${loadErrorText(e)}`;
    } finally {
      mobileDraftSaving[key] = false;
    }
  }

  async function mobileDecision(
    requestId: string, idempotencyKey: string, text: string, submit: () => Promise<void>,
  ): Promise<boolean> {
    const key = draftKey;
    const target = phoneHandoff;
    const epoch = reconnectEpoch;
    const current = () => !disposed && key === draftKey && cur?.id === requestId
      && epoch === reconnectEpoch && target === phoneHandoff && useMobileCard && readyKey === key;
    if (!current() || mobileBusy || mobileDraftSaving[key]) return false;
    mobileBusy = true;
    mobileDraftNotice[key] = '';
    try {
      const machine = await verifyMobileMachine();
      if (!current()) return false;
      if (target?.handoffId) {
        const handoffId = target.handoffId;
        const outcome = await actionGuard.dispatch(
          { id: `dock:${idempotencyKey}`, kind: 'api', target: machine, payload: { handoffId, requestId } },
          async ({ headers, signal }): Promise<PhoneAnswerOutcome> => {
            const response = await authedResponse(`/phone/handoffs/${encodeURIComponent(handoffId)}/answer`, {
              method: 'POST', headers, signal, contentType: 'application/json',
              body: JSON.stringify({ text, expected_revision: target.revision, idempotency_key: idempotencyKey }),
            });
            return response.json();
          },
        );
        if (!current()) return false;
        if (!newlyAccepted(outcome, target, idempotencyKey, text)) {
          throw new Error('This handoff could not be confirmed. Refresh the thread before answering again.');
        }
      }
      await submit();
      delete mobileDrafts[key];
      delete savedMobileDrafts[key];
      return true;
    } catch (e) {
      mobileDraftNotice[key] = loadErrorText(e);
      return false;
    } finally {
      mobileBusy = false;
    }
  }

  async function handleMobileApprove(
    req: PendingApproval, payload: { idempotencyKey: string; note: string; decision?: string },
  ): Promise<void> {
    const decision = mobileApprovalDecision(req.options, payload.decision);
    if (!decision || !req.canRespond || payload.idempotencyKey !== decisionKey) return;
    const key = decision === 'accept' ? decisionKey : `${decision}:${decisionKey}`;
    await mobileDecision(req.requestId, key, payload.note.trim() || (decision === 'accept' ? 'Approved on mobile' : decision),
      () => answer(req.requestId, decision));
  }

  async function handleMobileDeny(req: PendingApproval): Promise<void> {
    const decision = keyDecision(req.options, 'decline');
    if (!decision || !req.canRespond) return;
    await mobileDecision(req.requestId, `decline:${decisionKey}`, 'Declined', () => answer(req.requestId, decision));
  }

  // Choice and URL questions keep the native form, including option and URL
  // validation. Both forms commit through the same guarded handoff receipt.
  async function guardQuestion(
    req: RuntimeRequest, value: QuestionAnswer[] | 'decline' | 'cancel', submit: () => Promise<void>,
  ): Promise<boolean> {
    if (!phoneHandoff || req !== question || !req.questions?.length) return false;
    if (typeof value === 'string') {
      return mobileDecision(req.id, `${value}:${decisionKey}`, value === 'decline' ? 'Declined' : 'Canceled', submit);
    }
    const error = questionAnswerError(req.questions, value);
    if (error) { mobileDraftNotice[draftKey] = error; return false; }
    const text = req.questions.length === 1 && value[0]?.type === 'text' && value[0].text.trim()
      ? value[0].text.trim() : JSON.stringify({ answers: value });
    return mobileDecision(req.id, decisionKey, text, submit);
  }

  async function mobileQuestion(
    req: RuntimeRequest, payload?: { idempotencyKey: string; note: string; answers?: Record<string, string> },
  ): Promise<void> {
    if (!isTextOnlyHandoffQuestion || (payload && payload.idempotencyKey !== decisionKey)) return;
    const answers = payload ? textAnswers(req.questions ?? [], payload.note, payload.answers) : null;
    if (payload && !answers) {
      mobileDraftNotice[draftKey] = 'Answer every required question.';
      return;
    }
    const thread = questionSessionId;
    await guardQuestion(req, answers ?? 'decline', async () => {
      if (answers) await runtimeThreads.respondQuestion(thread, req.id, answers);
      else await runtimeThreads.dismissQuestion(thread, req.id, 'decline');
      onanswered();
    });
  }

  // A new request takes focus — its primary action, or a question's first
  // field — unless the person is typing in the composer or works elsewhere
  // (another pane, the sidebar): focus never jumps out from under them.
  /** The dock's primary action, else a question's first field (in that order, not document order). */
  function primaryControl(): HTMLElement | null {
    for (const sel of ['[data-testid="runtime-dock-accept"]', '.ad-body button.primary:not([disabled])', '.ad-body input', '.ad-body textarea', '.ad-body button:not([disabled])']) {
      const el = root?.querySelector<HTMLElement>(sel);
      if (el) return el;
    }
    return null;
  }

  let focusedFor: string | null = null;
  $effect(() => {
    // Once its controls are drawn (the approval / question may land a tick after the item).
    if (checking || lookupError || (useMobileCard && readyKey !== draftKey)) return;
    const id = cur && (approval || question || cur.kind === 'secret') ? cur.id : null;
    if (!id || id === focusedFor || !root) return;
    focusedFor = id;
    // A few frames: the send that started the turn clears and refocuses the
    // composer first; a person still typing there keeps their focus.
    let tries = 12;
    const take = (): void => {
      const active = document.activeElement as HTMLTextAreaElement | null;
      if (active && active !== document.body && !root?.closest('.rt')?.contains(active)) return;
      const typing = active?.tagName === 'TEXTAREA' && !root?.contains(active) && !!active.value.trim();
      if (typing && --tries > 0) return void requestAnimationFrame(take);
      if (!typing) primaryControl()?.focus({ preventScroll: true });
    };
    requestAnimationFrame(take);
  });

  // Screen readers hear a new request once, assertively (it blocks the agent),
  // explicitly distinguishing Agent, Child agent, and MCP origins (OT-03.27).
  const say = announceEdge();
  $effect(() => {
    say(cur ? attentionKeyboardAnnouncement(cur, agent, idx, list.length) : '', { assertive: true });
  });

  let root = $state<HTMLDivElement | null>(null);
  let rowRef = $state<{ respond: (d: ApprovalDecision) => Promise<void> } | null>(null);
  let maxH = $state<number | null>(null);

  // Cap: a share of the pane with extra space for touch controls, and never
  // more than leaves the composer and a sliver of timeline on screen.
  $effect(() => {
    const el = root;
    const pane = el?.closest<HTMLElement>('.rt');
    if (!el || !pane) return;
    const composer = pane.querySelector<HTMLElement>('.rt-composer');
    const measure = (): void => {
      // A question form gets all the room above the (one-row) composer on a
      // phone, so it scrolls with the page instead of inside a box.
      const coarse = !!matchMedia?.('(pointer: coarse)').matches;
      const share = useMobileCard && (coarse || viewport.isPhone) ? 0.76 : coarse ? (cur?.kind === 'question' ? 1 : 0.6) : 0.45;
      const h = pane.clientHeight;
      const room = h - (composer?.offsetHeight ?? 0) - 48;
      const approvalOnPhone = cur?.kind === 'approval' && (coarse || viewport.isPhone);
      // Keep the command legible above a full touch row, even with an
      // expanded path. The timeline can yield space on short screens.
      maxH = approvalOnPhone
        ? Math.min(Math.max(146, h - (composer?.offsetHeight ?? 0) - 16), Math.max(210, Math.round(h * share)))
        : Math.max(120, Math.round(Math.min(h * share, room)));
    };
    measure();
    // Measured on the next frame: setting the cap inside the observer's own
    // callback would resize what it observes ("ResizeObserver loop").
    let frame = 0;
    const ro = new ResizeObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(measure);
    });
    ro.observe(pane);
    if (composer) ro.observe(composer);
    // The timeline's "Answer" (RuntimeApprovalRow) picks a request here.
    const onPick = (e: Event): void => {
      picked = (e as CustomEvent<string>).detail;
      void Promise.resolve().then(() => {
        root?.scrollIntoView({ block: 'nearest' });
        primaryControl()?.focus();
      });
    };
    pane.addEventListener('rt-attention-pick', onPick);
    // Keys answer from the dock's own buttons (a listener, not a handler on
    // the region: the region itself is not a control).
    el.addEventListener('keydown', onDockKey);
    return () => {
      cancelAnimationFrame(frame);
      ro.disconnect();
      pane.removeEventListener('rt-attention-pick', onPick);
      el.removeEventListener('keydown', onDockKey);
    };
  });

  /** Answer; a keyboard person whose focus was in the dock lands back in the
   *  composer (never on touch: that would open the keyboard). */
  async function answer(requestId: string, decision: ApprovalDecision): Promise<void> {
    const hadFocus = hover && !!root?.contains(document.activeElement);
    await onrespond(requestId, decision);
    if (hadFocus) onanswered();
  }

  function act(action: ReturnType<typeof dockKeyAction>, e: KeyboardEvent): boolean {
    if (!action || !cur) return false;
    e.preventDefault();
    e.stopPropagation();
    if (action === 'next' || action === 'prev') picked = stepId(list, picked, action === 'next' ? 1 : -1);
    else if (action === 'first') picked = list[0]?.id ?? null;
    else if (action === 'last') picked = list[list.length - 1]?.id ?? null;
    else if (action === 'jump-agent') picked = nextItemIdByOrigin(list, picked, 'agent') ?? picked;
    else if (action === 'jump-child') picked = nextItemIdByOrigin(list, picked, 'child') ?? picked;
    else if (action === 'jump-mcp') picked = nextItemIdByOrigin(list, picked, 'mcp') ?? picked;
    else if (action === 'send') root?.querySelector('form')?.requestSubmit();
    else if (approval) {
      // Mobile approval requires the deliberate hold, even with a keyboard.
      if (checking || lookupError || useMobileCard || routeTarget) return true;
      const d = keyDecision(approval.options, action);
      if (d) void (rowRef ? rowRef.respond(d) : answer(approval.requestId, d));
    }
    return true;
  }

  /** The composer's keydown, before its own: true when the dock answered. */
  export function onKey(e: KeyboardEvent, composerEmpty: boolean): boolean {
    return act(dockKeyAction(e, { kind: cur?.kind ?? null, composerEmpty, inDock: false, inTextField: true, count: list.length }), e);
  }

  function onDockKey(e: KeyboardEvent): void {
    const t = e.target as HTMLElement | null;
    const inTextField = !!t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.isContentEditable);
    act(dockKeyAction(e, { kind: cur?.kind ?? null, composerEmpty: false, inDock: true, inTextField, count: list.length }), e);
  }
</script>

{#if cur}
  {@const curId = cur.id}
  <div
    class="ad"
    class:ad-approval={cur.kind === 'approval'}
    role="region"
    aria-label="Waiting for you"
    data-testid="runtime-attention"
    data-kind={cur.kind}
    data-origin={curOrigin}
    data-count={list.length}
    style:max-block-size={maxH ? `${maxH}px` : undefined}
    bind:this={root}
  >
    <div class="ad-head">
      <Icon name={cur.kind === 'approval' ? 'shield' : cur.kind === 'secret' ? 'lock' : 'comment'} size={13} />
      <span class="ad-origin ad-origin-{curOrigin}" data-testid="runtime-attention-origin" title="Request source ({attentionOriginLabel(curOrigin)})">
        {attentionOriginLabel(curOrigin)}
      </span>
      <span class="ad-title ellipsis" dir="auto">
        <strong>{headline}</strong>{#if question}{@const q = question.question_title ?? question.questions?.[0]?.header}{#if q}<span class="ad-what"> · {q}</span>{/if}{/if}
        {#if cwd && approval?.kind === 'command'}
          {@const base = cwd.replace(/\/+$/, '').split('/').at(-1)}
          <button type="button" class="ad-folder ellipsis" data-testid="approval-folder"
              aria-label="Thread folder · {cwd}" aria-expanded={folderFor === curId} title="Thread folder · {cwd}"
              onclick={() => folderFor = folderFor === curId ? null : curId}>
              <bdi dir="ltr">{cwd.length > 24 && base && base !== cwd ? '…/' + base : cwd}</bdi>
          </button>
        {/if}
      </span>
      {#if cur.at}<time class="ad-when" datetime={cur.at}>{rel(cur.at)}</time>{/if}
      {#if list.length > 1}
        <span class="ad-step">
          <button type="button" class="icon-btn ad-nav" aria-label="Previous request" title="Previous request" onclick={() => (picked = stepId(list, picked, -1))}><Icon name="chevronLeft" size={12} /></button>
          <span class="ad-count" data-testid="runtime-attention-count">{idx + 1} of {list.length}</span>
          <button type="button" class="icon-btn ad-nav" aria-label="Next request" title="Next request" onclick={() => (picked = stepId(list, picked, 1))}><Icon name="chevronRight" size={12} /></button>
        </span>
      {/if}
      {#if mixedOrigins}
        <span class="ad-origin-keys" aria-label="Jump by request origin: 1 Agent, 2 Child, 3 MCP">
          {#if originCounts.agent > 0}<button type="button" class="ad-okey" class:active={curOrigin === 'agent'} title="Jump to Agent request (1)" onclick={() => (picked = nextItemIdByOrigin(list, picked, 'agent') ?? picked)}>1 Agent ({originCounts.agent})</button>{/if}
          {#if originCounts.child > 0}<button type="button" class="ad-okey" class:active={curOrigin === 'child'} title="Jump to Child agent request (2)" onclick={() => (picked = nextItemIdByOrigin(list, picked, 'child') ?? picked)}>2 Child ({originCounts.child})</button>{/if}
          {#if originCounts.mcp > 0}<button type="button" class="ad-okey" class:active={curOrigin === 'mcp'} title="Jump to MCP request (3)" onclick={() => (picked = nextItemIdByOrigin(list, picked, 'mcp') ?? picked)}>3 MCP ({originCounts.mcp})</button>{/if}
        </span>
      {/if}
      {#if onjump && cur.kind === 'approval' && !isMcpAsk(cur.id)}
        <button type="button" class="btn small ghost ad-jump" title="Show where the agent asked" data-testid="runtime-attention-jump" onclick={() => onjump?.(curId)}>Show</button>
      {/if}
    </div>
    {#if folderFor === curId && cwd && approval?.kind === 'command'}
      <div class="ad-path" data-testid="approval-full-folder" dir="ltr">{cwd}</div>
    {/if}
    {#key draftKey}
      {@const key = draftKey}
      <div class="ad-body" class:ad-form={cur.kind === 'question'} class:ad-mobile={useMobileCard}>
        {#if lookupError || (useMobileCard && mobileMachineError)}
          <LoadState what="the connected computer" variant="compact" error={lookupError || mobileMachineError}
            empty onretry={retryVerification} />
        {:else if routeTarget && !phoneHandoff && curOrigin === 'agent' && cur.kind !== 'secret'}
          <p use:announceShown={'This handoff no longer matches a single request.'}>This handoff no longer matches a single request. Open the thread directly to review it.</p>
        {:else if checking || (useMobileCard && (readyKey !== key || !verifiedMachine))}
          <p>Checking the request…</p>
        {:else if approval}
          <RuntimeApprovalRow
            bind:this={rowRef}
            {approval}
            onrespond={answer}
            docked
            hints={hover}
            {mac}
            mobileCard={useMobileCard}
            machine={verifiedMachine}
            idempotencyKey={decisionKey}
            bind:draft={() => mobileDrafts[key] ?? '', (text: string) => (mobileDrafts[key] = text)}
            draftSaving={!!mobileDraftSaving[key]}
            draftNotice={mobileDraftNotice[key] ?? null}
            divergentDraftNotice={mobileDivergentNotice[key] ?? null}
            {reconnectEpoch}
            onSaveDraft={phoneHandoff?.handoffId ? (note) => void saveMobileDraft(approval.requestId, note) : undefined}
            onMobileApprove={(payload) => handleMobileApprove(approval, payload)}
            onMobileDeny={() => handleMobileDeny(approval)}
          />
        {:else if question && isTextOnlyHandoffQuestion && verifiedMachine}
          {@const fields = question.questions ?? []}
          {@const multiple = fields.length > 1}
          <MobileApprovalCard
            title={question.question_title ?? question.questions?.[0]?.header ?? 'Question'}
            prompt={question.questions?.map((q) => q.prompt).filter(Boolean).join('\n') || 'Respond to this question from your phone.'}
            diff=""
            machine={verifiedMachine}
            idempotencyKey={decisionKey}
            questions={fields}
            bind:draft={() => multiple ? '' : mobileDrafts[key] ?? '', (text: string) => { if (!multiple) mobileDrafts[key] = text; }}
            bind:answers={() => multiple ? draftAnswers(mobileDrafts[key] ?? '', fields) : undefined,
              (answers: Record<string, string> | undefined) => { if (multiple) mobileDrafts[key] = JSON.stringify({ answers }); }}
            disabled={mobileBusy || !!mobileDraftSaving[key]}
            {reconnectEpoch}
            divergentDraftNotice={mobileDivergentNotice[key] ?? null}
            onSaveDraft={() => void saveMobileDraft(question.id, mobileDrafts[key] ?? '')}
            onapprove={(payload) => void mobileQuestion(question, payload)}
            ondeny={() => void mobileQuestion(question)}
          />
          {#if mobileDraftNotice[key]}<p use:announceShown={mobileDraftNotice[key]}>{mobileDraftNotice[key]}</p>{/if}
        {:else if question}
          {#if QuestionCardView.component}<QuestionCardView.component request={question} sessionId={questionSessionId} agent={questionAgent} {onanswered}
            guardSubmit={phoneHandoff ? guardQuestion : undefined} docked />{/if}
          {#if phoneHandoff && mobileDraftNotice[key]}<p use:announceShown={mobileDraftNotice[key]}>{mobileDraftNotice[key]}</p>{/if}
        {:else if cur.kind === 'secret' && secret}
          <RuntimeSecretCard request={secret} docked />
        {/if}
      </div>
    {/key}
  </div>
{/if}

<style>
  .ad {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-inline-size: 0;
    min-block-size: 0;
    padding: 8px 10px;
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--warning-soft) 60%, var(--surface));
    font-size: var(--fs-s);
    overflow: hidden;
  }
  .ad-origin {
    display: inline-flex;
    align-items: center;
    padding-block: 1px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    font-weight: 600;
    flex-shrink: 0;
  }
  .ad-origin-agent { background: var(--accent-soft); color: var(--accent-text); }
  .ad-origin-child { background: var(--info-soft); color: var(--info); }
  .ad-origin-mcp { background: var(--warning-soft); color: var(--warning); }
  .ad-origin-keys { display: inline-flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .ad-okey {
    padding-block: 2px;
    padding-inline: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .ad-okey.active { border-color: var(--accent-solid); color: var(--accent-text); background: var(--accent-soft); }
  .ad[data-kind='question'] {
    border-color: color-mix(in srgb, var(--accent-solid) 45%, var(--border));
    background: color-mix(in srgb, var(--accent-soft) 55%, var(--surface));
  }
  .ad[data-kind='question'] .ad-head {
    color: var(--accent-text);
  }
  .ad[data-kind='secret'] {
    border-color: color-mix(in srgb, var(--info) 45%, var(--border));
    background: color-mix(in srgb, var(--info-soft) 55%, var(--surface));
  }
  .ad[data-kind='secret'] .ad-head {
    color: var(--info);
  }
  .ad:focus-within {
    outline: 2px solid var(--accent-line);
    outline-offset: 1px;
  }
  .ad-head {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
    min-inline-size: 0;
    color: var(--warning);
  }
  .ad-title {
    flex: 1;
    min-inline-size: 0;
    color: var(--text);
  }
  .ad-what {
    color: var(--text-dim);
  }
  .ad-path {
    max-block-size: 3lh;
    overflow-y: auto;
    overflow-wrap: anywhere;
    user-select: text;
    font-size: var(--fs-s);
  }
  button.ad-folder {
    background: none;
    border: none;
    padding: 0;
    cursor: pointer;
    text-decoration: underline dotted;
    text-underline-offset: 2px;
  }
  .ad-folder {
    display: block;
    max-inline-size: 100%;
    text-align: start;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-weight: 400;
  }
  .ad-when,
  .ad-count {
    flex: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .ad-step {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    flex: none;
  }
  .ad-jump {
    flex: none;
  }
  /* The body never scrolls as a whole: what is long inside it (a reason, a
     question's fields) scrolls, and its answer buttons stay in view. */
  .ad-body {
    display: flex;
    flex-direction: column;
    flex: 0 1 auto;
    min-block-size: 0;
    min-inline-size: 0;
    overflow: hidden;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .ad-jump { min-block-size: 36px; }
    .ad-approval { gap: 4px; padding-block: 4px; }
    .ad-approval .ad-path { max-block-size: 2lh; }
  }
  .ad-body.ad-form {
    flex: 1 1 auto;
  }
  .ad-body.ad-mobile {
    overflow-y: auto;
  }
  @media (pointer: coarse) {
    .ad-nav,
    .ad-jump {
      min-block-size: var(--hit-min);
      min-inline-size: var(--hit-min);
    }
  }
</style>
