// Reactive controller for E-08 (Inline AI Review Overlay in PrDetail's Code tab).
// Loads active review draft comments + persisted findings for one PR, refreshes
// on events (`useReviewLive`), and wires Edit / Post to PR… / Decline-Dismiss / Ask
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
import type { Finding, Review, ReviewComment } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { confirmOutward } from '../../lib/confirmOutward';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { prAgentBridge } from './pr-agent-bridge.svelte';
import { useReviewLive } from './reviewLive.svelte';
import { askDismissal } from './reviewTriageApi';
import type { AiOverlayItem, DiffAiOverlayData } from './diffAiOverlay';

export interface PrAiOverlayHost {
  repoId: () => string;
  prNumber: () => number;
  where: () => string;
  onPosted?: () => void;
}

const PR_WHO = 'The PR author and reviewers see it, posted under your git account.';

export function createPrAiOverlay(host: PrAiOverlayHost): { readonly data: DiffAiOverlayData; refresh: () => void } {
  let reviewId = $state<string | null>(null);
  let comments = $state.raw<ReviewComment[]>([]);
  let findings = $state.raw<Finding[]>([]);
  let seq = 0;

  /** Drafts being edited in a card right now: they stay until that ends. */
  const editing = new Set<string>();
  /** Those posted, declined or removed elsewhere meanwhile. */
  let closed = $state.raw<ReadonlySet<string>>(new Set());
  /** A newer finished run waits for the open editors. */
  let newer = $state(false);

  /** Read the newest run; null when another read or PR took over. */
  async function read(rid: string, num: number): Promise<string[] | null> {
    const mySeq = ++seq;
    let r: Review;
    try {
      r = await api.get<Review>(`/repos/${encodeURIComponent(rid)}/prs/${num}/review`);
    } catch (e) {
      if (mySeq !== seq || !(e instanceof ApiError && e.status === 404)) return null;
      reviewId = null;
      comments = [];
      findings = [];
      return [];
    }
    if (mySeq !== seq) return null;
    // A run someone just started has no drafts yet: keep the last ones until it
    // ends, and never take a card away while its text is being edited.
    if (reviewId !== null && r.id !== reviewId && (r.status === 'running' || editing.size > 0)) {
      newer = r.status !== 'running';
      return [r.id];
    }
    const fs = await listFindings(r.id).catch(() => null);
    if (mySeq !== seq) return null;
    const next = r.comments ?? [];
    newer = false;
    comments = withEdited(next);
    findings = fs ?? (reviewId === r.id ? findings : []);
    reviewId = r.id;
    return [r.id];
  }

  /** `next`, with an edited draft that was posted, declined or removed
   *  meanwhile still shown as the draft it was. */
  function withEdited(next: ReviewComment[]): ReviewComment[] {
    const kept = comments.filter((c) => editing.has(c.id) && next.find((n) => n.id === c.id)?.state !== 'draft');
    const ids = new Set(kept.map((c) => c.id));
    closed = ids;
    if (kept.length === 0) return next;
    return [...next.filter((c) => !ids.has(c.id)), ...kept];
  }

  function onEditing(id: string, on: boolean): void {
    if (on) editing.add(id);
    else if (editing.delete(id) && editing.size === 0) live.again();
  }

  const live = useReviewLive({
    scope: () => `${host.repoId()}#${host.prNumber()}`,
    current: () => reviewId,
    reread: () => read(host.repoId(), host.prNumber()),
  });

  $effect(() => {
    const rid = host.repoId();
    const num = host.prNumber();
    untrack(() => {
      reviewId = null;
      comments = [];
      findings = [];
      editing.clear();
      closed = new Set();
      newer = false;
      void read(rid, num);
    });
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
    onEditComment,
    onEditing,
    editNotice: (id) => (closed.has(id) ? 'closed' : newer ? 'newer' : null),
    onPostComment,
    onDismissItem,
    onFixItem,
  });

  return {
    get data() {
      return data;
    },
    refresh() {
      void read(host.repoId(), host.prNumber());
    },
  };
}
