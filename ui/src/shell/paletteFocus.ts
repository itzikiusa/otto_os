// Don't send the next shortcut to an input on the page we're leaving. If
// Back cancels a lazy page load, the source page may never have unmounted.
export function paletteFocusReturn(): () => void {
  const origin = location.hash;
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  return () => queueMicrotask(() => {
    if (!opener?.isConnected) return;
    if (location.hash !== origin) {
      restoreOnReturn(new WeakRef(opener), origin);
    } else if (!document.activeElement || document.activeElement === document.body) {
      opener.focus({ preventScroll: true });
    }
  });
}

function restoreOnReturn(previous: WeakRef<HTMLElement>, origin: string): void {
  window.addEventListener('popstate', () => {
    const opener = previous.deref();
    if (location.hash !== origin || !opener?.isConnected) return;
    const active = document.activeElement;
    if (active === document.body || active?.id === 'app-content' ||
        active === opener.closest('[data-shell-center]')?.querySelector('h1')) {
      opener.focus({ preventScroll: true });
    }
  }, { once: true });
}
