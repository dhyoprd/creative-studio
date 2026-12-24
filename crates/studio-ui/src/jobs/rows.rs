//! Which rows of a long list are in view. Rows differ in height, and one is
//! only measured once it was drawn; until then it is taken to be of the usual
//! height. The row at the top of the view stays where it is while others come,
//! go or change above it, unless the list is at its very top, which shows what
//! is new.

use std::collections::HashMap;
use std::ops::Range;

use studio_core::JobRecordId;

/// The height of a row that was never drawn.
const USUAL: f32 = 72.0;

/// The rows of the list as they are this frame, top to bottom.
#[derive(Debug, Default)]
pub(super) struct Stack {
    ids: Vec<JobRecordId>,
    /// Where each row ends, which is where the next one starts.
    bottoms: Vec<f32>,
}

impl Stack {
    /// The height of all rows.
    pub(super) fn height(&self) -> f32 {
        self.bottoms.last().copied().unwrap_or(0.0)
    }

    /// Where row `at` starts, and where it ends.
    pub(super) fn span(&self, at: usize) -> (f32, f32) {
        let top = at.checked_sub(1).map_or(0.0, |above| self.bottoms[above]);
        (top, self.bottoms[at])
    }

    /// The rows to draw to fill the view from `top` to `bottom`, and one more
    /// on either side for the keyboard to step to.
    pub(super) fn within(&self, top: f32, bottom: f32) -> Range<usize> {
        let first = self.bottoms.partition_point(|&end| end <= top);
        let below = self.bottoms.partition_point(|&end| end < bottom) + 1;
        first.saturating_sub(1)..(below + 1).min(self.ids.len())
    }

    fn position(&self, id: JobRecordId) -> Option<usize> {
        // Newest first, so the ids fall.
        self.ids.binary_search_by(|row| id.cmp(row)).ok()
    }
}

/// What the list remembers from one frame to the next.
#[derive(Debug, Default)]
pub(super) struct Rows {
    heights: HashMap<JobRecordId, f32>,
    /// The width the heights were measured at.
    width: f32,
    /// How far the list is scrolled, and how much of it is seen.
    offset: f32,
    view: f32,
    /// The row at the top of the view, and how far above the view it starts.
    /// `None` at the top of the list.
    top: Option<(JobRecordId, f32)>,
    /// A row to bring into view.
    reveal: Option<JobRecordId>,
    /// The row brought into view in this frame.
    revealed: Option<JobRecordId>,
    /// Whether a row drawn in this frame is not as high as was thought.
    moved: bool,
}

impl Rows {
    /// The rows `ids`, newest first, `width` wide.
    pub(super) fn stack(&mut self, ids: impl Iterator<Item = JobRecordId>, width: f32) -> Stack {
        if self.width != width {
            // Its text wraps elsewhere now.
            self.heights.clear();
            self.width = width;
        }
        let mut stack = Stack::default();
        let mut bottom = 0.0;
        for id in ids {
            bottom += self.heights.get(&id).copied().unwrap_or(USUAL);
            stack.ids.push(id);
            stack.bottoms.push(bottom);
        }
        stack
    }

    /// Where to scroll to before drawing, if not to where the list is.
    pub(super) fn scroll_to(&mut self, stack: &Stack) -> Option<f32> {
        self.moved = false;
        self.revealed = self.reveal.take();
        let mut to = self.offset;
        if let Some((id, above)) = self.top
            && let Some(at) = stack.position(id)
        {
            to = stack.span(at).0 + above;
        }
        if let Some(at) = self.revealed.and_then(|id| stack.position(id)) {
            let (top, bottom) = stack.span(at);
            to = to.max(bottom - self.view).min(top);
        }
        ((to - self.offset).abs() > 0.5).then_some(to)
    }

    /// A row was drawn, and is `height` high. Says whether that is news.
    pub(super) fn measured(&mut self, id: JobRecordId, height: f32) -> bool {
        let was = self.heights.insert(id, height);
        let moved = (was.unwrap_or(USUAL) - height).abs() > 0.5;
        self.moved |= moved;
        moved
    }

    /// The list was drawn, scrolled by `offset`, in a view of height `view`.
    pub(super) fn drawn(&mut self, stack: &Stack, offset: f32, view: f32) {
        self.offset = offset;
        self.view = view;
        if self.moved {
            // What was brought into view may be out of it again.
            self.reveal = self.reveal.or(self.revealed);
        }
        self.top = (offset > 0.5)
            .then(|| stack.bottoms.partition_point(|&end| end <= offset))
            .and_then(|at| Some((*stack.ids.get(at)?, offset - stack.span(at).0)));
    }

    /// Brings `id` into view in the next frame.
    pub(super) fn reveal(&mut self, id: JobRecordId) {
        self.reveal = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 300.0;

    /// The rows `newest` down to 1.
    fn stack(rows: &mut Rows, newest: u64) -> Stack {
        rows.stack((1..=newest).rev().map(JobRecordId), WIDTH)
    }

    #[test]
    fn only_the_rows_in_view_and_their_neighbours_are_drawn() {
        let mut rows = Rows::default();
        let stack = stack(&mut rows, 10_000);
        assert_eq!(stack.height(), 10_000.0 * USUAL);

        assert_eq!(stack.within(0.0, USUAL * 3.0), 0..4);
        let from = USUAL * 100.5;
        assert_eq!(stack.within(from, from + USUAL * 3.0), 99..105);
        let end = stack.height();
        assert_eq!(stack.within(end - USUAL, end), 9_998..10_000);
        assert_eq!(Stack::default().within(0.0, 300.0), 0..0);
    }

    #[test]
    fn a_scrolled_list_stays_put_when_rows_come_on_top_or_change_above() {
        let mut rows = Rows::default();
        let before = stack(&mut rows, 100);
        // A quarter into the row of Job 90.
        let offset = USUAL * 10.25;
        rows.drawn(&before, offset, 300.0);
        assert_eq!(rows.scroll_to(&before), None);

        let after = stack(&mut rows, 103);
        assert_eq!(rows.scroll_to(&after), Some(offset + USUAL * 3.0));
        rows.drawn(&after, offset + USUAL * 3.0, 300.0);

        assert!(rows.measured(JobRecordId(95), USUAL + 40.0));
        assert!(!rows.measured(JobRecordId(95), USUAL + 40.0));
        let taller = stack(&mut rows, 103);
        assert_eq!(rows.scroll_to(&taller), Some(offset + USUAL * 3.0 + 40.0));
    }

    #[test]
    fn a_list_at_its_top_shows_what_is_new() {
        let mut rows = Rows::default();
        let before = stack(&mut rows, 100);
        rows.drawn(&before, 0.0, 300.0);

        let after = stack(&mut rows, 101);

        assert_eq!(rows.scroll_to(&after), None);
    }

    #[test]
    fn a_row_out_of_view_is_revealed_and_one_in_view_moves_nothing() {
        let mut rows = Rows::default();
        let stack = stack(&mut rows, 100);
        rows.drawn(&stack, USUAL * 10.0, USUAL * 4.0);

        rows.reveal(JobRecordId(89));
        assert_eq!(rows.scroll_to(&stack), None, "the second in view");
        rows.reveal(JobRecordId(91));
        assert_eq!(rows.scroll_to(&stack), Some(USUAL * 9.0));
        rows.reveal(JobRecordId(86));
        assert_eq!(rows.scroll_to(&stack), Some(USUAL * 11.0));
    }

    #[test]
    fn a_revealed_row_stays_in_view_while_those_around_it_are_measured() {
        let mut rows = Rows::default();
        let before = stack(&mut rows, 100);
        rows.drawn(&before, 0.0, USUAL * 2.0);
        rows.reveal(JobRecordId(1));
        let end = USUAL * 98.0;
        assert_eq!(rows.scroll_to(&before), Some(end));
        rows.measured(JobRecordId(2), USUAL * 3.0);
        rows.drawn(&before, end, USUAL * 2.0);

        let taller = stack(&mut rows, 100);
        assert_eq!(rows.scroll_to(&taller), Some(USUAL * 100.0));
        rows.drawn(&taller, USUAL * 100.0, USUAL * 2.0);

        assert_eq!(rows.reveal, None, "all is measured, so it is done");
    }

    #[test]
    fn a_change_of_width_measures_every_row_again() {
        let mut rows = Rows::default();
        rows.stack([JobRecordId(1)].into_iter(), WIDTH);
        rows.measured(JobRecordId(1), 200.0);

        let wider = rows.stack([JobRecordId(1)].into_iter(), WIDTH * 2.0);

        assert_eq!(wider.height(), USUAL);
    }
}
