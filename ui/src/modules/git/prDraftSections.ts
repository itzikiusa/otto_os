export interface DraftSection {
  /** Normalized section key (`__preamble__` or lowercased heading text). */
  key: string;
  /** Exact heading line (empty for preamble). */
  heading: string;
  /** Section body markdown (trimmed of leading/trailing blank lines). */
  body: string;
}

function normHeadingKey(heading: string): string {
  return heading.replace(/^#{1,6}\s+/, '').trim().toLowerCase() || '__preamble__';
}

/** Parse a Markdown PR description into ordered heading-delimited sections. */
export function parseMarkdownSections(markdown: string): DraftSection[] {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const sections: DraftSection[] = [];
  let curHeading = '';
  let curLines: string[] = [];
  let inFence = false;

  const flush = (): void => {
    const body = curLines.join('\n').trim();
    if (curHeading !== '' || body !== '') {
      sections.push({
        key: curHeading === '' ? '__preamble__' : normHeadingKey(curHeading),
        heading: curHeading,
        body,
      });
    }
  };

  for (const line of lines) {
    if (/^\s*```/.test(line)) inFence = !inFence;
    if (!inFence && /^#{1,6}\s+\S/.test(line)) {
      flush();
      curHeading = line.trim();
      curLines = [];
    } else {
      curLines.push(line);
    }
  }
  flush();
  return sections;
}

export function renderMarkdownSections(sections: readonly { heading: string; body: string }[]): string {
  const blocks: string[] = [];
  for (const s of sections) {
    const heading = s.heading.trim();
    const body = s.body.trim();
    if (!heading && !body) continue;
    if (heading && body) blocks.push(`${heading}\n${body}`);
    else if (heading) blocks.push(heading);
    else blocks.push(body);
  }
  return blocks.join('\n\n');
}
