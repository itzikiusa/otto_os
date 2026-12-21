<script lang="ts">
  import {onDestroy} from 'svelte';
  let testing = $state(false), error = $state(''), sample = $state('');
  let source: MediaStream | undefined, timer: ReturnType<typeof setTimeout> | undefined;
  let generation = 0;
  function close() {
    generation++;
    clearTimeout(timer);
    source?.getTracks().forEach(t => t.stop());
    if (sample) URL.revokeObjectURL(sample);
    sample = ''; testing = false;
  }
  onDestroy(close);
  async function test() {
    close();
    const current = generation;
    error = ''; testing = true;
    try {
      const stream = await navigator.mediaDevices.getUserMedia({audio:true,video:false});
      if (current !== generation) {stream.getTracks().forEach(t => t.stop()); return;}
      source = stream;
      const recorder = new MediaRecorder(stream);
      recorder.ondataavailable = e => {
        if (generation !== current) return;
        if (e.data.size) sample = URL.createObjectURL(e.data);
        else error = 'No audio recorded. Check your input device and try again.';
      };
      recorder.onstop = () => {stream.getTracks().forEach(t => t.stop()); if (generation === current) testing = false;};
      recorder.onerror = () => {if (generation === current) {close(); error = 'Recording failed. Check your input device.';}};
      recorder.start();
      timer = setTimeout(() => {if (recorder.state === 'recording') recorder.stop();}, 4000);
    } catch { if (generation === current) {close(); error = 'Cannot test this microphone. Check permission and the selected device.';} }
  }
</script>
<button type="button" class="btn small" onclick={() => testing || sample ? close() : test()}>{testing ? 'Cancel microphone test' : sample ? 'Discard sample' : 'Test microphone locally'}</button>
{#if testing}<span>Say a few words · 4 seconds, only on this device</span>{/if}
{#if sample}<audio controls src={sample} aria-label="Play private microphone sample"></audio>{/if}
{#if error}<span class="error">{error}</span>{/if}
<style>
  audio {max-width:100%;height:32px;} span {font-size:var(--fs-s);} .error {color:var(--danger);}
</style>
