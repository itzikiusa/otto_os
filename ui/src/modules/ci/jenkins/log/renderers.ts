// Block renderers (design §4.3), loaded on first use so the page's bundle
// does not carry them: a block's body parts → rows, by part kind. A kind
// without a renderer, and any renderer that throws, leaves the part's lines.
import type { JenkinsLogBlockBody } from '../../../../lib/api/types';
import type { BodyRow } from './logRows';
import { plainPart, type PartRenderer } from './blocks/common.ts';

type Loader = () => Promise<PartRenderer>;

// In order of how often they occur in real logs.
const LOADERS: Record<string, Loader> = {
  command: () => import('./blocks/shell.ts').then((m) => m.command),
  table: () => import('./blocks/shell.ts').then((m) => m.table),
  http: () => import('./blocks/http.ts').then((m) => m.http),
  json: () => import('./blocks/json.ts').then((m) => m.json),
  docker_build: () => import('./blocks/docker.ts').then((m) => m.dockerBuild),
  docker_push: () => import('./blocks/docker.ts').then((m) => m.dockerPush),
  yaml: () => import('./blocks/code.ts').then((m) => m.code),
  file: () => import('./blocks/code.ts').then((m) => m.code),
  tests: () => import('./blocks/tests.ts').then((m) => m.tests),
  frontend: () => import('./blocks/tests.ts').then((m) => m.frontend),
  stack: () => import('./blocks/stack.ts').then((m) => m.stack),
  fields: () => import('./blocks/fields.ts').then((m) => m.fields),
  app_log: () => import('./blocks/fields.ts').then((m) => m.appLog),
  git: () => import('./blocks/misc.ts').then((m) => m.git),
  input: () => import('./blocks/misc.ts').then((m) => m.input),
  k8s: () => import('./blocks/misc.ts').then((m) => m.k8s),
  group: () => import('./blocks/misc.ts').then((m) => m.group),
};

/** The rows of a block's body. */
export async function renderBody(body: JenkinsLogBlockBody): Promise<BodyRow[]> {
  if (body.block.kind === 'loop' && body.formatted) {
    const { loopRows } = await import('./blocks/loop.ts');
    return safe(() => loopRows(body), body);
  }
  const kinds = [...new Set(body.parts.map((p) => p.kind))].filter((k) => k in LOADERS);
  const fns = new Map(await Promise.all(kinds.map(async (k) => [k, await LOADERS[k]()] as const)));
  return body.parts.flatMap((p, i) => {
    const fn = fns.get(p.kind) ?? plainPart;
    try {
      return fn(p, i, body.block);
    } catch {
      return plainPart(p, i, body.block);
    }
  });
}

function safe(fn: () => BodyRow[], body: JenkinsLogBlockBody): BodyRow[] {
  try {
    return fn();
  } catch {
    return body.parts.flatMap((p, i) => plainPart(p, i, body.block));
  }
}
