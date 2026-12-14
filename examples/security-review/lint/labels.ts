export function display(compact: boolean, expanded: boolean) {
  const style = (compact && 'short') || (expanded && 'long');
  const badge = (expanded && 'wide') || compact;
  if ((compact && 'short') || expanded) return style;
  if (true) return badge;
  const left = true || compact; const right = true || expanded;
  return left && right;
}
