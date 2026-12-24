// The status words of a resource (connections, accounts, clusters), in the one
// vocabulary of statusWords.ts. A file of its own: the shell loads that one.
// Pure (unit/statusWords.test.ts).
import { wordTone, type StatusWord } from './statusWords.ts';

/** A resource's health as its page knows it. */
export type ResourceState = 'connected' | 'reachable' | 'error' | 'auth' | 'unknown';

const RESOURCE_ALIASES: Record<string, ResourceState> = {
  connected: 'connected',
  ok: 'connected',
  up: 'connected',
  healthy: 'connected',
  reachable: 'reachable',
  error: 'error',
  failed: 'error',
  down: 'error',
  unreachable: 'error',
  auth: 'auth',
  unauthorized: 'auth',
  needs_auth: 'auth',
  expired: 'auth',
};

const RESOURCE_WORD: Record<ResourceState, string> = {
  connected: 'Connected',
  reachable: 'Reachable',
  error: 'Can’t connect',
  auth: 'Needs sign-in',
  unknown: 'Not checked',
};

/** Connected · Reachable · Can’t connect · Needs sign-in · Not checked
 *  (anything this vocabulary does not know — never "Unknown"). */
export function resourceWord(raw: string | null | undefined): StatusWord {
  const state = RESOURCE_ALIASES[(raw ?? '').trim().toLowerCase()] ?? 'unknown';
  const word = RESOURCE_WORD[state];
  return { word, tone: wordTone(word) };
}
