// Custom-provider sheet (Settings → Agents → Providers) ⇄ the `providers`
// settings entry. Pure so the Edit → Save round-trip is unit-tested.
//
// The arg lists are argv arrays (`ProviderOverride` in otto-sessions'
// providers.rs), so the text fields use shell-style words: an element with a
// space is shown quoted and read back as ONE element. A plain whitespace
// join/split turned `["--system", "be terse"]` into three args on the first
// Edit → Save, and typed quotes reached the CLI literally.

import { joinArgs, splitArgs } from '../../lib/shellArgs.ts';

export { joinArgs, quoteArg, splitArgs } from '../../lib/shellArgs.ts';

const KNOWN_FAMILIES = ['claude', 'codex', 'agy', 'grok', 'opencode', 'pi', 'muse'] as const;

/** A saved family the daemon doesn't know (`gemini` was one) counts as none
 *  there, so the form shows Auto-detect instead of an empty choice. */
function knownFamily(family: string | null | undefined): string {
  return (KNOWN_FAMILIES as readonly string[]).includes(family ?? '') ? family! : '';
}

export interface ProviderDef {
  cmd: string;
  args?: string[];
  resume_args?: string[] | null;
  update_command?: string | null;
  /** Model-flag template, `{model}` substituted at spawn (e.g. `--model {model}`).
   *  Unset = default/no model flag; `[]` = explicitly opt out of inherited model flags. */
  model_args?: string[] | null;
  /** Canonical CLI model family (`claude`, `codex`, `agy`, `grok`, `opencode`, `pi`, `muse`). */
  model_family?: string | null;
  /** Group this custom provider as an account under its parent CLI family in Threads. */
  as_account?: boolean;
}

export interface ProviderFormValues {
  cmd: string;
  args: string;
  resumeArgs: string;
  updateCmd: string;
  modelArgs: string;
  modelFamily?: string;
  asAccount?: boolean;
}

export function providerToForm(p: ProviderDef): ProviderFormValues {
  return {
    cmd: p.cmd,
    args: joinArgs(p.args),
    resumeArgs: joinArgs(p.resume_args),
    updateCmd: p.update_command ?? '',
    modelArgs: joinArgs(p.model_args),
    ...(p.model_family !== undefined ? { modelFamily: knownFamily(p.model_family) } : {}),
    ...(p.as_account !== undefined ? { asAccount: !!p.as_account } : {}),
  };
}

/** The entry to save. Keys the sheet doesn't edit survive from `prev` (the
 *  entry being edited); a cleared optional field removes its key. */
export function formToProvider(f: ProviderFormValues, prev?: ProviderDef): ProviderDef {
  const def: ProviderDef = { ...(prev ?? {}), cmd: f.cmd.trim(), args: splitArgs(f.args) };
  const ra = splitArgs(f.resumeArgs);
  if (ra.length) def.resume_args = ra;
  // An explicit [] suppresses the registry's inferred resume command.
  else if (prev?.resume_args?.length === 0) def.resume_args = [];
  else delete def.resume_args;
  const uc = f.updateCmd.trim();
  if (uc !== '') def.update_command = uc;
  else delete def.update_command;
  const ma = splitArgs(f.modelArgs);
  if (ma.length) def.model_args = ma;
  else if (Array.isArray(prev?.model_args) && prev.model_args.length === 0) def.model_args = [];
  else delete def.model_args;
  if (f.modelFamily !== undefined) {
    const mf = f.modelFamily.trim().toLowerCase();
    if (mf !== '') def.model_family = mf;
    else delete def.model_family;
  }
  if (f.asAccount !== undefined) {
    if (f.asAccount) def.as_account = true;
    else delete def.as_account;
  }
  return def;
}

/** Infer the canonical CLI family for a provider form's current name/cmd/family. */
export function inferredProviderFamily(
  form: Pick<ProviderFormValues, 'cmd' | 'modelFamily'>,
  name: string,
): string | null {
  const explicit = form.modelFamily?.trim().toLowerCase();
  if (explicit) return explicit;
  const rawCmd = form.cmd.trim();
  const words = /^(?:\/|~\/)/.test(rawCmd) && !/\s-/.test(rawCmd) ? [rawCmd] : splitArgs(rawCmd);
  while (words.length > 1 && (words[0] === 'env' || /^[A-Za-z_]\w*=/.test(words[0]))) words.shift();
  const cmd = words[0] ?? '';
  const match = [cmd.split('/').pop() ?? '', name.trim()].map((v) => v.toLowerCase()).flatMap(
    (value) => KNOWN_FAMILIES.filter((f) => value.split(/[^a-z0-9]+/).includes(f) ||
      (f.length > 2 && value.startsWith(f) && (f === 'claude' || value.endsWith('work') || /^[^a-z]/.test(value.slice(f.length))))),
  )[0];
  return match ?? null;
}

/** Preview the saved templates without asking the daemon to start, look up or
 * probe a program. Tokenize before expanding so spaces in values stay intact. */
export function previewProvider(
  form: ProviderFormValues, name: string, cwd: string, model: string, previous?: ProviderDef,
): { launch: string[]; resume?: string[] } {
  const def = formToProvider(form, previous);
  if (!def.cmd) return { launch: [] };
  const sid = '00000000-0000-4000-8000-000000000001';
  const expand = (s: string) => s.replaceAll('{sid}', sid).replaceAll('{cwd}', () => cwd);
  // Treat a path as one executable. A quoted path can carry inline arguments.
  const words = /^(?:\/|~\/)/.test(def.cmd) && !/\s-/.test(def.cmd) ? [def.cmd] : splitArgs(def.cmd);
  while (words.length > 1 && (words[0] === 'env' || /^[A-Za-z_]\w*=/.test(words[0]))) words.shift();
  const [cmd, ...inline] = words;
  if (!cmd) return { launch: [] };
  const family = def.model_family || [cmd.split('/').pop() ?? '', name].map(v => v.toLowerCase()).flatMap(
    value => KNOWN_FAMILIES.filter(f => value.split(/[^a-z0-9]+/).includes(f) ||
      (f.length > 2 && value.startsWith(f) && (f === 'claude' || value.endsWith('work') || /^[^a-z]/.test(value.slice(f.length))))),
  )[0];
  const modelArgs = model.trim() ? (def.model_args ?? (family ? ['--model', '{model}'] : []))
    .map(s => s.replaceAll('{model}', () => model.trim())) : [];
  const args = [...inline, ...(def.args ?? [])];
  const hasSession = args.some(s => /^--(?:session-id|resume|conversation)(?:=|$)/.test(s));
  const launch = [...args];
  const resumesById = family === 'claude' || family === 'grok';
  if (!hasSession && (resumesById || family === 'pi')) launch.push('--session-id', '{sid}');
  // Match prepend_missing_inline in the daemon's provider registry.
  const explicit = def.resume_args;
  const explicitSet = explicit ? new Set(explicit) : null;
  let resume = explicit && explicitSet ? [...inline.filter((arg) => !explicitSet.has(arg)), ...explicit] : undefined;
  if (!resume) {
    const hasId = args.some(s => s.includes('{sid}'));
    if (resumesById) {
      if (!hasSession) resume = [...args, '--resume', '{sid}'];
      else if (hasId) resume = args.map(s => s.replace(/^--session-id(?==|$)/, '--resume'));
    } else if (family === 'pi' && (!hasSession || hasId)) resume = launch;
    else if (family === 'codex' && !hasId) resume = ['resume', ...args, '{sid}'];
    else if (family === 'agy' && !hasSession && !hasId) resume = ['--conversation', '{sid}', ...args];
  }
  const line = (argv: string[]) => [expand(cmd), ...argv.map(expand), ...modelArgs];
  return { launch: line(launch), ...(resume ? { resume: line(resume) } : {}) };
}
