use crate::term::BufWrite as _;
use alloc::{string::String, vec::Vec};

#[derive(Clone, Debug)]
pub struct Grid {
    size: Size,
    pos: Pos,
    saved_pos: Pos,
    rows: Vec<crate::row::Row>,
    scroll_top: u16,
    scroll_bottom: u16,
    origin_mode: bool,
    saved_origin_mode: bool,
    scrollback: Option<ScrollbackState>,
}

#[derive(Clone, Debug)]
struct ScrollbackState {
    // OTTO PATCH 5 (vendor/vt100/README-OTTO.md): scrollback rows are
    // trimmed of trailing default blanks (non-wrapped rows only, see
    // `Row::trim_for_scrollback`) and shared (`Arc`), so a 4000-row history
    // of short lines costs a fraction of `rows × cols × 32 B` and cloning the
    // screen for a snapshot is refcount bumps, not a deep copy.
    rows: alloc::collections::VecDeque<alloc::sync::Arc<crate::row::Row>>,
    capacity: usize,
    offset: usize,
    /// The number of rows of scrollback there *would* be if the scrollback
    /// capacity were unlimited.
    unbounded_len: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum Scrollback {
    Disabled,
    Enabled { capacity: usize },
}

impl Grid {
    pub fn new(size: Size, scrollback: Scrollback) -> Self {
        let scrollback = match scrollback {
            Scrollback::Disabled => None,
            Scrollback::Enabled { capacity } => Some(ScrollbackState {
                rows: alloc::collections::VecDeque::new(),
                capacity,
                offset: 0,
                unbounded_len: 0,
            }),
        };
        Self {
            size,
            pos: Pos::default(),
            saved_pos: Pos::default(),
            rows: Vec::new(),
            scroll_top: 0,
            scroll_bottom: size.rows() - 1,
            origin_mode: false,
            saved_origin_mode: false,
            scrollback,
        }
    }

    pub fn allocate_rows(&mut self) {
        if self.rows.is_empty() {
            self.rows.resize_with(usize::from(self.size.rows()), || {
                crate::row::Row::new(self.size.cols())
            });
        }
    }

    pub fn clear(&mut self) {
        self.pos = Pos::default();
        self.saved_pos = Pos::default();
        for row in self.drawing_rows_mut() {
            row.reset();
        }
        self.scroll_top = 0;
        self.scroll_bottom = self.size.rows() - 1;
        self.origin_mode = false;
        self.saved_origin_mode = false;
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn set_size<F>(&mut self, size: Size, on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        // OTTO PATCH 3 (vendor/vt100/README-OTTO.md): scrollback-bearing
        // grids (the primary screen) REFLOW on resize the way xterm.js /
        // ghostty / tmux do, instead of upstream's truncate-and-pad on width
        // changes. Truncation made every resize destructive: content was cut
        // at the new width, and inline TUIs (claude/codex) — whose repaints
        // assume standard reflow semantics — left duplicate/stale fragments
        // because this emulator's rows no longer matched what a real terminal
        // would hold. The alternate screen (no scrollback) keeps upstream
        // behavior: real terminals don't reflow the alt buffer either, and
        // full-screen TUIs repaint it from scratch on SIGWINCH. Intercepted
        // BEFORE upstream's same-size early return so a same-size call still
        // resets the scroll region, as the 0.16-based fork did.
        if self.scrollback.as_ref().is_some_and(|s| s.capacity > 0) {
            self.set_size_reflow(size, on_row);
            return;
        }

        if size == self.size {
            return;
        }

        // xterm always resets the scroll region and scrollback offset when the
        // screen is resized.
        self.scroll_top = 0;
        self.scroll_bottom = self.size.rows() - 1;
        if let Some(scrollback) = &mut self.scrollback {
            scrollback.offset = 0;
        }

        let new_row = || crate::row::Row::new(size.cols());
        let diff = self.size.rows().abs_diff(size.rows());
        // `rows` might be empty if this is the alternate screen and the rows
        // haven't been allocated (Self::allocate_rows) yet.
        let is_empty = self.rows.is_empty();
        let pos_diff = if is_empty {
            0
        } else if size.rows() < self.size.rows() {
            let num_excess_bottom = self.size.rows() - self.pos.row - 1;
            let num_pushed = diff.saturating_sub(num_excess_bottom);
            self.scroll_up(num_pushed, on_row);
            self.rows.truncate(size.rows().into());
            num_pushed
        } else if let Some(scrollback) = &mut self.scrollback {
            let num_pulled = u16::try_from(scrollback.unbounded_len)
                .unwrap_or(u16::MAX)
                .min(diff);
            // Number of rows actually pulled from scrollback.
            let num_pulled_scrollback =
                scrollback.rows.len().min(num_pulled.into());
            // Number of blank rows inserted at the top, because our scrollback
            // buffer isn't as large as the theoretical amount of scrollback
            // an unbounded terminal would have.
            let num_pulled_blank =
                usize::from(num_pulled) - num_pulled_scrollback;
            let pulled = core::iter::repeat_with(new_row)
                .take(num_pulled_blank)
                .chain(
                    scrollback
                        .rows
                        .drain(
                            scrollback.rows.len() - num_pulled_scrollback..,
                        )
                        // OTTO PATCH 5: rows are shared in scrollback.
                        .map(unshare_row),
                );
            self.rows.splice(0..0, pulled);
            self.rows.resize_with(size.rows().into(), new_row);
            scrollback.unbounded_len -= usize::from(num_pulled);
            num_pulled
        } else {
            self.rows.resize_with(size.rows().into(), new_row);
            0
        };

        if let Some(row) = self.rows.last_mut() {
            // The last row is maintained to always be a valid row
            row.wrap(false);
        }
        for row in &mut self.rows {
            row.resize(size.cols(), crate::Cell::new());
        }

        // Maintain the cursor position relative to the bottom-left corner of
        // the screen.
        if size.rows() < self.size.rows() {
            self.pos.row = self.pos.row.saturating_sub(pos_diff);
            self.saved_pos.row = self
                .saved_pos
                .row
                .saturating_sub(pos_diff)
                .min(size.rows() - 1);
        } else {
            self.pos.row += pos_diff;
            self.saved_pos.row += pos_diff;
        }

        self.pos.col = self.pos.col.min(size.cols() - 1);
        self.saved_pos.col = self.saved_pos.col.min(size.cols() - 1);
        self.scroll_bottom = size.rows() - 1;
        self.size = size;

        if !is_empty {
            debug_assert_eq!(self.rows.len(), usize::from(self.size.rows()));
        }
        debug_assert!(self.pos.row < self.size.rows());
        debug_assert!(self.pos.col < self.size.cols());
        debug_assert!(self.saved_pos.row < self.size.rows());
        debug_assert!(self.saved_pos.col < self.size.cols());
    }

    // OTTO PATCH 3: reflowing resize for the primary grid. Rebuilds
    // recent scrollback + visible rows as LOGICAL LINES re-split at the new
    // width, keeps the cursor attached to its logical position, and
    // bottom-anchors the viewport (shell prompts live at the bottom). See
    // set_size above. `on_row` sees every row pushed off the top of
    // scrollback (upstream's `Callbacks::on_scroll` contract).
    fn set_size_reflow<F>(&mut self, size: Size, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if size.cols != self.size.cols {
            self.rewrap(size, 0, &mut on_row);
        } else if size.rows != self.size.rows {
            // Height-only change, bottom-anchored like xterm: shrinking first
            // drops blank padding rows below the cursor, then pushes top rows
            // into scrollback; growing pulls rows back out of scrollback,
            // then adds blank rows at the bottom once scrollback is empty.
            let want = usize::from(size.rows());
            if want > self.rows.len() {
                // OTTO PATCH 7: deep untouched scrollback rows may still hold
                // cells from a wider grid; if height growth reaches into
                // them, reflow just that pulled suffix first so no grid row
                // ever exceeds `size.cols()`.
                let need = want - self.rows.len();
                let needs_rewrap =
                    self.scrollback.as_ref().is_some_and(|sb| {
                        let start = sb.rows.len().saturating_sub(need);
                        sb.rows
                            .iter()
                            .skip(start)
                            .any(|r| r.cols() > size.cols())
                    });
                if needs_rewrap {
                    self.rewrap(size, need, &mut on_row);
                }
            }
            while self.rows.len() > want {
                let cursor_on_last =
                    usize::from(self.pos.row) + 1 >= self.rows.len();
                if !cursor_on_last
                    && self.rows.last().is_some_and(crate::row::Row::is_blank)
                {
                    self.rows.pop();
                } else {
                    let row = self.rows.remove(0);
                    self.push_scrollback(row, &mut on_row);
                    self.pos.row = self.pos.row.saturating_sub(1);
                }
            }
            while self.rows.len() < want {
                let pulled =
                    self.scrollback.as_mut().and_then(|scrollback| {
                        let row = scrollback.rows.pop_back()?;
                        scrollback.unbounded_len =
                            scrollback.unbounded_len.saturating_sub(1);
                        Some(row)
                    });
                if let Some(row) = pulled {
                    // Trimmed in scrollback: back on the grid it must be
                    // full width again (writes index cells by column).
                    let mut row = unshare_row(row);
                    row.pad_to(size.cols());
                    self.rows.insert(0, row);
                    self.pos.row = self.pos.row.saturating_add(1);
                } else {
                    self.rows.push(crate::row::Row::new(size.cols()));
                }
            }
        }

        self.size = size;
        // A resize always resets the scroll region to the full screen (what
        // xterm does; TUIs re-establish their regions on the next frame) and,
        // like upstream 0.18, returns the scrollback view to the live screen
        // — reflow renumbers every row, so an old offset is meaningless.
        self.scroll_top = 0;
        self.scroll_bottom = size.rows() - 1;
        if let Some(scrollback) = &mut self.scrollback {
            scrollback.offset = 0;
        }
        self.row_clamp_top(false);
        self.row_clamp_bottom(false);
        self.col_clamp();
        self.saved_pos.row = self.saved_pos.row.min(size.rows() - 1);
        self.saved_pos.col = self.saved_pos.col.min(size.cols() - 1);
    }

    // OTTO PATCH 3 + 7: re-wrap the visible viewport plus a bounded recent
    // scrollback tail (`LIVE_REWRAP_SCROLLBACK_ROWS`, expanded backward to a
    // logical line boundary) at `size.cols`. Deeper scrollback rows stay
    // untouched as shared `Arc<Row>`s instead of draining/cloning all 4,000
    // rows (~600k cells / ~19 MiB) under the parser mutex on every width
    // change — `Screen::scrollback_rows_formatted` already emits every row at
    // its full stored width and joins soft-wrapped rows into width-independent
    // logical lines.
    fn rewrap<F>(
        &mut self,
        size: Size,
        min_scrollback_tail: usize,
        on_row: &mut F,
    ) where
        F: FnMut(&crate::row::Row),
    {
        const LIVE_REWRAP_SCROLLBACK_ROWS: usize = 200;

        let new_cols = usize::from(size.cols());
        let vis = usize::from(size.rows());
        let Some(scrollback) = self.scrollback.as_mut() else {
            return;
        };
        let capacity = scrollback.capacity;

        let tail_budget = LIVE_REWRAP_SCROLLBACK_ROWS
            .max(min_scrollback_tail)
            .max(vis);
        let mut keep_prefix =
            scrollback.rows.len().saturating_sub(tail_budget);
        // Never split in the middle of a soft-wrapped logical line.
        while keep_prefix > 0 && scrollback.rows[keep_prefix - 1].wrapped() {
            keep_prefix -= 1;
        }
        let tail_len = scrollback.rows.len() - keep_prefix;

        // Cursor as (row index within the drained tail + visible rows, col).
        let cur_abs = tail_len + usize::from(self.pos.row);
        let cur_col = usize::from(self.pos.col);
        let total_rows = tail_len + self.rows.len();

        let (mut seq, mut cur_new) = rewrap_rows(
            scrollback
                .rows
                .drain(keep_prefix..)
                .map(unshare_row)
                .chain(self.rows.drain(..)),
            total_rows,
            new_cols,
            Some((cur_abs, cur_col)),
        );

        // Extreme widening (e.g. heavily wrapped narrow tail collapsing below
        // `vis` rows): pull additional logical-line-aligned chunks from the
        // untouched scrollback prefix so the viewport stays bottom-anchored
        // without blank padding while history still exists above it.
        while seq.len() < vis && !scrollback.rows.is_empty() {
            let chunk =
                vis.saturating_mul(4).max(LIVE_REWRAP_SCROLLBACK_ROWS);
            let mut prefix = scrollback.rows.len().saturating_sub(chunk);
            while prefix > 0 && scrollback.rows[prefix - 1].wrapped() {
                prefix -= 1;
            }
            let count = scrollback.rows.len() - prefix;
            let (mut extra, _) = rewrap_rows(
                scrollback.rows.drain(prefix..).map(unshare_row),
                count,
                new_cols,
                None,
            );
            let shift = extra.len();
            if let Some((row, _)) = cur_new.as_mut() {
                *row += shift;
            }
            extra.append(&mut seq);
            seq = extra;
        }

        // 3. Bottom-anchor the viewport, keeping the cursor on screen, and
        //    spill everything above into scrollback (oldest dropped at cap).
        //    Only visible rows are padded to `size.cols()` below — historical
        //    scrollback rows stay trimmed (`scrollback_row` ensures at least 1
        //    cell so row formatters never index an empty slice), avoiding a
        //    ~25 MiB transient padding allocation across 4000 history rows on
        //    every width resize.
        let (cur_row_abs, cur_col_new) =
            cur_new.unwrap_or_else(|| (seq.len().saturating_sub(1), 0));
        let mut start = seq.len().saturating_sub(vis);
        if cur_row_abs < start {
            start = cur_row_abs;
        }
        seq.truncate((start + vis).min(seq.len().max(start + 1)));
        let mut visible: Vec<crate::row::Row> =
            seq.split_off(start.min(seq.len()));

        let total_sb = scrollback.rows.len() + seq.len();
        let overflow = total_sb.saturating_sub(capacity);
        let drop_prefix = overflow.min(scrollback.rows.len());
        for row in scrollback.rows.drain(0..drop_prefix) {
            on_row(&row);
        }
        let drop_seq = overflow - drop_prefix;
        for row in &seq[..drop_seq] {
            on_row(row);
        }
        scrollback.unbounded_len = total_sb;
        scrollback
            .rows
            .extend(seq.into_iter().skip(drop_seq).map(scrollback_row));
        for row in &mut visible {
            row.pad_to(size.cols());
        }
        while visible.len() < vis {
            visible.push(crate::row::Row::new(size.cols()));
        }
        self.rows = visible;

        self.pos.row = u16::try_from(cur_row_abs.saturating_sub(start))
            .unwrap_or(u16::MAX)
            .min(size.rows() - 1);
        self.pos.col = cur_col_new.min(size.cols() - 1);
    }

    pub fn pos(&self) -> Pos {
        self.pos
    }

    pub fn set_pos(&mut self, mut pos: Pos) {
        if self.origin_mode {
            pos.row = pos.row.saturating_add(self.scroll_top);
        }
        self.pos = pos;
        self.row_clamp_top(self.origin_mode);
        self.row_clamp_bottom(self.origin_mode);
        self.col_clamp();
    }

    pub fn save_cursor(&mut self) {
        self.saved_pos = self.pos;
        self.saved_origin_mode = self.origin_mode;
    }

    pub fn restore_cursor(&mut self) {
        self.pos = self.saved_pos;
        self.origin_mode = self.saved_origin_mode;
    }

    pub fn visible_rows(&self) -> impl Iterator<Item = &crate::row::Row> {
        self.scrollback
            .as_ref()
            .map(|s| {
                s.rows
                    .iter()
                    .skip(s.rows.len() - s.offset)
                    .map(|row| &**row)
            })
            .into_iter()
            .flatten()
            .chain(&self.rows)
            .take(self.rows.len())
    }

    pub fn drawing_rows(&self) -> impl Iterator<Item = &crate::row::Row> {
        self.rows.iter()
    }

    pub fn drawing_rows_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut crate::row::Row> {
        self.rows.iter_mut()
    }

    pub fn visible_row(&self, row: u16) -> Option<&crate::row::Row> {
        self.visible_rows().nth(usize::from(row))
    }

    pub fn drawing_row(&self, row: u16) -> Option<&crate::row::Row> {
        self.drawing_rows().nth(usize::from(row))
    }

    pub fn drawing_row_mut(
        &mut self,
        row: u16,
    ) -> Option<&mut crate::row::Row> {
        self.drawing_rows_mut().nth(usize::from(row))
    }

    pub fn current_row_mut(&mut self) -> &mut crate::row::Row {
        self.drawing_row_mut(self.pos.row)
            // we assume self.pos.row is always valid
            .unwrap()
    }

    pub fn visible_cell(&self, pos: Pos) -> Option<&crate::Cell> {
        self.visible_row(pos.row).and_then(|r| r.get(pos.col))
    }

    pub fn drawing_cell(&self, pos: Pos) -> Option<&crate::Cell> {
        self.drawing_row(pos.row).and_then(|r| r.get(pos.col))
    }

    pub fn drawing_cell_mut(&mut self, pos: Pos) -> Option<&mut crate::Cell> {
        self.drawing_row_mut(pos.row)
            .and_then(|r| r.get_mut(pos.col))
    }

    pub fn scrollback_capacity(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.capacity)
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.rows.len())
    }

    pub fn scrollback(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.offset)
    }

    // OTTO PATCH 2 (vendor/vt100/README-OTTO.md): read-only view of the
    // retained scrollback rows (oldest → newest). Each keeps the width and
    // soft-wrap flag it was stored with — the basis for full-width,
    // reflowable history replay in `Screen::scrollback_rows_formatted`.
    pub(crate) fn scrollback_rows(
        &self,
    ) -> impl Iterator<Item = &crate::row::Row> {
        self.scrollback
            .as_ref()
            .into_iter()
            .flat_map(|s| s.rows.iter().map(|row| &**row))
    }

    // OTTO PATCH 5: change the retention cap at runtime (an unviewed
    // terminal keeps a shallower history, see otto-pty). Lowering it drops
    // the oldest rows now; raising it lets history grow again from here.
    pub fn set_scrollback_capacity(&mut self, capacity: usize) {
        let Some(scrollback) = &mut self.scrollback else {
            // The alternate screen never keeps scrollback.
            return;
        };
        if scrollback.capacity == 0 {
            return;
        }
        scrollback.capacity = capacity.max(1);
        while scrollback.rows.len() > scrollback.capacity {
            scrollback.rows.pop_front();
        }
        scrollback.rows.shrink_to_fit();
        scrollback.offset = scrollback.offset.min(scrollback.rows.len());
    }

    // OTTO PATCH 5: retained scrollback rows and their total cell count
    // (memory accounting / budgets in otto-pty).
    pub fn scrollback_stats(&self) -> (usize, usize) {
        self.scrollback.as_ref().map_or((0, 0), |s| {
            let cells = s.rows.iter().map(|r| usize::from(r.cols())).sum();
            (s.rows.len(), cells)
        })
    }

    // OTTO PATCH 5: move a row into scrollback — trimmed + shared (see the
    // `rows` field) — evicting the oldest past the cap through `on_row`.
    fn push_scrollback<F>(&mut self, row: crate::row::Row, on_row: &mut F)
    where
        F: FnMut(&crate::row::Row),
    {
        let Some(scrollback) = &mut self.scrollback else {
            return;
        };
        scrollback.rows.push_back(scrollback_row(row));
        scrollback.unbounded_len = scrollback.unbounded_len.saturating_add(1);
        while scrollback.rows.len() > scrollback.capacity {
            if let Some(evicted) = scrollback.rows.pop_front() {
                on_row(&evicted);
            }
        }
    }

    /// Ensures every visible row of scrollback is at least the width of the
    /// screen.
    fn grow_visible_scrollback(scrollback: &mut ScrollbackState, size: Size) {
        if scrollback.offset == 0 {
            return;
        }
        let scrollback_len = scrollback.rows.len();
        scrollback
            .rows
            .iter_mut()
            .skip(scrollback_len - scrollback.offset)
            .take(size.rows().into())
            .for_each(|row| {
                // OTTO PATCH 5: rows are shared; only unshare (clone) a row
                // that actually needs to grow.
                if row.cols() < size.cols() {
                    alloc::sync::Arc::make_mut(row)
                        .grow(size.cols(), crate::cell::Cell::new());
                }
            });
    }

    pub fn set_scrollback(&mut self, rows: usize) {
        let Some(scrollback) = &mut self.scrollback else {
            return;
        };
        scrollback.offset = rows.min(scrollback.rows.len());
        Self::grow_visible_scrollback(scrollback, self.size);
    }

    pub fn write_contents(&self, contents: &mut String) {
        let mut wrapping = false;
        for row in self.visible_rows() {
            row.write_contents(contents, 0, self.size.cols(), wrapping);
            if !row.wrapped() {
                contents.push('\n');
            }
            wrapping = row.wrapped();
        }

        while contents.ends_with('\n') {
            contents.truncate(contents.len() - 1);
        }
    }

    pub fn write_contents_formatted(
        &self,
        contents: &mut String,
    ) -> crate::attrs::Attrs {
        crate::term::ClearAttrs.write_buf(contents);
        crate::term::ClearScreen.write_buf(contents);

        let mut prev_attrs = crate::attrs::Attrs::default();
        let mut prev_pos = Pos::default();
        let mut wrapping = false;

        for (i, row) in self.visible_rows().enumerate() {
            // we limit the number of cols to a u16 (see Size), so
            // visible_rows() can never return more rows than will fit
            let i = i.try_into().unwrap();
            let (new_pos, new_attrs) = row.write_contents_formatted(
                contents,
                0,
                self.size.cols(),
                i,
                wrapping,
                Some(prev_pos),
                Some(prev_attrs),
            );
            prev_pos = new_pos;
            prev_attrs = new_attrs;
            wrapping = row.wrapped();
        }

        self.write_cursor_position_formatted(
            contents,
            Some(prev_pos),
            Some(prev_attrs),
        );

        prev_attrs
    }

    pub fn write_contents_formatted_basic(
        &self,
        writer: &mut impl alloc::fmt::Write,
        range: crate::capture::BasicFormattedCaptureRange<'_>,
    ) -> alloc::fmt::Result {
        fn write<'a>(
            rows: impl Iterator<Item = &'a crate::row::Row>,
            writer: &mut impl alloc::fmt::Write,
            state: &mut crate::capture::BasicFormattedCaptureState,
        ) -> alloc::fmt::Result {
            rows.map(crate::capture::RowContents)
                .try_for_each(|row| row.write_formatted_basic(writer, state))
        }
        match range {
            crate::capture::BasicFormattedCaptureRange::Full(state) => {
                if let Some(scrollback) = &self.scrollback {
                    write(
                        scrollback.rows.iter().map(|row| &**row),
                        writer,
                        state,
                    )?;
                }
                write(self.rows.iter(), writer, state)
            }
            crate::capture::BasicFormattedCaptureRange::Visible => write(
                self.visible_rows(),
                writer,
                &mut crate::capture::BasicFormattedCaptureState::new(),
            ),
        }
    }

    pub fn write_contents_diff(
        &self,
        contents: &mut String,
        prev: &Self,
        mut prev_attrs: crate::attrs::Attrs,
    ) -> crate::attrs::Attrs {
        let mut prev_pos = prev.pos;
        let mut wrapping = false;
        let mut prev_wrapping = false;
        for (i, (row, prev_row)) in
            self.visible_rows().zip(prev.visible_rows()).enumerate()
        {
            // we limit the number of cols to a u16 (see Size), so
            // visible_rows() can never return more rows than will fit
            let i = i.try_into().unwrap();
            let (new_pos, new_attrs) = row.write_contents_diff(
                contents,
                prev_row,
                0,
                self.size.cols(),
                i,
                wrapping,
                prev_wrapping,
                prev_pos,
                prev_attrs,
            );
            prev_pos = new_pos;
            prev_attrs = new_attrs;
            wrapping = row.wrapped();
            prev_wrapping = prev_row.wrapped();
        }

        self.write_cursor_position_formatted(
            contents,
            Some(prev_pos),
            Some(prev_attrs),
        );

        prev_attrs
    }

    pub fn write_cursor_position_formatted(
        &self,
        contents: &mut String,
        prev_pos: Option<Pos>,
        prev_attrs: Option<crate::attrs::Attrs>,
    ) {
        let prev_attrs = prev_attrs.unwrap_or_default();
        // writing a character to the last column of a row doesn't wrap the
        // cursor immediately - it waits until the next character is actually
        // drawn. it is only possible for the cursor to have this kind of
        // position after drawing a character though, so if we end in this
        // position, we need to redraw the character at the end of the row.
        if prev_pos != Some(self.pos) && self.pos.col >= self.size.cols() {
            let mut pos = Pos {
                row: self.pos.row,
                col: self.size.cols() - 1,
            };
            if self
                .drawing_cell(pos)
                // we assume self.pos.row is always valid, and self.size.cols
                // - 1 is always a valid column
                .unwrap()
                .is_wide_continuation()
            {
                pos.col = self.size.cols() - 2;
            }
            let cell =
                // we assume self.pos.row is always valid, and self.size.cols
                // - 2 must be a valid column because self.size.cols - 1 is
                // always valid and we just checked that the cell at
                // self.size.cols - 1 is a wide continuation character, which
                // means that the first half of the wide character must be
                // before it
                self.drawing_cell(pos).unwrap();
            if cell.has_contents() {
                if let Some(prev_pos) = prev_pos {
                    crate::term::MoveFromTo::new(prev_pos, pos)
                        .write_buf(contents);
                } else {
                    crate::term::MoveTo::new(pos).write_buf(contents);
                }
                cell.attrs().write_escape_code_diff(contents, &prev_attrs);
                contents.push_str(cell.contents());
                prev_attrs.write_escape_code_diff(contents, cell.attrs());
            } else {
                // if the cell doesn't have contents, we can't have gotten
                // here by drawing a character in the last column. this means
                // that as far as i'm aware, we have to have reached here from
                // a newline when we were already after the end of an earlier
                // row. in the case where we are already after the end of an
                // earlier row, we can just write a few newlines, otherwise we
                // also need to do the same as above to get ourselves to after
                // the end of a row.
                let mut found = false;
                for i in (0..self.pos.row).rev() {
                    pos.row = i;
                    pos.col = self.size.cols() - 1;
                    if self
                        .drawing_cell(pos)
                        // i is always less than self.pos.row, which we assume
                        // to be always valid, so it must also be valid.
                        // self.size.cols - 1 is always a valid col.
                        .unwrap()
                        .is_wide_continuation()
                    {
                        pos.col = self.size.cols() - 2;
                    }
                    let cell = self
                        .drawing_cell(pos)
                        // i is always less than self.pos.row, which we assume
                        // to be always valid, so it must also be valid.
                        // self.size.cols - 2 is valid because self.size.cols
                        // - 1 is always valid, and col gets set to
                        // self.size.cols - 2 when the cell at self.size.cols
                        // - 1 is a wide continuation character, meaning that
                        // the first half of the wide character must be before
                        // it
                        .unwrap();
                    if cell.has_contents() {
                        if let Some(prev_pos) = prev_pos {
                            if prev_pos.row != i
                                || prev_pos.col < self.size.cols()
                            {
                                crate::term::MoveFromTo::new(prev_pos, pos)
                                    .write_buf(contents);
                                cell.attrs().write_escape_code_diff(
                                    contents,
                                    &prev_attrs,
                                );
                                contents.push_str(cell.contents());
                                prev_attrs.write_escape_code_diff(
                                    contents,
                                    cell.attrs(),
                                );
                            }
                        } else {
                            crate::term::MoveTo::new(pos).write_buf(contents);
                            cell.attrs().write_escape_code_diff(
                                contents,
                                &prev_attrs,
                            );
                            contents.push_str(cell.contents());
                            prev_attrs.write_escape_code_diff(
                                contents,
                                cell.attrs(),
                            );
                        }
                        for _ in 0..(self.pos.row - i) {
                            contents.push('\n');
                        }
                        found = true;
                        break;
                    }
                }

                // this can happen if you get the cursor off the end of a row,
                // and then do something to clear the end of the current row
                // without moving the cursor (IL, DL, ED, EL, etc). we know
                // there can't be something in the last column because we
                // would have caught that above, so it should be safe to
                // overwrite it.
                if !found {
                    pos = Pos {
                        row: self.pos.row,
                        col: self.size.cols() - 1,
                    };
                    if let Some(prev_pos) = prev_pos {
                        crate::term::MoveFromTo::new(prev_pos, pos)
                            .write_buf(contents);
                    } else {
                        crate::term::MoveTo::new(pos).write_buf(contents);
                    }
                    contents.push(' ');
                    // we know that the cell has no contents, but it still may
                    // have drawing attributes (background color, etc)
                    let end_cell = self
                        .drawing_cell(pos)
                        // we assume self.pos.row is always valid, and
                        // self.size.cols - 1 is always a valid column
                        .unwrap();
                    end_cell
                        .attrs()
                        .write_escape_code_diff(contents, &prev_attrs);
                    crate::term::SaveCursor.write_buf(contents);
                    crate::term::Backspace.write_buf(contents);
                    crate::term::EraseChar::new(1).write_buf(contents);
                    crate::term::RestoreCursor.write_buf(contents);
                    prev_attrs
                        .write_escape_code_diff(contents, end_cell.attrs());
                }
            }
        } else if let Some(prev_pos) = prev_pos {
            crate::term::MoveFromTo::new(prev_pos, self.pos)
                .write_buf(contents);
        } else {
            crate::term::MoveTo::new(self.pos).write_buf(contents);
        }
    }

    pub fn erase_all(&mut self, attrs: crate::attrs::Attrs) {
        for row in self.drawing_rows_mut() {
            row.clear(attrs);
        }
    }

    pub fn erase_all_forward(&mut self, attrs: crate::attrs::Attrs) {
        let pos = self.pos;
        for row in self.drawing_rows_mut().skip(usize::from(pos.row) + 1) {
            row.clear(attrs);
        }

        self.erase_row_forward(attrs);
    }

    pub fn erase_all_backward(&mut self, attrs: crate::attrs::Attrs) {
        let pos = self.pos;
        for row in self.drawing_rows_mut().take(usize::from(pos.row)) {
            row.clear(attrs);
        }

        self.erase_row_backward(attrs);
    }

    pub fn erase_all_scrollback<F>(&mut self, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if let Some(scrollback) = &mut self.scrollback {
            for row in scrollback.rows.drain(..) {
                on_row(&row);
            }
            scrollback.unbounded_len = 0;
            scrollback.offset = 0;
        }
    }

    pub fn erase_row(&mut self, attrs: crate::attrs::Attrs) {
        self.current_row_mut().clear(attrs);
    }

    pub fn erase_row_forward(&mut self, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        let row = self.current_row_mut();
        for col in pos.col..size.cols() {
            row.erase(col, attrs);
        }
    }

    pub fn erase_row_backward(&mut self, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        let row = self.current_row_mut();
        for col in 0..=pos.col.min(size.cols() - 1) {
            row.erase(col, attrs);
        }
    }

    pub fn insert_cells(&mut self, count: u16) {
        let pos = self.pos;
        let row = self.current_row_mut();
        row.insert(pos.col, count);
    }

    pub fn delete_cells(&mut self, count: u16) {
        let size = self.size;
        let pos = self.pos;
        let row = self.current_row_mut();
        row.remove(pos.col..pos.col.saturating_add(count).min(size.cols()));
    }

    pub fn erase_cells(&mut self, count: u16, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        let row = self.current_row_mut();
        for col in pos.col..((pos.col.saturating_add(count)).min(size.cols()))
        {
            row.erase(col, attrs);
        }
    }

    pub fn insert_lines(&mut self, count: u16) {
        if count == 0 {
            return;
        }
        if !(self.scroll_top..=self.scroll_bottom).contains(&self.pos.row) {
            return;
        }
        let between = &mut self.rows
            [usize::from(self.pos.row)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let num_removed = usize::from(count).min(num_between);
        between.rotate_right(num_removed);
        for row in &mut between[..num_removed] {
            row.reset();
        }
        // self.scroll_bottom is maintained to always be a valid row
        self.rows[usize::from(self.scroll_bottom)].wrap(false);
    }

    pub fn delete_lines(&mut self, count: u16) {
        if !(self.scroll_top..=self.scroll_bottom).contains(&self.pos.row) {
            return;
        }
        let between = &mut self.rows
            [usize::from(self.pos.row)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let num_removed = usize::from(count).min(num_between);
        for row in &mut between[..num_removed] {
            row.reset();
        }
        between.rotate_left(num_removed);
    }

    pub fn scroll_up<F>(&mut self, count: u16, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        // This can be true even when `self.scrollback` is `None`; it controls
        // whether we call the `on_row` callback.
        let scrollback_enabled = self.scroll_top == 0;
        let between = &mut self.rows
            [usize::from(self.scroll_top)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let count = usize::from(count).min(num_between);

        // Number of to-be-removed rows.
        let num_removed = count.min(num_between);
        let new_row = || crate::row::Row::new(self.size.cols());

        if let Some(scrollback) =
            self.scrollback.as_mut().filter(|_| scrollback_enabled)
        {
            scrollback.unbounded_len =
                scrollback.unbounded_len.saturating_add(num_removed);

            // Number of rows that will be pushed to the scrollback.
            let num_pushed = count.min(scrollback.capacity);

            // Scrollback length is capped at `scrollback.capacity`. These rows
            // will be lost, so just remove them now to avoid allocating.
            let scrollback_overflow = (scrollback.rows.len() + num_pushed)
                .saturating_sub(scrollback.capacity);
            for row in scrollback.rows.drain(0..scrollback_overflow) {
                on_row(&row);
            }

            // Number of rows that will simply be reset rather than pushed to
            // the scrollback.
            let num_reset = num_removed - num_pushed;

            for row in &mut between[..num_reset] {
                on_row(row);
                row.reset();
            }

            scrollback.rows.extend(
                // OTTO PATCH 5: `scrollback_row` trims only NON-wrapped rows
                // (upstream `trim` also cut wrapped rows, losing in-line
                // blank positions reflow needs) and shares the row.
                between[num_reset..num_removed].iter_mut().map(|row| {
                    scrollback_row(core::mem::replace(row, new_row()))
                }),
            );

            if scrollback.offset > 0 {
                scrollback.offset = scrollback
                    .offset
                    .saturating_add(count)
                    .min(scrollback.rows.len());
                Self::grow_visible_scrollback(scrollback, self.size);
            }
        } else {
            for row in &mut between[..num_removed] {
                if scrollback_enabled {
                    on_row(row);
                }
                row.reset();
            }
        }

        // Finally, rotate the rows so the "removed" ones (which have now been
        // reset to empty) are at the bottom.
        between.rotate_left(num_removed);
    }

    pub fn scroll_down(&mut self, count: u16) {
        if count == 0 {
            return;
        }
        let between = &mut self.rows
            [usize::from(self.scroll_top)..=usize::from(self.scroll_bottom)];
        let num_between = between.len();
        let num_removed = usize::from(count).min(num_between);
        between.rotate_right(num_removed);
        for row in &mut between[..num_removed] {
            row.reset();
        }
        // self.scroll_bottom is maintained to always be a valid row
        self.rows[usize::from(self.scroll_bottom)].wrap(false);
    }

    pub fn set_scroll_region(&mut self, top: u16, bottom: u16) {
        let bottom = bottom.min(self.size().rows() - 1);
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = self.size().rows() - 1;
        }
        self.pos.row = self.scroll_top;
        self.pos.col = 0;
    }

    fn in_scroll_region(&self) -> bool {
        self.pos.row >= self.scroll_top && self.pos.row <= self.scroll_bottom
    }

    pub fn set_origin_mode(&mut self, mode: bool) {
        self.origin_mode = mode;
        self.set_pos(Pos { row: 0, col: 0 });
    }

    pub fn row_inc_clamp(&mut self, count: u16) {
        let in_scroll_region = self.in_scroll_region();
        self.pos.row = self.pos.row.saturating_add(count);
        self.row_clamp_bottom(in_scroll_region);
    }

    pub fn row_inc_scroll<F>(&mut self, count: u16, on_row: F) -> u16
    where
        F: FnMut(&crate::row::Row),
    {
        let in_scroll_region = self.in_scroll_region();
        self.pos.row = self.pos.row.saturating_add(count);
        let lines = self.row_clamp_bottom(in_scroll_region);
        if in_scroll_region {
            self.scroll_up(lines, on_row);
            lines
        } else {
            0
        }
    }

    pub fn row_dec_clamp(&mut self, count: u16) {
        let in_scroll_region = self.in_scroll_region();
        self.pos.row = self.pos.row.saturating_sub(count);
        self.row_clamp_top(in_scroll_region);
    }

    pub fn row_dec_scroll(&mut self, count: u16) {
        let in_scroll_region = self.in_scroll_region();
        // need to account for clamping by both row_clamp_top and by
        // saturating_sub
        let extra_lines = count.saturating_sub(self.pos.row);
        self.pos.row = self.pos.row.saturating_sub(count);
        let lines = self.row_clamp_top(in_scroll_region);
        self.scroll_down(lines + extra_lines);
    }

    pub fn row_set(&mut self, i: u16) {
        self.pos.row = i;
        self.row_clamp();
    }

    pub fn col_inc(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_add(count);
    }

    pub fn col_inc_clamp(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_add(count);
        self.col_clamp();
    }

    pub fn col_dec(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_sub(count);
    }

    pub fn col_tab(&mut self) {
        self.pos.col -= self.pos.col % 8;
        self.pos.col = self.pos.col.saturating_add(8);
        self.col_clamp();
    }

    pub fn col_btab(&mut self) {
        let col = self.pos.col.min(self.size.cols().saturating_sub(1));
        self.pos.col = col.saturating_sub(1) & !7;
    }

    pub fn col_set(&mut self, i: u16) {
        self.pos.col = i;
        self.col_clamp();
    }

    pub fn col_wrap<F>(&mut self, width: u16, wrap: bool, on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if self.pos.col <= self.size.cols() - width {
            // we haven't reached the end of the row yet
            return;
        }

        let mut prev_pos = self.pos;
        self.pos.col = 0;
        let scrolled = self.row_inc_scroll(1, on_row);
        if prev_pos.row == 0 && scrolled > 0 {
            // we're trying to scroll but we're already at the top of the
            // grid - this can happen when the grid height is set to 1. in
            // this case, we want to do the scrolling (via row_inc_scroll)
            // but don't want to set the wrap state (since it never makes
            // sense on a 1-height grid).
            return;
        }

        prev_pos.row -= scrolled;
        let new_pos = self.pos;
        self.drawing_row_mut(prev_pos.row)
            // we assume self.pos.row is always valid, and so prev_pos.row
            // must be valid because it is always less than or equal to
            // self.pos.row
            .unwrap()
            .wrap(wrap && prev_pos.row + 1 == new_pos.row);
    }

    fn row_clamp_top(&mut self, limit_to_scroll_region: bool) -> u16 {
        if limit_to_scroll_region && self.pos.row < self.scroll_top {
            let rows = self.scroll_top - self.pos.row;
            self.pos.row = self.scroll_top;
            rows
        } else {
            0
        }
    }

    fn row_clamp_bottom(&mut self, limit_to_scroll_region: bool) -> u16 {
        let bottom = if limit_to_scroll_region {
            self.scroll_bottom
        } else {
            self.size.rows() - 1
        };
        if self.pos.row > bottom {
            let rows = self.pos.row - bottom;
            self.pos.row = bottom;
            rows
        } else {
            0
        }
    }

    fn row_clamp(&mut self) {
        if self.pos.row > self.size.rows() - 1 {
            self.pos.row = self.size.rows() - 1;
        }
    }

    fn col_clamp(&mut self) {
        if self.pos.col > self.size.cols() - 1 {
            self.pos.col = self.size.cols() - 1;
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Size {
    pub rows: core::num::NonZeroU16,
    pub cols: core::num::NonZeroU16,
}

impl Size {
    pub fn rows(self) -> u16 {
        self.rows.get()
    }

    pub fn cols(self) -> u16 {
        self.cols.get()
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Pos {
    pub row: u16,
    pub col: u16,
}

// OTTO PATCH 5: a row entering scrollback sheds its trailing default blanks
// (see `Row::trim_for_scrollback`) and becomes shared. Ensure at least one
// cell so formatters indexing `cells[start]` never panic on blank reflow rows.
fn scrollback_row(
    mut row: crate::row::Row,
) -> alloc::sync::Arc<crate::row::Row> {
    if row.cols() == 0 {
        row.pad_to(1);
    }
    row.trim_for_scrollback();
    alloc::sync::Arc::new(row)
}

// OTTO PATCH 5: take a scrollback row back out (reflow, height growth),
// cloning only if a screen copy (a snapshot capture) still shares it.
fn unshare_row(row: alloc::sync::Arc<crate::row::Row>) -> crate::row::Row {
    alloc::sync::Arc::try_unwrap(row)
        .unwrap_or_else(|shared| (*shared).clone())
}

// OTTO PATCH 3 + 7: concatenate a contiguous logical-line-aligned slice of
// rows into logical lines and re-split them at `new_cols`, optionally tracking
// `(cur_abs, cur_col)` to its new `(row_idx, col)`.
fn rewrap_rows(
    rows: impl Iterator<Item = crate::row::Row>,
    total_rows: usize,
    new_cols: usize,
    cursor_in: Option<(usize, usize)>,
) -> (Vec<crate::row::Row>, Option<(usize, u16)>) {
    // 1. Concatenate rows into logical lines. A row with the wrap flag
    //    continues into the next; only the FINAL row of a line sheds its
    //    trailing default-blank padding (wrapped rows are full by definition,
    //    and their blanks are real content positions).
    let mut lines: Vec<Vec<crate::Cell>> = Vec::with_capacity(total_rows);
    let mut acc: Vec<crate::Cell> = Vec::new();
    let mut cursor: Option<(usize, usize)> = None;
    for (i, row) in rows.enumerate() {
        let wrapped = row.wrapped();
        let take = if wrapped {
            row.into_cells()
        } else {
            let len = row.content_len();
            let mut cells = row.into_cells();
            cells.truncate(len);
            cells
        };
        if let Some((cur_abs, cur_col)) = cursor_in {
            if i == cur_abs {
                cursor = Some((lines.len(), acc.len() + cur_col));
            }
        }
        if !wrapped && acc.is_empty() {
            lines.push(take);
        } else {
            acc.extend(take);
            if !wrapped {
                lines.push(core::mem::take(&mut acc));
            }
        }
    }
    if !acc.is_empty() {
        lines.push(acc);
    }
    if lines.is_empty() && cursor_in.is_some() {
        lines.push(Vec::new());
    }

    // 2. Re-split each logical line at the new width. Wide-char pairs are
    //    atomic: a pair that would straddle the boundary moves whole to the
    //    next row (terminals leave a spacer). Every produced row but the last
    //    carries the wrap flag.
    let mut seq: Vec<crate::row::Row> = Vec::with_capacity(lines.len());
    let mut cur_new: Option<(usize, u16)> = None;
    for (li, cells) in lines.into_iter().enumerate() {
        let cursor_col =
            cursor.and_then(|(cur_li, col)| (cur_li == li).then_some(col));
        let mut start = 0usize;
        loop {
            let mut end = (start + new_cols).min(cells.len());
            if end < cells.len()
                && cells[end].is_wide_continuation()
                && end > start
            {
                end -= 1;
            }
            let last = end >= cells.len();
            if let Some(col_in_line) = cursor_col {
                if cur_new.is_none() && (col_in_line < end || last) {
                    let col = col_in_line
                        .saturating_sub(start)
                        .min(new_cols.saturating_sub(1));
                    cur_new = Some((
                        seq.len(),
                        u16::try_from(col).unwrap_or(u16::MAX),
                    ));
                }
            }
            if start == 0 && last {
                // Single-row non-wrapped line: move `cells` directly with
                // zero allocation or copy.
                seq.push(crate::row::Row::from_cells(cells, false));
                break;
            }
            let mut row_cells = cells[start..end].to_vec();
            if !last && row_cells.len() < new_cols {
                // A wide char straddled the column boundary, leaving a 1-cell
                // spacer on this wrapped row. Keep wrapped rows full width so
                // later reflows preserve column alignment.
                row_cells.resize(new_cols, crate::Cell::new());
            }
            seq.push(crate::row::Row::from_cells(row_cells, !last));
            if last {
                break;
            }
            start = end;
        }
    }
    (seq, cur_new)
}
