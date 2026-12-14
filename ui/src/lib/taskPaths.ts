// Shared between the live editor tab capture and the saved link validator.
// Opening the IDE should not load the whole workspace task registry.
import { normalizeProjectPath } from './ideProjectsModel.ts';

export function validText(x: unknown): x is string {
  return typeof x === 'string' && !!x.trim() && !/[\r\n\x00]/.test(x);
}
export function absolute(x: unknown): x is string {
  return validText(x) && x.startsWith('/') && x !== '/' && !x.split('/').some(p => p === '..' || p === '.');
}

export function withinTaskRoot(file: string, root: string): boolean {
  return absolute(file) && absolute(root) &&
    normalizeProjectPath(file).startsWith(normalizeProjectPath(root) + '/');
}
