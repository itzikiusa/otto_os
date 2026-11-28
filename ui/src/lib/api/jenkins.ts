// Jenkins console API client — thin typed wrappers over the generic `api`
// helper for the `/jenkins/*` routes (docs/contracts/api.md "Jenkins console",
// crates/otto-jenkins). The console and editor add their calls here.

import { api } from './client';
import type {
  CreateJenkinsControllerReq,
  JenkinsController,
  JenkinsTestResp,
  PatchJenkinsControllerReq,
} from './types';

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;

export const jenkinsApi = {
  listControllers: () => api.get<JenkinsController[]>('/jenkins/controllers'),
  getController: (id: string) => api.get<JenkinsController>(ctl(id)),
  createController: (body: CreateJenkinsControllerReq) =>
    api.post<JenkinsController>('/jenkins/controllers', body),
  updateController: (id: string, body: PatchJenkinsControllerReq) =>
    api.patch<JenkinsController>(ctl(id), body),
  /** Also deletes the token from the Keychain. */
  deleteController: (id: string) => api.del<void>(ctl(id)),
  /** Always resolves (a failed connection is `ok: false`). */
  testController: (id: string) => api.post<JenkinsTestResp>(`${ctl(id)}/test`, {}),
};
