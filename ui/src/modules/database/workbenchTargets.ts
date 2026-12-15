import type { Connection } from '../../lib/api/types';
import { envTone } from '../../lib/status';
import { executionTarget } from '../../lib/database/connectionTarget';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { toasts } from '../../lib/toast.svelte';
import { KIND_LABEL, type KindWithLabel } from '../../lib/database/kindLabel';
import { database } from '../../lib/stores/database.svelte';

// The state, in words: Connected · MySQL 8.0.36 · 14 ms / Connecting… /
// Can't connect — reason. Never a bare dot, never a spinner beside a Run
// that cannot work.
export function connectionState() {
  const st = database.activeConnStatus;
  const c = database.selectedConn;
  const engine = c ? (KIND_LABEL[c.kind as KindWithLabel] ?? c.kind) : '';
  if (st?.phase === 'error') {
    const reason = (st.error ?? '').replace(/\s+/g, ' ').trim();
    return { word: 'Can’t connect', tone: 'danger', detail: reason.length > 70 ? `${reason.slice(0, 67)}…` : reason, tip: st.error ?? '' };
  }
  if (st?.phase === 'ready') {
    const detail = [st.serverVersion ? `${engine} ${st.serverVersion}` : engine, st.latencyMs != null ? `${Math.round(st.latencyMs)} ms` : ''].filter(Boolean).join(' · ');
    return { word: 'Connected', tone: 'success', detail, tip: detail };
  }
  if (st?.phase === 'idle') return { word: 'Not connected yet', tone: '', detail: engine, tip: '' };
  return { word: 'Connecting…', tone: '', detail: engine, tip: '' };
}

// The open-connections strip scrolls sideways with its scrollbar hidden, so a
// tab opened (or focused) past the right edge would be selected but invisible —
// with nothing hinting the strip scrolls. Bring the active tab into view
// whenever the selection or the set of open tabs changes.
export function followTabs(strip: HTMLElement) {
  const controller = new AbortController();
  const actions = new Map<Element, HTMLElement>();
  const observer = new IntersectionObserver(entries => {
    for (const entry of entries) actions.get(entry.target)?.toggleAttribute('data-clipped', entry.intersectionRatio < 0.995);
  }, { root: strip, threshold: 0.995 });
  const frame = requestAnimationFrame(() => {
    strip.querySelector<HTMLElement>('.conn-tab.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    // Each action group and its tab share a grid column, in the same order.
    const buttons = strip.querySelectorAll<HTMLElement>('.conn-tab-actions');
    strip.querySelectorAll('.conn-tab').forEach((node, i) => {
      const group = buttons[i];
      if (!group) return;
      actions.set(node, group);
      observer.observe(node);
      const signal = controller.signal;
      node.addEventListener('pointerenter', () => group.toggleAttribute('data-hover', true), { signal });
      node.addEventListener('pointerleave', () => group.toggleAttribute('data-hover', false), { signal });
      group.toggleAttribute('data-hover', node.matches(':hover'));
    });
  });
  return () => { cancelAnimationFrame(frame); observer.disconnect(); controller.abort(); };
}

// Every asynchronous decision belongs to the exact connection, settings,
// tab and SQL scope that were visible when the person started the run.
export function captureTarget() {
  const conn = database.selectedConn;
  const activeDb = database.activeDb;
  const tabUid = database.tab.uid;
  const settingsCurrent = conn && connectionList.captureRevision(conn);
  return {
    conn, activeDb,
    label: conn ? executionTarget(conn, activeDb) : '',
    onChanged: () => toasts.info('Target changed', 'Run canceled so it doesn’t execute against a different tab or database.'),
    current: () => !!settingsCurrent && settingsCurrent() && !database.activePane &&
      database.selectedConnId === conn?.id && database.tab.uid === tabUid && database.activeDb === activeDb,
  };
}

// Brokers, SSH and databases share the same badge and rail rules.
export type EnvGuarded = Pick<Connection, 'environment' | 'read_only'>;
export const isProdConn = (c: EnvGuarded): boolean => c.environment === 'prod';
export const isGuardedConn = (c: EnvGuarded): boolean => isProdConn(c) || c.read_only;
export const envBadge = (c: EnvGuarded): boolean => envTone(c.environment).key !== 'dev' || c.read_only;
