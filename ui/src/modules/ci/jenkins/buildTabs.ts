// The build page's extra tabs (DESIGN §3): after Log · Tests · Artefacts ·
// Changes, each tab here is one line — its id, label, chunk and when it shows.
// Every tab gets BuildTabProps and loads on first open (bundle budget).
import type { Component } from 'svelte';
import type { JenkinsBuildTab } from './jenkinsViewState';

export interface BuildTabProps {
  /** The connection (Jenkins controller) id. */
  controller: string;
  job: string;
  /** The build on screen. */
  number: number;
  /** Open another build of the job. */
  onpick: (n: number) => void;
}

export interface BuildTabDef {
  id: JenkinsBuildTab;
  label: string;
  load: () => Promise<{ default: Component<BuildTabProps> }>;
  /** Absent = always shown. */
  show?: (controller: string, job: string) => boolean;
}

export const buildTabs: readonly BuildTabDef[] = [
  // SLOT (builder jenv): { id: 'environments', label: 'Environments', load: () => import('./EnvironmentsTab.svelte'), show: (controller, job) => /* the job has a linked repository */ },
  { id: 'history', label: 'History', load: () => import('./HistoryTab.svelte') },
];
