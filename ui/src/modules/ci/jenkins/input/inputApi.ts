// `/jenkins/controllers/{id}/input*` (docs/contracts/api.md "Jenkins console").
import { api } from '../../../../lib/api/client';
import { getKept } from '../../../../lib/api/keptRead';
import type { JenkinsAnsweredInput, JenkinsInputAnswerReq, JenkinsPendingInputs } from '../../../../lib/api/types';

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;

export const inputApi = {
  /** With `onFresh` (the card): the daemon's saved copy at once, then Jenkins' answer.
   *  Without (the dialog): Jenkins' answer only (`fresh`), never a copy. */
  pending: (id: string, job: string, number: number, onFresh?: (fresh: Promise<JenkinsPendingInputs>) => void) => {
    const path = `${ctl(id)}/input?${new URLSearchParams({ job, number: String(number) })}`;
    return onFresh ? getKept<JenkinsPendingInputs>(path, onFresh) : api.get<JenkinsPendingInputs>(`${path}&fresh=1`);
  },
  /** The steps a build has answered: who, when, in which stage (`onFresh` as for `pending`). */
  answered: (id: string, job: string, number: number, onFresh?: (fresh: Promise<JenkinsAnsweredInput[]>) => void) => {
    const path = `${ctl(id)}/input/answered?${new URLSearchParams({ job, number: String(number) })}`;
    return onFresh ? getKept<JenkinsAnsweredInput[]>(path, onFresh) : api.get<JenkinsAnsweredInput[]>(path);
  },
  /** `confirm_name` = the job's full name, after the person confirmed (typed on a production step). */
  proceed: (id: string, body: JenkinsInputAnswerReq) => api.post<void>(`${ctl(id)}/input/proceed`, body),
  abort: (id: string, body: Omit<JenkinsInputAnswerReq, 'values'>) => api.post<void>(`${ctl(id)}/input/abort`, body),
};
