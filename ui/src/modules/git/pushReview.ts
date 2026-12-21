import { mount, unmount } from 'svelte';
import PushReview from './PushReview.svelte';
import type {
  PushPreflightConfirmOpts,
  PushPreflightReq,
  PushPreflightResp,
  PushTrackingContext,
} from './pushPreflight';

// Push can start from a page, a sheet or a command. Mount only while an
// outgoing review is needed and resolve every dismissal as a cancellation.
export function askPushReview(
  resp: PushPreflightResp,
  req: PushPreflightReq,
  opts: PushPreflightConfirmOpts,
  tracking?: PushTrackingContext,
): Promise<boolean> {
  return new Promise(resolve => {
    let closed = false;
    const app = mount(PushReview, {
      target: document.body,
      props: {
        resp,
        req,
        opts,
        localBranch: tracking?.localBranch,
        existingUpstream: tracking?.existingUpstream ?? null,
        remoteBranchExists: tracking?.remoteBranchExists ?? null,
        targetRemoteBranch: tracking?.targetRemoteBranch ?? null,
        onfinish: (accepted: boolean) => {
          if (closed) return;
          closed = true;
          void unmount(app);
          resolve(accepted);
        },
      },
    });
  });
}
