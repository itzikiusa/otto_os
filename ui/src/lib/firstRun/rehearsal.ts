// The sample is a tracked tree in memory. Neither the agent nor the tree
// has access to the filesystem, git credentials or a transport.
const original = '# Field notes\n\nStart with npm strt.';
export const sampleTree = Object.freeze({ 'README.md': original, 'package.json': '{"scripts":{"start":"node index.js"}}' });
export const sampleFiles = Object.keys(sampleTree) as (keyof typeof sampleTree)[];
type Tree = Record<keyof typeof sampleTree, string>;
const head = Object.freeze({ branch: 'main', message: 'Add Field notes and start script', files: sampleTree });
export type Practice = {
  phase: 'ready' | 'scanning' | 'stopped' | 'edit' | 'publish' | 'done' | 'undone';
  head: typeof head;
  tree: Tree;
  history: string[];
};
export function newPractice(): Practice {
  return { phase: 'ready', head, tree: { ...sampleTree }, history: [] };
}
export type Choice = 'run' | 'stop' | 'complete' | 'allow' | 'deny' | 'undo';
export function applyChoice(state: Practice, choice: Choice): Practice {
  const { phase, tree, history } = state;
  const next = (phase: Practice['phase'], text: string, files = tree) =>
    ({ phase, head: state.head, tree: files, history: [...history, text] });
  if (phase === 'ready' && choice === 'run') return next('scanning', 'Read package.json. The start script runs node index.js.');
  if (phase === 'scanning' && choice === 'stop') return next('stopped', 'Stopped after one file. README.md has not been checked.');
  if (phase === 'stopped' && choice === 'run') return next('scanning', 'Resumed at README.md.');
  if (phase === 'scanning' && choice === 'complete') return next('edit', 'Found a typo in the README start command.');
  if (phase === 'edit' && choice === 'allow') {
    return next('publish', 'Allowed once · edited the sample README.', { ...tree, 'README.md': tree['README.md'].replace('npm strt', 'npm start') });
  }
  if (phase === 'edit' && choice === 'deny') return next('done', 'Denied edit · both files are unchanged.');
  if (phase === 'publish' && choice === 'deny') return next('done', 'Denied publish · the edit stays in the sample.');
  if (phase === 'done' && choice === 'undo' && tree['README.md'] !== state.head.files['README.md']) return next('undone', 'Restored README.md. No changes left.', { ...state.head.files });
  return state;
}

export function sampleDiff(state: Practice) {
  const before = state.head.files['README.md'].split('\n');
  const after = state.tree['README.md'].split('\n');
  return before.flatMap((line, i) => after[i] === line ? [] : [`-${line}`, `+${after[i]}`]).join('\n');
}
