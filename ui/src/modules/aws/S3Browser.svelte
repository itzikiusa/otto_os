<script lang="ts">
  import { announce, focusAppContent } from '../../lib/announce.svelte';
  import { rowMenu as rowMenuKeys } from '../../lib/rowMenu';
  import { loadErrorText, providerErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  // S3: bucket list → object browser with breadcrumb prefixes (folder rows
  // first), a server-side prefix search past the loaded pages, a preview drawer
  // (text / pretty JSON / CSV table / image / PDF — S3Preview) and a streamed
  // Download. Writes (upload incl. drag-and-drop, delete) and presigned links
  // are confirmed in-app and gated server-side (s3_write / s3_delete / s3_read)
  // + audited. The current bucket + prefix live in the route
  // (`#/aws/<id>/s3/<bucket>?prefix=<encoded>`) so it's deep-linkable.
  import { onDestroy, untrack } from 'svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { awsApi, awsS3Upload, isLoginRequired, saveBlob } from '../../lib/api/aws';
  import { api, ApiError, isAbortError } from '../../lib/api/client';
  import { presign } from './s3Presign';
  import { confirmProd } from '../../lib/confirmProd';
  import S3Preview from './S3Preview.svelte';
  import S3TransferBars from './S3TransferBars.svelte';
  import { router } from '../../lib/router.svelte'; import { useOwnRouteHash, useOwnRouteParts } from '../../lib/pageActive.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import ViewToolbar from './ViewToolbar.svelte';
  import { fmtAgo, fmtBytes, fmtDate, parseS3Route, s3Route, awsErrorText, mergeS3Head } from './util';
  import { awsLoadText } from './loadText';
  import { BLOB_DOWNLOAD_CAP, buildS3BaseIndex, downloadS3BlobCapped, mergeS3SearchRows, s3Leaf } from './s3Model';
  import type { AwsAccount, S3Bucket, S3Object, S3PreviewResp } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  // Route-driven bucket + prefix (supports dedicated prefix segment + legacy ?prefix=).
  const awsParts = useOwnRouteParts('aws', () => router.parts);
  const awsHash = useOwnRouteHash('aws', () => router.parts);
  const routeTarget = $derived.by(() => parseS3Route(awsParts() as string[], awsHash()));
  const bucket = $derived(routeTarget[0]);
  const prefix = $derived(routeTarget[1]);
  $effect(() => { if (bucket) void resourceAccess.load('aws_account', account.id, `bucket:${bucket}`); });
  const canRead = $derived(resourceAccess.can('aws_account', account.id, 's3_read', 'aws_s3', 'view', `bucket:${bucket}`));
  const canWrite = $derived(resourceAccess.can('aws_account', account.id, 's3_write', 'aws_s3', 'edit', `bucket:${bucket}`));
  const canDelete = $derived(resourceAccess.can('aws_account', account.id, 's3_delete', 'aws_s3', 'edit', `bucket:${bucket}`));
  /** Set when the daemon refused a write (403) — the reason the write
   *  actions are disabled for the rest of this view. */
  let writeDenied = $state('');
  let deleteDenied = $state('');

  function goTo(b: string, p: string): void {
    router.go(s3Route(account.id, b, p));
  }

  // ── buckets (paged + windowed) ──
  const bucketPage = $derived(aws.s3Buckets[account.id]);
  const buckets = $derived(bucketPage?.buckets ?? null);
  const bucketsNextToken = $derived(bucketPage?.next_token ?? null);
  let bucketsMoreError = $state('');
  let bucketsLoading = $state(false);
  let bucketsError = $state('');
  let bucketFilter = $state('');
  let auto = $state(false);
  let bucketsReq = 0;
  const bucketsShown = $derived.by(() => {
    const q = bucketFilter.trim().toLowerCase();
    const list = buckets ?? [];
    return q ? list.filter((b) => b.name.toLowerCase().includes(q)) : list;
  });
  const btw = new TableWindow();
  let bucketWrap = $state<HTMLDivElement | null>(null);
  const bwin = $derived(btw.range(bucketsShown.length));
  const bucketsWindow = $derived(bucketsShown.slice(bwin.start, bwin.end));
  $effect(() => { void bucketsWindow; btw.measure(bucketWrap); });
  $effect(() => { void bucketFilter; btw.reset(bucketWrap); });
  // Invalidate in-flight requests when access changes or this view unmounts.
  $effect(() => {
    void aws.accessRevision;
    bucketsLoading = false;
    return () => { bucketsReq++; };
  });

  async function loadBuckets(more = false): Promise<void> {
    const acctId = account.id;
    const previous = more ? aws.s3Buckets[acctId] : null;
    if (more && !previous?.next_token) return;
    const req = ++bucketsReq;
    // A page that lands after access revocation must not refill the cache.
    const revision = aws.accessRevision;
    bucketsLoading = true;
    try {
      const qs = new URLSearchParams({ max: '200' });
      if (previous?.next_token) qs.set('token', previous.next_token);
      const r = await api.get<{ buckets: S3Bucket[]; next_token?: string | null }>(
        `/aws/accounts/${encodeURIComponent(acctId)}/s3/buckets?${qs}`, aws.inventorySignal(acctId),
      );
      if (req !== bucketsReq || account.id !== acctId || revision !== aws.accessRevision) return;
      const merged = previous ? previous.buckets.concat(r.buckets) : r.buckets;
      aws.s3Buckets = { ...aws.s3Buckets, [acctId]: { buckets: merged, next_token: r.next_token ?? null } };
      bucketsError = '';
      bucketsMoreError = '';
    } catch (e) {
      if (req !== bucketsReq || account.id !== acctId || revision !== aws.accessRevision) return;
      if (more) bucketsMoreError = awsLoadText(e);
      else bucketsError = awsLoadText(e);
    } finally {
      if (req === bucketsReq) bucketsLoading = false;
    }
  }

  // ── objects ──
  // Raw (not deep-proxied) and appended with `concat`: "Load more" grows a
  // flat prefix to 100k objects; the rows are windowed below.
  let prefixes = $state.raw<string[]>([]);
  let objects = $state.raw<S3Object[]>([]);
  let nextToken = $state<string | null>(null);
  /** Pages in `objects`/`prefixes` (1 after a listing, +1 per "Load more"). */
  let pagesLoaded = 0;
  let objLoading = $state(false);
  let objError = $state('');
  let moreError = $state.raw<{ message: string; append: boolean } | null>(null);
  let objectRequest = 0;
  let objFilter = $state('');
  let search = $state<{
    scope: string;
    q: string;
    prefixes: string[];
    objects: S3Object[];
    next: string | null;
    loading: boolean;
    error: string;
  } | null>(null);
  let searchCtrl: AbortController | null = null;
  const scopeKey = $derived(`${account.id}/${bucket}/${prefix}`);
  // Memoize base row index by loaded page data only; never rebuilds on filter keystrokes.
  const baseIndex = $derived(buildS3BaseIndex(prefixes, objects, prefix));
  const activeSearch = $derived(
    search && search.scope === scopeKey && search.q === objFilter.trim() ? search : null,
  );
  const allRows = $derived(
    activeSearch ? mergeS3SearchRows(baseIndex, activeSearch.prefixes, activeSearch.objects, prefix) : baseIndex.rows,
  );
  const rowsShown = $derived.by(() => {
    const q = objFilter.trim().toLowerCase();
    return q ? allRows.filter((r) => r.lower.includes(q)) : allRows;
  });

  // ── server-side search (A-2) ──
  // The filter above only sees loaded pages. When more pages exist, the
  // bucket itself is searched by key prefix (`prefix + q`, case-sensitive —
  // S3 has no substring search): automatically 400 ms after typing (unless
  // the query has a `*`), or via the explicit "Search the bucket" row.

  async function runSearch(q: string, more = false): Promise<void> {
    if (!bucket || !q) return;
    const sc = scopeKey;
    searchCtrl?.abort();
    const ctrl = new AbortController();
    searchCtrl = ctrl;
    const prev = search?.scope === sc && search.q === q && (more || (search.error && search.next)) ? search : null;
    search = { scope: sc, q, prefixes: prev?.prefixes ?? [], objects: prev?.objects ?? [], next: prev?.next ?? null, loading: true, error: '' };
    try {
      const r = await awsApi.s3Objects(account.id, bucket, prefix + q, prev?.next ?? undefined, undefined, ctrl.signal);
      if (ctrl.signal.aborted || scopeKey !== sc) return;
      search = {
        scope: sc,
        q,
        prefixes: (prev?.prefixes ?? []).concat(r.prefixes),
        objects: (prev?.objects ?? []).concat(r.objects),
        next: r.is_truncated ? (r.next_token ?? null) : null,
        loading: false,
        error: '',
      };
    } catch (e) {
      if (ctrl.signal.aborted || scopeKey !== sc || (e instanceof DOMException && e.name === 'AbortError')) return;
      search = { scope: sc, q, prefixes: prev?.prefixes ?? [], objects: prev?.objects ?? [], next: prev?.next ?? null, loading: false, error: awsLoadText(e) };
    }
  }

  $effect(() => {
    const q = objFilter.trim();
    const more = nextToken !== null;
    void bucket;
    void prefix;
    if (!q) {
      untrack(() => {
        searchCtrl?.abort();
        search = null;
      });
      return;
    }
    if (!more || q.includes('*')) return;
    const t = setTimeout(() => {
      if (untrack(() => search?.q) !== q) void runSearch(q);
    }, 400);
    return () => clearTimeout(t);
  });

  // Window the object table (only the visible slice + spacers is in the DOM).
  const tw = new TableWindow();
  let objWrap = $state<HTMLDivElement | null>(null);
  const win = $derived(tw.range(rowsShown.length));
  const rowsWindow = $derived(rowsShown.slice(win.start, win.end));
  $effect(() => {
    void rowsWindow;
    tw.measure(objWrap);
  });
  // ⌘F over every (filtered) object, not just the mounted slice.
  $effect(() =>
    tw.findRows(
      () => objWrap,
      () => rowsShown,
      (r) =>
        r.kind === 'folder'
          ? `${r.name}/`
          : [r.name, fmtBytes(r.obj.size), fmtAgo(r.obj.last_modified), r.obj.storage_class ?? ''].join('\n'),
      'tbody tr.trow',
    ),
  );

  const leaf = s3Leaf;

  async function loadObjects(more = false, keepScroll = false): Promise<void> {
    if (!bucket) return;
    const sc = scopeKey;
    objLoading = true;
    if (more) moreError = null;
    const request = ++objectRequest;
    try {
      const r = await awsApi.s3Objects(account.id, bucket, prefix, more ? nextToken : undefined);
      if (request !== objectRequest || scopeKey !== sc) return;
      prefixes = more ? prefixes.concat(r.prefixes) : r.prefixes;
      objects = more ? objects.concat(r.objects) : r.objects;
      pagesLoaded = more ? pagesLoaded + 1 : 1;
      if (!more && !keepScroll) tw.reset(objWrap);
      nextToken = r.is_truncated ? (r.next_token ?? null) : null;
      objError = '';
      moreError = null;
    } catch (e) {
      if (request !== objectRequest || scopeKey !== sc) return;
      if (more) moreError = { message: awsLoadText(e), append: true };
      else objError = awsLoadText(e);
    } finally {
      if (request === objectRequest) objLoading = false;
    }
  }

  /** Refresh / auto-refresh: re-read the first page and merge it over what is
   *  loaded — "Load more" pages and the scroll position survive (was: back to
   *  page 1 and the top on every 10 s auto-refresh tick). */
  async function refreshObjects(): Promise<void> {
    if (!bucket) return;
    if (pagesLoaded <= 1) return loadObjects(false, true);
    const sc = scopeKey;
    objLoading = true;
    const request = ++objectRequest;
    try {
      const r = await awsApi.s3Objects(account.id, bucket, prefix);
      if (request !== objectRequest || scopeKey !== sc) return;
      const merged = mergeS3Head({ prefixes, objects }, r);
      prefixes = merged.prefixes;
      objects = merged.objects;
      // Everything fits one page now: nothing left to page in.
      if (!r.is_truncated) {
        nextToken = null;
        pagesLoaded = 1;
      }
      objError = '';
      moreError = null;
    } catch (e) {
      if (request !== objectRequest || scopeKey !== sc) return;
      if (objects.length > 0 || prefixes.length > 0) moreError = { message: awsLoadText(e), append: false };
      else objError = awsLoadText(e);
    } finally {
      if (request === objectRequest) objLoading = false;
    }
  }

  function retryObjects(): Promise<void> {
    return moreError?.append ? loadObjects(true) : refreshObjects();
  }

  // Load on mount + whenever account/bucket/prefix changes.
  $effect(() => {
    const b = bucket;
    void scopeKey;
    untrack(() => {
      if (!buckets && !bucketsLoading) void loadBuckets();
      objectRequest++;
      searchCtrl?.abort();
      previewCtrl?.abort();
      previewCtrl = null;
      search = null;
      prefixes = [];
      objects = [];
      nextToken = null;
      pagesLoaded = 0;
      objError = '';
      moreError = null;
      pickDirFor = null;
      writeDenied = '';
      deleteDenied = '';
      preview = null;
      if (b) {
        void loadObjects();
      }
    });
  });

  const crumbs = $derived.by(() => {
    const parts = prefix.split('/').filter(Boolean);
    return parts.map((p, i) => ({ label: p, prefix: parts.slice(0, i + 1).join('/') + '/' }));
  });

  // ── preview (the Detail pane) ──
  function previewMenu(): MenuItem[] {
    const p = preview;
    if (!p) return [];
    return [
      { label: 'Copy S3 URI', icon: 'copy', action: () => void copy(`s3://${p.bucket}/${p.obj.key}`, 'S3 URI') },
      { label: 'Copy presigned link', icon: 'link', disabled: !canRead, action: () => void presign(account.id, p.bucket, p.obj.key) },
    ];
  }
  let preview = $state.raw<{ scope: string; bucket: string; obj: S3Object; data: S3PreviewResp | null; loading: boolean; error: string } | null>(null);
  let previewCtrl: AbortController | null = null;
  const selKey = $derived(preview?.scope === scopeKey ? preview.obj.key : '');
  async function openPreview(o: S3Object): Promise<void> {
    if (!canRead) return;
    const acctId = account.id;
    const bkt = bucket;
    const sc = scopeKey;
    previewCtrl?.abort();
    const ac = new AbortController();
    previewCtrl = ac;
    preview = { scope: sc, bucket: bkt, obj: o, data: null, loading: true, error: '' };
    try {
      const url = `/aws/accounts/${encodeURIComponent(acctId)}/s3/buckets/${encodeURIComponent(bkt)}/preview?key=${encodeURIComponent(o.key)}`;
      const d = await api.get<S3PreviewResp>(url, ac.signal);
      if (ac.signal.aborted || preview?.scope !== sc || preview?.obj.key !== o.key) return;
      preview = { scope: sc, bucket: bkt, obj: o, data: d, loading: false, error: '' };
    } catch (e) {
      if (ac.signal.aborted || isAbortError(e)) return;
      if (preview?.scope === sc && preview?.obj.key === o.key)
        preview = { scope: sc, bucket: bkt, obj: o, data: null, loading: false, error: awsLoadText(e) };
    } finally {
      if (previewCtrl === ac) previewCtrl = null;
    }
  }

  // ── download ──
  // Objects over BLOB_DOWNLOAD_CAP never buffer into WKWebView JS memory:
  // root Edit users stream daemon-side to a chosen folder; View-only / remote
  // users stream straight through the desktop/browser download manager via a
  // short-lived presigned link. Smaller objects use a capped Blob stream.
  const DL_DIR_KEY = 'otto_s3_download_dir';
  let dl = $state<{ key: string; received: number; total: number | null; ctrl: AbortController; daemon?: boolean } | null>(null);
  let pickDirFor = $state.raw<S3Object | null>(null);
  function lastDir(): string {
    try {
      return localStorage.getItem(DL_DIR_KEY) || '~/Downloads';
    } catch {
      return '~/Downloads';
    }
  }

  let destroyed = false;
  onDestroy(() => { destroyed = true; if (!dl?.daemon) dl?.ctrl.abort(); searchCtrl?.abort(); previewCtrl?.abort(); });

  async function downloadToDir(o: S3Object, dir: string): Promise<void> {
    pickDirFor = null;
    if (dl) {
      toasts.warn('A download is already running', leaf(dl.key));
      return;
    }
    try {
      localStorage.setItem(DL_DIR_KEY, dir);
    } catch {
      /* remembered dir is a convenience */
    }
    const ctrl = new AbortController();
    const acct = account.id;
    dl = { key: o.key, received: 0, total: o.size || null, ctrl, daemon: true };
    try {
      let job = await awsApi.s3DownloadTo(acct, bucket, o.key, dir);
      while (job.state === 'running') {
        // Explicit Cancel survives navigation. Leaving alone only stops polling.
        if (!ctrl.signal.aborted && !destroyed) await new Promise((r) => setTimeout(r, 700));
        if (ctrl.signal.aborted) {
          job = await awsApi.s3DownloadCancel(acct, job.id);
          break;
        }
        if (destroyed) return;
        job = await awsApi.s3DownloadJob(acct, job.id, ctrl.signal).catch((e) => {
          if (!ctrl.signal.aborted) throw e;
          return job;
        });
        if (dl) dl = { ...dl, received: job.bytes, total: job.total || dl.total };
      }
      if (job.state === 'completed') toasts.success('Downloaded', job.local_path);
      else if (job.state === 'failed') toasts.error('Couldn’t download', job.error ?? 'The download failed.');
    } catch (e) {
      toastError('Couldn’t download', e);
    } finally {
      dl = null;
    }
  }

  async function download(o: S3Object): Promise<void> {
    if (!canRead) return;
    if (dl) {
      toasts.warn('A download is already running', leaf(dl.key));
      return;
    }
    if (o.size > BLOB_DOWNLOAD_CAP) {
      if (auth.can('aws_s3', 'edit') && auth.isRoot) {
        pickDirFor = o;
        return;
      }
      // View-only or non-root: never buffer up to 2 GiB in WKWebView RAM.
      // Hand a short-lived presigned URL (View-authorized + audited) to the
      // system browser: an <a download> to that cross-origin URL ignores
      // `download` and navigates the webview away from the app instead.
      try {
        const r = await awsApi.s3Presign(account.id, bucket, o.key, 300);
        await openExternal(r.url);
        toasts.success('Download opened in your browser', `${leaf(o.key)} (${fmtBytes(o.size)})`);
      } catch (e) {
        toastError('Couldn’t start large download', e);
      }
      return;
    }
    const ctrl = new AbortController();
    dl = { key: o.key, received: 0, total: o.size || null, ctrl };
    // Progress lands once per frame, not per 64 KiB chunk.
    let pending: { received: number; total: number | null } | null = null;
    let raf = 0;
    try {
      const { blob, filename } = await downloadS3BlobCapped(
        awsApi.s3DownloadPath(account.id, bucket, o.key),
        BLOB_DOWNLOAD_CAP,
        (received, total) => {
          pending = { received, total };
          if (raf) return;
          raf = requestAnimationFrame(() => {
            raf = 0;
            if (dl && pending) dl = { ...dl, received: pending.received, total: pending.total ?? dl.total };
          });
        },
        ctrl.signal,
      );
      if (!(await saveBlob(blob, filename ?? leaf(o.key), ctrl.signal))) return;
      toasts.success('Downloaded', leaf(o.key));
    } catch (e) {
      if (!(e instanceof DOMException && e.name === 'AbortError'))
        toastError('Couldn’t download', e);
    } finally {
      if (raf) cancelAnimationFrame(raf);
      dl = null;
    }
  }

  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`Copied ${what}`);
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  // ── writes + presign (A-4) ──
  // Capture the destination before awaiting a file transfer or confirmation.
  function writeTarget() {
    return { name: account.name, env: account.environment, bucket, scope: scopeKey };
  }

  function writeError(e: unknown, what: 'upload' | 'delete', target: ReturnType<typeof writeTarget>): string {
    const msg = providerErrorText(e);
    if (e instanceof ApiError && e.status === 403) {
      const reason = `You don’t have ${what === 'upload' ? 'upload (s3_write)' : 'delete (s3_delete)'} access to ${target.bucket} on ${target.name} (${target.env}) — ask an admin for aws_s3:Edit on this account. (${msg})`;
      if (scopeKey === target.scope) {
        if (what === 'upload') writeDenied = reason;
        else deleteDenied = reason;
      }
      return reason;
    }
    return `${target.name} · ${target.bucket} — ${awsErrorText(msg)}`;
  }

  async function deleteObject(o: S3Object): Promise<void> {
    const acctId = account.id;
    const bkt = bucket;
    const sc = scopeKey;
    const target = writeTarget();
    const where = `s3://${bkt}/${o.key}`;
    const isProd = target.env === 'prod';
    // Prod asks the user to type the object key (and the server re-checks it).
    const ok = await confirmProd({
      env: account.environment,
      verb: 'Delete',
      title: isProd ? 'Delete object on production?' : 'Delete object?',
      where: `${where} · ${account.name}`,
      what: 'This can’t be undone unless the bucket is versioned.',
      typed: isProd ? o.key : undefined,
      danger: true,
    });
    if (!ok) return;
    const confirm: string | undefined = isProd ? o.key : undefined;
    try {
      await awsApi.s3Delete(acctId, bkt, o.key, confirm);
      if (scopeKey === sc) {
        // A pending list or search can still contain the deleted key.
        objectRequest++;
        objLoading = false;
        searchCtrl?.abort();
        if (preview?.obj.key === o.key) preview = null;
        objects = objects.filter((x) => x.key !== o.key);
        if (search?.loading && !search.next) search = null;
        else if (search) search = { ...search, loading: false, objects: search.objects.filter((x) => x.key !== o.key) };
      }
      toasts.success('Deleted', where);
    } catch (e) {
      toasts.error('Couldn’t delete', writeError(e, 'delete', target));
    }
  }

  let fileInput = $state<HTMLInputElement | null>(null);
  let dragOver = $state(false);
  let uploading = $state.raw<{ done: number; total: number; name: string } | null>(null);
  const uploadBlocked = $derived(
    !canWrite ? 'You don’t have upload access to this bucket' : writeDenied || (uploading ? 'An upload is running' : ''),
  );

  async function uploadFiles(files: File[]): Promise<void> {
    if (!bucket || files.length === 0) return;
    if (uploadBlocked) {
      toasts.warn('Can’t upload', uploadBlocked);
      return;
    }
    const acctId = account.id;
    const bkt = bucket;
    const pfx = prefix;
    const sc = scopeKey;
    const target = writeTarget();
    const dest = `s3://${bkt}/${pfx}`;
    const what = files.length === 1 ? files[0].name : `${files.length} files`;
    if (target.env === 'prod') {
      const ok = await confirmProd({
        env: target.env,
        verb: 'Upload',
        where: `${dest} · ${target.name}`,
        what,
      });
      if (!ok) return;
    }
    let okCount = 0;
    try {
      for (const [i, f] of files.entries()) {
        uploading = { done: i, total: files.length, name: f.name };
        const key = pfx + f.name;
        try {
          await awsS3Upload(acctId, bkt, key, f);
          okCount++;
        } catch (e) {
          if (e instanceof ApiError && e.status === 409) {
            const replace = await confirmProd({
              env: target.env,
              verb: 'Replace',
              title: (target.env === 'prod') ? 'Replace existing object on production?' : 'Replace existing object?',
              where: `s3://${bkt}/${key} · ${target.name} (${target.env})`,
              what: `Already exists — replace it with the file you picked (${fmtBytes(f.size)}).`,
              danger: true,
            });
            if (!replace) continue;
            try {
              await awsS3Upload(acctId, bkt, key, f, { overwrite: true });
              okCount++;
            } catch (e2) {
              toasts.error(`Couldn’t upload ${f.name}`, writeError(e2, 'upload', target));
              if (e2 instanceof ApiError && e2.status === 403) break;
            }
          } else {
            toasts.error(`Couldn’t upload ${f.name}`, writeError(e, 'upload', target));
            if (e instanceof ApiError && e.status === 403) break;
          }
        }
      }
    } finally {
      uploading = null;
    }
    if (okCount) {
      toasts.success(okCount === 1 ? 'Uploaded' : `Uploaded ${okCount} files`, dest);
      if (scopeKey === sc) void refreshObjects();
    }
  }

  function onPick(e: Event): void {
    const input = e.currentTarget as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    input.value = '';
    void uploadFiles(files);
  }
  function hasFiles(e: DragEvent): boolean {
    return Array.from(e.dataTransfer?.types ?? []).includes('Files');
  }
  function onDragOver(e: DragEvent): void {
    if (!bucket || !hasFiles(e)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = uploadBlocked ? 'none' : 'copy';
    dragOver = true;
  }
  function onDrop(e: DragEvent): void {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dragOver = false;
    void uploadFiles(Array.from(e.dataTransfer?.files ?? []));
  }

  function rowMenu(e: MouseEvent | KeyboardEvent, r: (typeof rowsShown)[number]): void {
    if (r.kind === 'folder') {
      ctxMenu.show(e, [
        { label: 'Open', icon: 'folder', action: () => goTo(bucket, r.key) },
        { label: 'Copy S3 URI', icon: 'copy', action: () => void copy(`s3://${bucket}/${r.key}`, 'S3 URI') },
      ]);
      return;
    }
    ctxMenu.show(e, [
      { label: 'Preview', disabled: !canRead, icon: 'eye', action: () => void openPreview(r.obj) },
      { label: 'Download', disabled: !canRead, icon: 'arrowDown', action: () => void download(r.obj) },
      { separator: true },
      { label: 'Copy key', icon: 'copy', action: () => void copy(r.key, 'key') },
      { label: 'Copy S3 URI', icon: 'copy', action: () => void copy(`s3://${bucket}/${r.key}`, 'S3 URI') },
      { label: 'Copy presigned link…', disabled: !canRead, icon: 'link', action: () => void presign(account.id, bucket, r.obj.key) },
      { separator: true },
      {
        label: 'Delete…',
        icon: 'trash',
        danger: true,
        disabled: !canDelete || !!deleteDenied,
        action: () => void deleteObject(r.obj),
      },
    ]);
  }

  const loginNeeded = $derived(isLoginRequired(new Error(bucketsError)) || isLoginRequired(new Error(objError)));
  // Announced at the edge (lib/announce): the search lines below are plain text.
  const searchLoading = $derived(!!search?.loading);
  const searchError = $derived(search?.error ?? '');
  $effect(() => { if (searchLoading) announce('Searching the bucket…'); });
  $effect(() => { if (searchError) announce(`Couldn’t search the bucket. ${awsErrorText(searchError)}`, { assertive: true }); });
</script>

{#if !bucket}
  <ViewToolbar
    title="S3"
    subtitle={buckets ? `${plural(buckets.length, 'bucket')}${bucketsNextToken ? ' loaded' : ''}` : ''}
    bind:filter={bucketFilter}
    filterPlaceholder="Filter buckets…"
    loading={bucketsLoading}
    bind:auto
    onrefresh={() => loadBuckets()}
  />
  {#if bucketsLoading && !buckets}
    <div class="pad"><Skeleton rows={6} label="buckets" /></div>
  {:else if bucketsError}
    <LoadState what="buckets" error={awsErrorText(bucketsError)} empty onretry={() => void loadBuckets()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
  {:else if !bucketsShown.length && bucketsMoreError}
    <LoadState what="more buckets" error={awsErrorText(bucketsMoreError)} empty onretry={() => void loadBuckets(true)} />
  {:else if bucketsShown.length === 0}
    <EmptyState
      icon="archive"
      title={bucketFilter ? 'No matching buckets' : 'No buckets'}
      body={bucketsNextToken ? 'None in the loaded buckets — more exist.' : bucketFilter ? '' : 'This account has no S3 buckets (or s3:ListAllMyBuckets is denied).'}
      actionLabel={bucketsNextToken ? (bucketsLoading ? 'Loading more buckets…' : 'Load more buckets') : undefined}
      onaction={bucketsNextToken ? () => void loadBuckets(true) : undefined}
      actionKind="secondary"
    />
  {:else}
    <div class="tbl-wrap" bind:this={bucketWrap} bind:clientHeight={btw.viewH} onscroll={btw.onscroll}>
      <table class="tbl">
        <thead><tr><th>Bucket</th><th class="hide-sm">Region</th><th class="hide-sm">Created</th></tr></thead>
        <tbody>
          {#if bwin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style="height:{bwin.top}px"></td></tr>{/if}
          {#each bucketsWindow as b (b.name)}
            <tr use:rowMenuKeys
              class="trow"
              tabindex="0"
              onclick={() => goTo(b.name, '')}
              onkeydown={(e) => { if (e.target === e.currentTarget && e.key === 'Enter') { e.preventDefault(); goTo(b.name, ''); } }}
              oncontextmenu={(e) => ctxMenu.show(e, [
                { label: 'Open', icon: 'folder', action: () => goTo(b.name, '') },
                { label: 'Copy S3 URI', icon: 'copy', action: () => void copy(`s3://${b.name}/`, 'S3 URI') },
              ])}
            >
              <td class="name" title={b.name}><Icon name="archive" size={13} /> {b.name}</td>
              <td class="mono hide-sm">{b.region ?? '—'}</td>
              <td class="dim hide-sm" title={fmtDate(b.creation_date)}>{fmtAgo(b.creation_date)}</td>
            </tr>
          {/each}
          {#if bwin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style="height:{bwin.bottom}px"></td></tr>{/if}
        </tbody>
      </table>
      {#if bucketsMoreError}
        <div class="more-row">
          <LoadState variant="compact" what="more buckets" error={awsErrorText(bucketsMoreError)} empty={false} onretry={() => void loadBuckets(true)} />
        </div>
      {:else if bucketsNextToken}
        <div class="more-row">
          <button class="btn" onclick={() => void loadBuckets(true)} disabled={bucketsLoading}>{bucketsLoading ? 'Loading more buckets…' : 'Load more buckets'}</button>
        </div>
      {/if}
    </div>
  {/if}
{:else}
  <ViewToolbar
    title="Objects"
    bind:filter={objFilter}
    filterPlaceholder="Filter this folder…"
    loading={objLoading}
    bind:auto
    onrefresh={() => refreshObjects()}
  >
    {#snippet actions()}
      <button
        class="btn small"
        onclick={() => fileInput?.click()}
        disabled={!!uploadBlocked}
        title={uploadBlocked || `Upload files to s3://${bucket}/${prefix} (or drop them on the list)`}
      ><Icon name="arrowUp" size={12} /> Upload</button>
      <input class="s3-file" type="file" multiple bind:this={fileInput} onchange={onPick} aria-label="Files to upload" tabindex="-1" />
    {/snippet}
    <nav class="crumbs" aria-label="Prefix">
      <button class="crumb" onclick={() => goTo('', '')} title="All buckets" aria-label="All buckets"><Icon name="archive" size={12} /></button>
      <span class="sep">/</span>
      <button class="crumb" class:cur={!prefix} onclick={() => goTo(bucket, '')}>{bucket}</button>
      {#each crumbs as c (c.prefix)}
        <span class="sep">/</span>
        <button class="crumb" class:cur={c.prefix === prefix} onclick={() => goTo(bucket, c.prefix)}>{c.label}</button>
      {/each}
    </nav>
  </ViewToolbar>

  <!-- The listing doubles as the upload drop zone. -->
  <div
    role="group"
    aria-label="Objects — drop files here to upload"
    class="split"
    class:drag-over={dragOver}
    ondragover={onDragOver}
    ondragleave={(e) => { if (e.currentTarget === e.target) dragOver = false; }}
    ondrop={onDrop}
  >
    <div class="tbl-wrap" bind:this={objWrap} bind:clientHeight={tw.viewH} onscroll={tw.onscroll}>
      {#if objLoading && objects.length === 0 && prefixes.length === 0}
        <div class="pad"><Skeleton rows={8} label="objects" /></div>
      {:else if objError}
        <LoadState what="objects" error={awsErrorText(objError)} empty onretry={() => void loadObjects()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
      {:else if !rowsShown.length && moreError}
        <LoadState what="more objects" error={awsErrorText(moreError.message)} empty onretry={retryObjects} />
      {:else if rowsShown.length === 0 && objFilter.trim() && (nextToken || activeSearch)}
        <div class="s3-search-empty">
          {#if activeSearch?.loading}
            <p class="load-note">Searching the bucket for keys starting with “{prefix}{objFilter.trim()}”…</p>
          {:else if activeSearch?.error}
            <LoadState variant="compact" what="search results" error={awsErrorText(activeSearch.error)} empty onretry={() => void runSearch(objFilter.trim())} />
          {:else if activeSearch?.next}
            <button class="btn small" onclick={() => void runSearch(objFilter.trim(), true)}>More matches</button>
          {:else}
            <p class="dim">
              {#if activeSearch}
                No match in the {objects.length + prefixes.length} loaded rows, and no key in the bucket starts with “{prefix}{objFilter.trim()}” (bucket search matches the key prefix, case-sensitive).
              {:else}
                Showing {objects.length + prefixes.length} loaded — more objects exist. Load more, or search the bucket by key prefix (case-sensitive).
              {/if}
            </p>
            <div class="s3-search-actions">
              {#if nextToken}<button class="btn small" onclick={() => void loadObjects(true)} disabled={objLoading}>Load more</button>{/if}
              {#if !activeSearch}<button class="btn small primary" onclick={() => void runSearch(objFilter.trim())}>Search the bucket</button>{/if}
            </div>
          {/if}
        </div>
      {:else if rowsShown.length === 0}
        <EmptyState
          icon="folder"
          title="Empty"
          body={nextToken ? 'Nothing in the loaded page — more objects exist.' : objFilter ? 'Nothing matches the filter.' : canWrite ? 'No objects under this prefix. Drop files here or use Upload.' : 'No objects under this prefix.'}
          actionLabel={nextToken ? (objLoading ? 'Loading more objects…' : 'Load more') : undefined}
          onaction={nextToken ? () => void loadObjects(true) : undefined}
          actionKind="secondary"
        />
      {:else}
        {#if objFilter.trim() && (nextToken || activeSearch)}
          <div class="s3-search-row">
            {#if activeSearch?.loading}
              <span class="dim">Searching the bucket for keys starting with “{prefix}{objFilter.trim()}”…</span>
            {:else if activeSearch?.error}
              <LoadState variant="compact" what="search results" error={awsErrorText(activeSearch.error)} empty onretry={() => void runSearch(objFilter.trim())} />
            {:else if activeSearch}
              <span class="dim">Includes bucket matches for keys starting with “{prefix}{objFilter.trim()}” (case-sensitive).</span>
              {#if activeSearch.next}<button class="btn small" onclick={() => void runSearch(objFilter.trim(), true)}>More matches</button>{/if}
            {:else}
              <button class="btn small" onclick={() => void runSearch(objFilter.trim())}><Icon name="search" size={12} /> Search the bucket for “{objFilter.trim()}”</button>
              <span class="dim">Only loaded pages are filtered. Bucket search matches the key prefix, case-sensitive.</span>
            {/if}
          </div>
        {/if}
        <table class="tbl">
          <thead><tr><th>Name</th><th class="num">Size</th><th class="hide-sm">Modified</th><th class="hide-sm">Class</th><th class="act"></th></tr></thead>
          <tbody>
            {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style="height:{win.top}px"></td></tr>{/if}
            {#each rowsWindow as r (`${scopeKey}/${r.key}`)}
              <tr use:rowMenuKeys
                class="trow"
                class:sel={selKey === r.key}
                tabindex="0"
                onclick={() => (r.kind === 'folder' ? goTo(bucket, r.key) : void openPreview(r.obj))}
                onkeydown={(e) => { if (e.target === e.currentTarget && e.key === 'Enter') { e.preventDefault(); if (r.kind === 'folder') goTo(bucket, r.key); else void openPreview(r.obj); } }}
                oncontextmenu={(e) => rowMenu(e, r)}
              >
                <td class="name" title={r.key}>
                  <Icon name={r.kind === 'folder' ? 'folder' : 'file'} size={13} />
                  {r.name}{r.kind === 'folder' ? '/' : ''}
                </td>
                <td class="num mono">{r.kind === 'file' ? fmtBytes(r.obj.size) : ''}</td>
                <td class="dim hide-sm" title={r.kind === 'file' ? fmtDate(r.obj.last_modified) : ''}>{r.kind === 'file' ? fmtAgo(r.obj.last_modified) : ''}</td>
                <td class="dim mono hide-sm">{r.kind === 'file' ? (r.obj.storage_class ?? '') : ''}</td>
                <td class="act">
                  {#if r.kind === 'file'}
                    <span class="s3-acts">
                      <button class="icon-btn" onclick={(e) => { e.stopPropagation(); void download(r.obj); }} disabled={!canRead} title={canRead ? 'Download' : 'You don’t have read access to this bucket'} aria-label={`Download ${r.name}`}><Icon name="arrowDown" size={13} /></button>
                      <button class="icon-btn" onclick={(e) => { e.stopPropagation(); rowMenu(e, r); }} title="More actions" aria-label={`More actions for ${r.name}`}><Icon name="more" size={13} /></button>
                    </span>
                  {/if}
                </td>
              </tr>
            {/each}
            {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="5" style="height:{win.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
        {#if moreError}
          <div class="more-row">
            <LoadState variant="compact" what="more objects" error={awsErrorText(moreError.message)} empty={false} onretry={retryObjects} />
          </div>
        {:else if nextToken}
          <div class="more-row">
            <button class="btn" onclick={() => void loadObjects(true)} disabled={objLoading}>{objLoading ? 'Loading more objects…' : 'Load more'}</button>
          </div>
        {/if}
      {/if}
    </div>

    {#if dragOver}
      <div class="s3-drop" aria-hidden="true">
        <Icon name="arrowUp" size={16} />
        <span>{uploadBlocked || `Drop to upload to s3://${bucket}/${prefix}`}</span>
      </div>
    {/if}

    <DetailPane
      module="aws"
      pane="s3-preview"
      title="Object preview"
      open={preview !== null}
      onclose={() => { preview = null; void focusAppContent(); }}
      menu={previewMenu}
      testid="aws-s3-preview"
    >
      {#snippet action()}
        <button class="icon-btn" onclick={() => preview && void download(preview.obj)} aria-label="Download object" title="Download"><Icon name="arrowDown" size={14} /></button>
      {/snippet}
      {@render previewBody()}
    </DetailPane>
  </div>
{/if}

<S3TransferBars {uploading} download={dl} oncanceldownload={() => dl?.ctrl.abort()} />

{#if pickDirFor}
  <FolderPicker
    title={`Download “${leaf(pickDirFor.key)}” (${fmtBytes(pickDirFor.size)}) to…`}
    start={lastDir()}
    onpick={(dir) => pickDirFor && void downloadToDir(pickDirFor, dir)}
    onclose={() => (pickDirFor = null)}
  />
{/if}

{#snippet previewBody()}
  {#if preview}
    {@const region = buckets?.find((b) => b.name === preview?.bucket)?.region}
    <div class="pv-head">
      <details class="pv-source">
        <summary>{account.name} · {preview.bucket}{region ? ` · ${region}` : ''}</summary>
        <code dir="ltr">{preview.obj.key}</code>
      </details>
      <strong class="mono" title={preview.obj.key}>{leaf(preview.obj.key)}</strong>
      <span class="dim">{fmtBytes(preview.obj.size)} · {fmtDate(preview.obj.last_modified)}</span>
    </div>
    <div class="pv-wrap">
    <S3Preview
      accountId={account.id}
      {bucket}
      obj={preview.obj}
      data={preview.data}
      loading={preview.loading}
      error={preview.error}
      onretry={() => preview && void openPreview(preview.obj)}
      ondownload={() => preview && void download(preview.obj)}
    />
    </div>
  {/if}
{/snippet}

<style>
  .load-note { margin: 0 0 10px; font-size: var(--fs-s); color: var(--text-dim); }
  .pad { padding: 12px; }
  .tbl-wrap { flex: 1; min-height: 0; min-width: 0; overflow: auto; }
  .tbl { width: 100%; border-collapse: collapse; font-size: var(--fs-m); }
  .tbl th { position: sticky; top: 0; z-index: 1; background: var(--surface); text-align: start; font-weight: 600; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); padding: 6px 10px; border-bottom: 1px solid var(--border); white-space: nowrap; }
  .tbl td { padding: 6px 10px; border-bottom: 1px solid var(--border); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 420px; }
  .tbl .num { text-align: end; }
  .tbl .act { width: 60px; text-align: end; }
  .trow { cursor: pointer; }
  .tbl .tw-spacer td { padding: 0; border: 0; }
  .trow:hover, .trow:focus-visible { background: var(--hover); outline: none; }
  .trow.sel { background: var(--accent-soft); }
  .name :global(svg) { vertical-align: -2px; margin-inline-end: 6px; }
  .dim { color: var(--text-dim); }
  .crumbs { display: flex; align-items: center; gap: 2px; flex-wrap: wrap; font-size: var(--fs-m); }
  .crumb { border: 0; background: transparent; color: var(--accent-text); cursor: pointer; padding: 2px 4px; border-radius: var(--radius-s); font: inherit; font-size: var(--fs-m); display: inline-flex; align-items: center; overflow-wrap: anywhere; }
  .crumb:hover { background: var(--hover); }
  .crumb.cur { color: var(--text); font-weight: 600; cursor: default; }
  .sep { color: var(--text-dim); }
  /* The listing | the preview (Detail pane), one row. */
  .split { flex: 1; min-height: 0; display: flex; position: relative; }
  .split > .tbl-wrap { flex: 1; min-width: 0; }
  .pv-head { display: flex; flex-direction: column; gap: 4px; padding: 10px 16px 4px; font-size: var(--fs-m); }
  .pv-head { max-block-size: 40%; overflow-y: auto; flex-shrink: 0; }
  .pv-head strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pv-source { overflow-wrap: anywhere; font-size: var(--fs-s); }
  .pv-source summary { cursor: pointer; color: var(--text-dim); padding-block: 4px; }
  @media (max-width: 640px) { .pv-source summary { min-block-size: 36px; } }
  .pv-wrap { display: flex; flex-direction: column; gap: 8px; padding: 4px 16px 12px; }
  .split.drag-over .tbl-wrap { outline: 2px dashed var(--accent-text); outline-offset: -4px; }
  .s3-drop { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; gap: 8px; pointer-events: none; background: var(--accent-faint); color: var(--accent-text); font-size: var(--fs-m); font-weight: 600; }
  .s3-file { display: none; }
  .s3-acts { display: inline-flex; gap: 4px; }
  .s3-search-row { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; padding: 6px 10px; border-bottom: 1px solid var(--border); font-size: var(--fs-s); }
  .s3-search-empty { padding: 24px 16px; display: flex; flex-direction: column; align-items: center; gap: 8px; text-align: center; font-size: var(--fs-m); }
  .s3-search-actions { display: flex; gap: 8px; }
  .more-row { display: flex; justify-content: center; padding: 10px; }
  @media (max-width: 640px) { .hide-sm { display: none; } }
</style>
