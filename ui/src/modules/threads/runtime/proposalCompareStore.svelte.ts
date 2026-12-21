// Reactive store for comparing two selected agent answers by disputed claims (OT-03.14).
import {
  compareProposalsByDisputedClaims,
  type AgentProposalSource,
  type ProposalComparison,
} from './proposalCompare.ts';

class ProposalCompareStore {
  selected = $state.raw<AgentProposalSource[]>([]);
  modalOpen = $state(false);

  constructor() {
    if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
      window.addEventListener('otto:auth-changed', () => this.clear());
    }
  }

  isSelected(threadId: string, turnId: string): boolean {
    return this.selected.some((s) => s.threadId === threadId && s.turnId === turnId);
  }

  toggle(source: AgentProposalSource): void {
    const idx = this.selected.findIndex((s) => s.threadId === source.threadId && s.turnId === source.turnId);
    if (idx >= 0) {
      this.selected = this.selected.filter((_, i) => i !== idx);
      if (this.selected.length < 2) this.modalOpen = false;
      return;
    }
    const next = this.selected.length >= 2 ? [this.selected[1], source] : [...this.selected, source];
    this.selected = next;
    if (next.length === 2) this.modalOpen = true;
  }

  get comparison(): ProposalComparison | null {
    if (this.selected.length < 2) return null;
    return compareProposalsByDisputedClaims(this.selected[0], this.selected[1]);
  }

  open(): void {
    if (this.selected.length === 2) this.modalOpen = true;
  }

  close(): void {
    this.modalOpen = false;
  }

  clear(): void {
    this.selected = [];
    this.modalOpen = false;
  }
}

export const proposalCompare = new ProposalCompareStore();
