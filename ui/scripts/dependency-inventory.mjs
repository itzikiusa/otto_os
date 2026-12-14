#!/usr/bin/env node
// Read saved npm ls --all --json trees only. No package manager, repository
// traversal or network. See docs/testing/dependency-inventory.md.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const object = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const validName = (value) => typeof value === 'string' && /^(?:@[\w.-]+\/)?[\w.-]+$/.test(value);
const validVersion = (value) => typeof value === 'string' && /^[\w.+-]+$/.test(value);

function checkNode(node) {
  if (!object(node) || (node.dependencies !== undefined && !object(node.dependencies))
      || (node.problems !== undefined && !Array.isArray(node.problems))) {
    throw new Error('invalid tree');
  }
}

function inventory(tree) {
  checkNode(tree);
  if (!validName(tree.name) || !validVersion(tree.version)) throw new Error('invalid root');
  const names = new Set();
  const versions = new Set();
  const invalidVersions = new Set();
  const missingNames = new Set();
  const extraneousVersions = new Set();
  const directVersions = new Set();
  const nestedVersions = new Set();
  const summary = {
    status: 'ok',
    root: `${tree.name}@${tree.version}`,
    versionedOccurrences: 0, uniqueNames: 0, uniqueVersions: 0, emptyPlaceholders: 0,
    maxDepth: 0, longestChain: [],
    npmError: Boolean(tree.error), rootProblems: tree.problems?.length ?? 0,
    invalid: 0, missing: 0, extraneous: 0, firstProblemPackage: null,
  };
  if (summary.npmError || summary.rootProblems) summary.status = 'incomplete';

  // Track parents without copying a path at every depth. A repeated package
  // still contributes an occurrence along each path present in the export.
  const stack = [];
  function enqueue(node, parent) {
    if (!node.dependencies) return;
    for (const [name, child] of Object.entries(node.dependencies).reverse()) {
      stack.push({ name, node: child, parent });
    }
  }
  enqueue(tree, null);
  let deepest = null;
  while (stack.length) {
    const { name, node, parent } = stack.pop();
    checkNode(node);
    if (!validName(name)) throw new Error('invalid dependency name');
    if (!Object.keys(node).length) {
      summary.emptyPlaceholders++;
      continue;
    }
    if (node.invalid) summary.invalid++;
    if (node.missing) {
      summary.missing++;
      missingNames.add(name);
    }
    if (node.extraneous) summary.extraneous++;
    if (node.invalid || node.missing || node.extraneous || node.error || node.problems?.length || node.version === undefined) {
      summary.status = 'incomplete';
      summary.firstProblemPackage ??= name;
    }
    if (node.version === undefined) {
      if (Object.keys(node.dependencies ?? {}).length) throw new Error('unversioned parent');
      continue;
    }
    if (!validVersion(node.version)) throw new Error('invalid version');
    const id = `${name}@${node.version}`;
    if (node.invalid) invalidVersions.add(id);
    if (node.extraneous) extraneousVersions.add(id);
    (parent ? nestedVersions : directVersions).add(id);
    const current = { id, parent, depth: (parent?.depth ?? 0) + 1 };
    if (!deepest || current.depth > deepest.depth) deepest = current;
    names.add(name);
    versions.add(id);
    summary.versionedOccurrences++;
    enqueue(node, current);
  }
  summary.uniqueNames = names.size;
  summary.uniqueVersions = versions.size;
  summary.directVersions = directVersions.size;
  summary.transitiveOnlyVersions = versions.size - directVersions.size;
  summary.directAlsoNested = nestedVersions.size - summary.transitiveOnlyVersions;
  summary.uniqueInvalidVersions = invalidVersions.size;
  summary.uniqueMissingNames = missingNames.size;
  summary.uniqueExtraneousVersions = extraneousVersions.size;
  summary.maxDepth = deepest?.depth ?? 0;
  for (let item = deepest; item; item = item.parent) summary.longestChain.push(item.id);
  summary.longestChain.reverse();
  return { summary, versions };
}

export function compareInventories(allTree, productionTree) {
  const all = inventory(allTree);
  const result = { status: all.summary.status, all: all.summary };
  if (productionTree === undefined) return result;
  const production = inventory(productionTree);
  if (all.summary.root !== production.summary.root) throw new Error('different roots');
  result.production = production.summary;
  let shared = 0;
  for (const id of production.versions) if (all.versions.has(id)) shared++;
  result.uniqueVersions = {
    allOnly: all.versions.size - shared,
    shared,
    productionOnly: production.versions.size - shared,
  };
  if (production.summary.status !== 'ok' || result.uniqueVersions.productionOnly) result.status = 'incomplete';
  return result;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const args = process.argv.slice(2);
  try {
    if (args.length < 1 || args.length > 2) throw new Error('expected ALL.json [PROD.json]');
    const trees = args.map((path) => JSON.parse(readFileSync(path, 'utf8')));
    const report = compareInventories(...trees);
    console.log(JSON.stringify(report, null, 2));
    process.exitCode = report.status === 'ok' ? 0 : 1;
  } catch {
    // npm diagnostics, parser errors and filesystem errors can contain paths.
    console.log(JSON.stringify({ status: 'invalid', reason: 'Expected saved npm ls JSON for one root package. Supply ALL.json and optionally PROD.json.' }));
    process.exitCode = 2;
  }
}
