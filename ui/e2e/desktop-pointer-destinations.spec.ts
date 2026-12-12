import { test } from '@playwright/test';
import { checkToolbars } from './interaction-evidence';

test('page toolbar actions receive clicks across modules', async ({ page }) => {
  await checkToolbars(page);
});
