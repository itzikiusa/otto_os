// Scripts in other languages than JavaScript, which the daemon runs:
// docs/contracts/api.md § API client, /workspaces/{wid}/api-client/scripts.
import type { ApiKeyVal, ScriptLang } from './api-client';

export interface ScriptLanguage {
  lang: ScriptLang;
  /** The tool it needs is on this computer. */
  available: boolean;
  version: string | null;
  /** What is missing and where to get it. */
  hint: string | null;
}
/** GET …/languages */
export interface ScriptLanguages {
  /** This person may run programs here; else `reason`. */
  allowed: boolean;
  reason: string | null;
  languages: ScriptLanguage[];
}
/** POST …/run */
export interface RunScriptReq {
  phase: 'pre' | 'post';
  lang: ScriptLang;
  code: string;
  vars: Record<string, string>;
  request?: { method: string; url: string; headers: ApiKeyVal[]; body: string };
  response?: { code: number; status: string; response_time: number; headers: Record<string, string>; body_text: string };
  /** A person wrote or read exactly this code here. */
  approve?: true;
}
export interface RunScriptResp {
  logs: string[];
  error: string | null;
  /** The line of the script's own text `error` is about. */
  error_line: number | null;
  tests: { name: string; passed: boolean; error?: string | null }[];
  vars: Record<string, string>;
  request: RunScriptReq['request'] | null;
}
/** POST …/compile */
export interface ScriptProgram {
  state: 'ready' | 'compiling' | 'failed' | 'needs_approval';
  error: string | null;
  error_line: number | null;
}
