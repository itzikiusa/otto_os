// The shared header and selection components own these controls. Keep the
// Threads test hooks on the real buttons while their markup stays shared.
export function markThreadControl(node: HTMLElement, selector: string, id: string): HTMLButtonElement | null {
  const button = node.querySelector<HTMLButtonElement>(selector);
  if (button) button.dataset.testid = id;
  return button;
}
