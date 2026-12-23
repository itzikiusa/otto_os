<script lang="ts">
  // A pane header's status in one word, beside its controls (on a phone it
  // sits under the title, PaneIdentity).
  import type { SessionStateInfo } from '../../lib/status';
  import type { StatusWord } from '../../lib/statusWords';

  let { state, word, hint }: { state: SessionStateInfo; word: StatusWord; hint?: string | null } = $props();
</script>

<span class="word {word.tone}" class:working={state.key === 'working'} data-testid="pane-status" data-state={state.key} title={hint ?? state.hint ?? state.label}>{word.word}</span>

<style>
  .word {
    flex: none;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .word:is(.warning, .danger, .success, .working) { font-weight: 600; }
  .word:is(.success, .working) { color: var(--success); }
  .word.warning { color: var(--warning); }
  .word.danger { color: var(--danger); }
  @container pane (width < 200px) {
    .word:not(.warning, .danger, .success) { flex-shrink: 100; }
  }
</style>
