// The Unity Editor the open project has (rc.6 A1), asked when the launch
// target menu opens; feeds the "· running / · not running" suffix.
import { api } from '../../../lib/api/client';
import type { IdeTargetSpec } from '../../../lib/api/types';
import type { IdeUnityEditor, IdeUnityInstancesResp } from '../../../lib/api/types/ide-unity';

export const unityAttach = $state<{ editors: IdeUnityEditor[] | null }>({ editors: null });

let unityReqId = 0;

export async function refreshUnityEditors(target: IdeTargetSpec, cwd?: string | null): Promise<void> {
  const reqId = ++unityReqId;
  try {
    const resp = await api.post<IdeUnityInstancesResp>('/ide/debug/unity/instances', { target, cwd: cwd ?? null });
    if (reqId === unityReqId) unityAttach.editors = resp.editors;
  } catch {
    if (reqId === unityReqId) unityAttach.editors = null;
  }
}
