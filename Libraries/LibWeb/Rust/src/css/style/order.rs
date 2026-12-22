/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Order-maintenance tokens for cascade source order.
//!
//! Source order is a comparison, never a stored rank. An order whose positions were only ever added
//! at its end holds nothing for them: its tokens count up, and their labels are worked out from
//! them, so it holds the tokens removed between others alone. The first insertion elsewhere writes
//! the labels down. Tokens are then stable handles into a flat label table, while a second vector
//! keeps the tokens in order. Insertion normally chooses the midpoint of the neighbouring labels.
//! When a gap is exhausted, all live labels are spread evenly again.
//!
//! Numeric relabeling changes no semantic version. Nothing downstream uses a label as identity; it
//! only reads the order labels imply. Relabeling is therefore invisible to selector truth, cascade
//! winners, and computed values.

define_id! {
    /// A stable handle on one position in an order. The numeric label behind it may be rewritten at
    /// any time; the handle does not change.
    pub struct OrderToken();
}

/// One totally ordered axis: stylesheet order within a tree context, nested rule order within a
/// sheet, or layer order within an origin.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct OrderMaintenance {
    /// The first token the order has, and the one past the last, while they are in the order of their
    /// numbers. The first is what the labels start from once they are not.
    first: u32,
    end: u32,
    /// The tokens between the first and the last that were removed, in order.
    removed: Vec<u32>,
    /// The labels and the order of the tokens, once they are not in the order of their numbers.
    written: Option<Box<WrittenOrder>>,
    /// How many times the labels were spread evenly again.
    relabels: u64,
}

/// How far the label of a position added at the end is from the one before: room for 40 insertions
/// at one point between them.
const APPENDED_STEP: u64 = 1 << 40;

/// How many tokens have labels a step apart.
const MOST_APPENDED: u32 = (u64::MAX / APPENDED_STEP) as u32;

const fn appended_label(token: u32) -> u64 {
    (token as u64 + 1) * APPENDED_STEP
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct WrittenOrder {
    /// The label of each token, from the order's first.
    labels: Vec<u64>,
    free_entries: Vec<u32>,
    order: Vec<OrderToken>,
}

impl OrderMaintenance {
    pub(super) fn heap_size(&self) -> usize {
        use crate::heap_size::vec_bytes;
        let written = self.written.as_ref().map_or(0, |written| {
            size_of::<WrittenOrder>()
                + vec_bytes(&written.labels)
                + vec_bytes(&written.free_entries)
                + vec_bytes(&written.order)
        });
        vec_bytes(&self.removed) + written
    }

    /// Give up the room the order holds beyond its entries.
    pub(super) fn shrink_to_fit(&mut self) {
        self.removed.shrink_to_fit();
        if let Some(written) = &mut self.written {
            written.labels.shrink_to_fit();
            written.free_entries.shrink_to_fit();
            written.order.shrink_to_fit();
        }
    }

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.written
            .as_ref()
            .map_or((self.end - self.first) as usize - self.removed.len(), |written| {
                written.order.len()
            })
    }

    #[must_use]
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The comparable rank of a position.
    #[must_use]
    pub fn rank(&self, token: OrderToken) -> u64 {
        // NB: A position that left before the labels were written down keeps the one it had.
        self.written
            .as_ref()
            .and_then(|written| written.labels.get(token.0.checked_sub(self.first)? as usize))
            .copied()
            .unwrap_or(appended_label(token.0))
    }

    /// Whether `token` is live in an order whose tokens are in the order of their numbers.
    fn numbers(&self, token: OrderToken) -> bool {
        (self.first..self.end).contains(&token.0) && self.removed.binary_search(&token.0).is_err()
    }

    /// How many times the order was relabeled, which moves the ranks of its positions without
    /// moving their order.
    #[must_use]
    pub fn relabels(&self) -> u64 {
        self.relabels
    }

    /// Insert at the end of the order.
    pub fn insert_last(&mut self) -> OrderToken {
        self.insert_at(self.len())
    }

    /// Insert at the start of the order.
    #[cfg(test)]
    pub fn insert_first(&mut self) -> OrderToken {
        self.insert_at(0)
    }

    #[cfg(test)]
    pub fn insert_after(&mut self, after: OrderToken) -> OrderToken {
        let position = self.locate(after);
        self.insert_at(position + 1)
    }

    pub fn insert_before(&mut self, before: OrderToken) -> OrderToken {
        let position = self.locate(before);
        self.insert_at(position)
    }

    pub fn remove(&mut self, token: OrderToken) {
        match &mut self.written {
            Some(written) => {
                written.remove(token);
                if written.order.is_empty() {
                    self.written = None;
                    (self.first, self.end) = (0, 0);
                }
            }
            None => self.remove_numbered(token),
        }
    }

    /// Remove `token` from an order whose tokens are in the order of their numbers.
    fn remove_numbered(&mut self, token: OrderToken) {
        assert!((self.first..self.end).contains(&token.0), "an order token must be live");
        if token.0 + 1 == self.end {
            self.end -= 1;
            while self.removed.pop_if(|last| *last + 1 == self.end).is_some() {
                self.end -= 1;
            }
        } else if token.0 == self.first {
            self.first += 1;
            let mut follow = 0;
            while self.removed.get(follow) == Some(&self.first) {
                self.first += 1;
                follow += 1;
            }
            self.removed.drain(..follow);
        } else {
            let place = self.removed.binary_search(&token.0);
            self.removed
                .insert(place.expect_err("an order token must be live"), token.0);
        }
        if self.first == self.end {
            (self.first, self.end) = (0, 0);
        }
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = OrderToken> + '_ {
        let written = self.written.iter().flat_map(|written| written.order.iter().copied());
        let numbered = match self.written {
            Some(_) => 0..0,
            None => self.first..self.end,
        };
        written.chain(numbered.map(OrderToken).filter(|&token| self.numbers(token)))
    }

    /// The labels and the order of the tokens, written down where they were not.
    fn write(&mut self) -> &mut WrittenOrder {
        let (first, end) = (self.first, self.end);
        self.written.get_or_insert_with(|| {
            let free_entries = std::mem::take(&mut self.removed);
            let mut removed = free_entries.iter().copied().peekable();
            Box::new(WrittenOrder {
                labels: (first..end).map(appended_label).collect(),
                order: (first..end)
                    .filter(|&token| removed.next_if_eq(&token).is_none())
                    .map(OrderToken)
                    .collect(),
                free_entries,
            })
        })
    }

    fn insert_at(&mut self, position: usize) -> OrderToken {
        if self.written.is_none() && position == self.len() && self.end < MOST_APPENDED {
            self.end += 1;
            return OrderToken(self.end - 1);
        }
        let first = self.first;
        let written = self.write();
        let (mut lower, mut upper) = written.bounds(position, first);
        let relabel = upper - lower < 2;
        if relabel {
            written.relabel(first);
            (lower, upper) = written.bounds(position, first);
        }
        assert!(
            upper - lower >= 2,
            "a relabeled order always leaves room for one insertion"
        );

        let token = written.allocate_entry(lower + (upper - lower) / 2, first);
        written.order.insert(position, token);
        self.relabels += u64::from(relabel);
        token
    }

    fn locate(&self, token: OrderToken) -> usize {
        match &self.written {
            None => self.numbers(token).then(|| {
                let removed = self.removed.partition_point(|&removed| removed < token.0);
                (token.0 - self.first) as usize - removed
            }),
            Some(written) => written.locate(token),
        }
        .expect("an order token must be live")
    }
}

impl WrittenOrder {
    fn locate(&self, token: OrderToken) -> Option<usize> {
        self.order.iter().position(|candidate| *candidate == token)
    }

    fn remove(&mut self, token: OrderToken) {
        let position = self.locate(token).expect("an order token must be live");
        self.order.remove(position);
        self.free_entries.push(token.0);
    }

    fn bounds(&self, position: usize, first: u32) -> (u64, u64) {
        let lower = position
            .checked_sub(1)
            .map_or(0, |index| self.labels[(self.order[index].0 - first) as usize]);
        // NB: What is added at the end goes a step past the last, where there is a step left.
        let upper = self
            .order
            .get(position)
            .map_or(lower.saturating_add(2 * APPENDED_STEP), |token| {
                self.labels[(token.0 - first) as usize]
            });
        (lower, upper)
    }

    fn relabel(&mut self, first: u32) {
        let length = u64::try_from(self.order.len()).expect("order length exceeds label space");
        let step = u64::MAX / (length + 1);
        assert!(step >= 2, "order label space exhausted");
        for (index, token) in self.order.iter().enumerate() {
            self.labels[(token.0 - first) as usize] = step * (index as u64 + 1);
        }
    }

    fn allocate_entry(&mut self, label: u64, first: u32) -> OrderToken {
        match self.free_entries.pop() {
            Some(index) => {
                self.labels[(index - first) as usize] = label;
                OrderToken(index)
            }
            None => {
                self.labels.push(label);
                let place = u32::try_from(self.labels.len() - 1).ok();
                OrderToken(
                    place
                        .and_then(|place| place.checked_add(first))
                        .expect("order token space exhausted"),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_sorted(order: &OrderMaintenance, tokens: &[OrderToken]) -> bool {
        tokens.windows(2).all(|pair| order.rank(pair[0]) < order.rank(pair[1]))
    }

    #[test]
    fn appending_keeps_positions_ordered() {
        let mut order = OrderMaintenance::new();
        let tokens: Vec<OrderToken> = (0..500).map(|_| order.insert_last()).collect();
        assert_eq!(order.len(), 500);
        assert!(is_sorted(&order, &tokens));
        assert_eq!(order.iter().collect::<Vec<_>>(), tokens);
    }

    #[test]
    fn an_order_only_added_to_at_its_end_holds_nothing() {
        let mut order = OrderMaintenance::new();
        let tokens: Vec<OrderToken> = (0..500).map(|_| order.insert_last()).collect();
        order.remove(tokens[499]);
        assert_eq!(order.insert_last(), tokens[499]);
        assert_eq!((order.heap_size(), order.relabels()), (0, 0));

        // Writing the labels down moves none of them.
        let ranks: Vec<u64> = tokens.iter().map(|&token| order.rank(token)).collect();
        let inserted = order.insert_before(tokens[250]);
        assert!(order.heap_size() > 0);
        assert_eq!(order.relabels(), 0);
        assert_eq!(tokens.iter().map(|&token| order.rank(token)).collect::<Vec<_>>(), ranks);
        assert!(is_sorted(&order, &[tokens[249], inserted, tokens[250]]));

        // Nor does adding any number of positions at the end after that.
        let more: Vec<OrderToken> = (0..500).map(|_| order.insert_last()).collect();
        assert!(is_sorted(&order, &more));
        assert!(order.rank(tokens[499]) < order.rank(more[0]));
        assert_eq!(order.relabels(), 0);
    }

    #[test]
    fn an_order_whose_positions_are_replaced_holds_nothing() {
        let mut order = OrderMaintenance::new();
        let mut tokens: Vec<OrderToken> = Vec::new();
        for count in [500, 1000, 20, 700] {
            let arriving: Vec<OrderToken> = (0..count).map(|_| order.insert_last()).collect();
            for token in std::mem::replace(&mut tokens, arriving) {
                order.remove(token);
            }
            order.shrink_to_fit();
            assert_eq!((order.len(), order.heap_size()), (count, 0));
            assert_eq!(order.iter().collect::<Vec<_>>(), tokens);
            assert!(is_sorted(&order, &tokens));
        }
    }

    #[test]
    fn removals_anywhere_keep_the_order_whether_written_or_not() {
        // Every third position leaves, from the middle out, before the labels are written down and after.
        for insert_first in [false, true] {
            let mut order = OrderMaintenance::new();
            let mut expected: Vec<OrderToken> = (0..100).map(|_| order.insert_last()).collect();
            if insert_first {
                expected.insert(40, order.insert_before(expected[40]));
            }
            for round in 0..3 {
                let leaving: Vec<OrderToken> = expected.iter().copied().step_by(3 - round).collect();
                let middle = leaving.len() / 2;
                for &token in leaving[middle..].iter().chain(leaving[..middle].iter().rev()) {
                    order.remove(token);
                    expected.retain(|&kept| kept != token);
                    assert_eq!(order.len(), expected.len());
                }
                assert_eq!(order.iter().collect::<Vec<_>>(), expected);
                assert!(is_sorted(&order, &expected));
                expected.push(order.insert_last());
                if let Some(&at) = expected.get(5) {
                    let mut written = order.clone();
                    let inserted = written.insert_before(at);
                    let mut with_inserted = expected.clone();
                    with_inserted.insert(5, inserted);
                    assert_eq!(written.iter().collect::<Vec<_>>(), with_inserted);
                    assert!(is_sorted(&written, &with_inserted));
                }
            }
            assert_eq!(expected.len(), 1);
            order.remove(expected[0]);
            assert!(order.is_empty() && order.written.is_none());
        }
    }

    #[test]
    fn an_order_past_the_last_whole_step_goes_on() {
        let mut order = OrderMaintenance {
            first: MOST_APPENDED - 3,
            end: MOST_APPENDED,
            ..OrderMaintenance::default()
        };
        let mut tokens: Vec<OrderToken> = order.iter().collect();
        tokens.extend((0..100).map(|_| order.insert_last()));
        assert!(is_sorted(&order, &tokens));
        assert_eq!(order.iter().collect::<Vec<_>>(), tokens);
        assert!(order.heap_size() < 4096);
    }

    #[test]
    fn prepending_keeps_positions_ordered() {
        let mut order = OrderMaintenance::new();
        let mut tokens: Vec<OrderToken> = Vec::new();
        for _ in 0..500 {
            tokens.insert(0, order.insert_first());
        }
        assert!(is_sorted(&order, &tokens));
        assert_eq!(order.iter().collect::<Vec<_>>(), tokens);
    }

    #[test]
    fn repeatedly_inserting_at_the_same_point_keeps_positions_ordered() {
        let mut order = OrderMaintenance::new();
        let first = order.insert_last();
        let last = order.insert_last();

        let mut middles = Vec::new();
        for _ in 0..2000 {
            middles.push(order.insert_after(first));
        }
        middles.reverse();

        let mut expected = vec![first];
        expected.extend(middles);
        expected.push(last);
        assert_eq!(order.iter().collect::<Vec<_>>(), expected);
        assert!(is_sorted(&order, &expected));
    }

    #[test]
    fn interleaved_insertion_and_removal_keeps_the_order_consistent() {
        let mut order = OrderMaintenance::new();
        let mut tokens: Vec<OrderToken> = (0..200).map(|_| order.insert_last()).collect();

        for index in (0..tokens.len()).step_by(3).rev() {
            order.remove(tokens[index]);
            tokens.remove(index);
        }
        assert_eq!(order.len(), tokens.len());
        assert!(is_sorted(&order, &tokens));

        for index in (0..tokens.len()).step_by(2) {
            let inserted = order.insert_before(tokens[index]);
            assert!(order.rank(inserted) < order.rank(tokens[index]));
        }
        assert_eq!(order.iter().count(), order.len());
    }

    #[test]
    fn removing_every_position_reuses_the_entry_arena() {
        let mut order = OrderMaintenance::new();
        let tokens: Vec<OrderToken> = (0..300).map(|_| order.insert_last()).collect();
        for token in tokens {
            order.remove(token);
        }
        assert!(order.is_empty());
        assert_eq!(order.iter().count(), 0);

        let reinserted: Vec<OrderToken> = (0..300).map(|_| order.insert_last()).collect();
        assert!(is_sorted(&order, &reinserted));
    }

    #[test]
    fn a_rank_orders_the_same_way_a_comparison_does() {
        let mut order = OrderMaintenance::new();
        let first = order.insert_last();
        let second = order.insert_last();
        for _ in 0..300 {
            order.insert_after(first);
        }
        assert!(order.rank(first) < order.rank(second));
        let all: Vec<OrderToken> = order.iter().collect();
        assert!(all.windows(2).all(|pair| order.rank(pair[0]) < order.rank(pair[1])));
    }
}
