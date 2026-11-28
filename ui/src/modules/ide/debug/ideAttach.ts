// "Attach to process…" (0.8 should #2): what each debugger can attach to on
// this Mac, the port a running debuggee already listens on (read from its
// command line), and the launch the daemon gets.
//
// Import-free, so Node runs it directly in unit tests.

export type AttachMode = 'process' | 'port' | 'core';

export interface AttachKind {
  id: 'go' | 'python' | 'jvm' | 'node' | 'native';
  label: string;
  /** The daemon's debug language. */
  language: string;
  modes: readonly AttachMode[];
  /** How to start a program so the debugger can connect to its port. */
  portHelp: string;
}

export const ATTACH_KINDS: readonly AttachKind[] = [
  { id: 'go', label: 'Go', language: 'go', modes: ['process', 'port'], portHelp: 'dlv exec --headless --accept-multiclient --listen=127.0.0.1:2345 ./app' },
  { id: 'python', label: 'Python', language: 'python', modes: ['port'], portHelp: 'python -m debugpy --listen 5678 app.py' },
  { id: 'jvm', label: 'Java / Kotlin (JVM)', language: 'java', modes: ['port'], portHelp: 'java -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=5005 …' },
  { id: 'node', label: 'Node.js', language: 'javascript', modes: ['port'], portHelp: 'node --inspect=9229 app.js' },
  { id: 'native', label: 'C / C++ / Rust / Zig', language: 'cpp', modes: ['process', 'core'], portHelp: '' },
];

export const MODE_LABEL: Record<AttachMode, string> = { process: 'Process', port: 'Port', core: 'Core file' };

/** The kind for the active file's language (the native one for C, C++, Rust and Zig). */
export function attachKindFor(language: string | null | undefined): AttachKind {
  const l = (language ?? '').toLowerCase();
  const id: AttachKind['id'] =
    l === 'go' ? 'go'
    : l === 'python' ? 'python'
    : l === 'java' || l === 'kotlin' || l === 'scala' || l === 'groovy' ? 'jvm'
    : l === 'javascript' || l === 'typescript' ? 'node'
    : 'native';
  return ATTACH_KINDS.find((k) => k.id === id) ?? ATTACH_KINDS[0];
}

const PORT_PATTERNS: Record<AttachKind['id'], RegExp[]> = {
  go: [/\bdlv\b.*--listen[= ](?:[^\s:]*:)?(\d+)/],
  python: [/\bdebugpy\b.*--listen[= ](?:[^\s:]*:)?(\d+)/],
  jvm: [/(?:-agentlib:jdwp=|-Xrunjdwp:)\S*address=(?:[^\s:,]*:)?(\d+)/],
  node: [/--inspect(?:-brk|-wait)?=(?:[^\s:]*:)?(\d+)/, /--inspect(?:-brk|-wait)?(?=\s|$)/],
  native: [],
};

/** The debug port a process's command line opens for this kind, if any
 *  (`node --inspect` without a port listens on 9229). */
export function portFromCommand(kind: AttachKind['id'], command: string): number | null {
  for (const re of PORT_PATTERNS[kind]) {
    const m = re.exec(command);
    if (m) return m[1] ? Number(m[1]) : 9229;
  }
  return null;
}

export interface AttachLaunch {
  program: string;
  cwd?: string;
  attach_pid?: number;
  attach_port?: number;
  core_file?: string;
}

/** The launch for the daemon, or why the form can't attach yet. */
export function attachLaunch(
  mode: AttachMode,
  input: { pid: number | null; port: string; coreFile: string; executable: string; cwd: string },
): AttachLaunch | string {
  const base = { program: '', cwd: input.cwd || undefined };
  if (mode === 'process') return input.pid && input.pid > 0 ? { ...base, attach_pid: input.pid } : 'Pick a process';
  if (mode === 'port') {
    const port = Number(input.port.trim());
    return Number.isInteger(port) && port > 0 && port < 65536 ? { ...base, attach_port: port } : 'Enter a port from 1 to 65535';
  }
  const core = input.coreFile.trim();
  if (!core) return 'Enter the core file path';
  return { ...base, program: input.executable.trim(), core_file: core };
}

/** Processes whose name, PID or command line contains the filter. */
export function filterProcesses<T extends { pid: number; name: string; command: string }>(list: readonly T[], filter: string): T[] {
  const q = filter.trim().toLowerCase();
  if (!q) return [...list];
  return list.filter((p) => String(p.pid) === q || p.name.toLowerCase().includes(q) || p.command.toLowerCase().includes(q));
}
