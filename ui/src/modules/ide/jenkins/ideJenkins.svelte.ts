// Jenkins in the IDE, the stateful part (model: ideJenkinsModel.ts): the controllers, the
// project's choice (saved in its environment as OTTO_JENKINS_CONTROLLER through the Project
// environment editor's PUT /ide/environments, re-read first, every other entry kept), and the
// controller's Declarative linter on save — debounced, one request in flight per file, the
// newest text wins. Its errors join Problems and the gutter beside the security findings
// (projectSecurity), source "Jenkins". Loaded by the editor area when a Jenkinsfile or library
// file is open, in every layout (a phone has no status strip). It also has
// the daemon cache the controller's step catalogue and points the Jenkinsfile server at it
// (cm-ide-lsp-jenkins.ts); with no controller the server completes from the bundled baseline.

import { api, ApiError } from '../../../lib/api/client';
import { jenkinsApi } from '../../../lib/api/jenkins';
import type { JenkinsCatalogMeta, JenkinsController, JenkinsLintResp } from '../../../lib/api/types';
import { setJenkinsLspController } from '../../../lib/components/cm-ide-lsp-jenkins';
import { ctxMenu } from '../../../lib/contextmenu.svelte';
import { router } from '../../../lib/router.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { syncResource } from '../../../lib/resourceSync';
import { ide } from '../ideStore.svelte';
import { projectSecurity } from '../security/projectSecurity.svelte';
import { subscribeIdeFileSaved } from '../store/ideBufferPerf';
import { ideTargetKey, type IdeProjectEnvironment } from '../store/ideTypes';
import {
  boundController, catalogLine, isDeclarativeText, isJenkinsfilePath, jenkinsChip, lintDiagnostics, withControllerChoice,
  type JenkinsChip, type JenkinsLintState,
} from './ideJenkinsModel';

const DEBOUNCE_MS = 600;
/** The daemon asks the controller at most this often (design §6); the store asks the daemon again after it. */
const CATALOG_CHECK_MS = 6 * 3600_000;

const errorText = (e: unknown): string => (e instanceof Error && e.message ? e.message : 'The controller did not answer.');

class IdeJenkins {
  controllers = $state.raw<JenkinsController[] | null>(null);
  /** 'forbidden' (no Jenkins access in Otto) or why the list failed. */
  listError = $state<string | null>(null);
  lint = $state<Record<string, JenkinsLintState>>({});
  /** The project's controller's catalogue as the daemon last reported it. */
  catalog = $state<JenkinsCatalogMeta | null>(null);
  catalogBusy = $state(false);
  private catalogFor: string | null | undefined = undefined;
  private catalogAt = 0;
  private catalogSeq = 0;
  private loading: Promise<void> | null = null;
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  private latest = new Map<string, string>();
  private running = new Set<string>();

  load(): Promise<void> {
    this.loading ??= jenkinsApi.listControllers().then(
      (list) => { this.controllers = list; this.listError = null; },
      (e) => { this.controllers = []; this.listError = e instanceof ApiError && e.status === 403 ? 'forbidden' : errorText(e); },
    );
    return this.loading;
  }

  /** Re-read the controller list, only when one was read already. */
  reloadIfLoaded(): Promise<void> | undefined {
    if (this.controllers === null) return undefined;
    this.loading = null;
    return this.load();
  }

  /** The project's controller (its saved choice, else the only one). */
  get controller(): JenkinsController | null {
    return boundController(ide.projectEnv?.env_vars, this.controllers);
  }

  chip(path: string): JenkinsChip {
    const c = this.controller;
    const catalog = c ? catalogLine(this.catalog, c.name, Date.now()) : undefined;
    return jenkinsChip({ path, controllers: this.controllers, listError: this.listError, controller: c, lint: this.lint[path], catalog, root: auth.isRoot });
  }

  /** The Jenkins menu (the status strip's chip, the phone's editor ⋯): the project's controller,
   *  Validate now, Refresh step catalogue, Open CI. */
  async openMenu(anchor: HTMLElement, path: string): Promise<void> {
    await this.load();
    const list = this.controllers ?? [];
    ctxMenu.showAt(anchor, [
      ...list.map((c) => ({ label: c.name, hint: c.environment, checked: this.controller?.id === c.id, action: () => void this.choose(c.id, path) })),
      ...(list.length ? [] : [{ label: 'No controller connected', disabled: true }]),
      { separator: true },
      { label: 'Validate now', icon: 'check', disabled: !this.controller || !isJenkinsfilePath(path), action: () => this.validateNow(path) },
      { label: 'Refresh step catalogue', icon: 'refresh', disabled: !this.controller || this.catalogBusy, action: () => void this.syncCatalog(true) },
      { label: 'Open CI', icon: 'pipeline', action: () => router.go('ci') },
    ], { align: 'end' });
  }

  /** Have the daemon cache the project's controller's catalogue (it asks the controller at most
   *  every 6 h; `refresh` asks now) and point the Jenkinsfile server at it — or at the bundled
   *  baseline when the project has no controller. */
  async syncCatalog(refresh = false): Promise<void> {
    await this.load();
    const id = this.controller?.id ?? null;
    if (!refresh && id === this.catalogFor && Date.now() - this.catalogAt < CATALOG_CHECK_MS) return;
    const seq = ++this.catalogSeq;
    this.catalogFor = id;
    this.catalogAt = Date.now();
    setJenkinsLspController(id);
    if (!id) { this.catalog = null; this.catalogBusy = false; return; }
    this.catalogBusy = true;
    try {
      const meta = await jenkinsApi.catalog(id, refresh);
      if (seq !== this.catalogSeq || this.catalogFor !== id) return;
      this.catalog = meta;
      setJenkinsLspController(id); // the server re-reads the (possibly new) file
      if (refresh && meta.error) toasts.error('Couldn’t refresh the step catalogue', meta.error);
      else if (refresh) toasts.success('Step catalogue refreshed', `${meta.steps} steps${meta.changed ? ' — the plugins changed it' : ', unchanged'}`);
    } catch (e) {
      if (seq === this.catalogSeq && this.catalogFor === id) this.catalog = { source: 'baseline', jenkins_version: '', steps: 0, changed: false, error: errorText(e) };
    } finally {
      if (seq === this.catalogSeq && this.catalogFor === id) this.catalogBusy = false;
    }
  }

  /** A save of `path`: validate its text once saves settle. */
  saved(path: string, text: string): void {
    if (!isJenkinsfilePath(path)) return;
    this.latest.set(path, text);
    clearTimeout(this.timers.get(path));
    this.timers.set(path, setTimeout(() => { this.timers.delete(path); void this.run(path); }, DEBOUNCE_MS));
  }

  /** "Validate now" on the open buffer. */
  validateNow(path: string): void {
    this.latest.set(path, ide.getBuffer(path));
    void this.run(path);
  }

  private setLint(path: string, state: JenkinsLintState | null, problems: ReturnType<typeof lintDiagnostics> = []): void {
    const { [path]: _, ...rest } = this.lint;
    this.lint = state ? { ...rest, [path]: state } : rest;
    projectSecurity.setJenkins(path, problems);
  }

  private async run(path: string): Promise<void> {
    if (this.running.has(path)) return; // the running request picks the newest text up when it ends
    const text = this.latest.get(path);
    if (text === undefined) return;
    this.latest.delete(path);
    this.running.add(path);
    try {
      await this.load();
      const c = this.controller;
      if (!c) this.setLint(path, null);
      else if (!isDeclarativeText(text)) this.setLint(path, { kind: 'scripted' });
      else {
        this.lint = { ...this.lint, [path]: { kind: 'running' } };
        try {
          const resp = await api.post<JenkinsLintResp>(`/jenkins/controllers/${encodeURIComponent(c.id)}/lint`, { text });
          const problems = lintDiagnostics(path, resp);
          this.setLint(path, problems.length ? { kind: 'errors', count: problems.length } : { kind: 'ok' }, problems);
        } catch (e) {
          this.setLint(path, { kind: 'failed', message: errorText(e) });
        }
      }
    } finally {
      this.running.delete(path);
    }
    if (this.latest.has(path)) void this.run(path);
  }

  /** Save the project's controller choice, then validate the open Jenkinsfile on it. */
  async choose(id: string, path: string | null): Promise<void> {
    const project = ideTargetKey(ide.target);
    try {
      await ide.loadEnvironments();
      const env = ide.projectEnv;
      if (ideTargetKey(ide.target) !== project) return;
      if (!env || ide.envError) throw new Error(ide.envError ?? 'The project environment isn’t loaded.');
      const resp = await api.put<{ env: IdeProjectEnvironment }>('/ide/environments', {
        target: ide.targetPayload,
        inherit_shell_env: true,
        ...env,
        env_vars: withControllerChoice(env.env_vars ?? [], id),
      });
      if (ideTargetKey(ide.target) === project) ide.projectEnv = resp.env;
    } catch (e) {
      toasts.error('Couldn’t save the Jenkins controller for this project', errorText(e));
      return;
    }
    void this.syncCatalog();
    if (path && isJenkinsfilePath(path)) this.validateNow(path);
  }
}

export const ideJenkins = new IdeJenkins();
export { isJenkinsfilePath };
subscribeIdeFileSaved((path, content) => ideJenkins.saved(path, content));
// A controller added, edited or deleted elsewhere: a list this window already
// read is read again (the in-flight memo would otherwise keep it forever).
if (typeof window !== 'undefined') {
  syncResource({ kinds: ['jenkins_controller'], refetch: () => ideJenkins.reloadIfLoaded() });
}
