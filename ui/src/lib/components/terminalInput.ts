/** Each xterm client can answer the same terminal request. Its answer is
 * input to the CLI but must never move size authority to a passive screen. */
export function terminalReply(data: string): boolean {
  if (data[0] !== '\x1b') return false;
  // DECSET 1004 focus reports fire on tab changes, never a takeover.
  if (data === '\x1b[I' || data === '\x1b[O') return true;
  return /^\x1b\[(?:\??\d+(?:;\d+)*[cnR]|>\d+(?:;\d+)*c)$/.test(data)
    || /^\x1b\[\??\d+;[0-4]\$y$/.test(data) // DECRQM (ANSI + DEC private)
    || /^\x1b\[[468];\d+;\d+t$/.test(data) // XTWINOPS pixel/cell reports
    || /^\x1b\](?:4;\d+|10|11|12);rgb:[\da-f/]+(?:\x07|\x1b\\)$/i.test(data)
    || /^\x1bP(?:0\$r|1\$r[\d; "]+[mpqr])\x1b\\$/.test(data); // DECRQSS
}
