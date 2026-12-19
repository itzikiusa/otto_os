import { downloadBlobUrl, useDesktopSave } from './downloadBlob';

/** Keep normal browser links intact. A preview owns its URL and may need
 *  to display it again after the desktop save sheet closes. */
export async function downloadLink(event: MouseEvent & { currentTarget: HTMLAnchorElement }): Promise<void> {
  if (event.defaultPrevented || !useDesktopSave()) return;
  event.preventDefault();
  const { href, download } = event.currentTarget;
  await downloadBlobUrl(href, download, false);
}
