/** An optional, already installed device model. No channel tools, memory,
 * attachments or credentials are attached to the preview. */
export interface DeviceModel {
  availability(): Promise<string>;
  create(options: {initialPrompts: {role: 'system'; content: string}[]; signal: AbortSignal}): Promise<{
    prompt: (question: string, options: {signal: AbortSignal}) => Promise<string>;
    destroy(): void;
  }>;
}

export async function sampleReply(model: DeviceModel, persona: string, question: string, signal: AbortSignal): Promise<string> {
  if (await model.availability() !== 'available') throw new Error('No installed model.');
  signal.throwIfAborted();
  const session = await model.create({initialPrompts: [{role:'system', content:persona}], signal});
  try {
    signal.throwIfAborted();
    const sample = await session.prompt(question, {signal});
    signal.throwIfAborted();
    return sample;
  } finally {
    session.destroy();
  }
}
