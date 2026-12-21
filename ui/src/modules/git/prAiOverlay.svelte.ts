// Reactive controller for E-08 (Inline AI Review Overlay in PrDetail's Code tab).
// Loads active review draft comments + persisted findings for one PR, refreshes
// on WS reviewBus ticks, and wires Edit / Post to PR… / Decline-Dismiss / Ask
// Agent to Fix without inflating PrDetail.svelte.
import { untrack } from 'svelte';
import {
  api,
  ApiError,
  falsePositiveFinding,
  fixFinding,
  listFindings,
  waiveFinding,
} from '../../lib/api/client';
import type { CommentTriage, Finding, Review, ReviewComment, ReviewStatus, ReviewTriage } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { confirmOutward } from '../../lib/confirmOutward';
import { findingBus, reviewBus } from '../../lib/events.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { prAgentBridge } from './pr-agent-bridge.svelte';
import { askDismissal } from './reviewTriageApi';
import {
  classifyOverlayEventAction,
  type AiOverlayItem,
  type DiffAiOverlayData,
} from './diffAiOverlay';

export interface PrAiOverlayHost {
  repoId: () => string;
  prNumber: () => number;
  where: () => string;
  onPosted?: () => void;
}

const PR_WHO = 'The PR author and reviewers see it, posted under your git account.';

export function createPrAiOverlay(host: PrAiOverlayHost): {
  readonly data: DiffAiOverlayData;
  readonly status: ReviewStatus | null;
  readonly reviewId: string | null;
  refresh: () => void;
} {
  let reviewId = $state<string | null>(null);
  let status = $state<ReviewStatus | null>(null);
  let comments = $state.raw<ReviewComment[]>([]);
  let findings = $state.raw<Finding[]>([]);
  let triage = $state.raw<CommentTriage[]>([]);
  let seq = 0;
  let findingsSeq = 0;

  async function load(rid: string, num: number): Promise<void> {
    const mySeq = ++seq;
    const myFindingsSeq = ++findingsSeq;
    try {
      const r = await api.get<Review>(`/repos/${encodeURIComponent(rid)}/prs/${num}/review`);
      if (mySeq !== seq) return;
      reviewId = r.id;
      status = r.status ?? null;
      comments = r.comments ?? [];
      const [fs, tr] = await Promise.all([
        listFindings(r.id).catch(() => [] as Finding[]),
        api.get<ReviewTriage>(`/reviews/${encodeURIComponent(r.id)}/triage`).catch(() => null),
      ]);
      if (mySeq !== seq || myFindingsSeq !== findingsSeq) return;
      findings = fs;
      triage = tr?.comments ?? [];
    } catch (e) {
      if (mySeq !== seq) return;
      if (e instanceof ApiError && e.status === 404) {
        reviewId = null;
        status = null;
        comments = [];
        findings = [];
        triage = [];
      }
    }
  }

  async function loadFindingsOnly(rid: string, num: number, revId: string): Promise<void> {
    const myFindingsSeq = ++findingsSeq;
    const [fs, tr] = await Promise.all([
      listFindings(revId).catch(() => null),
      api.get<ReviewTriage>(`/reviews/${encodeURIComponent(revId)}/triage`).catch(() => null),
    ]);
    if (!fs || myFindingsSeq !== findingsSeq) return;
    if (host.repoId() !== rid || host.prNumber() !== num || reviewId !== revId) return;
    findings = fs;
    if (tr?.comments) triage = tr.comments;
  }

  $effect(() => {
    const rid = host.repoId();
    const num = host.prNumber();
    untrack(() => {
      findingsSeq += 1;
      reviewId = null;
      status = null;
      comments = [];
      findings = [];
      triage = [];
      void load(rid, num);
    });
  });

  // OT-14.29: Always re-query this PR's latest review on reviewBus events so a
  // newly created re-run (review B replacing completed review A) is adopted
  // immediately without remounting PrDetail.
  $effect(() => {
    const tick = reviewBus.tick;
    const evId = reviewBus.reviewId;
    const cur = untrack(() => reviewId);
    const action = classifyOverlayEventAction(cur, evId, tick, 'review');
    if (action === 'ignore') return;
    void load(untrack(host.repoId), untrack(host.prNumber));
  });

  // OT-14.29: Keep the persistent AI review tab indicator and inline overlay
  // in sync with finding triage updates (fixed/waived/false_positive/reopened)
  // that arrive on findingBus without a review_changed event — and reload the
  // latest PR review if a different review ID emits findings (e.g. after re-run).
  $effect(() => {
    const tick = findingBus.tick;
    const evId = findingBus.reviewId;
    const cur = untrack(() => reviewId);
    const action = classifyOverlayEventAction(cur, evId, tick, 'finding');
    if (action === 'ignore') return;
    const rid = untrack(host.repoId);
    const num = untrack(host.prNumber);
    if (action === 'findings' && cur) void loadFindingsOnly(rid, num, cur);
    else void load(rid, num);
  });

  async function onEditComment(c: ReviewComment, body: string): Promise<boolean> {
    const rid = host.repoId(), num = host.prNumber();
    try {
      const updated = await api.patch<ReviewComment>(`/pr-review-comments/${encodeURIComponent(c.id)}`, { body });
      if (host.repoId() === rid && host.prNumber() === num) {
        comments = comments.map((x) => (x.id === updated.id ? updated : x));
      }
      toasts.success('Draft comment updated');
      return true;
    } catch (e) {
      toastError('Couldn’t save the edit', e);
      return false;
    }
  }

  async function onPostComment(c: ReviewComment): Promise<boolean> {
    const rid = host.repoId(), num = host.prNumber();
    const loc = c.path !== null ? `${c.path}${c.line !== null ? `:${c.line}` : ''} — ` : '';
    const where = host.where();
    const ok = await confirmOutward({
      verb: 'Post to PR',
      title: `Post comment to PR #${num}?`,
      where,
      what: `${loc}${c.body}`,
      who: PR_WHO,
    });
    if (!ok || host.repoId() !== rid || host.prNumber() !== num) return false;
    try {
      const updated = await api.post<ReviewComment>(`/pr-review-comments/${encodeURIComponent(c.id)}/approve`);
      if (host.repoId() === rid && host.prNumber() === num) {
        comments = comments.map((x) => (x.id === updated.id ? updated : x));
      }
      if (!updated.posted) {
        toasts.error(
          'Couldn’t post the comment',
          `${where} refused it — it’s approved in Otto but not on the PR. Check the repository’s git account.`,
        );
        return false;
      }
      toasts.success('Comment posted', where);
      if (host.repoId() === rid && host.prNumber() === num) host.onPosted?.();
      return true;
    } catch (e) {
      toastError('Couldn’t post the comment', e);
      return false;
    }
  }

  async function onDismissItem(item: AiOverlayItem): Promise<boolean> {
    if (item.kind === 'comment') {
      const rid = host.repoId(), num = host.prNumber(), curRev = reviewId;
      const req = await askDismissal(item.comment);
      if (!req || host.repoId() !== rid || host.prNumber() !== num) return false;
      try {
        const updated = await api.post<ReviewComment>(`/pr-review-comments/${encodeURIComponent(item.comment.id)}/decline`, req);
        if (host.repoId() === rid && host.prNumber() === num) {
          comments = comments.map((x) => (x.id === updated.id ? updated : x));
          if (curRev && reviewId === curRev) {
            listFindings(curRev)
              .then((fs) => { if (host.repoId() === rid && host.prNumber() === num && reviewId === curRev) findings = fs; })
              .catch(() => {});
          }
        }
        toasts.info(req.dismiss === 'waived' ? 'Declined — won’t fix' : 'Declined — not a problem');
        return true;
      } catch (e) {
        toastError('Couldn’t decline comment', e);
        return false;
      }
    }

    const picked = await confirmer.choose(
      `Dismiss “${item.title || item.body.split('\n')[0]}”? It stops counting toward merge readiness.`,
      {
        title: 'Dismiss finding',
        options: [
          { label: 'Not a problem', value: 'false_positive', kind: 'primary' },
          { label: 'Won’t fix', value: 'waived' },
        ],
      },
    );
    if (picked.value !== 'false_positive' && picked.value !== 'waived') return false;
    try {
      const updated = picked.value === 'waived'
        ? await waiveFinding(item.finding.id)
        : await falsePositiveFinding(item.finding.id);
      findings = findings.map((f) => (f.id === updated.id ? updated : f));
      toasts.info(picked.value === 'waived' ? 'Dismissed — won’t fix' : 'Dismissed — not a problem');
      return true;
    } catch (e) {
      toastError('Couldn’t dismiss finding', e);
      return false;
    }
  }

  async function onFixItem(item: AiOverlayItem): Promise<boolean> {
    if (item.kind === 'finding' && (item.finding.status === 'open' || item.finding.status === 'accepted')) {
      try {
        const resp = await fixFinding(item.finding.id);
        findings = findings.map((f) => (f.id === resp.finding.id ? resp.finding : f));
        toasts.success(
          'Fix started',
          resp.session_id ? 'Agent session started — watch it in Agents.' : undefined,
        );
        return true;
      } catch (e) {
        toastError('Couldn’t start fix', e);
        return false;
      }
    }
    prAgentBridge.ask(host.repoId(), host.prNumber(), { kind: 'fix' });
    return true;
  }

  const data: DiffAiOverlayData = $derived({
    comments,
    findings,
    triage,
    onEditComment,
    onPostComment,
    onDismissItem,
    onFixItem,
  });

  return {
    get data() {
      return data;
    },
    get status() {
      return status;
    },
    get reviewId() {
      return reviewId;
    },
    refresh() {
      void load(host.repoId(), host.prNumber());
    },
  };
}
