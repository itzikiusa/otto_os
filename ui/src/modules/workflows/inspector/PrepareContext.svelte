<script lang="ts">
  // prepare_context: fetch the input's Jira ticket into a context file, then
  // (with a prompt) run an agent to consolidate a brief.
  import type { WorkflowNode } from '../../../lib/api/types';
  import IdPicker from './IdPicker.svelte';
  import SkillsField from './SkillsField.svelte';
  import { defaultAgentProvider } from '../../../lib/providers';
  import type { InspectorOptions } from './options.svelte';
  import { jiraAccountOptions, paramBool, paramList, paramStr, type SetParam } from './util';

  let { node, set, pickers }: { node: WorkflowNode; set: SetParam; pickers: InspectorOptions } = $props();
  const skills = $derived(paramList(node, 'skills').split(',').map((s) => s.trim()).filter(Boolean));
</script>

<p class="insp-note">
  Fetches the Jira ticket from the input (if any) into a context file, then
  — if you give it a prompt — runs an agent to consolidate a brief. The
  Provider/Model below drive that agent phase.
</p>
<label for="np-pc-prompt">Prompt (optional — runs an agent when set)</label>
<textarea dir="auto"
  id="np-pc-prompt"
  class="np-prompt np-prompt-lg"
  rows="14"
  placeholder="e.g. Read the ticket + repos and produce a consolidated brief…"
  value={paramStr(node, 'prompt')}
  oninput={(e) => set('prompt', e.currentTarget.value)}
></textarea>
<span class="np-label">Skills</span>
<SkillsField {skills} provider={paramStr(node, 'provider') || defaultAgentProvider()} {pickers} onchange={(v) => set('skills', v)} />
<label for="np-pc-account">Jira account (optional — else the default)</label>
<IdPicker id="np-pc-account" value={paramStr(node, 'account_id')} cache={pickers.accounts} key="me" toOptions={jiraAccountOptions}
  noun="Jira account" emptyLabel="The default Jira account" placeholder="inherits the default Jira account" what="Jira accounts"
  onchange={(v) => set('account_id', v || undefined)} />
<label class="np-chk">
  <input
    type="checkbox"
    checked={paramBool(node, 'require')}
    onchange={(e) => set('require', e.currentTarget.checked || undefined)}
  /> Fail the run if the Jira fetch fails
</label>
