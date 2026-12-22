// A new work item another page hands to Factory ("Send to Factory" on the
// new-thread stage): Factory's New work item dialog opens with it (route
// `#/factory?new=1`) and takes it. Nothing starts until the person creates it.
import type { PromptImage } from '../api/types';

export interface FactoryDraft {
  request: string;
  attachments: PromptImage[];
  /** The folder the work belongs in (absolute), or null to let the person pick. */
  folder: string | null;
  skills?: string[];
  /** The flow to run it with (a thread-flow preset id); unset = the workspace's default. */
  flow_id?: string;
}

export const factoryDraft = $state<{ value: FactoryDraft | null }>({ value: null });
