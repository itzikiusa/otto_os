import type { SearchHit } from './api/types';
import type { Command } from './commands.svelte';
import { artifactQuery, editorArtifacts, rankedArtifacts, target, uniqueHits } from './artifactSearch';
import { router } from './router.svelte';
import { loadFrecency } from './commandSearch';
import { taskTargets } from './taskTargets.svelte';
import { ws } from './stores/workspace.svelte';
import { auth } from './stores/auth.svelte';

interface Sources {
  input: () => string; commands: () => Command[]; threads: () => Command[];
  hits: () => SearchHit[]; pageSize: number; inApp: boolean;
}

// This model lives in the lazy command surfaces. It reads mounted local
// sources only on an explicit search and never writes query text to storage.
export class ArtifactResults {
  private extra = $state(0);
  private readonly read: Sources;
  private queries = $state.raw<(() => Command[]) | undefined>();
  constructor(read: Sources) {
    this.read = read;
    $effect(() => {
      this.read.input();
      void ws.currentId;
      void auth.me?.id;
      this.extra = 0;
    });
    $effect(() => {
      if (!this.read.inApp || !this.includeQueries || router.module !== 'database' ||
        !auth.can('database', 'view') || this.queries) return;
      let canceled = false;
      void import('./artifactQueries').then(({ savedQueryCommands }) => {
        if (!canceled) this.queries = savedQueryCommands;
      }, () => {});
      return () => { canceled = true; };
    });
  }
  query = $derived.by(() => artifactQuery(this.read.input()));
  scoped = $derived(!!this.query.source || this.query.help);
  // An issue key also finds cached query names. Other explicit sources and
  // ordinary typing must not load database code or inspect the saved list.
  private includeQueries = $derived(this.query.source === 'query' || !this.query.source && this.query.exact);
  private local = $derived.by(() => {
    const { source, exact } = this.query;
    const commands = this.read.commands();
    const extras = this.read.inApp && ws.currentId && (source === 'file' || source === 'symbol' || !source && exact)
      ? editorArtifacts(taskTargets.editorSearch?.(ws.currentId), source) : [];
    const queries = this.includeQueries ? this.queries?.() : undefined;
    const candidates = extras.length || queries?.length ? commands.concat(extras, queries ?? []) : commands;
    return rankedArtifacts(candidates, this.read.threads(), this.query,
      loadFrecency(auth.me?.id), Date.now(), this.read.pageSize + this.extra);
  });
  rows = $derived(this.local.visible);
  more = $derived(this.local.more);
  private unique = $derived.by(() => uniqueHits(this.read.hits(), this.query));
  hits = $derived.by(() => this.unique.filter(hit => !this.local.keys.has(hit.kind + ':' + hit.id)));
  // Preserve the palette's explicit hit actions on a duplicate destination.
  actionsFor(cmd: Command): SearchHit | undefined {
    const key = target(cmd)?.key;
    if (key) return this.unique.find(hit => hit.actions.length > 1 && key === hit.kind + ':' + hit.id);
  }
  next(): void { this.extra += this.read.pageSize; }
}
