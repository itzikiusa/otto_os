<script lang="ts">
  import type { slackMessage } from '../../lib/slackMessage';
  let { post, raw }: { post: NonNullable<ReturnType<typeof slackMessage>>; raw: string } = $props();
</script>

<div class="post" data-testid="slack-message-review">
  {#if post.reason}<p dir="auto">{post.reason}</p>{/if}
  <dl>
    <dt>From</dt><dd><bdi>{post.sender}</bdi></dd>
    <dt>To</dt><dd><bdi>{post.channel}</bdi></dd>
    {#if post.thread}<dt>Thread</dt><dd><bdi>{post.thread}</bdi></dd>{/if}
  </dl>
  <p class="body" dir="auto">{post.text}</p>
  <details>
    <summary>Redacted arguments</summary>
    <pre dir="ltr">{raw}</pre>
  </details>
</div>

<style>
  .post { min-inline-size: 0; overflow-wrap: anywhere; display: grid; grid-template-columns: minmax(0,1fr); gap: var(--sp-3); }
  p, dl, pre, dd { margin: 0; }
  dl { display: grid; grid-template-columns: max-content minmax(0,1fr); gap: var(--sp-1) var(--sp-4); }
  dt { color: var(--text-dim); }
  .body, pre { white-space: pre-wrap; line-height: 1.5; padding: var(--sp-4); background: var(--bg); border-radius: var(--radius-s); }
  summary { cursor: pointer; color: var(--accent-text); font-size: var(--fs-s); }
  @media (pointer: coarse) { summary { padding-block: var(--sp-4); } }
</style>
