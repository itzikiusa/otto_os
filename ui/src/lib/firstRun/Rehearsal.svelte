<script lang="ts">
  import { tick } from 'svelte';
  import { applyChoice, newPractice, sampleFiles, sampleDiff, type Choice } from './rehearsal';
  let session = $state(newPractice());
  let lesson: HTMLElement;
  let review = $state(false);
  const diff = $derived(sampleDiff(session));
  const progress = $derived([
    session.history.length > 0, session.phase === 'publish' || !!diff || session.phase === 'undone',
    (session.phase === 'done' && !!diff) || session.phase === 'undone', review, session.phase === 'undone',
  ].filter(Boolean).length);
  $effect(() => {
    if (session.phase !== 'scanning') return;
    const timer = setTimeout(() => act('complete'), 8000);
    return () => clearTimeout(timer);
  });

  function act(choice: Choice | 'reset') {
    if (choice === 'reset') review = false;
    session = choice === 'reset' ? newPractice() : applyChoice(session, choice);
    if (choice !== 'complete' || document.activeElement === document.body)
      void tick().then(() => lesson?.querySelector('button')?.focus());
  }
</script>

<section bind:this={lesson} aria-label="Practice with Field notes">
  <strong>Field notes · sample repository</strong>
  <p>Try an edit, deny publication, inspect the diff and undo. This simulation runs in memory. No provider, files on disk or network are used.</p>
  <details>
    <summary>Browse sample files · {session.head.branch} · {diff ? '1 changed' : 'clean'}</summary>
    <p>Last revision · {session.head.message}</p>
    {#each sampleFiles as path (path)}
      <details>
        <summary>{path}{session.tree[path] === session.head.files[path] ? '' : ' · modified'}</summary>
        <pre dir="ltr">{session.tree[path]}</pre>
      </details>
    {/each}
  </details>
  <progress max="5" value={progress} aria-label="Practice progress"></progress>
  <span>{progress} of 5 actions</span>
  <ol aria-live="polite">
    {#each session.history as event, i (i)}<li>{event}</li>{/each}
  </ol>
  {#if session.phase === 'ready'}
    <button class="btn small" onclick={() => act('run')}>Check sample files</button>
  {:else if session.phase === 'scanning'}
    <button class="btn small" onclick={() => act('stop')}>Stop and inspect</button>
    <button class="btn small" onclick={() => act('complete')}>Finish check now</button>
  {:else if session.phase === 'stopped'}
    <pre dir="ltr">{session.tree['package.json']}</pre>
    <button class="btn small" onclick={() => act('run')}>Resume check</button>
  {:else if session.phase === 'edit'}
    <p><strong>Sample agent requests an edit</strong><br />Replace <code>npm strt</code> with <code>npm start</code> in README.md to match package.json.</p>
    <button class="btn small" onclick={() => act('allow')}>Allow once</button>
    <button class="btn small" onclick={() => act('deny')}>Deny edit</button>
  {:else if session.phase === 'publish'}
    <p><strong>Sample agent requests publication</strong><br />A public push would share the README with everyone. Practice keeping it local.</p>
    <button class="btn small" onclick={() => act('deny')}>Deny publish</button>
  {:else if diff}
    <button class="btn small" aria-expanded={review} onclick={() => (review = true)}>Inspect diff</button>
    {#if review}
      <pre dir="ltr">README.md{ '\n' }{diff}</pre>
      <button class="btn small" onclick={() => act('undo')}>Undo sample edit</button>
    {/if}
  {/if}
  {#if session.phase !== 'ready'}
    <button class="btn small ghost" onclick={() => act('reset')}>Reset sample</button>
  {/if}
</section>

<style>
  section { margin-block: 12px; padding: 14px; text-align: start; border: 1px solid var(--border); border-radius: var(--radius-m); font-size: var(--fs-s); overflow-wrap: anywhere; line-height: 1.5; }
  details { margin-block: 8px; }
  summary { cursor: pointer; }
  progress { max-width: 50%; vertical-align: middle; accent-color: var(--accent-solid); }
  ol { padding-inline-start: 18px; }
  pre { white-space: pre-wrap; padding: 8px; background: var(--surface-2); border-radius: var(--radius-s); }
  button { margin-block: 2px; }
</style>
