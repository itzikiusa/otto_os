import { safeJsonParseResult } from '../../../lib/safeJson.ts';
// The Python console (rc.7 should #5): a REPL on the notebook kernel. It talks to
// /ide/notebooks/* under one per-project path that no file has, so it gets what a
// notebook gets: the project's Jupyter kernel (else the built-in one), the same prompt
// before a project kernelspec starts, streamed output, input(), interrupt, restart and
// the kernel's variables. Nothing starts until the person runs code.
import { api } from '../../../lib/api/client';
import type {
  IdeNotebookExecuteReq,
  IdeNotebookExecuteResp,
  IdeNotebookInputReq,
  IdeNotebookKernelInfo,
  IdeNotebookKernelsReq,
  IdeNotebookKernelsResp,
  IdeNotebookKernelStatus,
  IdeNotebookOkResp,
  IdeNotebookSessionReq,
  IdeNotebookStreamEvent,
  IdeNotebookVariable,
  IdeNotebookVariablesResp,
  IdeTargetSpec,
} from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { loadErrorText } from '../../../lib/loadError';
import { toasts } from '../../../lib/toast.svelte';
import { applyNotebookStreamOutput, pickNotebookKernel, type NotebookOutput } from '../editor/ideNotebookModel';
import { ide } from '../ideStore.svelte';
import { streamIdeSse } from '../store/ideTypes';
import { consoleHooks } from './ideConsoleOpen';

export interface IdeConsoleEntry {
  id: number;
  code: string;
  /** The kernel's execution count once the cell ran. */
  count: number | null;
  outputs: NotebookOutput[];
  running: boolean;
}

/** The kernel's key: one console per project, never a file on disk. */
export const consoleKernelPath = (root: string): string => `${root.replace(/\/+$/, '')}/.otto-python-console`;

const MAX_ENTRIES = 200;
const MAX_HISTORY = 100;

/** The kernel's names: debugpy also lists its "special variables" / "function variables" groups. */
const ownVariables = (vars: IdeNotebookVariable[] | undefined): IdeNotebookVariable[] => (vars ?? []).filter((v) => !/\s/.test(v.name));

const errorLine = (e: unknown): string =>
  loadErrorText(e).replace(/^(invalid|upstream|conflict|forbidden|not found):\s*/i, '');

class IdePythonConsole {
  entries = $state.raw<IdeConsoleEntry[]>([]);
  kernels = $state.raw<IdeNotebookKernelInfo[]>([]);
  kernelId = $state('');
  kernelsLoading = $state(false);
  status = $state.raw<IdeNotebookKernelStatus | null>(null);
  variables = $state.raw<IdeNotebookVariable[]>([]);
  inputReq = $state<{ prompt: string; password: boolean } | null>(null);
  error = $state<string | null>(null);
  /** What was run, oldest first (↑ / ↓ in the prompt). */
  history = $state.raw<string[]>([]);
  private target: IdeTargetSpec | null = null;
  private seq = 0;
  private varsSeq = 0;
  private liveRunId: string | null = null;
  private stream: AbortController | null = null;
  private trusted = new Set<string>();

  get busy(): boolean { return this.entries.some((e) => e.running); }
  get selected(): IdeNotebookKernelInfo | undefined { return this.kernels.find((k) => k.id === this.kernelId); }
  private get path(): string { return consoleKernelPath(this.target?.root ?? ''); }

  /** Follow the open project: another project gets its own console, and the old kernel stops. */
  sync(): void {
    if (!ide.hasTarget || this.target?.root === ide.target.root) return;
    if (this.target) void this.shutdown();
    this.target = ide.target;
    this.entries = []; this.kernels = []; this.kernelId = ''; this.status = null;
    this.variables = []; this.inputReq = null; this.error = null; this.liveRunId = null;
    this.subscribe();
    void this.loadKernels();
  }

  /** Live kernel events: the status chip, streamed outputs, input() prompts. */
  private subscribe(): void {
    this.stream?.abort();
    const ctl = new AbortController();
    this.stream = ctl;
    const q = new URLSearchParams({ root: this.target?.root ?? '', notebook_path: this.path });
    void streamIdeSse(`/ide/notebooks/stream?${q}`, {}, ctl.signal, (raw) => {
      if (ctl.signal.aborted) return;
      let ev: IdeNotebookStreamEvent;
      const parsed = safeJsonParseResult<IdeNotebookStreamEvent>(raw); if (!parsed.ok || !parsed.value || typeof parsed.value !== 'object') return; ev = parsed.value;
      if (ev.kind === 'status') this.status = ev.state === 'none' ? null : (ev as IdeNotebookKernelStatus);
      else if ((ev.kind === 'output' || ev.kind === 'clear_output') && ev.run_id === this.liveRunId) {
        const id = Number(ev.run_id.split(':')[1]);
        this.patch(id, (e) => ({ outputs: applyNotebookStreamOutput(e.outputs, ev) }));
      } else if (ev.kind === 'input_request' && ev.run_id === this.liveRunId) this.inputReq = { prompt: ev.prompt, password: ev.password };
      else if (ev.kind === 'input_done') this.inputReq = null;
    }).catch(() => { /* best-effort: the execute response carries every output */ });
  }

  async loadKernels(): Promise<void> {
    const target = this.target;
    if (!target) return;
    this.kernelsLoading = true;
    try {
      const resp = await api.post<IdeNotebookKernelsResp>('/ide/notebooks/kernels', { target, notebook_path: this.path } satisfies IdeNotebookKernelsReq);
      if (target !== this.target) return;
      this.kernels = (resp.kernels ?? []).filter((k) => k.language.toLowerCase() === 'python');
      this.status = resp.kernel_status ?? this.status;
      if (!this.selected) this.kernelId = resp.kernel_status?.kernel_id ?? pickNotebookKernel(this.kernels, { kernelspec: { language: 'python' } });
    } catch (e) {
      if (target === this.target) this.error = errorLine(e);
    } finally {
      if (target === this.target) this.kernelsLoading = false;
    }
  }

  private patch(id: number, fn: (e: IdeConsoleEntry) => Partial<IdeConsoleEntry>): void {
    this.entries = this.entries.map((e) => (e.id === id ? { ...e, ...fn(e) } : e));
  }

  /** A kernelspec stored in the project could run anything: ask once before its first start. */
  private async ensureTrusted(k: IdeNotebookKernelInfo): Promise<boolean> {
    if (!k.needs_trust || this.trusted.has(k.id)) return true;
    const ok = await confirmer.ask(`Start kernel '${k.display_name}' from this project? It runs: ${k.argv_preview ?? k.interpreter}`, {
      title: 'Start project kernel?',
      confirmLabel: 'Start kernel',
    });
    if (ok) this.trusted.add(k.id);
    return ok;
  }

  private body(): IdeNotebookSessionReq {
    return { target: this.target as IdeTargetSpec, notebook_path: this.path, kernel_id: this.kernelId || undefined, trust_kernel: this.trusted.has(this.kernelId) };
  }

  /** Run code on the console's kernel; false when it did not run (busy, no kernel, declined). */
  async run(code: string): Promise<boolean> {
    this.sync();
    const src = code.replace(/\s+$/, '');
    if (!src.trim() || !this.target) return false;
    if (this.busy) {
      toasts.info('The console is still running', 'Wait for it to finish, or Interrupt it.');
      return false;
    }
    if (!this.selected) await this.loadKernels();
    const k = this.selected;
    if (!k) {
      this.error = 'No Python kernel found. Create a Python environment for this project, or install ipykernel.';
      return false;
    }
    if (!(await this.ensureTrusted(k))) return false;
    const target = this.target;
    this.history = [...this.history.filter((h) => h !== src), src].slice(-MAX_HISTORY);
    const id = ++this.seq;
    this.entries = [...this.entries, { id, code: src, count: null, outputs: [], running: true }].slice(-MAX_ENTRIES);
    const runId = `console:${id}`;
    this.liveRunId = runId;
    this.error = null;
    this.inputReq = null;
    try {
      const resp = await api.post<IdeNotebookExecuteResp>('/ide/notebooks/execute', { ...this.body(), code: src, run_id: runId } satisfies IdeNotebookExecuteReq);
      if (target !== this.target) return false;
      this.patch(id, () => ({ count: resp.execution_count, outputs: (resp.outputs ?? []) as unknown as NotebookOutput[] }));
      this.varsSeq++;
      this.variables = ownVariables(resp.variables);
      return true;
    } catch (e) {
      if (target === this.target) this.error = errorLine(e);
      return false;
    } finally {
      if (target === this.target) {
        this.patch(id, () => ({ running: false }));
        if (this.liveRunId === runId) { this.liveRunId = null; this.inputReq = null; }
      }
    }
  }

  async sendInput(value: string): Promise<void> {
    this.inputReq = null;
    try {
      await api.post<IdeNotebookOkResp>('/ide/notebooks/input', { target: this.target as IdeTargetSpec, notebook_path: this.path, value } satisfies IdeNotebookInputReq);
    } catch (e) {
      this.error = errorLine(e);
    }
  }

  async interrupt(): Promise<void> {
    try {
      const resp = await api.post<IdeNotebookOkResp>('/ide/notebooks/interrupt', this.body());
      if (!resp.ok) this.error = resp.message ?? 'The kernel didn’t stop. Restart it to stop the cell.';
    } catch (e) {
      this.error = errorLine(e);
    }
  }

  async restart(): Promise<void> {
    if (this.busy && !(await confirmer.ask('Restart the kernel? The running code stops and variables are lost.', { title: 'Restart kernel?', confirmLabel: 'Restart', danger: true }))) return;
    const k = this.selected;
    if (!k || !(await this.ensureTrusted(k))) return;
    this.error = null;
    try {
      await api.post<IdeNotebookOkResp>('/ide/notebooks/restart', this.body());
      this.varsSeq++;
      this.variables = [];
      toasts.success('Kernel restarted');
    } catch (e) {
      this.error = errorLine(e);
    }
  }

  /** Stop the kernel (variables go with it); the next run starts a fresh one. */
  async shutdown(): Promise<void> {
    if (!this.target) return;
    const body = this.body();
    this.varsSeq++;
    this.variables = [];
    this.status = null;
    try {
      await api.post<IdeNotebookOkResp>('/ide/notebooks/shutdown', body);
    } catch {
      /* nothing was running */
    }
  }

  async refreshVariables(): Promise<void> {
    const target = this.target;
    if (!target) return;
    const seq = ++this.varsSeq;
    try {
      const resp = await api.post<IdeNotebookVariablesResp>('/ide/notebooks/variables', this.body());
      if (seq === this.varsSeq && target === this.target) this.variables = ownVariables(resp.variables);
    } catch {
      /* keep the last known variables */
    }
  }

  chooseKernel(id: string): void {
    this.varsSeq++;
    this.kernelId = id;
    this.error = null;
  }

  clear(): void {
    this.entries = this.entries.filter((e) => e.running);
  }
}

export const idePythonConsole = new IdePythonConsole();
consoleHooks.sync = () => idePythonConsole.sync();
