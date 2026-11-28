import type { SecurityFinding } from '../../../lib/api/types';
import type { IdeDiagnostic } from '../store/ideTypes';

/** Problems from project-wide sources beside the language servers', shown in Problems, the
 *  status strip and the editor gutter: the latest security scan's findings (IdePage) and the
 *  Jenkins controller linter's errors per file (ide/jenkins, source "Jenkins"). */
class ProjectProblems {
  security = $state<IdeDiagnostic[]>([]);
  jenkins = $state<Record<string, IdeDiagnostic[]>>({});

  get problems(): IdeDiagnostic[] {
    const lint = Object.values(this.jenkins);
    return lint.length ? [...this.security, ...lint.flat()] : this.security;
  }
  /** The security findings. */
  set problems(items: IdeDiagnostic[]) { this.security = items; }

  setJenkins(path: string, items: IdeDiagnostic[]): void {
    const { [path]: _, ...rest } = this.jenkins;
    this.jenkins = items.length ? { ...rest, [path]: items } : rest;
  }

  /** Another project opened: neither source applies to it. */
  clear(): void {
    this.security = [];
    this.jenkins = {};
  }
}

export const projectSecurity = new ProjectProblems();

export function findingPath(finding: SecurityFinding): string {
  return `${finding.root}/${finding.path}`;
}
