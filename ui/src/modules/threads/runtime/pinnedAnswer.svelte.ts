// Reactive per-thread store wrapping pinnedAnswerModel.ts for RuntimeThread.svelte (OT-03.15).
import {
  createPinnedAnswerRegistry,
  getPinnedAnswer,
  pinAnswerForThread,
  togglePinnedAnswerCollapsed,
  unpinAnswerForThread,
  type PinnedAnswerRef,
} from './pinnedAnswerModel';

class PinnedAnswersStore {
  private registry = $state.raw(createPinnedAnswerRegistry());

  forThread(threadId: string | null | undefined): PinnedAnswerRef | null {
    return getPinnedAnswer(this.registry, threadId);
  }

  pin(input: Parameters<typeof pinAnswerForThread>[1]): void {
    this.registry = pinAnswerForThread(this.registry, input);
  }

  unpin(threadId: string): void {
    this.registry = unpinAnswerForThread(this.registry, threadId);
  }

  toggleCollapse(threadId: string): void {
    this.registry = togglePinnedAnswerCollapsed(this.registry, threadId);
  }
}

export const pinnedAnswers = new PinnedAnswersStore();
