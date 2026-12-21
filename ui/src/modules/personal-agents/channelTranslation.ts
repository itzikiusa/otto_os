type Pair = { sourceLanguage: string; targetLanguage: string };
export interface LocalTranslator {
  availability(pair: Pair): Promise<string>;
  create(pair: Pair): Promise<{ translate(original: string): Promise<string>; destroy(): void }>;
}

/** The webview's installed language packs only. No remote fallback. */
export async function translateLocally(engine: LocalTranslator | undefined, text: string, pair: Pair): Promise<string> {
  if (!engine || pair.sourceLanguage === pair.targetLanguage || await engine.availability(pair) !== 'available') {
    throw new Error('No installed translation for this language pair.');
  }
  const translator = await engine.create(pair);
  try { return await translator.translate(text); }
  finally { translator.destroy(); }
}
