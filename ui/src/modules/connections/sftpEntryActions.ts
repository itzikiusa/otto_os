import type { Connection, SftpEntry } from '../../lib/api/types';
import { hostOf } from '../../lib/database/connectionTarget';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { toastError } from '../../lib/toastError';
import { sftp } from '../../lib/stores/sftp.svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { confirmProd, isProdEnv } from '../../lib/confirmProd';

export function sftpEntryActions(profile: () => Connection, canWrite: () => boolean, refreshDir: () => Promise<void>) {
  // A pending prompt belongs to the directory and settings shown at the
  // time of the click, even if the same basename exists elsewhere.
  function remoteTarget(entry: SftpEntry) {
    const conn = profile();
    const { id, environment } = conn;
    const path = sftp.childPath(id, entry.name);
    const host = [conn.name, hostOf(conn)].filter(Boolean).join(' · ');
    const original = sftp.state(id), directory = original.cwd;
    const settingsCurrent = connectionList.captureRevision(conn);
    const current = () => canWrite() && profile().id === id &&
      sftp.state(id) === original && directory === original.cwd && settingsCurrent();
    return { id, environment, path, host, current };
  }

  async function renameEntry(e: SftpEntry): Promise<void> {
    const target = remoteTarget(e);
    const next = await confirmer.promptText(`Rename “${target.path}” on ${target.host} to`, {
      title: 'Rename',
      confirmLabel: 'Rename',
      initial: e.name,
      validate: (value) => value === '.' || value === '..' || value.includes('/') ? 'Enter a filename in this folder' : null,
    });
    if (!next || next === e.name || !target.current()) return;
    if (isProdEnv(target.environment)) {
      const ok = await confirmProd({
        env: target.environment,
        verb: 'Rename',
        where: `SFTP ${target.host} · ${target.path}`,
        what: `“${e.name}” → “${next}”`,
      });
      if (!ok) return;
    }
    if (!target.current()) return;
    try {
      await sftp.rename(target.id, target.path, next);
      if (target.current()) await refreshDir();
    } catch (err) {
      toastError('Couldn’t rename the item', err);
    }
  }

  async function deleteEntry(e: SftpEntry): Promise<void> {
    const target = remoteTarget(e);
    const isDir = e.kind === 'dir';
    const ok = await confirmProd({
      env: target.environment,
      verb: 'Delete',
      title: isDir ? 'Delete directory?' : 'Delete file?',
      where: `SFTP ${target.host} · ${target.path}`,
      what: `${isDir ? 'Directory' : 'File'} “${e.name}”${isDir ? ' (must be empty)' : ''}. This can’t be undone.`,
      typed: isProdEnv(target.environment) ? e.name : undefined,
      danger: true,
    });
    if (!ok || !target.current()) return;
    try {
      await sftp.remove(target.id, target.path, isDir);
      if (target.current()) await refreshDir();
    } catch (err) {
      toastError('Couldn’t delete the item', err);
    }
  }

  return { renameEntry, deleteEntry };
}
