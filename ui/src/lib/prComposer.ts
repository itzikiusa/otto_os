// The shell supplies Git's composer to other pages without loading Git on boot.
import { createContext, type Component } from 'svelte';
import type { PrSummary } from './api/types';
import type { LazyComponent } from './lazy-component.svelte';

interface ComposerProps {
  repoId: string;
  initialDraft?: { title: string; description: string };
  onclose: () => void;
  oncreated: (pr: PrSummary) => void;
}
export const [getPrComposer, setPrComposer] = createContext<LazyComponent<Component<ComposerProps>>>();
