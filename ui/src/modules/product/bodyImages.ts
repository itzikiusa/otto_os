// Pasted screenshots in a story body. renderMarkdown leaves the markdown image
// token `![alt](attachment:<id>)` in the HTML as it is; the tab loads each blob
// and puts an <img> in its place. The stored body keeps the portable token.
import { escapeHtml, unescapeHtml } from '../../lib/html';

const TOKEN = /!\[([^\]]*)\]\(attachment:([A-Za-z0-9]+)\)/g;

/** The attachment ids the rendered body shows. */
export function bodyImageIds(html: string): string[] {
  return [...html.matchAll(TOKEN)].map((m) => m[2]);
}

/** `html` with every token whose blob URL is known turned into an image. */
export function fillBodyImages(html: string, urls: Record<string, string>): string {
  // `alt` comes from already-rendered HTML (entities escaped once): decode,
  // then escape for the attribute — escaping again showed "&amp;amp;".
  return html.replace(TOKEN, (token, alt: string, id: string) =>
    urls[id] ? `<img class="body-attachment" alt="${escapeHtml(unescapeHtml(alt))}" src="${escapeHtml(urls[id])}">` : token);
}
