// Jenkins in the IDE, the stateful part (model: ideJenkinsModel.ts): the controllers, the
// project's choice (saved in its environment as OTTO_JENKINS_CONTROLLER through the Project
// environment editor's PUT /ide/environments, re-read first, every other entry kept), and the
// controller's Declarative linter on save — debounced, one request in flight per file, the
// newest text wins. Its errors join Problems and the gutter beside the security findings
// (projectSecurity), source "Jenkins". Loaded with the status strip's Jenkins item.

import { api, ApiError } from '../../../lib/api/client';
import { jenkinsApi } from '../../../lib/api/jenkins';
import type { JenkinsController, JenkinsLintResp } from '../../../lib/api/types';
import { toasts } from '../../../lib/toast.svelte';
import { ide } from '../ideStore.svelte';
import { projectSecurity } from '../security/projectSecurity.svelte';
import { subscribeIdeFileSaved } from '../store/ideBufferPerf';
import { ideTargetKey, type IdeProjectEnvironment } from '../store/ideTypes';
import {
  boundController, isDeclarativeText, isJenkinsfilePath, jenkinsChip, lintDiagnostics, withControllerChoice,
  type JenkinsChip, type JenkinsLintState,
} from './ideJenkinsModel';

const DEBOUNCE_MS = 600;

const errorText = (e: unknown): string => (e instanceof Error && e.message ? e.message : 'The controller did not answer.');

class IdeJenkins {
  controllers = $state<JenkinsController[] | null>(null);
  /** 'forbidden' (no Jenkins access in Otto) or why the list failed. */
  listError = $state<string | null>(null);
  lint = $state<Record<string, JenkinsLintState>>({});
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

  /** The project's controller (its saved choice, else the only one). */
  get controller(): JenkinsController | null {
    return boundController(ide.projectEnv?.env_vars, this.controllers);
  }

  chip(path: string): JenkinsChip {
    return jenkinsChip({ path, controllers: this.controllers, listError: this.listError, controller: this.controller, lint: this.lint[path] });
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
    if (path && isJenkinsfilePath(path)) this.validateNow(path);
  }
}

export const ideJenkins = new IdeJenkins();
export { isJenkinsfilePath };
subscribeIdeFileSaved((path, content) => ideJenkins.saved(path, content));
