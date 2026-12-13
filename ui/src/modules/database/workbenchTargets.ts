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
  const observer = new IntersectionObserver(entries => {
    for (const entry of entries) entry.target.toggleAttribute('data-clipped', entry.intersectionRatio < 0.995);
  }, { root: strip, threshold: 0.995 });
  const frame = requestAnimationFrame(() => {
    strip.querySelector<HTMLElement>('.conn-tab.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    strip.querySelectorAll('.conn-tab').forEach(node => observer.observe(node));
  });
  return () => { cancelAnimationFrame(frame); observer.disconnect(); };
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
