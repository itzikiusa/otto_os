import type { EvalFinding, EvalIteration, EvalValidationState, SkillEval } from '../../lib/api/types';
import { downloadBlob } from '../../lib/downloadBlob.ts';
import { runStatus, sentenceCase, type BadgeTone, type StatusInfo } from '../../lib/status.ts';
import {
  buildComparisonRecipeFromEvals,
  captureMinimalFailingInput,
  opaqueInputIdForEval,
  type MinimalFailingInput,
} from './evalAnalytics.ts';

const EVAL_PHASES = new Set(['implementing', 'validating', 'improving']);

export function evalStatus(raw: string): StatusInfo {
  return EVAL_PHASES.has(raw) ? { ...runStatus('running'), key: raw, label: sentenceCase(raw) } : runStatus(raw);
}

export function runSignature(r: SkillEval): string {
  const parts = [
    r.status,
    `${r.best_score ?? ''}`,
    `${r.best_iteration ?? ''}`,
    r.error ?? '',
    r.summary ?? '',
    r.promoted_at ?? '',
    `${r.iterations.length}`,
  ];
  for (const it of r.iterations) {
    parts.push(
      `${it.id}|${it.status}|${it.score}|${it.human_rating ?? ''}|${it.human_note ?? ''}|${it.scoring?.proof_status ?? ''}|${it.scoring?.composite ?? ''}|${it.impl_summary?.length ?? 0}|${it.improvement_summary?.length ?? 0}|${it.skill_after?.length ?? 0}|${it.skill_diff?.length ?? 0}|${it.worktree_path ?? ''}|${it.impl_session_id ?? ''}`,
    );
    for (const a of it.agents) {
      parts.push(`${a.status}|${a.passed}|${a.score}|${a.findings.length}|${a.note ?? ''}|${a.session_id ?? ''}`);
    }
  }
  return parts.join('\u0001');
}

export function scoreTone(n: number): BadgeTone {
  if (n >= 85) return 'ok';
  if (n >= 60) return 'warn';
  return 'bad';
}

export function findingCount(it: EvalIteration): number {
  return it.agents.reduce((sum, a) => sum + a.findings.length, 0);
}

export function unifiedDiffLineClass(line: string): string {
  if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ')) return 'hdr';
  if (line.startsWith('@@')) return 'hunk';
  if (line.startsWith('+')) return 'add';
  if (line.startsWith('-')) return 'del';
  return 'ctx';
}

export function valKey(itId: string, a: EvalValidationState, i: number): string {
  return `${itId}:${a.name}:${i}`;
}

function fkey(validation: string, f: EvalFinding): string {
  return `${validation}|${f.issue.toLowerCase().split(/\s+/).join(' ').slice(0, 80)}`;
}

function iterKeys(it: EvalIteration): Set<string> {
  const s = new Set<string>();
  for (const a of it.agents) for (const f of a.findings) s.add(fkey(a.validation, f));
  return s;
}

export function computeRegression(
  run: SkillEval | null,
  idx: number,
): { fixed: number; introduced: number } | null {
  if (!run || idx === 0) return null;
  const prev = run.iterations[idx - 1];
  const cur = run.iterations[idx];
  if (!prev || prev.status !== 'done' || cur.status !== 'done') return null;
  const pk = iterKeys(prev);
  const ck = iterKeys(cur);
  let fixed = 0;
  let introduced = 0;
  for (const k of pk) if (!ck.has(k)) fixed++;
  for (const k of ck) if (!pk.has(k)) introduced++;
  return { fixed, introduced };
}

export function skillContent(it: EvalIteration, source: 'tested' | 'improved'): string {
  return source === 'improved' ? (it.skill_after ?? '') : it.skill_before;
}

export function triggerSkillDownload(it: EvalIteration, source: 'tested' | 'improved'): void {
  const blob = new Blob([skillContent(it, source)], { type: 'text/markdown' });
  downloadBlob(blob, `${it.skill_name}${source === 'improved' ? '-improved' : ''}.SKILL.md`);
}

function extractBacktickCmd(detail: string | null | undefined): string {
  const m = /`([^`]+)`/.exec(detail ?? '');
  return m?.[1]?.trim() ?? '';
}

function normalizeCheckLabels(raw: unknown): Array<{ name: string; cmd: string; label: string }> {
  if (!Array.isArray(raw)) return [];
  const out: Array<{ name: string; cmd: string; label: string }> = [];
  for (const item of raw) {
    if (typeof item === 'string' && item.trim()) {
      const s = item.trim();
      const colon = s.indexOf(':');
      if (colon > 0) {
        const name = s.slice(0, colon).trim();
        const cmd = s.slice(colon + 1).trim();
        out.push({ name, cmd: cmd || s, label: s });
      } else {
        out.push({ name: 'check', cmd: s, label: s });
      }
    } else if (item && typeof item === 'object') {
      const obj = item as Record<string, unknown>;
      const cmd = typeof obj.cmd === 'string' ? obj.cmd.trim() : '';
      const name = typeof obj.name === 'string' ? obj.name.trim() : 'fixture';
      if (cmd) out.push({ name, cmd, label: `${name}: ${cmd}` });
    }
  }
  return out;
}

export function buildMinimalFailureForIteration(
  run: SkillEval,
  it: EvalIteration,
): MinimalFailingInput | null {
  const cfg = (run.config ?? {}) as Record<string, unknown>;
  const snapCriteria = (cfg.criteria_snapshot ?? {}) as Record<string, unknown>;
  const effectiveTestCmd =
    (typeof snapCriteria.test_cmd === 'string' && snapCriteria.test_cmd.trim()) ||
    (typeof cfg.test_cmd === 'string' && cfg.test_cmd.trim()) ||
    '';
  const effectiveLintCmd =
    (typeof snapCriteria.lint_cmd === 'string' && snapCriteria.lint_cmd.trim()) ||
    (typeof cfg.lint_cmd === 'string' && cfg.lint_cmd.trim()) ||
    '';
  const checks = [
    ...normalizeCheckLabels(snapCriteria.required_checks),
    ...normalizeCheckLabels(cfg.required_checks),
  ];

  // OT-33.10: pick the repro command from the ACTUAL failing signal/fixture
  // first (e.g. when tests pass and lint fails, supply the lint command, NOT
  // the passing test command!), then fall back to effective configuration.
  let reproCmd = '';
  const testsFailed = Boolean(it.scoring?.tests.ran && it.scoring.tests.score < 100);
  const lintFailed = Boolean(it.scoring?.lint.ran && it.scoring.lint.score < 100);
  if (testsFailed) {
    reproCmd = extractBacktickCmd(it.scoring?.tests.detail) || effectiveTestCmd;
  } else if (lintFailed) {
    reproCmd = extractBacktickCmd(it.scoring?.lint.detail) || effectiveLintCmd;
  } else if (checks.length > 0) {
    const failureText = [
      it.note ?? '',
      ...it.agents.flatMap((a) => [
        a.note ?? '',
        ...a.findings.map((f) => `${f.issue} ${f.suggestion ?? ''} ${f.location ?? ''}`),
      ]),
    ]
      .join(' ')
      .toLowerCase();
    const matched = checks.find(
      (c) => failureText.includes(c.name.toLowerCase()) || failureText.includes(c.cmd.toLowerCase()),
    );
    if (matched) reproCmd = matched.cmd;
  }
  if (!reproCmd) {
    reproCmd = effectiveTestCmd || effectiveLintCmd || checks[0]?.cmd || '';
  }

  return captureMinimalFailingInput(
    opaqueInputIdForEval(run),
    `iter-${it.iter}`,
    it.skill_name,
    run.task,
    reproCmd,
    it,
  );
}

export function buildRecipeJsonForRun(run: SkillEval): string {
  const recipe = buildComparisonRecipeFromEvals([run]);
  return JSON.stringify(recipe, null, 2);
}


/** Toggle one expanded section without mutating the previous set. */
export function toggleRunSection(set: Set<string>, key: string): Set<string> {
  const next = new Set(set);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  return next;
}
