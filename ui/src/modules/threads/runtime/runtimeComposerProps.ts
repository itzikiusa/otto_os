// Host inputs shared by the start and live conversation composers.
import type { Snippet } from 'svelte';
import type { RuntimeAccessMode, TurnItem } from '../../../lib/api/types';
import type { RuntimeComposerTestIds, RuntimeHostCommands } from '../../../lib/runtimeThreadPort';
import type { ComposerSlashCommand } from '../../../lib/slashActions';
import type { ComposerFile } from '../../../lib/stores/runtimeDrafts.svelte';
import type { StartLaunch, StartMeta } from '../startComposer';

export interface RuntimeStartComposerProps {
  /** The chosen destination workspace for an explicitly reviewed attachment. */
  workspaceId?: string | null;
  /** The folder the thread works in ('' = none yet): `@` completion and the file picker. */
  cwd: string;
  /** The folder a full-access confirm names when `cwd` is empty. */
  pickerStart?: string;
  /** The unsent text survives a reload under this key. */
  draftKey: string;
  /** What the person chose the text's place by. While it stays the same, a new
   *  `draftKey` is the page settling, and what they typed goes along. */
  draftChoice?: string;
  /** A narrow column (an embed): denser, chips shrink to icons. */
  compact?: boolean;
  /** Only agents that run a structured thread and are installed (embeds). */
  runtimeOnly?: boolean;
  /** Offer the native CLI as an explicit one-off start in Threads. */
  allowTerminal?: boolean;
  /** Ask several agents at once (Threads). */
  allowCouncil?: boolean;
  /** The agent it starts on (else the person's default). */
  defaultProvider?: string;
  /** Remember the last agent · model · effort under this scope (Threads:
   *  per workspace; an embed: per host kind). Access is never remembered. */
  rememberScope?: string;
  /** The access chip's mode (Threads: the person's pick, else the saved
   *  default); null hides the chip. Shown for a structured agent only. */
  accessMode?: RuntimeAccessMode | null;
  onaccess?: (mode: RuntimeAccessMode) => void;
  placeholder?: string;
  inputLabel?: string;
  /** The host's error under the box (a folder that can't be used…). */
  error?: string;
  onlaunch: (req: StartLaunch) => Promise<boolean>;
  /** Escape in an empty box; true = the host handled it. */
  onescape?: () => boolean;
  above?: Snippet<[StartMeta]>;
  below?: Snippet<[StartMeta]>;
  /** Text to open with, replacing the box ("Continue with this answer"); `onprefilled` takes it. */
  prefill?: string | null;
  onprefilled?: () => void;
  /** Notify the host when the prompt text (e.g. worktree branch preview) or whether files are attached changes. */
  onpromptchange?: (text: string, attached: boolean) => void;
  /** Offer "Send to Factory…" in the + menu (Threads): the draft moves to a new work item. */
  onfactory?: (draft: { request: string; attachments: ComposerFile[] }) => void;
  /** Flow shortcuts for the `/` popup's "Send to Factory" group. */
  flows?: readonly ComposerSlashCommand[];
}

export interface RuntimeThreadProps {
  sessionId: string;
  focused: boolean;
  onswitch?: (id: string) => void;
  /** Opt-in host handler for clicking a sub-thread card inside an embed (stays in-pane; never opens Threads). */
  onopenchild?: (id: string) => void;
  agentChat?: string;
  hostCommands?: RuntimeHostCommands;
  compact?: boolean;
  /** No composer: another feature drives this thread (its cards stay answerable). */
  readOnly?: boolean;
  accessModeOverride?: RuntimeAccessMode | null;
  onaccessmodechange?: (mode: RuntimeAccessMode) => void;
  fallbackCwd?: string | null;
  hasExternalContext?: boolean;
  /** `fresh`: this send starts a fresh conversation (an embed re-adds its context). */
  transformOutgoingText?: (text: string, fresh?: boolean) => string;
  transformRestoredQueuedText?: (text: string) => string;
  onExternalContextConsumed?: () => void;
  onopenpath?: (path: string, line?: number) => void;
  formatAssistantText?: (item: Extract<TurnItem, { type: 'assistant_message' }>) => string;
  assistantFooter?: Snippet<[Extract<TurnItem, { type: 'assistant_message' }>]>;
  composerTopSlot?: Snippet<[{ focusComposer: () => void }]>;
  contextItems?: (focus: () => void) => import('../../../lib/contextmenu.svelte').MenuItem[];
  composerFootLeadSlot?: Snippet<[{ focusComposer: () => void }]>;
  testIds?: RuntimeComposerTestIds;
}
