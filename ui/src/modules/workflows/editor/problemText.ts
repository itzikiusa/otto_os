// A validation problem in plain words (pure): it names WHICH step (or
// connection) it is about and swaps the engine's parameter keys for the
// inspector's labels, so "continue_from must name an earlier Agent step…"
// reads "“Write tests”: “Continue the conversation of” must name an earlier
// Agent step…". The engine's messages stay the source of truth.
import type { WorkflowGraph, WorkflowValidationIssue } from '../../../lib/api/types';

/** Engine keys → the label the inspector shows for them. */
const KEY_WORDS: Record<string, string> = {
  continue_from: '“Continue the conversation of”',
  summary_intro_from: '“Summary intro from”',
  timeout_s: 'a time limit',
  max_iterations: 'the most rounds',
  repo_id: 'a repository',
  story_id: 'a story',
  binds: 'values',
  expr: 'condition',
};

export function plainKeys(text: string): string {
  return text.replace(/\b(continue_from|summary_intro_from|timeout_s|max_iterations|repo_id|story_id|binds|expr)\b/g, (k) => KEY_WORDS[k] ?? k);
}

const label = (graph: WorkflowGraph, id: string | null | undefined): string | null => {
  if (!id) return null;
  const n = graph.nodes.find((x) => x.id === id);
  return n ? n.name || n.kind : null;
};

/** "“Write tests”: set a time limit before running." — prefixed with the step
 *  (or "Connection “A” → “B”") unless the message already starts with it. */
export function problemText(issue: Pick<WorkflowValidationIssue, 'message' | 'node_id' | 'edge_id'>, graph: WorkflowGraph): string {
  const msg = plainKeys(issue.message.trim());
  const step = label(graph, issue.node_id);
  if (step) {
    if (msg.startsWith(`${step}:`)) return `“${step}”${msg.slice(step.length)}`;
    return `“${step}”: ${msg.charAt(0).toUpperCase()}${msg.slice(1)}`;
  }
  const edge = issue.edge_id ? graph.edges.find((e) => e.id === issue.edge_id) : undefined;
  if (edge) {
    const from = label(graph, edge.source) ?? edge.source;
    const to = label(graph, edge.target) ?? edge.target;
    return `Connection “${from}” → “${to}”: ${msg}`;
  }
  return msg;
}
