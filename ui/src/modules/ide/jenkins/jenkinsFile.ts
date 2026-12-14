// Used by the IDE header before the controller and catalog UI load.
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
