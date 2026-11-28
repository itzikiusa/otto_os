// Jenkins in the IDE (design jenkins-devops.md §3, §4 layer 1), the pure part: which files
// are pipelines, which controller a project validates them on (the project environment's
// OTTO_JENKINS_CONTROLLER, else the only controller), the linter's errors as Problems, and
// the status strip's "Jenkins: <controller> ▾" text. The store is ideJenkins.svelte.ts.

import type { JenkinsController, JenkinsLintResp } from '../../../lib/api/types';
import type { IdeDiagnostic, IdeEnvVar } from '../store/ideTypes';

/** The project-environment entry that names the project's controller (a non-secret id). */
export const JENKINS_CONTROLLER_ENV = 'OTTO_JENKINS_CONTROLLER';
/** The source of the controller linter's problems. */
export const JENKINS_SOURCE = 'Jenkins';

const base = (path: string): string => path.slice(path.lastIndexOf('/') + 1);

/** A pipeline file the controller's linter reads: `Jenkinsfile` or `*.jenkinsfile`. */
export function isJenkinsfilePath(path: string): boolean {
  const name = base(path).toLowerCase();
  return name === 'jenkinsfile' || name.endsWith('.jenkinsfile');
}

/** A file the Jenkins status item is shown for: a pipeline, or shared-library Groovy (`vars/`, `src/`). */
export function isJenkinsProjectFile(path: string): boolean {
  return isJenkinsfilePath(path) || /(?:^|\/)(?:vars|src)\/(?:.*\/)?[^/]+\.groovy$/.test(path);
}

/** Declarative: a `pipeline {` at the start of a line (the parser's rule: a top-level
 *  `pipeline { }`); anything else is Scripted, which the controller's linter rejects. */
export function isDeclarativeText(text: string): boolean {
  return /^[ \t]*pipeline\s*\{/m.test(text);
}

/** The project's controller: the saved choice while it still exists, else the only one. */
export function boundController(vars: readonly IdeEnvVar[] | null | undefined, controllers: readonly JenkinsController[] | null): JenkinsController | null {
  if (!controllers?.length) return null;
  const id = vars?.find((v) => v.key === JENKINS_CONTROLLER_ENV && !v.secret)?.value?.trim();
  return controllers.find((c) => c.id === id) ?? (controllers.length === 1 ? controllers[0] : null);
}

/** `vars` with the controller choice set to `id` (every other entry kept). */
export function withControllerChoice(vars: readonly IdeEnvVar[], id: string): IdeEnvVar[] {
  return [...vars.filter((v) => v.key !== JENKINS_CONTROLLER_ENV), { key: JENKINS_CONTROLLER_ENV, value: id, secret: false }];
}

/** The linter's errors as Problems on `path` (an error without a position goes on line 1;
 *  Jenkins' own " @ line N, column M." tail is dropped — the position says it). */
export function lintDiagnostics(path: string, resp: JenkinsLintResp): IdeDiagnostic[] {
  if (resp.ok) return [];
  const errors = resp.errors.length ? resp.errors : [{ message: 'The controller rejected this Jenkinsfile.' }];
  return errors.map((e) => ({
    path,
    line: e.line ?? 1,
    column: e.column ?? 1,
    severity: 'error' as const,
    message: e.message.replace(/\s*@ line \d+, column \d+\.?\s*$/, ''),
    source: JENKINS_SOURCE,
  }));
}

/** What the last save's validation of a file found. */
export type JenkinsLintState =
  | { kind: 'running' }
  | { kind: 'ok' }
  | { kind: 'errors'; count: number }
  | { kind: 'scripted' }
  | { kind: 'failed'; message: string };

export interface JenkinsChip { label: string; tone: 'ok' | 'busy' | 'bad' | 'idle'; title: string }

/** The status strip item. `listError`: 'forbidden' (no Jenkins access in Otto) or a load failure. */
export function jenkinsChip(o: {
  path: string;
  controllers: readonly JenkinsController[] | null;
  listError: string | null;
  controller: JenkinsController | null;
  lint: JenkinsLintState | undefined;
}): JenkinsChip {
  if (o.listError === 'forbidden') {
    return { label: 'Jenkins: no access', tone: 'idle', title: 'Your Otto account has no Jenkins permission, so Jenkinsfiles are not validated on a controller.' };
  }
  if (o.listError) return { label: 'Jenkins: unavailable', tone: 'bad', title: `Couldn’t list Jenkins controllers: ${o.listError}` };
  if (!o.controllers) return { label: 'Jenkins…', tone: 'idle', title: 'Loading Jenkins controllers' };
  if (!o.controllers.length) {
    return { label: 'Jenkins: no controller', tone: 'idle', title: 'No Jenkins controller is connected. Add one on the Jenkins page to validate Jenkinsfiles when you save.' };
  }
  if (!o.controller) return { label: 'Jenkins: choose controller', tone: 'busy', title: 'Choose the controller that validates this project’s Jenkinsfiles' };
  const name = o.controller.name;
  const label = `Jenkins: ${name}`;
  if (!isJenkinsfilePath(o.path)) return { label, tone: 'idle', title: `This project’s Jenkinsfiles are validated on ${name} when you save` };
  const lint = o.lint;
  switch (lint?.kind) {
    case 'running':
      return { label: `${label} · validating…`, tone: 'busy', title: `Validating this Jenkinsfile on ${name}` };
    case 'ok':
      return { label, tone: 'ok', title: `Valid on ${name} (Declarative linter, last save)` };
    case 'errors':
      return { label: `${label} · ${lint.count} ${lint.count === 1 ? 'error' : 'errors'}`, tone: 'bad', title: `${name}’s Declarative linter found problems — see Problems` };
    case 'scripted':
      return { label: `${label} · local checks only`, tone: 'idle', title: 'Scripted Pipeline: the controller’s linter checks Declarative pipelines only, so only Otto’s local checks apply.' };
    case 'failed':
      return { label: `${label} · can’t validate`, tone: 'bad', title: lint.message };
    default:
      return { label, tone: 'idle', title: `Validated on ${name} when you save` };
  }
}
