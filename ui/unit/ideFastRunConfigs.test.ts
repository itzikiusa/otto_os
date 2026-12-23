// The launch targets offered from the project's own file names, before the
// daemon's detection answers. Names are compared in lower case.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

const { detectFastRunConfigs } = loadSource(
  new URL('../src/modules/ide/shell/ideProjectHelpers.ts', import.meta.url),
  {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': { api: {}, getToken: () => '' },
    '../../../lib/components/cm-ide-drafts': {},
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({}) },
    '../../../lib/confirm.svelte': { confirmer: {} },
    '../../../lib/toast.svelte': { toasts: {} },
    '../../../lib/toastError': { toastError() {} },
    '../../../lib/ideProjectsModel': {},
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: {} },
    '../../../lib/storage': { lsGet: () => null, lsSet() {}, lsRemove() {} },
  },
  {},
  { relative: true },
);
const ids = (...names: string[]): string =>
  detectFastRunConfigs('/p', names.map((name) => ({ name, path: `/p/${name}`, is_dir: false }))).map((c: { id: string }) => c.id).join(' ');

test('a CMake project offers its build and CTest, however the file is cased', () => {
  assert.equal(ids('CMakeLists.txt', 'main.cpp'), 'auto:cmake_build auto:ctest');
  assert.equal(ids('cmakelists.txt'), 'auto:cmake_build auto:ctest');
  // CMake is preferred where both exist.
  assert.equal(ids('CMakeLists.txt', 'meson.build'), 'auto:cmake_build auto:ctest');
});

test('the other mixed-case manifests are found too', () => {
  assert.equal(ids('Cargo.toml'), 'auto:cargo_run auto:cargo_test');
  assert.equal(ids('App.CSPROJ'), 'auto:dotnet_build auto:dotnet_test');
});
