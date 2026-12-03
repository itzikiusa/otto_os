import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  LOCAL_FORMA_ID,
  buildLocalFormaAssistPrompt,
  stageTitleFor,
} from '../src/modules/design-hall/studio3d/generateHelpers.ts';

test('LOCAL_FORMA_ID is stable and distinct', () => {
  assert.equal(LOCAL_FORMA_ID, 'local-forma');
  assert.equal(stageTitleFor('generate'), 'Generate 3D asset');
});

test('buildLocalFormaAssistPrompt guides text modeling with @latest CLI, MCP, and strict watertight checks', () => {
  const prompt = buildLocalFormaAssistPrompt('text', 'anodized desk sensor enclosure', 'standard');
  assert.ok(prompt.includes('anodized desk sensor enclosure'));
  assert.ok(prompt.includes('./skills/forma-3d/SKILL.md'));
  assert.ok(prompt.includes('npx -y forma-3d@latest'));
  assert.ok(prompt.includes('npx -y -p forma-3d@latest forma-3d-mcp'));
  assert.ok(prompt.includes('forma --version'));
  assert.ok(prompt.includes('eval --strict --out model.glb --render preview.png --draw blueprint.svg script.forma'));
  assert.ok(prompt.includes('preview.png'));
  assert.ok(prompt.includes('chamfered/beveled edges'));
  assert.ok(!prompt.includes('[R1]'));
});

test('buildLocalFormaAssistPrompt supports draft quality and image reference citation', () => {
  const draft = buildLocalFormaAssistPrompt('text', '   ', 'draft');
  assert.ok(draft.includes('a parametric 3D prop'));
  assert.ok(draft.includes('crisp parametric blockout'));

  const fromImg = buildLocalFormaAssistPrompt('image', '', 'standard', 'R1');
  assert.ok(fromImg.includes('the object in the reference image'));
  assert.ok(fromImg.includes('[R1]'));
});
