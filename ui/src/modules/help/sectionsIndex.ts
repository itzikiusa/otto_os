// Help's guide index, in the page: every guide's title, group, route,
// summary and shortcuts — the rail, the default guide and ⌘K need only that.
// The guide text is one lazy chunk (./sections.ts) fetched when Help opens.
import index from 'virtual:help-guide-index';
import { DEFAULT_GUIDE, type GuideSection } from './guide';
import { buildGuides } from './guideList';

/** Every guide in rail order, without its text (`body` holds only the
 *  Keyboard shortcuts first column). */
export const GUIDE_INDEX: GuideSection[] = buildGuides(index);

export function guideIndexById(id: string | undefined): GuideSection | undefined {
  return id ? GUIDE_INDEX.find((g) => g.id === id) : undefined;
}

/** The guide the page opens on: Getting started, else the first one. */
export const DEFAULT_GUIDE_ID: string = guideIndexById(DEFAULT_GUIDE)?.id ?? GUIDE_INDEX[0]?.id ?? DEFAULT_GUIDE;
