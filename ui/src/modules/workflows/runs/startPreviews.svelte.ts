import type { Workflow } from '../../../lib/api/types';
import { loadErrorText } from '../../../lib/loadError';
import { fieldsOf, preview, type RequestMeta } from '../inspector/variables';
import { savedRequest } from '../inspector/savedRequest';

/** Load only referenced requests and discard stale replies on workflow changes.
 * No request is executed. Input edits re-render without fetching again. */
export function startPreviews(workflow: () => Workflow | null, input: () => Record<string, unknown>) {
  const nodes = $derived(workflow()?.graph.nodes.filter(n =>
    (n.kind === 'agent_prompt' && /\{(?:input|steps)\./.test(String(fieldsOf(n.params).prompt ?? ''))) ||
    (n.kind === 'api_run' && (fieldsOf(n.params).request_id || fieldsOf(n.params).path_bindings))) ?? []);
  let saved = $state.raw<Map<string, RequestMeta>>(new Map());
  let error = $state('');
  let retry = $state(0);
  $effect(() => {
    const wsId = workflow()?.workspace_id;
    const ids = [...new Set(nodes.map(n => fieldsOf(n.params).request_id)
      .filter((id): id is string => typeof id === 'string' && !!id))];
    retry;
    saved = new Map();
    error = '';
    if (!wsId || !ids.length) return;
    let obsolete = false;
    void (async () => {
      const loaded = new Map<string, RequestMeta>();
      for (const id of ids) {
        if (obsolete) return;
        loaded.set(id, await savedRequest(wsId, id));
      }
      if (!obsolete) saved = loaded;
    })().catch(e => { if (!obsolete) error = loadErrorText(e); });
    return () => { obsolete = true; };
  });
  const rows = $derived.by(() => {
    const wf = workflow();
    if (!wf) return [];
    return nodes.flatMap(node => {
      const meta = saved.get(String(fieldsOf(node.params).request_id));
      const p = preview(wf.graph, node, input(), {}, meta);
      if (!p.sources.length && node.kind !== 'api_run') return [];
      return [{ ...p, id: node.id, title: node.name || node.id, meta }];
    });
  });
  return {
    get rows() { return rows; },
    get error() { return error; },
    get problem() {
      if (error) return 'Check the saved API request before starting.';
      const bad = rows.find(r => r.issue);
      return bad ? bad.title + ' · ' + bad.issue : null;
    },
    retry: () => retry++,
  };
}
