import { workbenchOpenState as tabs } from '../../lib/stores/workbenchOpenState.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { brokers } from '../../lib/stores/brokers.svelte';
import { nowMinute, rel } from '../../lib/stores/now.svelte';
import { liveRowWord, shortReason, type ListItem, type RowWord } from './connectionRows';

export function directorySessions() {
  const db = $derived(new Set(tabs.openConnIds));
  const kafka = $derived(new Set(brokers.openIds));
  const ssh = $derived(new Map(tabs.sshTabs.map(t => [t.connId, t.sessionId])));
  const open = $derived(new Set([...db, ...kafka, ...ssh.keys()]));
  const started = $derived(new Map([...ssh].map(([conn, id]) => [conn, Date.parse(ws.sessions.find(s => s.id === id)?.created_at ?? '')])));
  const now = $derived(nowMinute());

  function status({ id }: ListItem): RowWord {
    const check = connectionList.checks[id];
    const conn = db.has(id) ? tabs.connStatus.get(id) : undefined;
    const terminal = ssh.get(id);
    if (terminal && tabs.sshStatus(terminal) === 'exited') {
      return { word: 'Ended', tone: 'warning', reason: null, latency: null, tip: 'Open to reconnect' };
    }
    if (conn?.phase === 'error') {
      const tip = conn.error || 'Database connection failed';
      return { word: 'Can’t connect', tone: 'danger', reason: shortReason(tip), latency: null, tip };
    }
    const ready = terminal || conn?.phase === 'ready' || (kafka.has(id) && check?.ok);
    return liveRowWord(ready ? 'connected' : conn?.phase === 'connecting' ? 'connecting' : null,
      conn?.latencyMs ?? check?.latencyMs, check, now, rel);
  }

  return {
    get open() { return open; },
    status,
    /** When its open terminal started; null for a database or a Kafka cluster. */
    since: (item: ListItem) => started.get(item.id) || null,
    connected: (item: ListItem) => open.has(item.id) && !['Ended', 'Can’t connect'].includes(status(item).word),
  };
}
