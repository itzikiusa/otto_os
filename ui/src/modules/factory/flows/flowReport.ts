import type { FlowRunSnapshot, ThreadFlowCheck } from '../../../lib/api/types';
import { reportMarkdown } from '../../../lib/components/run/runFormat';
import { plural } from '../../../lib/plural';
import { agentMeta, agentRole, checkMeta, compactNumber, durationLabel, findingMeta, plainReason, questionMeta, runMeta, stepMeta, taskMeta } from './flowModel';
import { delegated, inventory, linkedChecks, speedGoal, turnSubject, turnTimeline } from './factoryModel';
import { reportStyle } from './flowReportStyle';

// Use text nodes for all user/agent input. Anchor names use fixed section
// titles and numeric positions only. Never embed raw transcripts, shell
// output, absolute worktree paths or authenticated attachment URLs.
const text = (value: unknown) => String(value ?? '').replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
const paragraph = (v: unknown) => v ? '<p dir="auto">' + text(v) + '</p>' : '';
const chip = (label: string, tone = '') => `<span class="chip ${tone}">${text(label)}</span>`;
const reference = (anchor: string, title: string) => `<a href="#${anchor}" dir="auto">${text(title)}</a>`;
const time = (at: string) => Number.isFinite(Date.parse(at)) ? new Date(at).toLocaleString() : at;

// Only emit fixed tags around escaped text. In particular, a summary cannot
// create a link, image, style, script or form in the downloaded document.
function summaryBody(markdown: string) {
  const inline = (source: string) => text(source)
    .replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
    .replace(/`([^`\n]+)`/g, '<code>$1</code>');
  const parts: string[] = [];
  let code = false;
  for (const line of markdown.split(/\r?\n/)) {
    if (line.startsWith('```')) {
      parts.push(code ? '</code></pre>' : '<pre dir="ltr"><code>');
      code = !code;
    } else if (code) parts.push(text(line) + '\n');
    else if (/^#{1,6} /.test(line)) parts.push('<h3 dir="auto">' + inline(line.replace(/^#{1,6} /, '')) + '</h3>');
    else if (line.trim()) parts.push('<p dir="auto">' + inline(line.replace(/^[-*] /, '• ')) + '</p>');
  }
  if (code) parts.push('</code></pre>');
  return parts.join('');
}

function entry(title: string, status: string, body: string, tone = '', bar = '') {
  return `<details><summary><span dir="auto">${text(title)}${bar}</span>${chip(status, tone)}</summary><div>${body}</div></details>`;
}
const tone = (state: string) => {
  if (['failed', 'needs_decision', 'waiting_input', 'needs_input', 'needs_fixes', 'stalled'].includes(state)) return 'warning';
  if (['passed', 'completed', 'done', 'reverified'].includes(state)) return 'good';
  if (['in_progress', 'in_review', 'running', 'waiting_lock'].includes(state)) return 'current';
  return '';
};

function proof(c: ThreadFlowCheck, taskLink: (id: string) => string) {
  const decision = c.decision ? paragraph('Decision · ' + c.decision.decision.replace(/_/g, ' ') + ' · ' + c.decision.note) : '';
  const metric = c.metric ? paragraph('Baseline ' + (c.metric.baseline ?? 'unavailable') + ' · Target ' + c.metric.target + ' ' + c.metric.unit) : '';
  const evidence = c.evidence.map((e) => paragraph([
    e.round ? 'Integrated round ' + e.round : 'Isolated', e.passed ? 'Passed' : 'Failed',
    e.value != null ? e.value + ' ' + (c.metric?.unit ?? '') : '', e.summary,
  ].filter(Boolean).join(' · '))).join('');
  const resolved = ['passed', 'skipped', 'not_relevant'].includes(c.status);
  return `<div id="check-${Number(c.seq)}" class="${resolved ? 'resolved' : 'open'}">${
    entry(c.title, checkMeta(c.status).label, paragraph(c.expect || c.detail) + metric + evidence + paragraph(c.triage?.to_fix) + decision + c.task_ids.map(taskLink).join(''), tone(c.status))
  }</div>`;
}

/** A standalone, offline snapshot. The Run workspace stays live after export. */
export function flowReportHtml(s: FlowRunSnapshot): string {
  const { run } = s;
  const info = inventory(s);
  const confirmed = new Set(info.confirmed.map((f) => f.id));
  const goalText = run.goal || run.prompt;
  // The default thread title can end mid-word at the daemon's preview
  // limit. In that case use the preset name and print the full goal below.
  const prefix = run.title.trim().replace(/…$/, '');
  const title = !prefix || run.prompt?.trim().startsWith(prefix) ? run.preset_name : run.title;
  const timeline = turnTimeline(s);
  const spans = new Map(timeline.rows.map((r) => [r.agent.id, r]));
  function span(id: string) {
    const row = spans.get(id);
    if (!row || !timeline.elapsed) return '';
    const start = 100 * row.from / timeline.elapsed;
    const width = 100 * (row.to - row.from) / timeline.elapsed;
    const label = durationLabel(row.from / 1000) + ' to ' + durationLabel(row.to / 1000) + ' from start, including waits';
    return `<small class="span" role="img" aria-label="${label}" title="${label}"><i style="left:${start}%;width:${width}%"></i></small>`;
  }
  const links = linkedChecks(s);
  const goal = speedGoal(s);
  const tasks = new Map(s.tasks.map((task, index) => [task.id, { task, index }]));
  const checks = s.checks ?? [];
  const taskLink = (id: string | null) => {
    const row = id && tasks.get(id);
    return row ? reference('task-' + row.index, row.task.title) : '';
  };
  const sections = [
    ['Stages', s.steps.map((p, i) => '<div id="stage-' + i + '">' + entry((i + 1) + ' · ' + p.title,
      stepMeta(p.status).label, paragraph(durationLabel(p.active_secs) + ' worker time · ' + durationLabel(p.lock_wait_secs) + ' waiting')
      // The recorder appends machine-specific executable, checkout and
      // recording paths to its output. The check rows carry the results.
      + paragraph(p.step_key === 'record_cases' ? p.output_summary?.split(' Standing checks every change must pass:', 1)[0] : p.output_summary), tone(p.status)) + '</div>')],
    ['Tasks', s.tasks.map((t, i) => '<div id="task-' + i + '">' + entry(t.title, taskMeta(t.status).label,
      paragraph(t.description) + paragraph(t.owned_files.join(', ')) + paragraph(t.review_notes)
      + (links.get(t.id) ?? []).map((c) => reference('check-' + Number(c.seq), c.title + ' · ' + checkMeta(c.status).label)).join(''),
      tone(t.status)) + '</div>')],
    ['Checks', checks.map((c) => proof(c, taskLink))],
    ['Findings', s.findings.map((f) => '<div class="' + (confirmed.has(f.id) ? 'confirmed' : 'other') + '">' + entry(f.title, findingMeta(f.status).label,
      paragraph(f.severity + ' · ' + f.file_path + (f.line_start ? ':' + f.line_start : ''))
      + paragraph(f.claim) + paragraph(f.evidence) + paragraph(f.verifier_note) + taskLink(f.assigned_task_id), tone(f.status)) + '</div>')],
    ['Decisions', s.questions.map((q) => entry(q.question, delegated(s, q) ? 'AI deciding' : questionMeta(q.status).label,
      paragraph(q.answer) + taskLink(q.task_id), q.blocking && q.status === 'open' ? 'warning' : ''))],
    ['Directions', (run.directions ?? []).map((d) => entry(d.message, d.rethink ? 'Rethink' : 'Guidance', paragraph(time(d.at)) + paragraph(d.plan)))],
    ['Workers', s.agents.map((a) => entry(turnSubject(a, s.tasks), agentRole(a) + ' · ' + agentMeta(a.status).label,
      paragraph(a.provider + ' · ' + (a.model ?? 'Default') + ' · ' + durationLabel(a.active_secs) + ' active · ' + durationLabel(a.lock_wait_secs) + ' shared wait')
        + taskLink(a.task_id), tone(a.status), span(a.id)))],
  ] as const;
  const visible = sections.filter(([, rows]) => rows.length);
  const stat = (label: string, n: number, total?: number) => `<div><small>${label}</small><strong>${n}${total ? '<span> / ' + total + '</span>' : ''}</strong>${
    total ? '<progress aria-label="' + label + '" max="' + total + '" value="' + Math.min(n, total) + '"></progress>' : ''
  }</div>`;
  const lane = (heading: string, entries: string[], target: string) => `<article><h3>${heading} <small>${entries.length}</small></h3>${
    entries.slice(0, 6).map((item) => '<div>' + item + '</div>').join('') || '<small>None</small>'
  }${entries.length > 6 ? reference(target, 'View all ' + entries.length) : ''}</article>`;
  const worker = info.active.map((a) => text(turnSubject(a, s.tasks)) + '<small>' + text(agentMeta(a.status).label) + '</small>');
  const upNext = info.queued.length ? info.queued.map((t) => taskLink(t.id))
    : info.remaining.map((p) => reference('stage-' + s.steps.indexOf(p), p.title));
  const finished = info.done.length ? info.done.map((t) => taskLink(t.id))
    : info.completed.map((p) => reference('stage-' + s.steps.indexOf(p), p.title));
  const markers = s.steps.map((p, i) => `<li class="${tone(p.status)}"><a href="#stage-${i}"><span>${p.status === 'completed' ? '✓' : i + 1}</span>
    ${text(p.title)}<small>${text(stepMeta(p.status).label)}</small></a></li>`).join('');
  const alerts = [
    ...info.questions.map((q) => reference('Decisions', q.question)),
    ...info.failed.map((c) => reference('check-' + Number(c.seq), c.title)),
  ];
  if (!run.config.read_only && info.awaitingFixProof.length) {
    alerts.push(reference('Findings', plural(info.awaitingFixProof.length, 'confirmed finding') + ' without a verified fix'));
  }
  const count = info.count;
  const stats = run.metrics ?? {};
  return `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>${text(title)} · Otto</title>
<style>${reportStyle}</style></head><body>
<header id="Overview"><div class="mast"><b>Otto</b> <span>Flow report</span><small>Local snapshot · ${text(time(run.updated_at))}</small></div>
<div class="title"><h1 dir="auto">${text(title)}</h1>${chip(runMeta(run.status).label, tone(run.status))}</div>
${paragraph(goalText)}</header>
<div class="shell"><nav aria-label="Report sections"><a href="#Overview">Overview</a>
${visible.map(([name, rows]) => `<a href="#${name}">${name} <small>${rows.length}</small></a>`).join('')}
${run.summary_markdown ? reference('Summary', 'Agent summary') : ''}</nav>
<main><div class="stats">${stat('Active turns', info.running, info.configured)}${stat('Tasks done', info.done.length, s.tasks.length)}
${stat('Checks passed', info.passed.length, checks.length)}${stat('Confirmed findings', info.confirmed.length)}</div>
${markers ? '<ol class="path" aria-label="Stage order">' + markers + '</ol>' : ''}
${goal || count ? `<div class="goals">${goal ? `<div>${chip(goal.label, goal.met ? 'good' : 'warning')} <b>${goal.actual == null ? 'Unmeasured' : goal.actual + '× measured'}</b> · ${goal.target}× target</div>` : ''}
${count ? '<div>' + plural(info.candidates.length, 'distinct candidate') + ' · ' + count + ' sought' + (info.candidates.length < count ? ' · ' + (count - info.candidates.length) + ' short' : '')
  + '</div><div>' + info.supported.length + ' confirmed in discovery · ' + info.refuted.length + ' refuted'
  + (info.supported.length < count ? ' · ' + plural(count - info.supported.length, 'more confirmation') + ' needed' : ' · Target met') + '</div>' : ''}</div>` : ''}
${alerts.length || run.error_message ? `<div class="alerts"><h3>Needs attention</h3>${paragraph(run.error_message && plainReason(run.error_message))}${alerts.join('')}</div>` : ''}
<div class="board">${lane('Completed', finished, info.done.length ? 'Tasks' : 'Stages')}${lane('In progress', worker, 'Workers')}${lane('Up next', upNext, info.queued.length ? 'Tasks' : 'Stages')}</div>
<div class="time">${text(durationLabel(info.elapsed))} elapsed · ${text(durationLabel(stats.active_secs))} worker time · ${text(durationLabel(info.waited))} cumulative shared wait · ${timeline.peak} peak overlapping turns including waits · ${compactNumber((stats.tokens_in ?? 0) + (stats.tokens_out ?? 0))} tokens</div>
${run.summary_markdown ? '<section id="Summary"><h2>Agent summary</h2>' + summaryBody(reportMarkdown(run.summary_markdown)) + '</section>' : ''}
${visible.map(([name, rows]) => `<section id="${name}"><h2>${name} <small>${rows.length}</small></h2>${name === 'Checks' && checks.some((c) => ['pending','failed','needs_decision'].includes(c.status))
    ? '<label><input type="checkbox" id="open-only"> Only unresolved checks</label>' : ''}
  ${name === 'Findings' && !run.config.read_only && confirmed.size ? paragraph(info.reverified.length + ' of ' + confirmed.size + ' fixes verified') : ''}
  ${name === 'Findings' && confirmed.size && confirmed.size < rows.length ? '<label><input type="checkbox" id="confirmed-only"> Only confirmed findings</label>' : ''}
  ${name === 'Workers' && timeline.elapsed ? '<small>Each bar shows one turn from start to finish, including waits. All rows use the same run clock.</small>' : ''}
  ${rows.join('')}<a class="top" href="#Overview">Back to overview ↑</a></section>`).join('')}
</main></div></body></html>`;
}
