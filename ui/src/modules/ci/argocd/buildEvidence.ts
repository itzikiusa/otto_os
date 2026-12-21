// An artifact ZIP's SHA is not a container digest. Only accept a provider's
// exact checkout and a matching Docker push in that build's parsed output.
import type { JenkinsLogPart } from '../../../lib/api/types/jenkinsLog.ts';
import type { Artifact } from './deployment.ts';

export function runIdentity(b: Artifact) {
  const split = b.run.lastIndexOf('/');
  const path = b.run.slice(0, split);
  const number = Number(b.run.slice(split+1));
  if (split < 1 || !/^\d+$/.test(b.run.slice(split+1)) || !Number.isSafeInteger(number) || number < 1 ||
      !path.split('/').every(s => /^[\w.-]+$/.test(s) && s !== '.' && s !== '..') ||
      (b.provider === 'github-actions' && path.split('/').length !== 2)) return null;
  return {path, number};
}

export function hasPush(parts: JenkinsLogPart[], b:Artifact) {
  return parts.some(p => p.kind === 'docker_push' && p.title === 'docker push' && p.data?.digest === b.digest);
}
