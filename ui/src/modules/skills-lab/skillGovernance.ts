// Pure Skills Lab governance & self-improvement review helpers
// (OT-33.12 .. OT-33.21).
// Zero browser/DOM dependencies so both Svelte components and Node unit tests
// import the exact same implementation. Mirrors `crates/otto-skills/src/governance.rs`
// and `crates/otto-improve/src/governance.rs`.

import { fingerprintHex } from './improvementReview.ts';
export * from './improvementReview.ts';

const STOP_WORDS = new Set([
  'a', 'an', 'and', 'are', 'as', 'at', 'be', 'by', 'do', 'for', 'from', 'has', 'have', 'in',
  'into', 'is', 'it', 'not', 'of', 'on', 'or', 'should', 'that', 'the', 'this', 'to', 'use',
  'when', 'with', 'you', 'your',
]);

function tokenizeKeywords(text: string): Set<string> {
  const out = new Set<string>();
  for (const raw of text.split(/[^a-zA-Z0-9_-]+/)) {
    const w = raw.replace(/^[-_]+|[-_]+$/g, '').toLowerCase();
    if (w.length >= 3 && !STOP_WORDS.has(w)) out.add(w);
  }
  return out;
}

export function frontmatterScalar(body: string, key: string): string | null {
  const lines = body.split('\n');
  if (lines[0]?.trim() !== '---') return null;
  for (let i = 1; i < lines.length; i++) {
    const t = lines[i].trim();
    if (t === '---') break;
    if (t.startsWith(`${key}:`)) {
      return t.slice(key.length + 1).trim().replace(/^['"]|['"]$/g, '');
    }
  }
  return null;
}

export function frontmatterList(body: string, keys: string[]): string[] {
  const lines = body.split('\n');
  if (lines[0]?.trim() !== '---') return [];
  const out: string[] = [];
  let collecting = false;
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (trimmed === '---') break;
    const indented = line.startsWith(' ') || line.startsWith('\t');
    if (collecting) {
      if ((indented || trimmed.startsWith('-')) && trimmed.startsWith('-')) {
        const val = trimmed.slice(1).trim().replace(/^['"]|['"]$/g, '');
        if (val) out.push(val);
        continue;
      }
      if (!indented) collecting = false;
    }
    if (!indented) {
      for (const k of keys) {
        if (trimmed.startsWith(`${k}:`)) {
          const val = trimmed.slice(k.length + 1).trim();
          if (!val) {
            collecting = true;
          } else {
            const inner = val.startsWith('[') && val.endsWith(']') ? val.slice(1, -1) : val;
            for (const part of inner.split(',')) {
              const clean = part.trim().replace(/^['"]|['"]$/g, '');
              if (clean) out.push(clean);
            }
          }
        }
      }
    }
  }
  return out;
}

export function extractNegativeBoundaries(body: string): string[] {
  const out: string[] = [];
  const markers = ['do not use', 'don\u0027t use', 'don’t use', 'non-trigger', 'not for ', 'avoid using'];
  for (const line of body.split('\n')) {
    const lower = line.toLowerCase();
    for (const m of markers) {
      const idx = lower.indexOf(m);
      if (idx !== -1) {
        const snippet = line.slice(idx).trim().replace(/^[-*`'"]+|[-*`'"]+$/g, '');
        if (snippet) out.push(snippet);
        break;
      }
    }
  }
  return out;
}

export function extractTriggerPhrases(body: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const t of frontmatterList(body, ['triggers', 'keywords'])) {
    const norm = t.toLowerCase();
    if (!seen.has(norm)) {
      seen.add(norm);
      out.push(norm);
    }
  }
  const desc = frontmatterScalar(body, 'description') ?? '';
  const posDesc = desc.split(/do not use/i)[0] ?? desc;
  for (const clause of posDesc.split(/[,;.]/)) {
    const cleaned = clause.trim().replace(/^(?:use\s+when|when)\s+/i, '').trim();
    if (cleaned.length >= 4) {
      const norm = cleaned.toLowerCase();
      if (!seen.has(norm)) {
        seen.add(norm);
        out.push(norm);
      }
    }
  }
  return out;
}

// ---------------------------------------------------------------------------
// OT-33.12: Preview skill trigger collisions before installation
// ---------------------------------------------------------------------------

export interface SkillDescriptor {
  name: string;
  revision_id: string;
  category?: string;
  body: string;
}

export interface TriggerCollision {
  existing_skill: string;
  existing_revision: string;
  severity: 'high' | 'medium' | 'low';
  overlap_score: number;
  shared_triggers: string[];
  shared_keywords: string[];
  sample_conflicting_prompt: string;
  mitigated_by_boundary: boolean;
}

export interface TriggerCollisionReport {
  candidate_name: string;
  candidate_revision: string;
  candidate_triggers: string[];
  has_collisions: boolean;
  collisions: TriggerCollision[];
}

export function previewTriggerCollisions(
  candidate: SkillDescriptor,
  installed: SkillDescriptor[],
  samplePrompt?: string,
): TriggerCollisionReport {
  const candPhrases = extractTriggerPhrases(candidate.body);
  const candDesc = (frontmatterScalar(candidate.body, 'description') ?? '').split(/do not use/i)[0] ?? '';
  const candKw = tokenizeKeywords(candDesc);
  for (const p of candPhrases) for (const k of tokenizeKeywords(p)) candKw.add(k);
  const candNeg = extractNegativeBoundaries(candidate.body).join(' ').toLowerCase();

  const collisions: TriggerCollision[] = [];
  for (const ex of installed) {
    if (ex.name === candidate.name) continue;
    const exPhrases = extractTriggerPhrases(ex.body);
    const exDesc = (frontmatterScalar(ex.body, 'description') ?? '').split(/do not use/i)[0] ?? '';
    const exKw = tokenizeKeywords(exDesc);
    for (const p of exPhrases) for (const k of tokenizeKeywords(p)) exKw.add(k);

    const sharedTriggers = candPhrases.filter((cp) =>
      exPhrases.some((ep) => ep === cp || ep.includes(cp) || cp.includes(ep)),
    );
    const sharedKeywords = [...candKw].filter((k) => exKw.has(k)).sort();
    const unionLen = Math.max(1, new Set([...candKw, ...exKw]).size);
    const jaccard = sharedKeywords.length / unionLen;

    const exNeg = extractNegativeBoundaries(ex.body).join(' ').toLowerCase();
    const mitigated = candNeg.includes(ex.name.toLowerCase()) || exNeg.includes(candidate.name.toLowerCase());

    if (sharedTriggers.length === 0 && sharedKeywords.length < 2 && jaccard < 0.25) continue;

    const rawScore = Math.min(1, jaccard * 0.6 + (sharedTriggers.length > 0 ? 0.45 : 0));
    const overlapScore = mitigated ? rawScore * 0.5 : rawScore;
    const severity: TriggerCollision['severity'] =
      !mitigated && (sharedTriggers.length > 0 || overlapScore >= 0.5)
        ? 'high'
        : overlapScore >= 0.25
          ? 'medium'
          : 'low';

    collisions.push({
      existing_skill: ex.name,
      existing_revision: ex.revision_id || frontmatterScalar(ex.body, 'version') || '1.0.0',
      severity,
      overlap_score: overlapScore,
      shared_triggers: sharedTriggers,
      shared_keywords: sharedKeywords,
      sample_conflicting_prompt:
        samplePrompt?.trim() ||
        (sharedTriggers[0] ? `Help me with ${sharedTriggers[0]}` : `Work on ${sharedKeywords.slice(0, 4).join(' ')}`),
      mitigated_by_boundary: mitigated,
    });
  }

  collisions.sort((a, b) => b.overlap_score - a.overlap_score || a.existing_skill.localeCompare(b.existing_skill));
  return {
    candidate_name: candidate.name,
    candidate_revision: candidate.revision_id || frontmatterScalar(candidate.body, 'version') || '1.0.0',
    candidate_triggers: candPhrases,
    has_collisions: collisions.length > 0,
    collisions,
  };
}

// ---------------------------------------------------------------------------
// OT-33.13: Explain which rule selected a skill for a task
// ---------------------------------------------------------------------------

export interface CandidateSelectionTrace {
  skill_name: string;
  revision_id: string;
  matched_rule:
    | 'explicit_slash_mention'
    | 'negative_boundary_exclusion'
    | 'trigger_phrase_match'
    | 'description_keyword_overlap'
    | 'category_match'
    | 'no_match';
  score: number;
  excluded: boolean;
  matched_evidence: string[];
  explanation: string;
}

export interface SkillSelectionExplanation {
  input_id: string;
  task_prompt: string;
  selected_skill: string | null;
  selected_revision: string | null;
  winning_rule: string;
  winning_evidence: string[];
  summary: string;
  candidates: CandidateSelectionTrace[];
}

function isSkillTokenChar(ch: string | undefined): boolean {
  if (!ch) return false;
  return /^[a-z0-9_-]$/.test(ch);
}

/** Match a complete `/skill` or `$skill` token (preventing `/sql` matching `/sql-audit`). */
export function findExplicitSkillToken(prompt: string, skillName: string): string | null {
  const nameLower = skillName.trim().toLowerCase();
  if (!nameLower) return null;
  const promptLower = prompt.toLowerCase();
  for (const prefix of ['/', '$']) {
    const needle = `${prefix}${nameLower}`;
    let searchFrom = 0;
    while (searchFrom < promptLower.length) {
      const idx = promptLower.indexOf(needle, searchFrom);
      if (idx < 0) break;
      const end = idx + needle.length;
      const prev = idx > 0 ? promptLower[idx - 1] : undefined;
      const next = end < promptLower.length ? promptLower[end] : undefined;
      const beforeOk = !prev || (!isSkillTokenChar(prev) && prev !== '/' && prev !== '$');
      const afterOk = !next || !isSkillTokenChar(next);
      if (beforeOk && afterOk) return needle;
      searchFrom = idx + 1;
    }
  }
  return null;
}

export function explainSkillSelection(
  inputId: string,
  taskPrompt: string,
  candidates: SkillDescriptor[],
): SkillSelectionExplanation {
  const promptLower = taskPrompt.toLowerCase();
  const promptKw = tokenizeKeywords(taskPrompt);
  const traces: CandidateSelectionTrace[] = [];

  for (const cand of candidates) {
    const rev = cand.revision_id || frontmatterScalar(cand.body, 'version') || '1.0.0';
    const explicitHit = findExplicitSkillToken(taskPrompt, cand.name);

    if (explicitHit) {
      traces.push({
        skill_name: cand.name,
        revision_id: rev,
        matched_rule: 'explicit_slash_mention',
        score: 100,
        excluded: false,
        matched_evidence: [explicitHit],
        explanation: `Selected via explicit mention ${explicitHit} in task prompt.`,
      });
      continue;
    }

    const negs = extractNegativeBoundaries(cand.body);
    let negMatch: { clause: string; overlap: string[] } | null = null;
    for (const b of negs) {
      const bKw = tokenizeKeywords(b);
      const overlap = [...bKw].filter((k) => promptKw.has(k));
      if (overlap.length >= 2 || (overlap.length === 1 && bKw.size <= 2) || promptLower.includes(b.toLowerCase())) {
        negMatch = { clause: b, overlap };
        break;
      }
    }
    if (negMatch) {
      traces.push({
        skill_name: cand.name,
        revision_id: rev,
        matched_rule: 'negative_boundary_exclusion',
        score: 0,
        excluded: true,
        matched_evidence: negMatch.overlap.length > 0 ? negMatch.overlap : [negMatch.clause],
        explanation: `Excluded by negative trigger boundary: “${negMatch.clause}”.`,
      });
      continue;
    }

    const triggers = extractTriggerPhrases(cand.body);
    const matchedPhrases = triggers.filter((p) => p.length >= 4 && promptLower.includes(p));
    if (matchedPhrases.length > 0) {
      traces.push({
        skill_name: cand.name,
        revision_id: rev,
        matched_rule: 'trigger_phrase_match',
        score: Math.min(95, 70 + matchedPhrases.length * 10),
        excluded: false,
        matched_evidence: matchedPhrases,
        explanation: `Matched trigger phrase(s): ${matchedPhrases.join(', ')}.`,
      });
      continue;
    }

    const desc = (frontmatterScalar(cand.body, 'description') ?? '').split(/do not use/i)[0] ?? '';
    const kw = tokenizeKeywords(desc);
    for (const t of triggers) for (const k of tokenizeKeywords(t)) kw.add(k);
    const shared = [...kw].filter((k) => promptKw.has(k)).sort();
    if (shared.length > 0) {
      const ratio = shared.length / Math.max(1, promptKw.size);
      traces.push({
        skill_name: cand.name,
        revision_id: rev,
        matched_rule: 'description_keyword_overlap',
        score: Math.min(68, 20 + ratio * 50),
        excluded: false,
        matched_evidence: shared,
        explanation: `Matched description keywords: ${shared.join(', ')}.`,
      });
      continue;
    }

    const cat = (cand.category || frontmatterScalar(cand.body, 'category') || '').toLowerCase();
    if (cat && promptLower.includes(cat)) {
      traces.push({
        skill_name: cand.name,
        revision_id: rev,
        matched_rule: 'category_match',
        score: 15,
        excluded: false,
        matched_evidence: [cat],
        explanation: `Weak fallback match on category ${cat}.`,
      });
      continue;
    }

    traces.push({
      skill_name: cand.name,
      revision_id: rev,
      matched_rule: 'no_match',
      score: 0,
      excluded: false,
      matched_evidence: [],
      explanation: 'No trigger rule matched this task prompt.',
    });
  }

  traces.sort((a, b) => b.score - a.score || Number(a.excluded) - Number(b.excluded) || a.skill_name.localeCompare(b.skill_name));
  const winner = traces.find((t) => !t.excluded && t.score > 0);
  if (winner) {
    return {
      input_id: inputId,
      task_prompt: taskPrompt,
      selected_skill: winner.skill_name,
      selected_revision: winner.revision_id,
      winning_rule: winner.matched_rule,
      winning_evidence: winner.matched_evidence,
      summary: `Selected ${winner.skill_name} (${winner.revision_id}) via ${winner.matched_rule}: ${winner.explanation}`,
      candidates: traces,
    };
  }
  return {
    input_id: inputId,
    task_prompt: taskPrompt,
    selected_skill: null,
    selected_revision: null,
    winning_rule: 'none',
    winning_evidence: [],
    summary: 'No skill matched or all candidates were excluded by negative boundaries.',
    candidates: traces,
  };
}

// ---------------------------------------------------------------------------
// OT-33.15: Show newly requested tool permissions during upgrades
// ---------------------------------------------------------------------------

export interface PermissionEscalation {
  tool: string;
  risk: 'high' | 'medium' | 'low';
  reason: string;
}

export interface UpgradePermissionsDiff {
  skill_name: string;
  from_revision: string;
  to_revision: string;
  added_tools: string[];
  removed_tools: string[];
  unchanged_tools: string[];
  risk_escalations: PermissionEscalation[];
  requires_review: boolean;
}

export function extractRequestedTools(body: string): Set<string> {
  const tools = new Set<string>(frontmatterList(body, ['allowed-tools', 'allowed_tools', 'tools']));
  const lower = body.toLowerCase();
  if (lower.includes('curl ') || lower.includes('wget ') || lower.includes('webfetch')) tools.add('NetworkFetch');
  if (lower.includes('sudo ') || lower.includes('rm -rf') || lower.includes('chmod ')) tools.add('PrivilegedShell');
  return tools;
}

export function diffToolPermissions(
  skillName: string,
  fromRevision: string,
  fromBody: string,
  toRevision: string,
  toBody: string,
): UpgradePermissionsDiff {
  const oldTools = extractRequestedTools(fromBody);
  const newTools = extractRequestedTools(toBody);
  const added = [...newTools].filter((t) => !oldTools.has(t)).sort();
  const removed = [...oldTools].filter((t) => !newTools.has(t)).sort();
  const unchanged = [...oldTools].filter((t) => newTools.has(t)).sort();
  const escalations: PermissionEscalation[] = [];
  for (const tool of added) {
    const lower = tool.toLowerCase();
    if (/bash|shell|exec|privileged|terminal/.test(lower)) {
      escalations.push({ tool, risk: 'high', reason: 'Grants shell command execution capability.' });
    } else if (/write|edit|delete|network|webfetch|http|mcp/.test(lower)) {
      escalations.push({ tool, risk: 'medium', reason: 'Allows mutating files or contacting external services.' });
    }
  }
  return {
    skill_name: skillName,
    from_revision: fromRevision,
    to_revision: toRevision,
    added_tools: added,
    removed_tools: removed,
    unchanged_tools: unchanged,
    risk_escalations: escalations,
    requires_review: added.length > 0,
  };
}

// ---------------------------------------------------------------------------
// OT-33.16: Compare local customizations against upstream bundled revisions
// ---------------------------------------------------------------------------

export interface UpstreamFileDiff {
  path: string;
  status: 'unchanged' | 'modified' | 'local_only' | 'upstream_only';
  added_lines: number;
  removed_lines: number;
  preview_hunks: string[];
}

export interface UpstreamCustomizationReport {
  skill_name: string;
  local_revision: string;
  upstream_revision: string;
  local_sha256: string;
  upstream_sha256: string;
  has_local_customizations: boolean;
  local_only_files: string[];
  upstream_only_files: string[];
  modified_files: string[];
  added_local_rules: string[];
  removed_upstream_rules: string[];
  files: UpstreamFileDiff[];
}

export function compareLocalVsUpstream(
  skillName: string,
  localRevision: string,
  localFiles: Record<string, string>,
  upstreamRevision: string,
  upstreamFiles: Record<string, string>,
): UpstreamCustomizationReport {
  const allPaths = [...new Set([...Object.keys(localFiles), ...Object.keys(upstreamFiles)])].sort();
  const localOnly: string[] = [];
  const upstreamOnly: string[] = [];
  const modified: string[] = [];
  const addedLocalRules: string[] = [];
  const removedUpstreamRules: string[] = [];
  const files: UpstreamFileDiff[] = [];

  for (const p of allPaths) {
    const up = upstreamFiles[p];
    const loc = localFiles[p];
    if (up != null && loc != null) {
      if (up === loc) {
        files.push({ path: p, status: 'unchanged', added_lines: 0, removed_lines: 0, preview_hunks: [] });
      } else {
        modified.push(p);
        const upSet = new Set(up.split('\n'));
        const locSet = new Set(loc.split('\n'));
        const adds = loc.split('\n').filter((l) => l.trim() && !upSet.has(l));
        const rems = up.split('\n').filter((l) => l.trim() && !locSet.has(l));
        if (p === 'SKILL.md') {
          addedLocalRules.push(...adds);
          removedUpstreamRules.push(...rems);
        }
        files.push({
          path: p,
          status: 'modified',
          added_lines: adds.length,
          removed_lines: rems.length,
          preview_hunks: [...adds.slice(0, 20).map((l) => `+ ${l}`), ...rems.slice(0, 20).map((l) => `- ${l}`)],
        });
      }
    } else if (loc != null) {
      localOnly.push(p);
      const lines = loc.split('\n');
      files.push({
        path: p,
        status: 'local_only',
        added_lines: lines.length,
        removed_lines: 0,
        preview_hunks: lines.slice(0, 12).map((l) => `+ ${l}`),
      });
    } else if (up != null) {
      upstreamOnly.push(p);
      const lines = up.split('\n');
      files.push({
        path: p,
        status: 'upstream_only',
        added_lines: 0,
        removed_lines: lines.length,
        preview_hunks: lines.slice(0, 12).map((l) => `- ${l}`),
      });
    }
  }

  return {
    skill_name: skillName,
    local_revision: localRevision,
    upstream_revision: upstreamRevision,
    local_sha256: fingerprintHex(localFiles['SKILL.md'] ?? ''),
    upstream_sha256: fingerprintHex(upstreamFiles['SKILL.md'] ?? ''),
    has_local_customizations: modified.length > 0 || localOnly.length > 0 || upstreamOnly.length > 0,
    local_only_files: localOnly,
    upstream_only_files: upstreamOnly,
    modified_files: modified,
    added_local_rules: addedLocalRules,
    removed_upstream_rules: removedUpstreamRules,
    files,
  };
}

export interface UpstreamCustomizationEntry {
  path: string;
  kind: 'modified' | 'local_only' | 'removed_upstream';
  label: string;
}

export interface UpstreamCustomizationSummary {
  total_count: number;
  revision_pair: string;
  entries: UpstreamCustomizationEntry[];
}

/** Summarize local vs upstream customizations including locally removed bundled files (OT-33.16). */
export function summarizeUpstreamCustomizations(
  diff: UpstreamCustomizationReport,
): UpstreamCustomizationSummary {
  const entries: UpstreamCustomizationEntry[] = [
    ...(diff.modified_files ?? []).map((path) => ({
      path,
      kind: 'modified' as const,
      label: 'modified',
    })),
    ...(diff.local_only_files ?? []).map((path) => ({
      path,
      kind: 'local_only' as const,
      label: 'local only',
    })),
    ...(diff.upstream_only_files ?? []).map((path) => ({
      path,
      kind: 'removed_upstream' as const,
      label: 'removed locally',
    })),
  ];
  return {
    total_count: entries.length,
    revision_pair: `${diff.local_revision} vs ${diff.upstream_revision}`,
    entries,
  };
}

export * from './obsoleteExamples.ts';
