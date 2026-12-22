// What an analysis agent reported, and the lenses shown before the catalog
// has loaded.
import { safeJsonParseObject } from '../../lib/safeJson';
import type { ProductLens } from '../../lib/api/types';

export const FALLBACK_LENSES: ProductLens[] = [
  { skill: 'po-story-overview',           label: 'PO Overview',          description: '', default_on: true },
  { skill: 'story-architecture-overview', label: 'Architecture',         description: '', default_on: true },
  { skill: 'story-clarifying-questions',  label: 'Clarifying questions', description: '', default_on: true },
];

interface OpenQuestion { text: string; rationale: string; category: string; }
interface SuggestedLearning { kind: string; title: string; body: string; }
export interface Findings {
  summary?: string;
  related_repos?: string[];
  functionalities?: string[];
  integration_points?: string[];
  risks?: string[];
  open_questions?: OpenQuestion[];
  suggested_learnings?: SuggestedLearning[];
}

export function parseFindings(json: string | null): Findings | null {
  if (!json) return null;
  const p = safeJsonParseObject<Record<string, unknown>>(json, {}); return Object.keys(p).length ? (p as unknown as Findings) : null;
}
