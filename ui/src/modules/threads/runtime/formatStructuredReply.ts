// Formats structured Thread Flow JSON replies (e.g. `{"summary": "# ...\n\n...",
// "questions": [...], "tasks": [...], "findings": [...], "comparison": [...]}`)
// into readable Markdown — both once complete AND smoothly while streaming so
// escaped `\n\n` strings never render as a giant raw-JSON wall or jump around.
// Ordinary replies and non-Flow JSON pass through untouched.

import { safeJsonParseResult } from '../../../lib/safeJson.ts';
const FLOW_KEYS = new Set([
  'summary',
  'tasks',
  'findings',
  'questions',
  'comparison',
  'verdict',
  'passed',
  'baseline',
]);

/** Strip an optional outer markdown code fence around a JSON object. */
function unwrapJsonFence(raw: string, streaming: boolean): string {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('```')) return trimmed;
  const nl = trimmed.indexOf('\n');
  if (nl < 0) return trimmed;
  const lang = trimmed.slice(3, nl).trim().toLowerCase();
  if (lang !== '' && lang !== 'json' && lang !== 'jsonc') return trimmed;
  let body = trimmed.slice(nl + 1);
  if (body.endsWith('```')) body = body.slice(0, -3);
  else if (streaming) {
    const partial = /\}\s*`{1,2}$/.exec(body);
    if (partial) {
      const json = body.slice(0, partial.index + 1);
      if (parseEnvelope(json)) return json.trim();
    }
  }
  return body.trim();
}

/** Decode a JSON string literal starting right after its opening `"`.
 *  Stops at the closing unescaped `"` or end of buffer (tolerating a partial
 *  trailing escape while streaming so characters never flicker). */
function decodeJsonStringPartial(src: string, start: number): string {
  let out = '';
  let i = start;
  while (i < src.length) {
    const ch = src[i];
    if (ch === '"') return out;
    if (ch !== '\\') {
      out += ch;
      i++;
      continue;
    }
    if (i + 1 >= src.length) break; // incomplete trailing backslash while streaming
    const esc = src[i + 1];
    switch (esc) {
      case '"': out += '"'; i += 2; break;
      case '\\': out += '\\'; i += 2; break;
      case '/': out += '/'; i += 2; break;
      case 'b': out += '\b'; i += 2; break;
      case 'f': out += '\f'; i += 2; break;
      case 'n': out += '\n'; i += 2; break;
      case 'r': out += '\r'; i += 2; break;
      case 't': out += '\t'; i += 2; break;
      case 'u': {
        if (i + 6 > src.length) return out;
        const hex = src.slice(i + 2, i + 6);
        const code = Number.parseInt(hex, 16);
        if (Number.isFinite(code) && /^[0-9a-fA-F]{4}$/.test(hex)) {
          out += String.fromCharCode(code);
          i += 6;
        } else {
          out += '\\u';
          i += 2;
        }
        break;
      }
      default:
        out += esc;
        i += 2;
    }
  }
  return out;
}

function isFlowEnvelope(obj: Record<string, unknown>): boolean {
  const keys = Object.keys(obj);
  if (keys.length === 0) return false;
  if (typeof obj.summary === 'string' && obj.summary.trim().length > 0) {
    // Either all keys are known Thread Flow keys, or `summary` is a prose/markdown
    // report in a compact structured envelope (e.g. Codex adding `baseline_evidence` or `backlog`).
    const allKnown = keys.every(
      (k) =>
        FLOW_KEYS.has(k) ||
        k === 'notes' ||
        k === 'commands' ||
        k === 'checks' ||
        k === 'changed_files' ||
        k === 'status' ||
        k === 'reason',
    );
    if (allKnown) return true;
    const summary = obj.summary;
    const looksLikeReport = summary.includes('\n') || /^#{1,6}\s/.test(summary.trim()) || (summary.length >= 60 && summary.includes(' '));
    if (looksLikeReport && (keys.some((k) => k !== 'summary' && FLOW_KEYS.has(k)) || keys.length <= 8)) {
      return true;
    }
  }
  let hits = 0;
  for (const k of keys) if (FLOW_KEYS.has(k)) hits++;
  return hits >= 2 || (hits === 1 && keys.length === 1);
}

function tableCell(value: unknown): string {
  return String(value ?? '—').replace(/\\/g, '\\\\').replace(/\|/g, '\\|').replace(/\r\n?|\n/g, ' ');
}

function reportEntry(value: unknown): string {
  if (value == null) return '';
  if (typeof value !== 'object') return String(value);
  return Object.values(value).map(reportEntry).filter(Boolean).join(' · ');
}

function formatCompleteEnvelope(obj: Record<string, unknown>, streaming: boolean): string | null {
  if (!isFlowEnvelope(obj) && !(streaming && Object.keys(obj).some((key) => FLOW_KEYS.has(key)))) return null;
  const parts: string[] = [];

  if (typeof obj.summary === 'string' && obj.summary.trim()) {
    parts.push(obj.summary.trim());
  }

  if (Array.isArray(obj.comparison) && obj.comparison.length > 0) {
    const rows = obj.comparison
      .filter((r): r is Record<string, unknown> => !!r && typeof r === 'object')
      .map((r) => {
        return `| ${[r.metric ?? '', r.baseline, r.after, r.delta].map(tableCell).join(' | ')} |`;
      });
    if (rows.length > 0) {
      parts.push(['### Comparison', '', '| Metric | Baseline | After | Delta |', '| --- | --- | --- | --- |', ...rows].join('\n'));
    }
  }

  if (Array.isArray(obj.tasks) && obj.tasks.length > 0) {
    const lines = obj.tasks
      .filter((t): t is Record<string, unknown> => !!t && typeof t === 'object')
      .map((t, i) => {
        const title = String(t.title ?? `Task ${i + 1}`);
        const desc = typeof t.description === 'string' && t.description.trim() ? ` — ${t.description.trim()}` : '';
        return `${i + 1}. **${title}**${desc}`;
      });
    if (lines.length > 0) parts.push(['### Tasks', '', ...lines].join('\n'));
  }

  if (Array.isArray(obj.findings) && obj.findings.length > 0) {
    const lines = obj.findings
      .filter((f): f is Record<string, unknown> => !!f && typeof f === 'object')
      .map((f) => {
        const sev = typeof f.severity === 'string' ? `[${f.severity}] ` : '';
        const title = String(f.title ?? f.claim ?? 'Finding');
        const loc = typeof f.file_path === 'string' && f.file_path ? ` (\`${f.file_path}${f.line_start ? `:${f.line_start}` : ''}\`)` : '';
        return `- **${sev}${title}**${loc}`;
      });
    if (lines.length > 0) parts.push(['### Findings', '', ...lines].join('\n'));
  }

  if (Array.isArray(obj.questions) && obj.questions.length > 0) {
    const lines = obj.questions
      .filter((q): q is Record<string, unknown> => !!q && typeof q === 'object')
      .map((q) => `- ${String(q.question ?? '')}`)
      .filter((l) => l.length > 2);
    if (lines.length > 0) parts.push(['### Questions', '', ...lines].join('\n'));
  }

  for (const [key, title] of [['notes', 'Notes'], ['checks', 'Checks'], ['changed_files', 'Changed files']]) {
    const value = obj[key];
    const rows = (Array.isArray(value) ? value : [value]).map(reportEntry).filter(Boolean);
    if (rows.length) parts.push([`### ${title}`, '', ...rows.map((row) => `- ${row.replace(/\r?\n/g, '\n  ')}`)].join('\n'));
  }

  if (typeof obj.passed === 'boolean') {
    parts.push(`**Build gate:** ${obj.passed ? 'Passed' : 'Failed'}`);
  }
  if (typeof obj.verdict === 'string' && obj.verdict.trim()) {
    parts.push(`**Verdict:** ${obj.verdict.trim()}`);
  }

  if (parts.length) return parts.join('\n\n');
  const [key, ...rest] = Object.keys(obj);
  if (!rest.length && ['comparison', 'tasks', 'findings', 'questions'].includes(key) &&
      Array.isArray(obj[key]) && obj[key].length === 0) {
    return `_No ${key === 'comparison' ? 'comparisons' : key} reported._`;
  }
  return null;
}

function parseEnvelope(src: string): Record<string, unknown> | null {
  const parsed = safeJsonParseResult(src);
  return parsed.ok && parsed.value !== null && typeof parsed.value === 'object' && !Array.isArray(parsed.value) ? (parsed.value as Record<string, unknown>) : null;
}

/** Keep the last complete top-level section and the summary text in flight. */
function streamingEnvelope(src: string): Record<string, unknown> {
  const whole = parseEnvelope(src) ?? parseEnvelope(src + '}');
  if (whole) return whole;
  let depth = 1;
  let lastComma = 0;
  for (let i = 1; i < src.length; i++) {
    const ch = src[i];
    if (ch === '"') {
      while (++i < src.length && src[i] !== '"') {
        if (src[i] === '\\') i++;
      }
    } else if (ch === '{' || ch === '[') {
      depth++;
    } else if (ch === '}' || ch === ']') {
      depth--;
    } else if (ch === ',' && depth === 1) {
      lastComma = i;
    }
  }
  const complete = lastComma ? parseEnvelope(src.slice(0, lastComma) + '}') ?? {} : {};
  const partial = /^\s*"summary"\s*:\s*"/.exec(src.slice(lastComma + 1));
  if (partial) complete.summary = decodeJsonStringPartial(src, lastComma + 1 + partial[0].length);
  return complete;
}

/** Format a Thread Flow JSON report (complete or mid-stream) as readable Markdown. */
export function formatStructuredReply(text: string, isFlowSession = false, streaming = false): string {
  if (!isFlowSession || !text) return text;
  const candidate = unwrapJsonFence(text, streaming);
  if (!candidate.startsWith('{')) return text;
  const parsed = streaming ? streamingEnvelope(candidate) : parseEnvelope(candidate);
  return (parsed && formatCompleteEnvelope(parsed, streaming)) ?? (streaming ? '_Writing structured report…_' : text);
}
