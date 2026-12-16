import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

function appearance() {
  const pending = deferred<object>();
  const ui = {
    ambient: 'wallpaper', ambientPhoto: { light: 'first' } as object | null,
    setAmbientPhoto(photo: object | null) { this.ambientPhoto = photo; this.ambient = 'wallpaper'; return true; },
  };
  const c = componentFunctions(new URL('../src/modules/settings/Appearance.svelte', import.meta.url),
    ['pickPhoto'], { ui, photoBusy: false, toasts: { success() {}, error() {} }, toastError() {} },
    { '../../lib/wallpaper': { processWallpaper: () => pending.promise } });
  const reading = c.pickPhoto({ currentTarget: { files: [{}] } });
  return { ui, reading, pending, c };
}

test('removing a wallpaper while a replacement is processing keeps it removed', async () => {
  const { ui, reading, pending, c } = appearance();
  ui.setAmbientPhoto(null);
  pending.resolve({ light: 'replacement' });
  await reading;
  assert.equal(ui.ambientPhoto, null);
  assert.equal(c.photoBusy, false);
});

test('choosing a different backdrop supersedes a pending photo without breaking normal saves', async () => {
  for (const mode of ['none', 'wallpaper']) {
    const { ui, reading, pending } = appearance();
    ui.ambient = mode;
    pending.resolve({ light: 'replacement' });
    await reading;
    assert.equal(ui.ambient, mode);
    assert.deepEqual(ui.ambientPhoto, { light: mode === 'none' ? 'first' : 'replacement' });
  }
});
