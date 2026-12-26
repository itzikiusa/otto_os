// Sign-ins API (docs/contracts/api.md "Sign-ins"). For people only: an agent,
// a shared link and an impersonating administrator get 403.
import { api } from './client';
import type { CreateSigninReq, Signin, SigninBinding, SigninBindingOptions, SigninConsumerKind, UpdateSigninReq } from './types';

const one = (id: string) => `/signins/${encodeURIComponent(id)}`;
const bindingOf = (kind: SigninConsumerKind, id: string) => `/signins/bindings/${kind}/${encodeURIComponent(id)}`;

export const signinsApi = {
  list: () => api.get<Signin[]>('/signins'),
  create: (body: CreateSigninReq) => api.post<Signin>('/signins', body),
  update: (id: string, body: UpdateSigninReq) => api.patch<Signin>(one(id), body),
  remove: (id: string) => api.del<void>(one(id)),
  /** `retryRefused`: type a password that was refused before once more, on the person's word. */
  start: (id: string, retryRefused = false) =>
    api.post<Signin>(`${one(id)}/start`, retryRefused ? { retry_refused_password: true } : {}),
  cancel: (id: string) => api.post<Signin>(`${one(id)}/cancel`),
  code: (id: string, code: string) => api.post<Signin>(`${one(id)}/code`, { code }),
  signOut: (id: string) => api.post<Signin>(`${one(id)}/sign-out`),
  binding: (kind: SigninConsumerKind, id: string) => api.get<SigninBinding | null>(bindingOf(kind, id)),
  bind: (kind: SigninConsumerKind, id: string, signin_id: string, options: SigninBindingOptions) =>
    api.put<SigninBinding>(bindingOf(kind, id), { signin_id, options }),
  unbind: (kind: SigninConsumerKind, id: string) => api.del<void>(bindingOf(kind, id)),
};
