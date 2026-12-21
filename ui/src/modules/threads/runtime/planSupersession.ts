// OT-03.19: Reveal which newer edit superseded an earlier plan step.
// Matches earlier plan steps against subsequent file edits and revised plan
// turns within the same thread, surfacing concrete supersession provenance.

export interface PlanStepEntry {
  id: string;
  threadId: string;
  stepIndex: number;
  turnId: string;
  turnNumber: number;
  label: string;
  status: 'pending' | 'in_progress' | 'completed';
  /** Optional explicit files or symbols targeted by this plan step. */
  targetPaths?: readonly string[];
}

export interface ThreadEditRecord {
  id: string;
  threadId: string;
  turnId: string;
  turnNumber: number;
  filePath: string;
  summary: string;
  at: string;
  /** Optional explicit plan step IDs this edit supersedes. */
  supersedesStepIds?: readonly string[];
}

export interface PlanStepSupersession {
  stepId: string;
  stepIndex: number;
  stepTurnNumber: number;
  supersededByTurnId: string;
  supersededByTurnNumber: number;
  supersededByEditId: string;
  filePath: string;
  editSummary: string;
  at: string;
  badgeText: string;
}

export interface AnnotatedPlanStep extends PlanStepEntry {
  superseded: boolean;
  supersession: PlanStepSupersession | null;
}

const FILE_HINT_RE = /(?:[A-Za-z0-9._-]+\/)+[A-Za-z0-9._-]+(?:\.[A-Za-z0-9]+)?|\b[A-Za-z0-9._-]+\.(?:ts|tsx|js|jsx|svelte|rs|py|go|sql|md|json|css|toml|yaml|yml)\b/g;

function normPath(p: string): string {
  return p.trim().replace(/\\/g, '/').replace(/^\.\//, '').toLowerCase();
}

function baseName(p: string): string {
  const n = normPath(p);
  const idx = n.lastIndexOf('/');
  return idx >= 0 ? n.slice(idx + 1) : n;
}

function extractPathsFromStep(step: PlanStepEntry): string[] {
  const raw = [...(step.targetPaths ?? [])];
  FILE_HINT_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = FILE_HINT_RE.exec(step.label)) !== null) {
    raw.push(m[0]);
  }
  return [...new Set(raw.map(normPath).filter(Boolean))];
}

function extractStepKeywords(label: string): Set<string> {
  const words = label.toLowerCase().match(/[a-z0-9_]{4,}/g) ?? [];
  const stop = new Set(['step', 'update', 'change', 'modify', 'edit', 'with', 'from', 'into', 'that', 'this', 'file', 'files']);
  return new Set(words.filter((w) => !stop.has(w)));
}

/** Annotate each plan step of `threadId` with the newest subsequent edit that
 *  superseded it (strictly after `step.turnNumber`). Edits from sibling threads
 *  are never matched. */
export function detectPlanSupersessions(
  threadId: string,
  steps: readonly PlanStepEntry[],
  edits: readonly ThreadEditRecord[],
): AnnotatedPlanStep[] {
  const ownSteps = steps.filter((s) => s.threadId === threadId);
  const ownEdits = edits
    .filter((e) => e.threadId === threadId)
    .slice()
    .sort((a, b) => a.turnNumber - b.turnNumber || Date.parse(a.at) - Date.parse(b.at));

  return ownSteps.map((step) => {
    const stepPaths = extractPathsFromStep(step);
    const stepPathSet = new Set(stepPaths);
    const stepBaseSet = new Set(stepPaths.map(baseName));
    const stepKeywords = extractStepKeywords(step.label);

    let latestMatch: ThreadEditRecord | null = null;
    for (const edit of ownEdits) {
      if (edit.turnNumber <= step.turnNumber) continue;

      const explicit = edit.supersedesStepIds?.includes(step.id) ?? false;
      const editNorm = normPath(edit.filePath);
      const editBase = baseName(edit.filePath);
      const pathMatch =
        stepPathSet.has(editNorm) ||
        stepPaths.some((sp) => editNorm.endsWith(`/${sp}`) || sp.endsWith(`/${editNorm}`)) ||
        (stepBaseSet.has(editBase) && editBase.length >= 4);

      let keywordMatch = false;
      if (!explicit && !pathMatch && stepKeywords.size >= 2) {
        const editWords = extractStepKeywords(`${edit.filePath} ${edit.summary}`);
        let overlap = 0;
        for (const w of stepKeywords) if (editWords.has(w)) overlap++;
        keywordMatch = overlap >= 2;
      }

      if (explicit || pathMatch || keywordMatch) {
        latestMatch = edit;
      }
    }

    if (!latestMatch) {
      return { ...step, superseded: false, supersession: null };
    }

    const supersession: PlanStepSupersession = {
      stepId: step.id,
      stepIndex: step.stepIndex,
      stepTurnNumber: step.turnNumber,
      supersededByTurnId: latestMatch.turnId,
      supersededByTurnNumber: latestMatch.turnNumber,
      supersededByEditId: latestMatch.id,
      filePath: latestMatch.filePath,
      editSummary: latestMatch.summary,
      at: latestMatch.at,
      badgeText: `Superseded by turn #${latestMatch.turnNumber} (${baseName(latestMatch.filePath)})`,
    };

    return {
      ...step,
      superseded: true,
      supersession,
    };
  });
}

/** Derive a `Map<stepId, PlanStepSupersession>` directly from a thread's live
 *  `PlanArtifact`, timeline items, and turns so RuntimePlan highlights steps
 *  superseded by later edits and jumps to the superseding edit item (OT-03.19). */
export function derivePlanSupersessionMap(
  threadId: string,
  plan: { turn_id: string | null; steps: readonly { id: string; text: string; status: string }[] } | null | undefined,
  items: readonly {
    id: string;
    type: string;
    turn_id?: string | null;
    updated_at?: string | null;
    file_name?: string | null;
    input?: unknown;
    status?: string;
    title?: string | null;
    tool_name?: string | null;
  }[],
  turns: readonly { id: string; ordinal?: number }[],
): Map<string, PlanStepSupersession> {
  const out = new Map<string, PlanStepSupersession>();
  const planTurnId = plan?.turn_id;
  if (!planTurnId || !plan?.steps.length) return out;
  const turnIndex = new Map<string, number>();
  turns.forEach((t, idx) => turnIndex.set(t.id, t.ordinal ?? idx + 1));
  const planTurnNumber = turnIndex.get(planTurnId);
  if (planTurnNumber === undefined) return out;

  const stepEntries: PlanStepEntry[] = plan.steps.map((s, idx) => ({
    id: s.id,
    threadId,
    stepIndex: idx,
    turnId: planTurnId,
    turnNumber: planTurnNumber,
    label: s.text,
    status: s.status === 'completed' ? 'completed' : s.status === 'running' || s.status === 'in_progress' ? 'in_progress' : 'pending',
  }));

  const editRecords: ThreadEditRecord[] = [];
  for (const it of items) {
    if (it.status && it.status !== 'completed') continue;
    const tId = it.turn_id;
    if (!tId) continue;
    const tNum = turnIndex.get(tId);
    if (tNum === undefined || tNum <= planTurnNumber) continue;
    let filePath = '';
    if (it.type === 'file_change') filePath = it.file_name?.trim() ?? '';
    if (it.type === 'dynamic_tool' && /^(?:edit|write|patch|create|update|str_replace|apply_patch)/i.test(it.tool_name ?? '')) {
      const input = it.input;
      if (input && typeof input === 'object') {
        if ('file_path' in input && typeof input.file_path === 'string') filePath = input.file_path.trim();
        else if ('path' in input && typeof input.path === 'string') filePath = input.path.trim();
      }
    }
    if (!filePath) continue;
    editRecords.push({
      id: it.id,
      threadId,
      turnId: tId,
      turnNumber: tNum,
      filePath,
      summary: (it.title ?? filePath).trim(),
      at: it.updated_at ?? new Date(0).toISOString(),
    });
  }

  for (const ann of detectPlanSupersessions(threadId, stepEntries, editRecords)) {
    if (ann.superseded && ann.supersession) {
      out.set(ann.id, ann.supersession);
    }
  }
  return out;
}
