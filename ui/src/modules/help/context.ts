import { extractShortcuts, type GuideSection } from './guide.ts';

export const GUIDE_RELEASE = '0.8.6-rc.4';
export function versionNotice(version?: string) {
  const installed = version?.trim().replace(/^v/, '');
  return installed && installed !== GUIDE_RELEASE
    ? `This guide targets Otto ${GUIDE_RELEASE}. Your service reports ${installed}. Some controls may differ.`
    : '';
}

export interface Audience {
  desktop: boolean;
  phone: boolean;
  root: boolean;
  users: boolean;
  settings: boolean;
  editor: boolean;
}

// A read-only path through each module. Replace editing steps
// before indexing and rendering, while retaining the related links.
const viewing: Record<string, string> = {
  'phone-and-remote': 'Sign in using the address or pairing instructions supplied by the owner. On a phone, use **Menu → Commands** to find Agents. If a teammate gives you a viewer link, open it to watch that session. Only an editor can type.',
  snip: 'The capture tool works on the Mac running Otto. Ask a teammate with Agents edit access to capture and review the relevant area before sharing it.',
  'command-bar': 'Search for a page, repository or existing session with `⌘K`. On a phone, choose **Menu → Commands**. Select a result to open it. Only commands available to your account are shown.',
  ide: 'Open an existing project in **Files**. Select a file to read it, or choose **Security** to check a saved report. Choose a report date to compare earlier results.',
  rooms: 'Use **Join room** to enter with an invitation. After the host admits you, follow the shared terminal or read the room chat.',
  'personal-agents': 'Open **Agents** and choose an existing agent to review its activity. For recurring work, look under **Scheduled tasks**.',
  loops: 'In **Workflows → Runs**, choose **Older goal loops** when available. Select a previous loop and inspect its goal and recent progress.',
  aws: 'Choose an existing account and region, then open a service available to you. Review the resource list and select a resource for details.',
  kubernetes: 'Select an existing cluster and namespace. Open a resource list, then select a pod to review its status.',
  containers: 'Check the active context under the title. Select a container to review **Overview**, **Logs** or **Stats**.',
  ci: 'Select a saved connection. Choose a job or application to review recent activity, then open a run for details.',
  connections: 'Choose your workspace and find a saved connection by name. Check its type and destination before connecting. Ask the owner to add missing connections.',
  database: 'In **Connections**, select a saved database. Review the connection and browse the schema available to your account.',
  brokers: 'In **Connections**, find a Kafka cluster and inspect its list of topics. Check the selected cluster before reading messages.',
  design: 'Choose **Designs** in Design Hall to browse the library. Select a design to inspect its current version.',
  vault: 'Choose a vault and search for a note. Select the note to read it, then follow a link to open a related note.',
  product: 'Open an imported story to inspect its description and existing analysis. Look in **Questions** for unresolved points.',
  browser: 'Choose an existing tab to read its page. Check the address before following links.',
  mcp: 'Choose your workspace. In **Tools**, review which tools are available and which need approval.',
  insights: 'Select an existing report in the timeline to read its summary. The owner can configure report generation.',
  'skills-eval': 'Open **Skills** and select an entry to read its instructions. An editor can update the skill or start an evaluation.',
  plugins: 'Check **Settings → Appearance → Built-in plugins on this device**. Ask the owner to install or grant access to additional plugins.',
  channels: 'Ask an administrator which channels are connected to this workspace before sending a request. Keep credentials out of chat.',
  agents: 'Open a session you can view. Follow terminal output or use `⌘F` to search it. Starting a session or typing requires edit access.',
  threads: 'Select a conversation in the inbox to read the timeline. Choose **Open beside** to compare two threads. Ask an editor to act on pending approvals.',
  git: 'Choose an existing repository and open **History**. Select **WIP** to inspect changed files or a commit to read its diff. Use `⌘F` to find a commit. Ask an editor to add a repository, commit or publish.',
  workflows: 'Open **Runs**, choose a recent run and select a step to inspect its conversation, log and output. An editor can modify a workflow or retry a step.',
  'scheduled-tasks': 'In **Personal Agents → Scheduled tasks**, open an existing task. Choose **Runs** and **View report** to read the result. Ask an editor to change the schedule.',
  api: 'Open **Collections** and choose a saved request to inspect its settings. Select **History** to review prior calls. Sending and saving require edit access.',
};

export function instructionsFor(guide: GuideSection, audience: Audience, canView: boolean, canEdit: boolean) {
  const reason = guide.id === 'desktop-app' && !audience.desktop ? 'These controls are available in the Otto desktop app on macOS.'
    : guide.id === 'snip' && audience.phone ? 'Capture runs on the Mac running Otto. Use that Mac to select the area for a snip.'
    : !canView ? 'This page is unavailable with your current access or enabled plugins.' : '';
  if (reason) return { ...guide, body: reason + ' Select **Show other platforms and roles** to read the full guide.', shortcuts: [] };
  const filtered = relevantGuide(guide, audience);
  if (canEdit || !Object.hasOwn(viewing, guide.id)) return filtered;
  const related = filtered.body.indexOf('## Related');
  const body = '## With view access\n\n' + viewing[guide.id]
    + (related >= 0 ? '\n\n' + filtered.body.slice(related) : '');
  return { ...filtered, body, shortcuts: extractShortcuts(body) };
}

// Explicit, non-nesting sections in the bundled markdown. Filter before
// search and rendering so a hidden instruction cannot win the result.
export function relevantGuide(guide: GuideSection, audience: Audience): GuideSection {
  const body = guide.body.replace(/<!-- audience:(desktop|phone|root|users|editor|settings) -->\n([\s\S]*?)<!-- end-audience -->/g,
    (_, key: keyof Audience, text: string) => audience[key] ? text : '');
  return body === guide.body ? guide : { ...guide, body, shortcuts: extractShortcuts(body) };
}

export function transcript(raw: string) {
  const cues: { start: number; text: string }[] = [];
  for (const block of raw.replace(/\r/g, '').split(/\n\s*\n/)) {
    const parts = block.match(/^(\d{2}):(\d{2}):(\d{2}\.\d+) --> .*\n([\s\S]+)/m);
    if (!parts) continue;
    const start = Number(parts[1]) * 3600 + Number(parts[2]) * 60 + Number(parts[3]);
    const text = parts[4].trim().replace(/<[^>]*>/g, '');
    if (text) cues.push({ start, text });
  }
  return cues;
}

export const guideHints = {
  guide: 'Open any guide with ⌘K. Type “Guide” followed by its title.',
  module: 'Press ⌘K and type “Go to” followed by the page name.',
  beside: 'Option-click a sidebar item to open it beside the current page.',
};

export const changes = [
  { release: '0.8.6-rc.4', route: 'settings/remote-computers', desktop: true, label: 'Remote computers', text: 'Open in Otto now offers a remembered sign-in or a private visit.' },
  { release: '0.8.6-rc.3', route: 'mcp', desktop: false, label: 'MCP tools', text: 'Under Tools → Tool access, choose a Code Mode default for all workspaces.' },
  { release: '0.8.6-rc.2', route: 'threads', desktop: false, label: 'Threads', text: 'Use ⋯ → View → Agent setup to compare the current session, earlier requests and unsent changes.' },
  { release: '0.8.6-rc.1', route: 'threads', desktop: false, label: 'Thread details', text: 'Inspect or stop a subagent directly from its timeline card.' },
];

function versionParts(v: string): number[] | null {
  const m = /^v?(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?$/.exec(v);
  return m ? [Number(m[1]), Number(m[2]), Number(m[3]), m[4] ? Number(m[4]) : Number.MAX_SAFE_INTEGER] : null;
}
function atLeast(a: string, b: string) {
  const left = versionParts(a);
  const right = versionParts(b);
  if (!left || !right) return false;
  const index = left.findIndex((n, i) => n !== right[i]);
  return index < 0 || left[index] > right[index];
}
export function changedControls(current: string, seen: string | null, desktop: boolean) {
  return changes.filter(change => (!change.desktop || desktop) && atLeast(current, change.release)
    && (!seen || !atLeast(seen, change.release)));
}
