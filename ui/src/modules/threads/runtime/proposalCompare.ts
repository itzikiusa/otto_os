// OT-03.14: Compare two agent proposals by disputed claims.
// Extracts atomic structured claims from each proposal with source thread/turn
// provenance and classifies them into disputed (conflicting stances on the same
// topic), agreed, and unique-to-proposal claims.

import { plural } from '../../../lib/plural.ts';

export interface AgentProposalSource {
  threadId: string;
  turnId: string;
  agentLabel: string;
  text: string;
}

export type ClaimStance = 'recommend' | 'reject' | 'neutral';

export interface ProposalClaim {
  id: string;
  threadId: string;
  turnId: string;
  agentLabel: string;
  topic: string;
  normalizedTopic: string;
  stance: ClaimStance;
  statement: string;
}

export interface DisputedClaimPair {
  topic: string;
  claimA: ProposalClaim;
  claimB: ProposalClaim;
  disputeReason: string;
}

export interface ProposalComparison {
  proposalA: Pick<AgentProposalSource, 'threadId' | 'turnId' | 'agentLabel'>;
  proposalB: Pick<AgentProposalSource, 'threadId' | 'turnId' | 'agentLabel'>;
  disputed: DisputedClaimPair[];
  agreed: { topic: string; claimA: ProposalClaim; claimB: ProposalClaim }[];
  uniqueToA: ProposalClaim[];
  uniqueToB: ProposalClaim[];
  summary: string;
}

const REJECT_RE = /\b(?:do\s+not|don['’]t|avoid|never|reject|drop|remove|skip|should\s+not|shouldn['’]t|no\s+need|not\s+use|disable|instead\s+of|without)\b/i;
const RECOMMEND_RE = /\b(?:use|adopt|keep|enable|add|recommend|prefer|should|must|require|run|migrate|store|cache|split)\b/i;

const CLAIM_STOP_WORDS = new Set([
  'the', 'and', 'for', 'with', 'that', 'this', 'from', 'into', 'should', 'must',
  'will', 'would', 'could', 'use', 'using', 'adopt', 'keep', 'enable', 'add',
  'recommend', 'prefer', 'avoid', 'never', 'reject', 'drop', 'remove', 'skip',
  'not', 'dont', 'disable', 'without', 'instead', 'need', 'our', 'their', 'all',
  'only', 'just', 'can', 'are', 'was', 'were', 'has', 'have', 'had', 'make',
  'more', 'less', 'than', 'very', 'well', 'best', 'better', 'option', 'approach',
]);

function splitStatements(text: string): string[] {
  const clean = text.replace(/\r\n?/g, '\n').trim();
  if (!clean) return [];
  const rawLines = clean.split('\n').map((l) => l.replace(/^(?:[-*•]|\d+[.)])\s+/, '').trim()).filter(Boolean);
  const out: string[] = [];
  for (const line of rawLines) {
    for (const part of line.split(/(?<=[.!?])\s+/)) {
      const s = part.trim();
      if (s.length >= 12) out.push(s);
    }
  }
  return out;
}

function classifyStance(statement: string): ClaimStance {
  if (REJECT_RE.test(statement)) return 'reject';
  if (RECOMMEND_RE.test(statement)) return 'recommend';
  return 'neutral';
}

function extractTopicKeywords(statement: string): string[] {
  const words = statement
    .toLowerCase()
    .match(/[a-z0-9_./-]{3,}/g) ?? [];
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of words) {
    const w = raw.replace(/^[^a-z0-9]+|[^a-z0-9]+$/g, '');
    if (w.length < 3 || CLAIM_STOP_WORDS.has(w) || seen.has(w)) continue;
    seen.add(w);
    out.push(w);
  }
  return out;
}

function topicOfStatement(statement: string): { topic: string; normalizedTopic: string; keywords: string[] } {
  // Prefer explicit "Topic: claim" prefix when present.
  const colonIdx = statement.indexOf(':');
  if (colonIdx > 2 && colonIdx <= 36) {
    const prefix = statement.slice(0, colonIdx).replace(/^\*{1,2}|\*{1,2}$/g, '').trim();
    const prefixKeywords = extractTopicKeywords(prefix);
    if (prefixKeywords.length > 0) {
      return {
        topic: prefix,
        normalizedTopic: prefixKeywords.slice(0, 3).join(' '),
        keywords: extractTopicKeywords(statement),
      };
    }
  }
  const keywords = extractTopicKeywords(statement);
  const top = keywords.slice(0, 3);
  return {
    topic: top.join(' ') || statement.slice(0, 32),
    normalizedTopic: top.join(' '),
    keywords,
  };
}

/** Extract structured atomic claims from one agent's proposal. */
export function extractProposalClaims(source: AgentProposalSource): (ProposalClaim & { keywords: string[] })[] {
  const statements = splitStatements(source.text);
  return statements.map((statement, idx) => {
    const { topic, normalizedTopic, keywords } = topicOfStatement(statement);
    return {
      id: `${source.threadId}:${source.turnId}:c${idx + 1}`,
      threadId: source.threadId,
      turnId: source.turnId,
      agentLabel: source.agentLabel,
      topic,
      normalizedTopic,
      stance: classifyStance(statement),
      statement,
      keywords,
    };
  });
}

function keywordOverlap(a: readonly string[], b: readonly string[]): string[] {
  const setB = new Set(b);
  return a.filter((w) => setB.has(w));
}

function stripKeywords(c: ProposalClaim & { keywords: string[] }): ProposalClaim {
  const { keywords: _k, ...claim } = c;
  return claim;
}

/** Compare two proposals and surface every disputed claim pair (opposing
 *  stances or mutually exclusive assertions on the same topic). */
export function compareProposalsByDisputedClaims(
  proposalA: AgentProposalSource,
  proposalB: AgentProposalSource,
): ProposalComparison {
  const claimsA = extractProposalClaims(proposalA);
  const claimsB = extractProposalClaims(proposalB);
  const matchedB = new Set<number>();

  const disputed: DisputedClaimPair[] = [];
  const agreed: { topic: string; claimA: ProposalClaim; claimB: ProposalClaim }[] = [];
  const uniqueToA: ProposalClaim[] = [];

  for (const ca of claimsA) {
    let bestIdx = -1;
    let bestScore = 0;
    let bestShared: string[] = [];

    for (let j = 0; j < claimsB.length; j++) {
      if (matchedB.has(j)) continue;
      const cb = claimsB[j];
      const exactTopic = ca.normalizedTopic && ca.normalizedTopic === cb.normalizedTopic;
      const shared = keywordOverlap(ca.keywords, cb.keywords);
      const score = (exactTopic ? 10 : 0) + shared.length;
      if (score > bestScore && (exactTopic || shared.length >= 2)) {
        bestScore = score;
        bestIdx = j;
        bestShared = shared;
      }
    }

    if (bestIdx < 0) {
      uniqueToA.push(stripKeywords(ca));
      continue;
    }

    matchedB.add(bestIdx);
    const cb = claimsB[bestIdx];
    const topicLabel = ca.topic || cb.topic || bestShared.slice(0, 3).join(', ');
    const opposing =
      (ca.stance === 'recommend' && cb.stance === 'reject') ||
      (ca.stance === 'reject' && cb.stance === 'recommend');
    const divergentNumbers =
      (ca.statement.match(/\b\d+(?:\.\d+)?(?:ms|s|m|h|%|kb|mb|gb)?\b/gi) ?? []).join(',') !==
      (cb.statement.match(/\b\d+(?:\.\d+)?(?:ms|s|m|h|%|kb|mb|gb)?\b/gi) ?? []).join(',');

    if (opposing || (divergentNumbers && ca.statement.toLowerCase() !== cb.statement.toLowerCase())) {
      disputed.push({
        topic: topicLabel,
        claimA: stripKeywords(ca),
        claimB: stripKeywords(cb),
        disputeReason: opposing
          ? `${ca.agentLabel} ${ca.stance}s while ${cb.agentLabel} ${cb.stance}s`
          : `Conflicting concrete targets on ${topicLabel}`,
      });
    } else {
      agreed.push({
        topic: topicLabel,
        claimA: stripKeywords(ca),
        claimB: stripKeywords(cb),
      });
    }
  }

  const uniqueToB = claimsB
    .filter((_, idx) => !matchedB.has(idx))
    .map(stripKeywords);

  const summary =
    disputed.length === 0
      ? `No disputed claims (${agreed.length} agreed)`
      : `${plural(disputed.length, 'disputed claim')} · ${agreed.length} agreed`;

  return {
    proposalA: { threadId: proposalA.threadId, turnId: proposalA.turnId, agentLabel: proposalA.agentLabel },
    proposalB: { threadId: proposalB.threadId, turnId: proposalB.turnId, agentLabel: proposalB.agentLabel },
    disputed,
    agreed,
    uniqueToA,
    uniqueToB,
    summary,
  };
}
