// What each working thread of an agent does right now ("Running cargo test"),
// from the live events of the threads the page already follows. Only what was
// seen is known: before a thread's next step there are no words, and the page
// says how long it has worked instead.
import type { RuntimeEvent, TurnItem } from '../../lib/api/types';

type StepWords = typeof import('./stepWords').stepWords;

class AgentDoing {
  private words = $state<Record<string, string>>({});
  private stepWords: StepWords | null = null;
  private loading = false;
  /** Thread → its newest step, while the wording loads. */
  private early = new Map<string, TurnItem>();

  of(threadId: string): string | null {
    return this.words[threadId] ?? null;
  }

  /** Runs for every streamed piece: writes only when the words change. */
  fold(ev: RuntimeEvent, follows: (threadId: string) => boolean): void {
    const id = ev.session_id;
    if (ev.type === 'turn_item.updated') {
      const item = ev.turn_item;
      if (item.parent_item_id || (item.status !== 'running' && item.status !== 'pending') || !follows(id)) return;
      if (this.stepWords) this.say(id, item);
      else {
        this.early.set(id, item);
        void this.load();
      }
    } else if (ev.type === 'turn.terminal' || ev.type === 'session.closed' || ev.type === 'session.deleted') {
      this.early.delete(id);
      if (id in this.words) delete this.words[id];
    }
  }

  private say(id: string, item: TurnItem): void {
    const words = this.stepWords?.(item);
    if (words && this.words[id] !== words) this.words[id] = words;
  }

  private async load(): Promise<void> {
    if (this.loading) return;
    this.loading = true;
    try {
      this.stepWords = (await import('./stepWords')).stepWords;
      for (const [id, item] of this.early) this.say(id, item);
      this.early.clear();
    } catch {
      /* The page says how long it has worked; the next step tries again. */
    } finally {
      this.loading = false;
    }
  }
}

export const agentDoing = new AgentDoing();
