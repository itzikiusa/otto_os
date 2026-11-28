// Jenkins console — mirrors crates/otto-jenkins (docs/contracts/api.md "Jenkins console").

import type { Environment } from './connections';

/** `GET /jenkins/controllers` row. The API token never leaves the daemon. */
export interface JenkinsController {
  id: string;
  workspace_id?: string;
  name: string;
  url: string;
  username: string;
  /** A token is stored in the Keychain. */
  has_token: boolean;
  environment: Environment;
  color?: string;
  /** Loopback / LAN address allowed (metadata and Otto's port never). */
  allow_private: boolean;
  created_by?: string;
  created_at: string;
  updated_at: string;
}

/** `POST /jenkins/controllers`. */
export interface CreateJenkinsControllerReq {
  name: string;
  url: string;
  username: string;
  token: string;
  workspace_id?: string;
  environment?: Environment;
  color?: string;
  allow_private?: boolean;
}

/** `PATCH /jenkins/controllers/{id}`: `token` absent/empty keeps the stored
 *  one; `""` clears `color`. */
export type PatchJenkinsControllerReq = Partial<CreateJenkinsControllerReq>;

/** What the connection test could prove. */
export type JenkinsProof = 'yes' | 'no' | 'unknown';

export type JenkinsProblem =
  | 'refused'
  | 'unreachable'
  | 'auth'
  | 'permission'
  | 'not_found'
  | 'redirected'
  | 'too_large'
  | 'upstream';

/** `POST /jenkins/controllers/{id}/test` — always 200; `ok:false` carries the
 *  next step in `message`. */
export interface JenkinsTestResp {
  ok: boolean;
  latency_ms: number;
  message: string;
  problem?: JenkinsProblem;
  version?: string;
  user?: { id: string; full_name: string };
  permissions: { read: JenkinsProof; build: JenkinsProof; replay: JenkinsProof; administer: JenkinsProof };
  plugins: { graph_view: JenkinsProof; stage_view: JenkinsProof };
  /** The job the build / replay probes used. */
  probe_job?: string;
}
