// The brokers a message can go to: Kafka clusters, AWS accounts and the RabbitMQ
// and ActiveMQ connections kept here. One list for the editor and the dialog.
import { api } from '../../../lib/api/client';
import { blankMessage } from '../../../lib/api/messageShape';
import type { BrokerKind, Id, MessageConnection, MessageConnections, MessageDestination, MessageDestinations } from '../../../lib/api/types';
import { loadErrorText } from '../../../lib/loadError';
import { router } from '../../../lib/router.svelte';
import { apiClient, withMessage } from '../../../lib/stores/apiClient.svelte';

class MessageConnectionStore {
  list = $state.raw<readonly MessageConnection[]>([]);
  /** A broker whose list couldn't be read, or isn't allowed for this person. */
  problems = $state.raw<MessageConnections['problems']>([]);
  error = $state<string | null>(null);
  loading = $state(false);
  loaded = $state(false);
  /** The open dialog, on this broker's page of it. */
  dialog = $state.raw<{ kind: BrokerKind; add: boolean } | null>(null);
  private seq = 0;
  private base = '';

  /** Re-read the list. A failure keeps what is shown and says so. */
  async refresh(): Promise<void> {
    const base = apiClient.base();
    if (!base) return;
    if (base !== this.base) {
      this.reset();
      this.base = base;
    }
    const seq = ++this.seq;
    this.loading = true;
    try {
      const got = await api.get<MessageConnections>(`${base}/message-connections`);
      if (seq !== this.seq) return;
      this.list = got.connections;
      this.problems = got.problems;
      this.error = null;
      this.loaded = true;
    } catch (e) {
      if (seq === this.seq) this.error = loadErrorText(e);
    } finally {
      if (seq === this.seq) this.loading = false;
    }
  }

  of(kind: BrokerKind): MessageConnection[] {
    return this.list.filter((c) => c.kind === kind);
  }

  find(kind: BrokerKind, id: Id): MessageConnection | undefined {
    return this.list.find((c) => c.kind === kind && c.id === id);
  }

  /** The queues or topics the broker lists; null when it has no list. */
  async destinations(kind: BrokerKind, id: Id, region: string): Promise<MessageDestination[] | null> {
    const query = region ? `?region=${encodeURIComponent(region)}` : '';
    const got = await api.get<MessageDestinations>(`${apiClient.base()}/message-destinations/${kind}/${encodeURIComponent(id)}${query}`);
    return got.listed ? got.destinations : null;
  }

  /** The dialog belongs to the API page; the docked panel goes there first. */
  open(kind: BrokerKind = 'kafka', add = false): void {
    if (router.parts[0] !== 'api') router.go('api');
    this.dialog = { kind, add };
  }

  close(): void {
    this.dialog = null;
  }

  reset(): void {
    this.seq++;
    this.base = '';
    this.list = [];
    this.problems = [];
    this.error = null;
    this.loading = this.loaded = false;
  }
}

export const messageConnections = new MessageConnectionStore();

/** A new message in the open tab when that is untouched, else in a new one. */
export function startMessage(): void {
  if (router.parts[0] !== 'api') router.go('api');
  const d = apiClient.draft;
  if (d.requestId || apiClient.isDirty(d)) apiClient.newDraft();
  apiClient.draft = withMessage(apiClient.draft, blankMessage());
  apiClient.showRequestView();
}

if (typeof window !== 'undefined') {
  window.addEventListener('otto:auth-changed', () => { messageConnections.reset(); messageConnections.close(); });
}
