//! Translate one-based native menu rows to absolute indices in the list.
use super::{Choice, choices};
use std::ops::Range;

const PAGE_SIZE: usize = 8;

pub(crate) struct ChoicePage {
    pub range: Range<usize>,
    more: bool,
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
            more: end < total,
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
        if self.more {
            rows.push(next());
        }
        if self.range.start > 0 {
            rows.push(Choice::new(previous, ""));
        }
        Ok(self.decode(choices(rows)?, first_item, fixed))
    }

    fn decode(&self, row: usize, first_item: usize, fixed: usize) -> Pick {
        if let Some(index) = row.checked_sub(first_item)
            && index < self.range.len()
        {
            return Pick::Item(self.range.start + index);
        }
        if self.more && row == fixed + 1 {
            return Pick::Move(self.range.end);
        }
        if self.range.start > 0 && row == fixed + 1 + usize::from(self.more) {
            return Pick::Move(self.range.start.saturating_sub(PAGE_SIZE));
        }
        Pick::Other(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
