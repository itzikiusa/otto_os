import { untrack } from 'svelte';
import type { ImprovementEdit } from '../../lib/api/types';
import { api } from '../../lib/api/client';
import { auth } from '../../lib/stores/auth.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { approvalFeed } from '../../lib/stores/approvalFeed.svelte';
import { nowMinute } from '../../lib/stores/now.svelte';
import { formatDateTime } from '../../lib/intlCache';
import { router } from '../../lib/router.svelte';
import { registry } from '../../lib/commands.svelte';
import { toasts } from '../../lib/toast.svelte';
import { taskPicker } from '../../lib/taskTargets.svelte';
import { readTasks } from '../../lib/workspaceTasks';
import { proposalPath, proposalRows } from './proposals';
import { livePoll } from './boxes/poll';
import { impact, deadline, nextWorkday, rankRequests, ticketGroups, pendingAdvance } from './attention';
import { today, filterWork, type TodayRow } from './today.svelte';

export function useInbox(paused: () => boolean) {
  let selected = $state('');
  let grouped = $state(false);
  let edits = $state.raw<ImprovementEdit[]>([]);
  let editing = $state('');
  let editFailed = $state(false);
  let editReady = $state(false);
  let retry = $state(0);
  const scope = $derived({ user: auth.me?.id ?? '', workspace: ws.currentId ?? '' });
  const checkEdits = $derived(proposalPath(scope, auth.can('self_improvement', 'view')));
  $effect(() => {
    void scope;
    selected = editing = '';
    grouped = false;
    edits = [];
    editFailed = editReady = false;
  });
  $effect(() => {
    void retry;
    const owner = scope;
    const path = checkEdits;
    if (paused() || !path || !ws.listSettled) return;
    const poll = livePoll(async signal => {
      try {
        const rows = await api.bg.get<ImprovementEdit[]>(path, signal);
        if (signal?.aborted || scope !== owner || !checkEdits) return false;
        edits = rows.filter(e => e.status === 'pending' && e.workspace_id === owner.workspace);
        editReady = true;
        editFailed = false;
        return true;
      } catch {
        if (!signal?.aborted && scope === owner) editFailed = true;
        return false;
      }
    }, 60_000, ['improvement_updated', 'improvement_edit_applied', 'improvement_approval_pending']);
    return () => poll.stop();
  });

  $effect(() => {
    if (paused() || !auth.can('mcp', 'view')) return;
    const hidden = () => today.suspend();
    const resume = () => {
      if (document.hidden || !navigator.onLine) return;
      untrack(() => void today.resume());
    };
    const visibility = () => document.hidden ? hidden() : resume();
    window.addEventListener('offline', hidden);
    window.addEventListener('online', resume);
    window.addEventListener('focus', resume);
    window.addEventListener('pageshow', resume);
    document.addEventListener('visibilitychange', visibility);
    if (document.hidden || !navigator.onLine) untrack(hidden);
    else if (untrack(() => today.approvalsReady || today.verifying)) resume();
    return () => {
      window.removeEventListener('offline', hidden);
      window.removeEventListener('online', resume);
      window.removeEventListener('focus', resume);
      window.removeEventListener('pageshow', resume);
      document.removeEventListener('visibilitychange', visibility);
    };
  });

  const proposals = $derived(checkEdits ? proposalRows(edits, scope.workspace, id => editing = id) : []);
  const ranked = $derived(rankRequests([...today.needs, ...proposals],
    impact(ws.activeSessions, ws.needsYou, ws.activeWorkflowRuns), nowMinute()));
  const personal = $derived(ranked.filter(r => !r.approval || today.canDecideApproval(r.approval)));
  const others = $derived(ranked.filter(r => r.approval && !today.canDecideApproval(r.approval)));
  const resolved: TodayRow[] = $derived(!auth.can('mcp', 'view') ? [] : today.resolved.flatMap(a => {
    const session = a.requested_by_session_id ? ws.getSession(a.requested_by_session_id) ?? undefined : undefined;
    if (a.workspace_id && a.workspace_id !== scope.workspace || !pendingAdvance(a, session, nowMinute())) return [];
    return [{
      id: 'resolved:' + a.id, title: a.title, word: a.status === 'approved' ? 'Approved' : 'Denied',
      detail: session ? 'Waiting for the next activity · ' + session.title : 'Decision recorded · View activity',
      at: a.decided_at ?? undefined, icon: 'shield', tone: 'idle',
      open: () => session ? ws.navigateToSession(session.id) : router.go('mcp/activity'),
    }];
  }));
  const tasks = $derived.by(() => {
    void taskPicker.revision;
    return auth.can('product', 'view') ? readTasks(scope)?.tasks ?? [] : [];
  });
  const tickets = $derived(ticketGroups(filterWork(today.running, today.workQuery), ws.activeWorkflowRuns, tasks));
  const visible = $derived(filterWork([...ranked, ...today.running, ...today.upNext, ...resolved], today.workQuery));
  const selection = $derived(visible.find(r => r.id === selected));
  $effect(() => {
    const row = selection;
    if (paused() || !row || row.approval && today.verifying) return;
    const commands = [{
      id: 'home.open-selected', group: 'Home', title: 'Open selected item', detail: row.title,
      keywords: 'review inbox request', run: () => { if (selection === row) row.open(); },
    }];
    if (row.approval) commands.push({
      id: 'home.snooze-selected', group: 'Home', title: 'Snooze selected request for 15 minutes', detail: row.title,
      keywords: 'later inbox', run: () => {
        if (selection === row && !approvalFeed.setLater(row.id, true)) toasts.error('Couldn’t save snooze on this device.');
      },
    });
    return registry.register('home-inbox', commands);
  });

  return {
    get personal() { return personal; }, get others() { return others; },
    get resolved() { return resolved; }, get tickets() { return tickets; },
    get grouped() { return grouped; }, toggle() { grouped = !grouped; },
    get selected() { return selection?.id; }, select(id: string) { selected = id; },
    get edit() { return checkEdits ? edits.find(e => e.id === editing) : undefined; },
    close() { editing = ''; },
    get error() { return checkEdits && editFailed; }, retry() { retry++; },
    get pending() { return checkEdits && !editReady && !editFailed; },
  };
}

export function deadlineText(row: TodayRow) {
  const end = deadline(row.approval);
  if (!Number.isFinite(end)) return null;
  const date = formatDateTime(end, { weekday: 'short', day: 'numeric', month: 'short', hour: 'numeric', minute: '2-digit' });
  const urgent = end < nextWorkday(nowMinute());
  return { urgent, text: (urgent ? 'Before next workday · ' : '') + 'Expires ' + date };
}
