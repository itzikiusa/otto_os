// `/jenkins/controllers/{id}/input*` (docs/contracts/api.md "Jenkins console").
import { api } from '../../../../lib/api/client';
import type { JenkinsAnsweredInput, JenkinsInputAnswerReq, JenkinsPendingInputs } from '../../../../lib/api/types';

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;

export const inputApi = {
  pending: (id: string, job: string, number: number) =>
    api.get<JenkinsPendingInputs>(`${ctl(id)}/input?${new URLSearchParams({ job, number: String(number) })}`),
  /** The steps a build has answered: who, when, in which stage. */
  answered: (id: string, job: string, number: number) =>
    api.get<JenkinsAnsweredInput[]>(`${ctl(id)}/input/answered?${new URLSearchParams({ job, number: String(number) })}`),
  /** `confirm_name` = the job's full name, after the person confirmed (typed on a production step). */
  proceed: (id: string, body: JenkinsInputAnswerReq) => api.post<void>(`${ctl(id)}/input/proceed`, body),
  abort: (id: string, body: Omit<JenkinsInputAnswerReq, 'values'>) => api.post<void>(`${ctl(id)}/input/abort`, body),
};
