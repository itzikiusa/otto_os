<script lang="ts">
  import NetworkProfilePicker from '../../src/modules/connections/NetworkProfilePicker.svelte';
  import SessionNetworkStatus from '../../src/modules/connections/SessionNetworkStatus.svelte';
  let sessionId = $state('s');
  let selected = $state('');
  let workspaceId = $state('w');
</script>
<NetworkProfilePicker {workspaceId} value={selected} onchange={(id) => selected = id} editable />
<output data-testid="selected">{selected}</output>
<button onclick={() => { workspaceId = 'other'; selected = ''; }}>Other workspace</button>
<button onclick={() => sessionId = 'second'}>Other session</button>
<SessionNetworkStatus {sessionId} workspaceId="w" selectedProfileId="p" editable={false} />
