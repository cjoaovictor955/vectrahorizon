//! Translate one-based native menu rows to absolute indices in the list.
use super::{Choice, choices, wide};
use std::ops::Range;

const PAGE_SIZE: usize = 8;

pub(crate) struct ChoicePage {
    pub range: Range<usize>,
    total: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Item(usize),
    Move(usize),
    Other(usize),
}

impl ChoicePage {
    pub fn new(offset: usize, total: usize) -> Self {
        // Deleting the only entry on the last page returns to the previous one.
        let last = total.saturating_sub(1) / PAGE_SIZE * PAGE_SIZE;
        let start = offset.min(last);
        let end = start.saturating_add(PAGE_SIZE).min(total);
        Self {
            range: start..end,
            total,
        }
    }

    pub fn show(
        &self,
        rows: &mut Vec<Choice>,
        first_item: usize,
        next: impl FnOnce() -> Choice,
        previous: &str,
    ) -> crate::Result<Pick> {
        let fixed = rows.len();
        self.append_navigation(rows, next, previous);
        Ok(self.decode(choices(rows)?, first_item, fixed))
    }

    fn append_navigation(
        &self,
        rows: &mut Vec<Choice>,
        next: impl FnOnce() -> Choice,
        previous: &str,
    ) {
        if self.range.end < self.total {
            rows.push(self.destination(next(), self.range.end));
        }
        if self.range.start > 0 {
            let back = Choice::new(previous, "");
            rows.push(self.destination(back, self.range.start.saturating_sub(PAGE_SIZE)));
        }
    }

    fn destination(&self, mut choice: Choice, offset: usize) -> Choice {
        let target = Self::new(offset, self.total).range;
        if choice.hint == [0] {
            choice.hint = wide(&format!(
                "{}–{} de {}",
                target.start + 1,
                target.end,
                self.total
            ));
        }
        choice
    }

    fn decode(&self, row: usize, first_item: usize, fixed: usize) -> Pick {
        if let Some(index) = row.checked_sub(first_item)
            && index < self.range.len()
        {
            return Pick::Item(self.range.start + index);
        }
        let more = self.range.end < self.total;
        if more && row == fixed + 1 {
            return Pick::Move(self.range.end);
        }
        if self.range.start > 0 && row == fixed + 1 + usize::from(more) {
            return Pick::Move(self.range.start.saturating_sub(PAGE_SIZE));
        }
        Pick::Other(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_describes_the_destination_including_a_short_last_page() {
        let page = ChoicePage::new(8, 19);
        let mut rows = Vec::new();
        page.append_navigation(
            &mut rows,
            || Choice::new("Próximas", "").divider(),
            "Anteriores",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].hint, wide("17–19 de 19"));
        assert_eq!(rows[1].hint, wide("1–8 de 19"));
        assert_eq!(rows[0].flags, Choice::new("", "").divider().flags);
    }

    #[test]
    fn extensions_keep_the_add_action_before_the_items() {
        let page = ChoicePage::new(8, 17);
        assert_eq!(page.decode(0, 3, 10), Pick::Other(0));
        assert_eq!(page.decode(2, 3, 10), Pick::Other(2));
        assert_eq!(page.decode(3, 3, 10), Pick::Item(8));
        assert_eq!(page.decode(10, 3, 10), Pick::Item(15));
        assert_eq!(page.decode(11, 3, 10), Pick::Move(16));
        assert_eq!(page.decode(12, 3, 10), Pick::Move(0));
    }

    #[test]
    fn cookies_keep_back_action_after_the_last_item() {
        let page = ChoicePage::new(8, 9);
        assert_eq!(page.decode(2, 2, 3), Pick::Item(8));
        assert_eq!(page.decode(3, 2, 3), Pick::Other(3));
        assert_eq!(page.decode(4, 2, 3), Pick::Move(0));
        assert_eq!(ChoicePage::new(0, 0).decode(2, 2, 2), Pick::Other(2));
    }

    #[test]
    fn favorites_clamp_after_removal() {
        let page = ChoicePage::new(8, 8);
        assert_eq!(page.range, 0..8);
        assert_eq!(page.decode(9, 2, 9), Pick::Item(7));
        assert_eq!(ChoicePage::new(0, 9).decode(10, 2, 9), Pick::Move(8));
        assert_eq!(ChoicePage::new(8, 0).range, 0..0);
    }
}
