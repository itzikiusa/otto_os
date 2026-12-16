import type { SkillFileContentResp } from '../../lib/api/types';
import { sha256Hex } from '../../lib/sha256.ts';

export { sha256Hex };

/** The daemon hashes the entire file before applying the preview size cap
 *  and decoding UTF-8. A partial preview must never authorize a full rewrite. */
export function checkSkillText(file: SkillFileContentResp): void {
  if (file.binary || (file.hash && file.hash !== sha256Hex(file.content))) {
    throw new Error('Otto couldn’t read the complete file as text. Check its size and UTF-8 encoding on disk.');
  }
}
