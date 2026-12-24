// Scripts in other languages than JavaScript: the daemon runs them, on this
// computer. Loaded with the first of them. A script this person has not
// approved here is shown and asked about once.

import { ApiError, api, isAbortError } from '../../api/client';
import { isCompiled, langLabel, variableWrites } from '../../api/scriptLangs';
import type { ScriptInput, ScriptOutput } from '../../api/scriptProtocol';
import type { ScriptStep } from '../../api/savedParts';
import type { RunScriptReq, RunScriptResp, ScriptLang, ScriptLanguages, ScriptProgram } from '../../api/types';
import { providerErrorText } from '../../loadError';
import { apiClient } from '../apiClient.svelte';
import type { ApiDraft } from './model';
import { savedAccess } from './savedAccess.svelte';
import { scriptPlace, typedScripts } from './typedScripts';

/** What went wrong in exactly this text the last time it ran. */
export interface ScriptProblem { lang: ScriptLang; code: string; message: string; line: number | null }

class ScriptRuns {
  languages = $state.raw<ScriptLanguages | null>(null);
  private languagesOf = '';
  problem = $state.raw<ScriptProblem | null>(null);
  /** Counts approvals and runs: what is known about a program may be new. */
  changes = $state(0);

  private base(): string {
    const base = apiClient.base();
    if (!base) throw new Error('Open a workspace first.');
    return `${base}/scripts`;
  }

  /** Which languages run here; read again each time an editor opens, since a tool may be installed meanwhile. */
  async look(): Promise<void> {
    const base = this.base();
    if (this.languagesOf !== base) this.languages = null;
    this.languagesOf = base;
    const got = await api.get<ScriptLanguages>(`${base}/languages`);
    if (this.languagesOf === base) this.languages = got;
  }

  /** Run one script of a request. `place`: the editor of the request's own one. */
  async run(step: ScriptStep, input: ScriptInput, place: string, secretKeys: readonly string[], signal: AbortSignal): Promise<ScriptOutput> {
    const base = this.base(), lang = step.lang!;
    // A Keychain value never reaches a script: it reads as its {{NAME}}.
    const vars = { ...Object.fromEntries(secretKeys.map((key) => [key, `{{${key}}}`])), ...input.vars };
    const body: RunScriptReq = {
      phase: input.kind, lang, code: step.code, vars,
      ...(input.kind === 'pre'
        ? { request: input.request }
        : { response: { code: input.response.code, status: input.response.status, response_time: input.response.responseTime, headers: input.response.headers, body_text: input.response.bodyText } }),
    };
    const post = (approve: boolean) => api.long.post<RunScriptResp>(`${base}/run`, approve ? { ...body, approve } : body, signal);
    const typed = step.name === null && typedScripts.has(place, step.code);
    const got = await post(typed).catch(async (e: unknown) => {
      if (!(e instanceof ApiError) || e.status !== 409 || !e.message.includes('needs_confirm=script')) throw e;
      if (!(await this.ask(step, signal))) {
        if (input.kind === 'pre') throw new DOMException('Request canceled', 'AbortError');
        throw new Error('The script did not run: you have not approved it.');
      }
      return post(true);
    });
    // It ran, so this person has approved it: what they type from here on is theirs.
    if (step.name === null) typedScripts.known(place, step.code);
    this.changes++;
    const same = this.problem?.lang === lang && this.problem.code === step.code;
    if (got.error) this.problem = { lang, code: step.code, message: got.error, line: got.error_line };
    else if (same) this.problem = null;
    return {
      run: {
        logs: got.logs, tests: got.tests.map(({ error, ...t }) => (error ? { ...t, error } : t)),
        ...(got.error ? { error: got.error_line ? `line ${got.error_line}: ${got.error}` : got.error } : {}),
        writes: variableWrites(vars, got.vars),
      },
      vars: Object.fromEntries(Object.entries(got.vars).filter(([key, value]) => Object.hasOwn(input.vars, key) || value !== vars[key])),
      ...(got.request ? { request: got.request } : {}),
    };
  }

  /** Show the script and ask. No, when the send is stopped meanwhile. */
  private ask(step: ScriptStep, signal: AbortSignal): Promise<boolean> {
    if (!savedAccess.host) throw new Error(`This ${langLabel(step.lang)} script is new to this computer. Send the request from the API page to read and approve it.`);
    savedAccess.question?.answer(false);
    return new Promise((resolve) => {
      const stop = (): void => question.answer(false);
      const question = {
        step,
        answer: (yes: boolean): void => {
          signal.removeEventListener('abort', stop);
          if (savedAccess.question === question) savedAccess.question = null;
          resolve(yes);
        },
      };
      signal.addEventListener('abort', stop, { once: true });
      savedAccess.question = question;
      if (signal.aborted) stop();
    });
  }

  /** The person saved scripts they wrote here: they may run, and get compiled. */
  async approve(lang: ScriptLang, code: string): Promise<void> {
    // Refused (no right to run programs here): a send says so.
    await api.post(`${this.base()}/approve`, { lang, code }).catch(() => {});
    this.changes++;
  }
  async approveDraft(d: ApiDraft): Promise<void> {
    const own = [['pre', d.pre_request_script, d.pre_lang], ['post', d.post_response_script, d.post_lang]] as const;
    for (const [slot, code, lang] of own) {
      if (lang && code?.trim() && typedScripts.has(scriptPlace(d.tabId, slot), code)) await this.approve(lang, code);
    }
  }

  /** How far the program of a script is; compiles an approved one once. Null
   *  when that can't be told. */
  async program(lang: ScriptLang, code: string, place: string, signal: AbortSignal): Promise<ScriptProgram | null> {
    try {
      const got = await api.post<ScriptProgram>(`${this.base()}/compile`, { lang, code }, signal);
      if (got.state !== 'needs_approval') typedScripts.known(place, code);
      return isCompiled(lang) ? got : null;
    } catch (e) {
      if (!isAbortError(e)) console.debug('script state', providerErrorText(e));
      return null;
    }
  }
}

export const scriptRuns = new ScriptRuns();
