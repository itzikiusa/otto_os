export function reviewRoute(path = '', entry = '', fragment = ''): string {
  const q = new URLSearchParams({ scratches: 'mockups' });
  if (path) q.set('mockup', path);
  if (entry) q.set('entry', entry);
  if (fragment) q.set('anchor', fragment);
  return 'ide?' + q;
}
