import type { EmbeddedOrigin, EmbeddedThreadSource, RuntimeAccessMode, RuntimeProviderOrSlug } from '../../../lib/api/types';

export interface RuntimeThreadStart {
  provider: RuntimeProviderOrSlug;
  cwd: string | null;
  title: string;
  /** `title` is a placeholder the agent's own name for it replaces. */
  titleAuto?: boolean;
  model: string | null;
  accountId?: string | null; // a named provider account (`meta.account_id`); null = the default login
  effort?: string;
  /** The opening turn in plan mode (where the agent has one). */
  plan?: boolean;
  prompt: string;
  /** Images / PDFs for the first message. */
  attachments?: readonly { name: string; mime: string; data_base64: string }[];
  /** The thread's access mode from the first turn on. Left out, a new
   *  thread starts in the daemon's default — Full access while Settings ›
   *  Providers skips permission prompts (the same rule terminal sessions
   *  follow), else Approval required. Embeds always name one. */
  accessMode?: RuntimeAccessMode;
  /** An embedded thread's tag and what it is about (`meta.source` /
   *  `meta.origin`, docs/features/threads-structured-runtime.md). */
  usageSurface?: 'ide';
  source?: EmbeddedThreadSource;
  origin?: EmbeddedOrigin;
}
