// The build page's extra tabs (DESIGN §3): after Log · Tests · Artefacts ·
// Changes, each tab here is one line — its id, label, chunk and when it shows.
// Every tab gets BuildTabProps and loads on first open (bundle budget).
import type { Component } from 'svelte';
import type { JenkinsBuildTab } from './jenkinsViewState';
import { hasEnvironments } from './env';

export interface BuildTabProps {
  /** The connection (Jenkins controller) id. */
  controller: string;
  job: string;
  /** The build on screen. */
  number: number;
  /** Open another build of the job. */
  onpick: (n: number) => void;
  /** This build's ended deploy stages (named "deploy…"), from the stages the page already follows. */
  deploysEnded?: number;
}

export interface BuildTabDef {
  id: JenkinsBuildTab;
  label: string;
  load: () => Promise<{ default: Component<BuildTabProps> }>;
  /** Absent = always shown. */
  show?: (controller: string, job: string) => boolean;
}

export const buildTabs: readonly BuildTabDef[] = [
  { id: 'environments', label: 'Environments', load: () => import('./env/EnvironmentsTab.svelte'), show: hasEnvironments },
  { id: 'history', label: 'History', load: () => import('./HistoryTab.svelte') },
];
