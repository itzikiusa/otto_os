import { createContext } from 'svelte';

interface DraftNavigation {
  outside: (id: string) => boolean;
  showCurrent: () => void;
  position?: { id: string; version: string | null; start: number; end: number; scrollTop: number };
}

export const [getDraftNavigation, setDraftNavigation] = createContext<DraftNavigation>();
