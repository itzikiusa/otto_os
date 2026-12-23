// Delivering a message: the questions a person answers first, the send, and what
// is said when nobody knows whether it arrived. Nothing here repeats a send:
// each question is asked by a daemon that has sent nothing yet.

import { api, ApiError, isAbortError } from '../../api/client';
import { messageProblem, messageResponse, productionQuestion, runQuestion, type ProductionQuestion } from '../../api/messageModel';
import { BROKER_LABEL, destinationText } from '../../api/messageShape';
import type { ApiAutomationRun, ApiResponse, SendMessageReq, SendMessageResp, StartApiAutomationRunReq } from '../../api/types';
import { confirmProd } from '../../confirmProd';
import { appLive } from '../../live';
import { providerErrorText } from '../../loadError';
import { toasts } from '../../toast.svelte';
import { confirmer } from '../../confirm.svelte';
import { sendConfirmed } from './confirmSend';
import type { ExecuteHost } from './execute.svelte';
import { confirmNewHost, draftSecrets, type ApiDraft } from './model';

const LOST = 'Otto lost contact with its daemon before the broker’s answer came back, so it isn’t known whether the message was sent. Look in History before you send it again.';

function askProduction(q: ProductionQuestion, body: string): Promise<boolean> {
  const text = body.trim();
  return confirmProd({
    env: q.readOnly ? null : 'prod',
    danger: true,
    title: q.readOnly ? 'Send to a read-only cluster?' : 'Send to production?',
    verb: `Send ${q.copies}`,
    where: `${q.broker} connection “${q.connection}” · ${q.destination}`,
    what: `${q.copies}, read by everyone who consumes from there.${text ? `\n${text}` : ' The body is empty.'}`,
  });
}

/** Send `draft`, a snapshot. Resolves the response the tab shows, or null when
 *  it was declined, stopped, or never answered (the tab says why). */
export async function sendMessage(host: ExecuteHost, draft: ApiDraft, vars: Record<string, string>): Promise<ApiResponse | null> {
  const base = host.base(), wid = host.wsId(), { tabId, message } = draft;
  // A send in flight is never replaced: it may already have been delivered.
  if (!base || !wid || !message || host.tabSet.slot(tabId)?.sending) return null;
  const problem = messageProblem(message, draft.body);
  if (problem) { host.tabSet.patchSlot(tabId, { resp: null, error: problem, history: null }); return null; }

  const controller = new AbortController(), { signal } = controller;
  host.tabSet.patchSlot(tabId, { ctrl: controller, sending: true, error: null, tests: [], logs: [] });
  const current = () => host.tabSet.slot(tabId)?.ctrl === controller && !signal.aborted
    && host.wsId() === wid && host.tabSet.tabs.some((t) => t.tabId === tabId);
  const env = host.activeEnv;
  const req: SendMessageReq = {
    message, body: draft.body, environment_id: env?.id ?? null, request_id: draft.requestId, name: draft.name.trim() || null,
    ...(Object.keys(vars).length ? { vars } : {}),
  };
  /** The daemon has the message and hasn't answered. */
  let handedOver = false;
  let confirm: true | undefined;
  let connection = message.connection_name ?? '';
  const post = async (confirms: Pick<SendMessageReq, 'confirm_new_host' | 'confirm_target'>): Promise<SendMessageResp> => {
    for (;;) {
      handedOver = true;
      try {
        return await api.long.post<SendMessageResp>(`${base}/messages/send`, { ...req, ...confirms, ...(confirm ? { confirm } : {}) }, signal);
      } catch (e) {
        if (!(e instanceof ApiError)) throw e;
        handedOver = false;
        connection = /connection '(.*)', which/s.exec(e.message)?.[1] ?? connection;
        const question = confirm ? null : productionQuestion(e.message);
        if (!question || !current()) throw e;
        if (!(await askProduction(question, draft.body)) || !current()) throw new DOMException('Not sent', 'AbortError');
        confirm = true;
      }
    }
  };
  try {
    const answer = await sendConfirmed(
      post,
      () => confirmNewHost(`${BROKER_LABEL[message.target.kind]} connection “${connection}”`, { method: 'Message to', url: destinationText(message.target), secrets: draftSecrets(draft, env) }),
      current,
    );
    handedOver = false;
    if (!answer || !current()) return null;
    const resp = messageResponse(answer);
    host.tabSet.patchSlot(tabId, { resp, error: null, history: null });
    if (!answer.ok && host.draft.tabId !== tabId) toasts.error('A message wasn’t confirmed', answer.problem);
    if (!(appLive.connected() && host.isHistoryWsLive?.())) void host.loadHistory();
    return resp;
  } catch (e) {
    if (signal.aborted) {
      if (handedOver) toasts.info('Stopped', 'What the broker already took stays delivered. History shows which copies it confirmed.');
    } else if (!isAbortError(e) && current()) {
      const error = handedOver ? LOST : providerErrorText(e);
      host.tabSet.patchSlot(tabId, { resp: null, error, history: null });
      if (host.draft.tabId !== tabId) toasts.error('Couldn’t send the message', error);
    }
    return null;
  } finally {
    if (host.tabSet.slot(tabId)?.ctrl === controller) host.tabSet.patchSlot(tabId, { sending: false, ctrl: null });
  }
}

/** Start an automation again once a person agreed to its messages; null when
 *  they declined. Rethrows `error` when it asked nothing. */
export async function startWithMessages(
  start: (options: StartApiAutomationRunReq) => Promise<ApiAutomationRun>, options: StartApiAutomationRunReq, error: unknown,
): Promise<ApiAutomationRun | null> {
  const asked = runQuestion(error instanceof ApiError ? error.message : '');
  if (!asked.length || options.confirm_messages?.length) throw error;
  const ok = await confirmer.ask(
    [
      'This automation delivers messages to:',
      asked.map((c) => `• ${c.label}`).join('\n'),
      'These connections are marked production or read-only. Everyone who consumes from them gets the messages.',
    ].join('\n\n'),
    { title: 'Run and send messages?', confirmLabel: 'Run automation', danger: true },
  );
  return ok ? start({ ...options, confirm_messages: asked.map((c) => c.id) }) : null;
}
