/** "What is this agent doing right now", projected from its timeline items
 *  (Rust `otto_core::agent_runtime::LiveLine`). Redacted; never tool output. */
export interface LiveLine {
  activity: string;
  detail?: string | null;
  last_message?: string | null;
  last_activity_at?: string | null;
  tool_kind?: 'edit' | 'command' | 'read' | 'search' | 'web' | 'tool' | 'subagent' | 'approval' | 'thinking' | 'message' | 'unknown' | null;
}

// `NodeActivity.live` (a running agent step's live line). Declared here so
// workflows.ts stays under the file-size guard.
declare module './workflows' {
  interface NodeActivity {
    live?: LiveLine | null;
  }
}
