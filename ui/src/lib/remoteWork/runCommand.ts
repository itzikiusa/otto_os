// Apart from model.ts: the IDE's run menu needs only this at its start.

/** What an IDE run configuration says to run, when it is a plain command. */
export function configCommand(cfg: { command?: string | null; args?: readonly string[] | null } | null | undefined): string {
  const program = cfg?.command?.trim();
  if (!program) return '';
  return [program, ...(cfg?.args ?? []).map(shellWord)].join(' ');
}

function shellWord(arg: string): string {
  return /^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replace(/'/g, `'\\''`)}'`;
}
