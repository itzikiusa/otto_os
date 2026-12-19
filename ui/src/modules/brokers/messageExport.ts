import { copyAsJson, downloadJson, exportCsv } from '../../lib/components/exporters';
import { toasts } from '../../lib/toast.svelte';
import type { ConsumeReq, ConsumeResp, KafkaMessage, ValueFormat } from '../../lib/api/types';
import { mergeHydratedExportMessages, truncatedExportCoords } from './topicDetailHelpers';

export async function exportPeek(
  fmt: 'json' | 'csv',
  topic: string,
  result: ConsumeResp,
  decodeFmt: ValueFormat,
  readMessages: (req: ConsumeReq, signal: AbortSignal) => Promise<ConsumeResp>,
  signal: AbortSignal,
) {
  const snapshot = result.messages;
  const coords = truncatedExportCoords(snapshot);
  let messages = snapshot;
  // Fetch only exact displayed offsets. Live tail appends never swap exported rows.
  if (coords.length > 0) {
    const req: ConsumeReq = {
      exact_offsets: coords,
      limit: coords.length,
      decode: decodeFmt,
      preview: false,
      ...(result.masked ? { mask: true } : {}),
    };
    const resp = await readMessages(req, signal);
    if (signal.aborted) return;
    const merged = mergeHydratedExportMessages(snapshot, resp.messages);
    messages = merged.messages;
    if (merged.missingTruncated > 0 || resp.truncated) {
      toasts.warn(
        'Export partially truncated',
        `${merged.missingTruncated || 'Some'} truncated message(s) exceeded the 16 MiB budget or rotated out of retention.`,
      );
    }
  }
  const rows = messages.map((m) => ({
    partition: m.partition,
    offset: m.offset,
    timestamp_ms: m.timestamp_ms,
    key: m.key?.text ?? null,
    value: m.value?.text ?? null,
    size_bytes: m.size_bytes,
    headers: m.headers.length ? JSON.stringify(m.headers) : null,
  }));
  if (fmt === 'json') {
    await downloadJson(rows, `${topic}-peek.json`);
  } else {
    await exportCsv(rows, `${topic}-peek.csv`);
  }
}

export async function copySelectedAsJson(selected: KafkaMessage | null) {
  if (!selected || selected.value?.truncated) return;
  try {
    await copyAsJson({
      partition: selected.partition,
      offset: selected.offset,
      timestamp_ms: selected.timestamp_ms,
      key: selected.key,
      value: selected.value,
      headers: selected.headers,
    });
    toasts.success('Copied to clipboard');
  } catch {
    toasts.error('Couldn’t copy', 'The browser blocked the clipboard write. Select the message text and copy it manually.');
  }
}
