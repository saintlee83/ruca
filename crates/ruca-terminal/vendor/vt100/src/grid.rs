use crate::term::BufWrite as _;
use alloc::{string::String, vec::Vec};

/// Takes the cursor past the last column, where the next character wraps.
/// Otherwise only drawing does that, which a cell that was cleared since can't
/// show without a save of the cursor that replaces the program's own. This is a
/// sequence of Ruca's, which other terminals leave out.
const PAST_END: &str = "\x1b[?C";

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
    rows: alloc::collections::VecDeque<crate::row::Row>,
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

    /// The offset into the scrollback stays on the text it shows.
    pub fn set_size<F>(&mut self, size: Size, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        if size == self.size {
            return;
        }

        // xterm always resets the scroll region when the screen is resized.
        self.scroll_top = 0;
        self.scroll_bottom = self.size.rows() - 1;
        if size.cols != self.size.cols {
            self.reflow(size.cols, &mut on_row);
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
            let pulled =
                core::iter::repeat_with(new_row)
                    .take(num_pulled_blank)
                    .chain(scrollback.rows.drain(
                        scrollback.rows.len() - num_pulled_scrollback..,
                    ));
            self.rows.splice(0..0, pulled);
            self.rows.resize_with(size.rows().into(), new_row);
            scrollback.unbounded_len -= usize::from(num_pulled);
            scrollback.offset =
                scrollback.offset.saturating_sub(num_pulled_scrollback);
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
        if let Some(scrollback) = &mut self.scrollback {
            Self::grow_visible_scrollback(scrollback, size);
        }

        if !is_empty {
            debug_assert_eq!(self.rows.len(), usize::from(self.size.rows()));
        }
        debug_assert!(self.pos.row < self.size.rows());
        debug_assert!(self.pos.col < self.size.cols());
        debug_assert!(self.saved_pos.row < self.size.rows());
        debug_assert!(self.saved_pos.col < self.size.cols());
    }

    /// Lays wrapped lines out again at another width, as xterm.js does. The
    /// line of the cursor keeps its rows: a shell draws it again, and counts
    /// on finding it where it was. The alternate screen, which has no
    /// scrollback, belongs to its program and stays as it is.
    fn reflow<F>(&mut self, cols: core::num::NonZeroU16, mut on_row: F)
    where
        F: FnMut(&crate::row::Row),
    {
        let Some(scrollback) = &mut self.scrollback else {
            return;
        };
        let width = usize::from(cols.get());
        let height = self.rows.len();
        let top = scrollback.rows.len();
        let mut old: Vec<crate::row::Row> =
            core::mem::take(&mut scrollback.rows)
                .into_iter()
                .chain(self.rows.drain(..))
                .collect();
        let cursor = top + usize::from(self.pos.row);
        let blank = old[cursor + 1..]
            .iter()
            .rev()
            .take_while(|row| row.is_blank())
            .count();
        old.truncate(old.len() - blank);
        let saved = top + usize::from(self.saved_pos.row);
        let below = saved.saturating_sub(old.len() - 1);

        // What stays on its text: the top of the screen, the saved cursor and
        // the top of the view.
        let marks = [
            (top, 0),
            (saved - below, self.saved_pos.col),
            (top - scrollback.offset, 0),
        ];
        let mut moved = [None; 3];
        let mut new_cursor = 0;
        let mut new = Vec::with_capacity(old.len());
        let mut line = Vec::new();
        let mut rows = old.into_iter().enumerate().peekable();
        while let Some((at, row)) = rows.next() {
            let edge = row.joins(rows.peek().map(|(_, next)| next));
            line.push((row, edge));
            if edge.is_some() && rows.peek().is_some() {
                continue;
            }
            let first = at + 1 - line.len();
            let holds_cursor = (first..=at).contains(&cursor);
            if holds_cursor
                || (line.len() == 1
                    && usize::from(line[0].0.text_width()) <= width)
            {
                for (mark, moved) in marks.iter().zip(&mut moved) {
                    if (first..=at).contains(&mark.0) {
                        *moved = Some((new.len() + mark.0 - first, mark.1));
                    }
                }
                if holds_cursor {
                    new_cursor = new.len() + cursor - first;
                }
                new.extend(line.drain(..).map(|(row, _)| row));
                continue;
            }
            let mut cells = Vec::with_capacity(width);
            let mut pictures = Vec::new();
            for (row_at, (mut row, edge)) in (first..).zip(line.drain(..)) {
                let strips = core::mem::take(&mut row.pictures);
                // The new row and column of each of its cells.
                let mut places = Vec::new();
                let end = edge.unwrap_or_else(|| row.text_width());
                for (col, mut cell) in (0..).zip(row.into_cells(end)) {
                    if cell.is_wide_continuation() {
                        if let Some(&(row, col)) = places.last() {
                            places.push((row, col + 1));
                        }
                        continue;
                    }
                    if self.size.cols() == 1 {
                        // One column has no room to keep a character wide.
                        let text = String::from(cell.contents());
                        let attrs = *cell.attrs();
                        cell.set_contents(&text, attrs);
                    }
                    let wide = cell.is_wide();
                    cell.set_wide(wide && width > 1);
                    if cells.len() + usize::from(cell.is_wide()) >= width {
                        let full = core::mem::replace(
                            &mut cells,
                            Vec::with_capacity(width),
                        );
                        new.push(crate::row::Row::piece(full, width, true));
                    }
                    for (mark, moved) in marks.iter().zip(&mut moved) {
                        if mark.0 == row_at
                            && (mark.1 == col || wide && mark.1 == col + 1)
                        {
                            let col = u16::try_from(cells.len());
                            *moved = Some((new.len(), col.unwrap_or(0)));
                        }
                    }
                    if !strips.is_empty() {
                        places.push((new.len(), cells.len()));
                    }
                    let wide = cell.is_wide();
                    cells.push(cell);
                    if wide {
                        let mut rest = crate::Cell::new();
                        rest.set_wide_continuation(true);
                        cells.push(rest);
                    }
                }
                let after = (new.len(), cells.len());
                pictures.extend(strips.moved(|col| {
                    let col = usize::from(col);
                    places.get(col).copied().or_else(|| {
                        // Beside the end of the text.
                        let past = col - places.len();
                        edge.is_none().then_some((after.0, after.1 + past))
                    })
                }));
            }
            for (mark, moved) in marks.iter().zip(&mut moved) {
                // Past the end of the text.
                if moved.is_none() && (first..=at).contains(&mark.0) {
                    let col = u16::try_from(cells.len());
                    *moved = Some((new.len(), col.unwrap_or(0)));
                }
            }
            new.push(crate::row::Row::piece(cells, width, false));
            for (row, strip) in pictures {
                if let Some(row) = new.get_mut(row) {
                    row.pictures.add(strip);
                }
            }
        }

        let [new_top, saved, view] = moved.map(Option::unwrap_or_default);
        let text = new.len() - new_top.0;
        // The blank rows at the end take up what the text above them gains.
        // What it loses comes back from the scrollback.
        let tail = blank.min(height.saturating_sub(text));
        let new_top =
            (new.len() + tail).saturating_sub(height).min(new_cursor);
        new.resize_with((new_top + height).max(new.len()), || {
            crate::row::Row::new(cols.get())
        });
        self.rows = new.split_off(new_top);
        self.rows.truncate(height);

        let row = |at: usize| {
            let row = at.saturating_sub(new_top).min(height - 1);
            u16::try_from(row).unwrap_or(0)
        };
        self.pos.row = row(new_cursor);
        self.saved_pos = Pos {
            row: row(saved.0 + below),
            col: saved.1,
        };
        self.size.cols = cols;
        scrollback.unbounded_len = scrollback.unbounded_len - top + new_top;
        if scrollback.offset > 0 {
            scrollback.offset = new_top.saturating_sub(view.0);
        }
        let overflow = new.len().saturating_sub(scrollback.capacity);
        new.drain(..overflow).for_each(|row| on_row(&row));
        scrollback.rows = new.into();
        scrollback.offset = scrollback.offset.min(scrollback.rows.len());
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

    /// An immutable tail of the retained grid, independent of scrolling.
    pub(crate) fn retained_rows(
        &self,
        history: usize,
    ) -> impl Iterator<Item = &crate::row::Row> {
        self.scrollback
            .as_ref()
            .into_iter()
            .flat_map(move |s| {
                s.rows.iter().skip(s.rows.len().saturating_sub(history))
            })
            .chain(&self.rows)
    }

    pub fn visible_rows(&self) -> impl Iterator<Item = &crate::row::Row> {
        self.scrollback
            .as_ref()
            .map(|s| s.rows.iter().skip(s.rows.len() - s.offset))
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

    /// Every kept cell, those of the newest rows first.
    pub fn cells_mut(&mut self) -> impl Iterator<Item = &mut crate::Cell> {
        let kept = self.scrollback.iter_mut().flat_map(|s| &mut s.rows);
        self.rows
            .iter_mut()
            .rev()
            .chain(kept.rev())
            .flat_map(crate::row::Row::cells_mut)
    }

    pub fn visible_row(&self, row: u16) -> Option<&crate::row::Row> {
        self.visible_rows().nth(usize::from(row))
    }

    pub fn drawing_row(&self, row: u16) -> Option<&crate::row::Row> {
        self.drawing_rows().nth(usize::from(row))
    }

    /// A kept row, counted from the first one that was printed.
    pub fn line(&self, line: usize) -> Option<&crate::row::Row> {
        match line.checked_sub(self.scrolled_rows()) {
            Some(row) => self.rows.get(row),
            None => {
                let rows = &self.scrollback.as_ref()?.rows;
                let from_end = self.scrolled_rows() - line;
                rows.get(rows.len().checked_sub(from_end)?)
            }
        }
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

    pub fn set_scrollback_capacity(&mut self, capacity: usize) -> usize {
        let Some(state) = &mut self.scrollback else {
            return 0;
        };
        state.capacity = capacity;
        let dropped = state.rows.len().saturating_sub(capacity);
        if dropped > 0 {
            state.rows.drain(..dropped);
            state.rows.shrink_to(capacity);
            state.offset = state.offset.min(state.rows.len());
            Self::grow_visible_scrollback(state, self.size);
        }
        // unbounded_len still tracks rows a later height change would pull.
        dropped
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.rows.len())
    }

    /// Every row that left the top of the screen, including discarded ones.
    pub fn scrolled_rows(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.unbounded_len)
    }

    pub fn scrollback(&self) -> usize {
        self.scrollback.as_ref().map_or(0, |s| s.offset)
    }

    /// Ensures every visible row of scrollback is at least the width of the
    /// screen.
    fn grow_visible_scrollback(scrollback: &mut ScrollbackState, size: Size) {
        let scrollback_len = scrollback.rows.len();
        scrollback
            .rows
            .iter_mut()
            .skip(scrollback_len - scrollback.offset)
            .take(size.rows().into())
            .for_each(|row| {
                row.grow(size.cols(), crate::cell::Cell::new());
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
        links: &crate::links::Links,
    ) -> crate::attrs::Attrs {
        crate::term::ClearAttrs.write_buf(contents);
        crate::term::ClearScreen.write_buf(contents);

        let mut prev_attrs = crate::attrs::Attrs::default();
        let mut prev_pos = Pos::default();
        let mut wrapping = false;
        let mut writer = crate::links::Writer::new(links);

        let mut rows = self.visible_rows().enumerate().peekable();
        while let Some((i, row)) = rows.next() {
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
                &mut writer,
            );
            prev_pos = new_pos;
            prev_attrs = new_attrs;
            // A wide character that did not fit wraps again by itself.
            wrapping = row.wrapped()
                || (row.capture_wrap.is_some_and(|(_, padded)| padded)
                    && row
                        .joins(rows.peek().map(|(_, next)| *next))
                        .is_some());
        }

        self.write_cursor_position_formatted(
            contents,
            Some(prev_pos),
            Some(prev_attrs),
            Some(&mut writer),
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
                    write(scrollback.rows.iter(), writer, state)?;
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
            None,
        );

        prev_attrs
    }

    pub fn write_cursor_position_formatted(
        &self,
        contents: &mut String,
        prev_pos: Option<Pos>,
        prev_attrs: Option<crate::attrs::Attrs>,
        mut links: Option<&mut crate::links::Writer<'_>>,
    ) {
        let prev_attrs = prev_attrs.unwrap_or_default();
        // Drawn again, it is still the same link.
        let mut draw = |contents: &mut String, cell: &crate::Cell| {
            let links = links.as_mut().filter(|_| cell.link() != 0);
            let linked = links.is_some();
            if let Some(links) = links {
                links.switch(contents, cell.link());
            }
            contents.push_str(cell.contents());
            if linked {
                contents.push_str(crate::links::END);
            }
        };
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
                draw(contents, cell);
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
                                draw(contents, cell);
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
                            draw(contents, cell);
                            prev_attrs.write_escape_code_diff(
                                contents,
                                cell.attrs(),
                            );
                        }
                        contents.push_str(
                            &"\n".repeat(usize::from(self.pos.row - i)),
                        );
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
                    contents.push_str(PAST_END);
                }
            }
        } else if let Some(prev_pos) = prev_pos {
            crate::term::MoveFromTo::new(prev_pos, self.pos)
                .write_buf(contents);
        } else {
            crate::term::MoveTo::new(self.pos).write_buf(contents);
        }
    }

    /// Saves the cursor where the program did, on a screen without a region.
    pub fn write_saved_cursor_formatted(&self, contents: &mut String) {
        if self.saved_origin_mode {
            contents.push_str("\x1b[?6h");
        }
        let mut pos = self.saved_pos;
        pos.col = pos.col.min(self.size.cols() - 1);
        crate::term::MoveTo::new(pos).write_buf(contents);
        if self.saved_pos.col > pos.col {
            contents.push_str(PAST_END);
        }
        crate::term::SaveCursor.write_buf(contents);
    }

    /// The scroll region and origin mode, with the cursor put back after them.
    pub fn write_region_formatted(&self, contents: &mut String) {
        use core::fmt::Write as _;
        let full = self.scroll_top == 0
            && self.scroll_bottom == self.size.rows() - 1;
        if full && !self.origin_mode {
            return;
        }
        let _ = write!(
            contents,
            "\x1b[{};{}r",
            self.scroll_top + 1,
            self.scroll_bottom + 1
        );
        let mut pos = Pos {
            row: self.pos.row,
            col: self.pos.col.min(self.size.cols() - 1),
        };
        if self.origin_mode {
            contents.push_str("\x1b[?6h");
            pos.row = pos.row.saturating_sub(self.scroll_top);
        }
        crate::term::MoveTo::new(pos).write_buf(contents);
        if self.pos.col > pos.col {
            contents.push_str(PAST_END);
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

    /// The line above `row` no longer goes on in it. The line that ends the
    /// scrollback is left alone: a snapshot erases the screen to draw it again.
    fn end_line_above(&mut self, row: u16) {
        if let Some(above) = row.checked_sub(1) {
            self.rows[usize::from(above)].wrap(false);
        }
    }

    pub fn erase_row(&mut self, attrs: crate::attrs::Attrs) {
        self.end_line_above(self.pos.row);
        self.current_row_mut().clear(attrs);
    }

    pub fn erase_row_forward(&mut self, attrs: crate::attrs::Attrs) {
        let size = self.size;
        let pos = self.pos;
        if pos.col == 0 {
            self.end_line_above(pos.row);
        }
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
        self.end_line_above(self.pos.row);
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
        self.end_line_above(self.pos.row);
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
        if count > 0 {
            self.end_line_above(self.scroll_top);
        }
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
                between[num_reset..num_removed].iter_mut().map(|row| {
                    row.trim();
                    core::mem::replace(row, new_row())
                }),
            );

            if scrollback.offset > 0 {
                scrollback.offset = scrollback
                    .offset
                    .saturating_add(count)
                    .min(scrollback.rows.len());
            }
            Self::grow_visible_scrollback(scrollback, self.size);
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
        self.end_line_above(self.scroll_top);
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

    /// Goes back to a row after the region scrolled by `lines`.
    pub fn row_set_scrolled(&mut self, row: u16, lines: u16) {
        self.pos.row = if row < self.scroll_top {
            row
        } else {
            row.saturating_sub(lines).max(self.scroll_top)
        };
    }

    pub fn col_inc(&mut self, count: u16) {
        self.pos.col = self.pos.col.saturating_add(count);
    }

    /// See `PAST_END`.
    pub fn col_past_end(&mut self) {
        self.pos.col = self.size.cols();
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
        let cols = self.size.cols();
        let padded = width == 2 && prev_pos.col == cols - 1;
        if prev_pos.row == 0 && scrolled > 0 {
            // A one-row grid has already moved the previous row into
            // history. Only the text capture needs its wrap boundary.
            if let Some(previous) =
                self.scrollback.as_mut().and_then(|s| s.rows.back_mut())
            {
                previous.capture_wrap = if wrap {
                    Some((cols, false))
                } else {
                    padded.then_some((prev_pos.col, true))
                };
            }
            return;
        }

        prev_pos.row -= scrolled;
        let new_pos = self.pos;
        let previous = self
            .drawing_row_mut(prev_pos.row)
            // we assume self.pos.row is always valid, and so prev_pos.row
            // must be valid because it is always less than or equal to
            // self.pos.row
            .unwrap();
        let adjacent = prev_pos.row + 1 == new_pos.row;
        previous.wrap(wrap && adjacent);
        if padded && adjacent && !wrap {
            previous.capture_wrap = Some((prev_pos.col, true));
        }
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
