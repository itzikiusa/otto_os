// Provider & account switching — handoff preview, explicit vision-gated image
// reattachment, destination tokenizer sizing, explicit turn exclusion,
// account-labeled conversation history export, and resumed account-lineage
// tracing (OT-04.04, OT-04.05, OT-04.08, OT-04.12, OT-04.13, OT-04.24).
import { plural } from './plural.ts';

export interface AccountIdentity {
  provider: string;
  accountId?: string;
  label: string;
  profileHome?: string;
  available: boolean;
  unavailableReason?: string;
}

export interface TurnImageAttachment {
  attachmentId: string;
  turnId: string;
  turnNumber: number;
  mime: string;
  name?: string;
}

export interface HandoffSourceTurn {
  turnId: string;
  turnNumber: number;
  provider: string;
  accountId?: string;
  userMessages: string[];
  assistantMessage?: string;
  filesChanged: string[];
  images: TurnImageAttachment[];
}

export interface AccountChangeBoundary {
  boundaryItemId: string;
  ordinal: number;
  beforeTurnIndex: number;
  fromProvider: string;
  fromAccountId?: string;
  toProvider: string;
  toAccountId?: string;
  fromModel?: string;
  toModel?: string;
  turnsHandedOver: number;
  turnsOmitted: number;
  isResumeRecovery?: boolean;
}

export type DestinationTokenizerFamily =
  | 'openai:o200k_base'
  | 'openai:cl100k_base'
  | 'anthropic:claude_bpe'
  | 'google:gemini_sentencepiece'
  | 'generic:bpe_fallback';

export interface TokenizerEstimate {
  tokenizerName: DestinationTokenizerFamily;
  exactMatch: boolean;
  tokens: number;
  fallbackTokens: number;
  charCount: number;
  byteCount: number;
}

export interface BlockedImageReattach {
  attachmentId: string;
  turnId: string;
  turnNumber: number;
  mime: string;
  name?: string;
  reason: string;
}

export interface AccountHandoffPreviewRequest {
  sourceAccount: AccountIdentity;
  destinationAccount: AccountIdentity;
  destinationModel?: string;
  incomingPrompt?: string;
  pinnedDecisions?: string[];
  turns: HandoffSourceTurn[];
  excludedTurnNumbers?: number[];
  excludedTurnIds?: string[];
  reattachImageIds?: string[];
  targetSupportsVision?: boolean;
  maxHandoffTokens?: number;
}

export interface TurnPreviewSummary {
  turnId: string;
  turnNumber: number;
  provider: string;
  accountId?: string;
  estimatedTokens: number;
  summary: string;
  filesChanged: number;
}

export interface AccountHandoffPreview {
  sourceAccount: AccountIdentity;
  destinationAccount: AccountIdentity;
  destinationModel?: string;
  canTransfer: boolean;
  blockedReason?: string;
  accountsDistinct: boolean;
  payloadText: string;
  allowanceTokens: number;
  tokenizerEstimate: TokenizerEstimate;
  targetSupportsVision: boolean;
  includedTurnNumbers: number[];
  excludedTurnPreviews: TurnPreviewSummary[];
  omittedTurnPreviews: TurnPreviewSummary[];
  availableImages: TurnImageAttachment[];
  reattachedImages: TurnImageAttachment[];
  blockedImageReattachments: BlockedImageReattach[];
  imagesOmittedCount: number;
  isolationNotice: string;
}

export type AccountHopKind =
  | 'account_switch'
  | 'provider_switch'
  | 'provider_and_account_switch'
  | 'resume_recovery'
  | 'fresh_clear';

export interface ExportedAccountChangeLabel {
  boundaryItemId: string;
  ordinal: number;
  kind: AccountHopKind;
  fromAccountLabel: string;
  toAccountLabel: string;
  labelText: string;
}

export interface ExportedTurnRecord {
  turnNumber: number;
  turnId: string;
  provider: string;
  accountId?: string;
  accountLabel: string;
  userMessages: string[];
  assistantMessage?: string;
  imageCount: number;
  filesChanged: string[];
}

export interface ExportedConversationHistory {
  sessionId: string;
  initialAccountLabel: string;
  accountChanges: ExportedAccountChangeLabel[];
  turns: ExportedTurnRecord[];
  turnsByAccount: Record<string, number>;
  markdown: string;
}

export interface AccountHistorySegment {
  segmentIndex: number;
  provider: string;
  accountId?: string;
  accountLabel: string;
  isolationKey: string;
  model?: string;
  turnIds: string[];
  turnCount: number;
  enteredVia?: AccountHopKind;
}

export interface AccountHopRecord {
  hopIndex: number;
  boundaryItemId: string;
  ordinal: number;
  kind: AccountHopKind;
  fromIsolationKey: string;
  fromAccountLabel: string;
  toIsolationKey: string;
  toAccountLabel: string;
  turnsHandedOver: number;
  turnsOmitted: number;
}

export interface AccountLineageTrace {
  sessionId: string;
  resumedNativeThreadId?: string;
  currentAccountLabel: string;
  segments: AccountHistorySegment[];
  hops: AccountHopRecord[];
  distinctAccounts: string[];
  hasAccountChanges: boolean;
  summary: string;
}

export function accountIsolationKey(provider: string, accountId?: string): string {
  const id = accountId?.trim();
  return id ? `${provider}::${id}` : `${provider}::default`;
}

export function formatAccountTag(
  provider: string,
  accountId: string | undefined,
  labels: Record<string, string> = {},
): string {
  const id = accountId?.trim();
  if (!id) return `${provider} (Default CLI)`;
  const label = labels[id];
  return label ? `${provider} (${label} · ${id})` : `${provider} (${id})`;
}

export function accountDisplayTag(acct: AccountIdentity): string {
  const id = acct.accountId?.trim();
  return id ? `${acct.provider} (${acct.label} · ${id})` : `${acct.provider} (${acct.label})`;
}

function hasModelSegment(modelLower: string, needle: string): boolean {
  return modelLower.split(/[-_:/\s]/).includes(needle);
}

// Generic eighth-token BPE heuristic matching `handoff::estimate_tokens`.
export function estimateGenericTokens(text: string): number {
  if (!text) return 0;
  let eighths = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp <= 0x7f) {
      eighths += /[A-Za-z0-9\s]/.test(ch) ? 2 : 3;
    } else if (cp <= 0x7ff) {
      eighths += 6;
    } else if (cp <= 0xffff) {
      eighths += 10;
    } else {
      eighths += 16;
    }
  }
  return Math.ceil(eighths / 8);
}

// OT-04.12: Select destination tokenizer family when known.
export function resolveDestinationTokenizer(
  provider: string,
  model?: string,
): DestinationTokenizerFamily {
  const raw = model?.trim().toLowerCase();
  if (raw) {
    if (
      raw.includes('claude') ||
      raw.includes('sonnet') ||
      raw.includes('opus') ||
      raw.includes('haiku')
    ) {
      return 'anthropic:claude_bpe';
    }
    if (raw.includes('gemini') || raw.includes('gemma')) {
      return 'google:gemini_sentencepiece';
    }
    if (
      raw.includes('gpt-4o') ||
      raw.includes('gpt-4.1') ||
      raw.includes('gpt-4.5') ||
      raw.includes('gpt-5') ||
      raw.includes('codex') ||
      hasModelSegment(raw, 'o1') ||
      hasModelSegment(raw, 'o3') ||
      hasModelSegment(raw, 'o4')
    ) {
      return 'openai:o200k_base';
    }
    if (raw.includes('gpt-4') || raw.includes('gpt-3.5')) {
      return 'openai:cl100k_base';
    }
  }
  const p = provider.trim().toLowerCase();
  if (p === 'claude') return 'anthropic:claude_bpe';
  if (p === 'codex' || p === 'openai') return 'openai:o200k_base';
  if (p === 'gemini') return 'google:gemini_sentencepiece';
  return 'generic:bpe_fallback';
}

// OT-04.12: Estimate handoff size using the destination tokenizer where available.
export function estimateTokensForDestination(
  text: string,
  provider: string,
  model?: string,
): TokenizerEstimate {
  const tokenizerName = resolveDestinationTokenizer(provider, model);
  const fallbackTokens = estimateGenericTokens(text);
  const byteCount = new TextEncoder().encode(text).length;
  const charCount = [...text].length;

  if (!text || tokenizerName === 'generic:bpe_fallback') {
    return {
      tokenizerName,
      exactMatch: tokenizerName !== 'generic:bpe_fallback',
      tokens: text ? fallbackTokens : 0,
      fallbackTokens,
      charCount,
      byteCount,
    };
  }

  let hundredths = 0;
  let prevWs = true;
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    const isWs = /\s/.test(ch);
    const isAlnum = cp <= 0x7f && /[A-Za-z0-9]/.test(ch);
    const utf8Len = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;

    if (tokenizerName === 'openai:o200k_base') {
      hundredths +=
        utf8Len === 1 ? (isAlnum ? 23 : isWs ? 18 : 34) : utf8Len === 2 ? 58 : utf8Len === 3 ? 95 : 170;
    } else if (tokenizerName === 'openai:cl100k_base') {
      hundredths +=
        utf8Len === 1 ? (isAlnum ? 26 : isWs ? 22 : 42) : utf8Len === 2 ? 78 : utf8Len === 3 ? 130 : 210;
    } else if (tokenizerName === 'anthropic:claude_bpe') {
      hundredths +=
        utf8Len === 1 ? (isAlnum ? 27 : isWs ? 21 : 40) : utf8Len === 2 ? 74 : utf8Len === 3 ? 122 : 195;
    } else {
      hundredths +=
        utf8Len === 1
          ? isAlnum
            ? 25
            : isWs
              ? prevWs
                ? 18
                : 10
              : 36
          : utf8Len === 2
            ? 68
            : utf8Len === 3
              ? 105
              : 185;
    }
    prevWs = isWs;
  }

  return {
    tokenizerName,
    exactMatch: true,
    tokens: Math.max(1, Math.ceil(hundredths / 100)),
    fallbackTokens,
    charCount,
    byteCount,
  };
}

// OT-04.05: Determine whether a destination provider/model supports vision.
export function modelSupportsVision(provider: string, model?: string): boolean {
  const m = model?.trim().toLowerCase();
  if (m) {
    if (
      m.includes('gpt-3.5') ||
      m.includes('o1-mini') ||
      m.includes('codestral') ||
      m.includes('deepseek-r1') ||
      m.includes('deepseek-coder') ||
      m.includes('text-only') ||
      m.includes('llama-3-8b') ||
      m.includes('llama-2') ||
      m.includes('gemma-2') ||
      m.includes('mistral-7b') ||
      m.includes('phi-3-mini') ||
      m === 'gpt-4' ||
      m.startsWith('gpt-4-32k')
    ) {
      return false;
    }
    if (
      m.includes('claude') ||
      m.includes('sonnet') ||
      m.includes('opus') ||
      m.includes('haiku') ||
      m.includes('gpt-4o') ||
      m.includes('gpt-4.1') ||
      m.includes('gpt-4.5') ||
      m.includes('gpt-5') ||
      m.includes('codex') ||
      m.includes('gemini') ||
      m.includes('grok-2') ||
      m.includes('grok-3') ||
      m.includes('vision') ||
      m.includes('vl')
    ) {
      return true;
    }
  }
  const p = provider.trim().toLowerCase();
  return p === 'claude' || p === 'codex' || p === 'gemini' || p === 'agy' || p === 'grok' || p === 'opencode' || p === 'muse';
}

function renderTurnBlock(turn: HandoffSourceTurn): string {
  const lines: string[] = [`Turn ${turn.turnNumber} (${turn.provider}):`];
  for (const msg of turn.userMessages) lines.push(`Person: ${msg}`);
  if (turn.images.length > 0) {
    lines.push(`(${plural(turn.images.length, 'image')} attached here; only explicitly selected images reattach.)`);
  }
  if (turn.filesChanged.length > 0) lines.push(`Files changed: ${turn.filesChanged.join(', ')}`);
  if (turn.assistantMessage) lines.push(`Agent: ${turn.assistantMessage}`);
  return `${lines.join('\n')}\n`;
}

function summarizeTurn(turn: HandoffSourceTurn, provider: string, model?: string): TurnPreviewSummary {
  const block = renderTurnBlock(turn);
  const first = turn.userMessages[0] ?? turn.assistantMessage ?? '(agent activity)';
  const firstLine = first.split('\n').map((l) => l.trim()).find(Boolean) ?? '';
  const summary = firstLine.length > 100 ? `${firstLine.slice(0, 100)}…` : firstLine;
  return {
    turnId: turn.turnId,
    turnNumber: turn.turnNumber,
    provider: turn.provider,
    accountId: turn.accountId,
    estimatedTokens: estimateTokensForDestination(block, provider, model).tokens,
    summary,
    filesChanged: turn.filesChanged.length,
  };
}

// OT-04.04 + OT-04.05 + OT-04.12 + OT-04.13: Build a non-mutating handoff preview
// for switching to a destination isolated account.
export function buildAccountHandoffPreview(req: AccountHandoffPreviewRequest): AccountHandoffPreview {
  const allowanceTokens = req.maxHandoffTokens ?? 16_000;
  const destProvider = req.destinationAccount.provider;
  const destModel = req.destinationModel;
  const targetSupportsVision =
    req.targetSupportsVision ?? modelSupportsVision(destProvider, destModel);

  const excludedNums = new Set(req.excludedTurnNumbers ?? []);
  const excludedIds = new Set((req.excludedTurnIds ?? []).map((id) => id.trim()).filter(Boolean));

  const excludedTurns: HandoffSourceTurn[] = [];
  const eligibleTurns: HandoffSourceTurn[] = [];
  for (const t of req.turns) {
    if (excludedNums.has(t.turnNumber) || excludedIds.has(t.turnId)) {
      excludedTurns.push(t);
    } else {
      eligibleTurns.push(t);
    }
  }

  const availableImages: TurnImageAttachment[] = eligibleTurns.flatMap((t) => t.images);
  const reattachedImages: TurnImageAttachment[] = [];
  const blockedImageReattachments: BlockedImageReattach[] = [];
  const seenImg = new Set<string>();

  for (const wantedRaw of req.reattachImageIds ?? []) {
    const wanted = wantedRaw.trim();
    if (!wanted || seenImg.has(wanted)) continue;
    seenImg.add(wanted);
    const img = availableImages.find((a) => a.attachmentId === wanted);
    if (!img) continue;
    if (targetSupportsVision) {
      reattachedImages.push(img);
    } else {
      blockedImageReattachments.push({
        ...img,
        reason: `Destination ${accountDisplayTag(req.destinationAccount)} does not support vision; image stays in original account history.`,
      });
    }
  }

  const imagesOmittedCount = Math.max(0, availableImages.length - reattachedImages.length);
  const accountsDistinct =
    accountIsolationKey(req.sourceAccount.provider, req.sourceAccount.accountId) !==
    accountIsolationKey(req.destinationAccount.provider, req.destinationAccount.accountId);

  const isolationNotice = accountsDistinct
    ? `History stays isolated: ${accountDisplayTag(req.destinationAccount)} receives only this budgeted excerpt; ${accountDisplayTag(req.sourceAccount)} keeps its own history.`
    : `Same account handoff within ${accountDisplayTag(req.sourceAccount)} (fresh context).`;

  if (!req.destinationAccount.available) {
    const blockedReason =
      req.destinationAccount.unavailableReason ??
      `Destination provider ${accountDisplayTag(req.destinationAccount)} is currently unavailable.`;
    return {
      sourceAccount: req.sourceAccount,
      destinationAccount: req.destinationAccount,
      destinationModel: destModel,
      canTransfer: false,
      blockedReason,
      accountsDistinct,
      payloadText: '',
      allowanceTokens,
      tokenizerEstimate: estimateTokensForDestination('', destProvider, destModel),
      targetSupportsVision,
      includedTurnNumbers: [],
      excludedTurnPreviews: excludedTurns.map((t) => summarizeTurn(t, destProvider, destModel)),
      omittedTurnPreviews: eligibleTurns.map((t) => summarizeTurn(t, destProvider, destModel)),
      availableImages,
      reattachedImages: [],
      blockedImageReattachments,
      imagesOmittedCount: availableImages.length,
      isolationNotice,
    };
  }

  const sections: string[] = [
    `[Context handoff from ${accountDisplayTag(req.sourceAccount)} to ${accountDisplayTag(req.destinationAccount)}]`,
  ];
  const pins = (req.pinnedDecisions ?? []).map((p) => p.trim()).filter(Boolean);
  if (pins.length > 0) {
    sections.push(`Pinned decisions:\n${pins.map((p) => `- ${p}`).join('\n')}`);
  }
  if (reattachedImages.length > 0) {
    const imgLines = reattachedImages.map(
      (img) => `- [${img.name ?? img.attachmentId}] (id: ${img.attachmentId}, turn ${img.turnNumber}, ${img.mime})`,
    );
    sections.push(`Reattached images (explicitly selected):\n${imgLines.join('\n')}`);
  }
  if (excludedTurns.length > 0) {
    sections.push(`(${plural(excludedTurns.length, 'turn')} explicitly excluded from transfer.)`);
  }

  const headerText = `${sections.join('\n\n')}\n\n`;
  const footerText = '[End of handoff]';
  const baseTokens = estimateTokensForDestination(`${headerText}${footerText}`, destProvider, destModel).tokens;

  if (baseTokens > allowanceTokens) {
    return {
      sourceAccount: req.sourceAccount,
      destinationAccount: req.destinationAccount,
      destinationModel: destModel,
      canTransfer: false,
      blockedReason: `Required pinned decisions and framing need ${baseTokens} tokens, exceeding the ${allowanceTokens}-token handoff allowance.`,
      accountsDistinct,
      payloadText: '',
      allowanceTokens,
      tokenizerEstimate: estimateTokensForDestination('', destProvider, destModel),
      targetSupportsVision,
      includedTurnNumbers: [],
      excludedTurnPreviews: excludedTurns.map((t) => summarizeTurn(t, destProvider, destModel)),
      omittedTurnPreviews: eligibleTurns.map((t) => summarizeTurn(t, destProvider, destModel)),
      availableImages,
      reattachedImages,
      blockedImageReattachments,
      imagesOmittedCount,
      isolationNotice,
    };
  }

  // Pack newest eligible turns first within destination tokenizer budget.
  let usedTokens = baseTokens;
  const pickedReversed: { turn: HandoffSourceTurn; block: string }[] = [];
  for (let i = eligibleTurns.length - 1; i >= 0; i--) {
    const turn = eligibleTurns[i];
    const block = renderTurnBlock(turn);
    const cost = estimateTokensForDestination(block, destProvider, destModel).tokens;
    if (usedTokens + cost > allowanceTokens) break;
    usedTokens += cost;
    pickedReversed.push({ turn, block });
  }
  const picked = pickedReversed.reverse();
  const omittedCount = eligibleTurns.length - picked.length;
  const omittedTurns = eligibleTurns.slice(0, omittedCount);
  const payloadText = `${headerText}${picked.map((p) => p.block).join('\n')}${footerText}`;
  const tokenizerEstimate = estimateTokensForDestination(payloadText, destProvider, destModel);

  return {
    sourceAccount: req.sourceAccount,
    destinationAccount: req.destinationAccount,
    destinationModel: destModel,
    canTransfer: true,
    accountsDistinct,
    payloadText,
    allowanceTokens,
    tokenizerEstimate,
    targetSupportsVision,
    includedTurnNumbers: picked.map((p) => p.turn.turnNumber),
    excludedTurnPreviews: excludedTurns.map((t) => summarizeTurn(t, destProvider, destModel)),
    omittedTurnPreviews: omittedTurns.map((t) => summarizeTurn(t, destProvider, destModel)),
    availableImages,
    reattachedImages,
    blockedImageReattachments,
    imagesOmittedCount,
    isolationNotice,
  };
}

function classifyBoundaryHop(b: AccountChangeBoundary): AccountHopKind {
  if (b.isResumeRecovery) return 'resume_recovery';
  const pChanged = b.fromProvider !== b.toProvider;
  const aChanged = (b.fromAccountId ?? '') !== (b.toAccountId ?? '');
  if (pChanged && aChanged) return 'provider_and_account_switch';
  if (pChanged) return 'provider_switch';
  if (aChanged) return 'account_switch';
  return 'fresh_clear';
}

function hopPrefix(kind: AccountHopKind): string {
  switch (kind) {
    case 'account_switch':
      return 'Account change';
    case 'provider_switch':
      return 'Provider change';
    case 'provider_and_account_switch':
      return 'Provider & account change';
    case 'resume_recovery':
      return 'Resume recovery';
    case 'fresh_clear':
      return 'Fresh context';
  }
}

// OT-04.08: Export conversation history with explicit account-change labels.
export function exportConversationHistoryWithAccountLabels(
  sessionId: string,
  initialProvider: string,
  initialAccountId: string | undefined,
  turns: HandoffSourceTurn[],
  boundaries: AccountChangeBoundary[],
  accountLabels: Record<string, string> = {},
): ExportedConversationHistory {
  const sortedBounds = [...boundaries].sort((a, b) => a.ordinal - b.ordinal);
  const startProvider = sortedBounds[0]?.fromProvider ?? initialProvider;
  const startAccountId = sortedBounds[0] ? sortedBounds[0].fromAccountId : initialAccountId;
  const initialAccountLabel = formatAccountTag(startProvider, startAccountId, accountLabels);

  const accountChanges: ExportedAccountChangeLabel[] = sortedBounds.map((b) => {
    const kind = classifyBoundaryHop(b);
    const fromAccountLabel = formatAccountTag(b.fromProvider, b.fromAccountId, accountLabels);
    const toAccountLabel = formatAccountTag(b.toProvider, b.toAccountId, accountLabels);
    const modelPart =
      b.fromModel && b.toModel && b.fromModel !== b.toModel
        ? ` [model: ${b.fromModel} → ${b.toModel}]`
        : b.toModel
          ? ` [model: ${b.toModel}]`
          : '';
    return {
      boundaryItemId: b.boundaryItemId,
      ordinal: b.ordinal,
      kind,
      fromAccountLabel,
      toAccountLabel,
      labelText: `${hopPrefix(kind)}: ${fromAccountLabel} → ${toAccountLabel}${modelPart}`,
    };
  });

  const mdLines: string[] = [
    `# Conversation Export (${sessionId})`,
    `Initial account: ${initialAccountLabel}`,
    '',
  ];
  const exportedTurns: ExportedTurnRecord[] = [];
  const turnsByAccount: Record<string, number> = {};

  let bCursor = 0;
  for (let i = 0; i < turns.length; i++) {
    while (bCursor < sortedBounds.length && sortedBounds[bCursor].beforeTurnIndex <= i) {
      mdLines.push(`--- ${accountChanges[bCursor].labelText} ---`, '');
      bCursor++;
    }
    const t = turns[i];
    const acctLabel = formatAccountTag(t.provider, t.accountId, accountLabels);
    const key = accountIsolationKey(t.provider, t.accountId);
    turnsByAccount[key] = (turnsByAccount[key] ?? 0) + 1;
    exportedTurns.push({
      turnNumber: t.turnNumber,
      turnId: t.turnId,
      provider: t.provider,
      accountId: t.accountId,
      accountLabel: acctLabel,
      userMessages: [...t.userMessages],
      assistantMessage: t.assistantMessage,
      imageCount: t.images.length,
      filesChanged: [...t.filesChanged],
    });
    mdLines.push(`### Turn ${t.turnNumber} — ${acctLabel}`);
    for (const u of t.userMessages) mdLines.push(`**User:** ${u}`);
    if (t.images.length > 0) mdLines.push(`_(${plural(t.images.length, 'image attachment')})_`);
    if (t.filesChanged.length > 0) mdLines.push(`**Files:** ${t.filesChanged.join(', ')}`);
    if (t.assistantMessage) mdLines.push(`**Assistant:** ${t.assistantMessage}`);
    mdLines.push('');
  }
  while (bCursor < sortedBounds.length) {
    mdLines.push(`--- ${accountChanges[bCursor].labelText} ---`, '');
    bCursor++;
  }

  return {
    sessionId,
    initialAccountLabel,
    accountChanges,
    turns: exportedTurns,
    turnsByAccount,
    markdown: mdLines.join('\n'),
  };
}

// OT-04.24: Trace a resumed conversation back through all prior account changes.
export function traceResumedAccountLineage(
  sessionId: string,
  resumedNativeThreadId: string | undefined,
  currentProvider: string,
  currentAccountId: string | undefined,
  currentModel: string | undefined,
  turns: HandoffSourceTurn[],
  boundaries: AccountChangeBoundary[],
  accountLabels: Record<string, string> = {},
): AccountLineageTrace {
  const sortedBounds = [...boundaries].sort((a, b) => a.ordinal - b.ordinal);
  const initProvider = sortedBounds[0]?.fromProvider ?? currentProvider;
  const initAccountId = sortedBounds[0] ? sortedBounds[0].fromAccountId : currentAccountId;
  const initModel = sortedBounds[0]?.fromModel ?? currentModel;

  const segments: AccountHistorySegment[] = [
    {
      segmentIndex: 0,
      provider: initProvider,
      accountId: initAccountId,
      accountLabel: formatAccountTag(initProvider, initAccountId, accountLabels),
      isolationKey: accountIsolationKey(initProvider, initAccountId),
      model: initModel,
      turnIds: [],
      turnCount: 0,
    },
  ];
  const hops: AccountHopRecord[] = [];

  let bCursor = 0;
  for (let i = 0; i < turns.length; i++) {
    while (bCursor < sortedBounds.length && sortedBounds[bCursor].beforeTurnIndex <= i) {
      const b = sortedBounds[bCursor];
      const kind = classifyBoundaryHop(b);
      const fromKey = accountIsolationKey(b.fromProvider, b.fromAccountId);
      const toKey = accountIsolationKey(b.toProvider, b.toAccountId);
      const fromLabel = formatAccountTag(b.fromProvider, b.fromAccountId, accountLabels);
      const toLabel = formatAccountTag(b.toProvider, b.toAccountId, accountLabels);
      hops.push({
        hopIndex: hops.length,
        boundaryItemId: b.boundaryItemId,
        ordinal: b.ordinal,
        kind,
        fromIsolationKey: fromKey,
        fromAccountLabel: fromLabel,
        toIsolationKey: toKey,
        toAccountLabel: toLabel,
        turnsHandedOver: b.turnsHandedOver,
        turnsOmitted: b.turnsOmitted,
      });
      segments.push({
        segmentIndex: segments.length,
        provider: b.toProvider,
        accountId: b.toAccountId,
        accountLabel: toLabel,
        isolationKey: toKey,
        model: b.toModel,
        turnIds: [],
        turnCount: 0,
        enteredVia: kind,
      });
      bCursor++;
    }
    const seg = segments[segments.length - 1];
    seg.turnIds.push(turns[i].turnId);
    seg.turnCount = seg.turnIds.length;
  }

  const distinctAccounts: string[] = [];
  for (const s of segments) {
    if (!distinctAccounts.includes(s.isolationKey)) distinctAccounts.push(s.isolationKey);
  }
  const hasAccountChanges = hops.some(
    (h) =>
      h.kind === 'account_switch' ||
      h.kind === 'provider_switch' ||
      h.kind === 'provider_and_account_switch',
  );
  const currentAccountLabel = formatAccountTag(currentProvider, currentAccountId, accountLabels);
  const summary =
    hops.length === 0
      ? `Single-account history on ${currentAccountLabel} (${plural(segments[0].turnCount, 'turn')}).`
      : `Traced ${plural(hops.length, 'hop')} across ${plural(distinctAccounts.length, 'distinct account')}: ${segments.map((s) => s.accountLabel).join(' → ')}`;

  return {
    sessionId,
    resumedNativeThreadId,
    currentAccountLabel,
    segments,
    hops,
    distinctAccounts,
    hasAccountChanges,
    summary,
  };
}
