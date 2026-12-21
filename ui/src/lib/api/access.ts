import type { ApprovalInventory, GroupDeletion, MembershipImpact, TeamReview } from '../accessReview';
import { api } from './client';
import type { AccessPolicy, AccessPreview, AccessGroup, AccessRole, AccessSubjects, EffectiveAccess, EffectiveAccessBatchRequest, Id, ResourceKind, ResourcesCapabilitiesRequest } from './types';
const resourcePath = (kind: ResourceKind, id: Id) => `/access/${kind}/${encodeURIComponent(id)}`;
const childQuery = (child?: string) => child === undefined ? '' : `?child=${encodeURIComponent(child)}`;
export const accessApi = {
  policy: (kind: ResourceKind, id: Id) => api.get<AccessPolicy>(resourcePath(kind, id)),
  save: (policy: AccessPolicy, preview_token: string) => api.put<AccessPolicy>(resourcePath(policy.kind, policy.resource_id), {policy, preview_token}),
  preview: (policy: AccessPolicy) => api.post<AccessPreview>(`${resourcePath(policy.kind, policy.resource_id)}/preview`, {policy}),
  /** `background`: a re-check (refresh / safety net), on the bg lane. */
  capabilities: (kind: ResourceKind, id: Id, child?: string, background = false) => (background ? api.bg.get : api.get)<EffectiveAccess>(`${resourcePath(kind, id)}/capabilities${childQuery(child)}`),
  capabilitiesBatch: (kind: ResourceKind, id: Id, children: string[], background = false) => (background ? api.bg.post : api.post)<EffectiveAccess[]>(`${resourcePath(kind, id)}/capabilities/batch`, { children } satisfies EffectiveAccessBatchRequest),
  /** Top-level capabilities of many resources of one kind in ONE request
   *  (`null` per invisible resource), instead of one GET per resource. */
  capabilitiesMany: (kind: ResourceKind, ids: Id[], background = false) => (background ? api.bg.post : api.post)<(EffectiveAccess | null)[]>(`/access/${kind}/capabilities/batch`, { ids } satisfies ResourcesCapabilitiesRequest),
  effective: (kind: ResourceKind, id: Id, userId: Id, child?: string) => api.get<EffectiveAccess>(`${resourcePath(kind, id)}/effective?user_id=${encodeURIComponent(userId)}${child === undefined ? '' : `&child=${encodeURIComponent(child)}`}`),
  subjects: (kind: ResourceKind, id: Id) => api.get<AccessSubjects>(`${resourcePath(kind, id)}/subjects`),
  groups: () => api.get<AccessGroup[]>('/access/groups'),
  createGroup: (name: string, description?: string) => api.post<AccessGroup>('/access/groups', {name, description}),
  updateGroup: (id: Id, name: string, description?: string) => api.put<AccessGroup>(`/access/groups/${encodeURIComponent(id)}`, {name, description}),
  groupDeletion: (id: Id) => api.get<GroupDeletion>(`/access/groups/${encodeURIComponent(id)}?deletion=true`),
  deleteGroup: (id: Id, token: string) => api.del<void>(`/access/groups/${encodeURIComponent(id)}?preview_token=${encodeURIComponent(token)}`),
  members: (id: Id) => api.get<Id[]>(`/access/groups/${encodeURIComponent(id)}/members`),
  queue: (cursor?: string) => api.get<ApprovalInventory>(cursor ? `/access/groups/review?cursor=${encodeURIComponent(cursor)}` : '/access/groups/review'),
  team: (id: Id) => api.get<TeamReview>(`/access/groups/${encodeURIComponent(id)}`),
  impact: (id: Id, userId: Id, add: boolean) => api.get<MembershipImpact>(`/access/groups/${encodeURIComponent(id)}/members/${encodeURIComponent(userId)}?add=${add}`),
  addMember: (id: Id, userId: Id, token: string) => api.put<void>(`/access/groups/${encodeURIComponent(id)}/members/${encodeURIComponent(userId)}?preview_token=${encodeURIComponent(token)}`, {}),
  removeMember: (id: Id, userId: Id, token: string) => api.del<void>(`/access/groups/${encodeURIComponent(id)}/members/${encodeURIComponent(userId)}?preview_token=${encodeURIComponent(token)}`),
  roles: () => api.get<AccessRole[]>('/access/roles'),
  createRole: (role: Pick<AccessRole,'name'|'description'|'kind'|'operations'|'grantable_operations'>) => api.post<AccessRole>('/access/roles', role),
  updateRole: (id: Id, role: Pick<AccessRole,'name'|'description'|'kind'|'operations'|'grantable_operations'>) => api.put<AccessRole>(`/access/roles/${encodeURIComponent(id)}`, role),
  deleteRole: (id: Id) => api.del<void>(`/access/roles/${encodeURIComponent(id)}`),
};
