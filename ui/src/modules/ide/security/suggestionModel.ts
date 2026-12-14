import type { SecurityFinding } from '../../../lib/api/types';
import { isReviewGuidance } from './securityViewModel.ts';

// What a saved finding suggests, kept in three separate kinds: the producer's
// recorded words, an explicit upgrade the report names, and the agent draft
// Otto can prepare (never sent by itself). Everything else that a reviewer
// would want before acting is listed as unknown rather than guessed.

export interface RecordedGuidance { source: string; text: string; generic: boolean }
export interface ExplicitUpgrade { pkg: string; from: string | null; to: string }
export interface SuggestionModel {
  guidance: RecordedGuidance | null;
  upgrade: ExplicitUpgrade | null;
  location: string | null;
  unknowns: string[];
}

const VERSION = /^[\w.+~^-]{1,64}$/;
const clean = (value: string | null | undefined) => value?.trim() || '';

export function suggestionModel(f: SecurityFinding): SuggestionModel {
  const pkg = clean(f.package_name);
  const to = clean(f.fixed_version);
  const from = clean(f.installed_version);
  const upgrade = f.check === 'vulnerability' && pkg && VERSION.test(to)
    ? { pkg, from: VERSION.test(from) ? from : null, to } : null;
  const text = clean(f.fix);
  const guidance = text
    ? { source: clean(f.sarif_source?.name) || f.engine || 'the report', text, generic: isReviewGuidance(f) } : null;
  const location = !f.path ? null
    : f.check === 'dast' ? f.path : f.path + (f.line ? ':' + f.line : '');

  const unknowns: string[] = [];
  if (!guidance && !upgrade) unknowns.push('The report records no fix.');
  if (guidance?.generic) unknowns.push('The recorded guidance is generic for this rule.');
  if (upgrade) {
    if (!upgrade.from) unknowns.push('The installed version is not recorded.');
    unknowns.push(`Whether ${upgrade.to} works with this project was not checked.`);
  }
  if (f.check === 'sast' || f.check === 'vulnerability') {
    const reach = f.reachability;
    if (!reach) unknowns.push('Reachability was not assessed.');
    else if (reach.truncated) unknowns.push('Only part of the path was reported.');
    else if (reach.state === 'dependency_only') unknowns.push('No call path from the application was reported.');
  }
  if (f.relevance === 'low_confidence') unknowns.push('The report marks this low confidence.');
  unknowns.push('No change has been proposed yet: no branch, diff or author.');
  unknowns.push('No test evidence is recorded.');
  return { guidance, upgrade, location, unknowns };
}
