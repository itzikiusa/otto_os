<script lang="ts">
  // The API page's way to messages: its two commands and the connections dialog.
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { registry } from '../../../lib/commands.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { messageConnections, startMessage } from './messageConnections.svelte';

  const Dialog = lazyComponent(() => import('./MessageConnectionsDialog.svelte'));
  $effect(() => registry.register('api-messages', [
    { id: 'api-new-message', title: 'New message', group: 'API', keywords: 'kafka sqs rabbitmq activemq broker queue topic send deliver', run: startMessage },
    { id: 'api-message-connections', title: 'Message connections…', group: 'API', keywords: 'kafka sqs rabbitmq activemq broker', run: () => messageConnections.open() },
  ]));
</script>

{#if messageConnections.dialog}
  <LazyMount lazy={Dialog} what="the message connections" quiet onerror={() => messageConnections.close()}
    props={{ start: messageConnections.dialog, onclose: () => messageConnections.close() }} />
{/if}
