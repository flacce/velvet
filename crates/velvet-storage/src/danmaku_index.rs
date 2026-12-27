//! In-memory timeline index for danmaku using `BTreeMap` cursors (`#![feature(btree_cursors)]`).

use std::collections::BTreeMap;
use std::ops::Bound;

use velvet_common::DanmakuItem;
use uuid::Uuid;

/// Composite ordered key: `(non_negative_f64_bits, danmaku_id)`.
///
/// For non-negative finite IEEE-754 `f64` values, `to_bits()` preserves exact numeric order
/// without millisecond rounding artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TimelineKey {
    time_bits: u64,
    id: Uuid,
}

impl TimelineKey {
    #[inline]
    fn from_time(time_secs: f64, id: Uuid) -> Self {
        let normalized = if time_secs.is_finite() && time_secs >= 0.0 {
            time_secs
        } else {
            0.0
        };
        Self {
            time_bits: normalized.to_bits(),
            id,
        }
    }

    #[inline]
    fn lower_key(from_secs: f64) -> Self {
        Self::from_time(from_secs, Uuid::nil())
    }

    #[inline]
    fn upper_key(to_secs: f64) -> Self {
        Self::from_time(to_secs, Uuid::max())
    }
}

/// Ordered in-memory danmaku timeline supporting `O(log N)` cursor-based range retrieval.
#[derive(Debug, Default, Clone)]
pub struct DanmakuTimelineIndex {
    items: BTreeMap<TimelineKey, DanmakuItem>,
}

impl DanmakuTimelineIndex {
    /// Creates an empty timeline index.
    pub fn new() -> Self {
        Self {
            items: BTreeMap::new(),
        }
    }

    /// Builds an index from an iterator of [`DanmakuItem`] values.
    pub fn from_items<I: IntoIterator<Item = DanmakuItem>>(iter: I) -> Self {
        let mut index = Self::new();
        for item in iter {
            index.insert(item);
        }
        index
    }

    /// Inserts or replaces a danmaku item in the timeline index.
    pub fn insert(&mut self, item: DanmakuItem) {
        let key = TimelineKey::from_time(item.time_secs, item.id);
        self.items.insert(key, item);
    }

    /// Removes a danmaku item by its timestamp and ID.
    pub fn remove(&mut self, time_secs: f64, id: Uuid) -> Option<DanmakuItem> {
        let key = TimelineKey::from_time(time_secs, id);
        self.items.remove(&key)
    }

    /// Number of indexed danmaku items.
    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` if no danmaku items are indexed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Removes all indexed danmaku items.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Queries danmaku items within `[from_secs, to_secs]` (inclusive) using nightly
    /// `BTreeMap::lower_bound` and `BTreeMap::upper_bound` cursors.
    pub fn query_range(
        &self,
        from_secs: Option<f64>,
        to_secs: Option<f64>,
        media_id: Option<Uuid>,
        limit: Option<usize>,
    ) -> Vec<DanmakuItem> {
        let start_key = from_secs.map(TimelineKey::lower_key);
        let start_bound = match start_key.as_ref() {
            Some(key) => Bound::Included(key),
            None => Bound::Unbounded,
        };
        let end_key = to_secs.map(TimelineKey::upper_key);

        if let (Some(from), Some(to)) = (from_secs, to_secs)
            && to < from
        {
            return Vec::new();
        }

        // Fast check using upper_bound to short-circuit empty upper windows.
        if let Some(ref end) = end_key {
            let upper = self.items.upper_bound(Bound::Included(end));
            if upper.peek_prev().is_none() {
                return Vec::new();
            }
        }

        let mut cursor = self.items.lower_bound(start_bound);
        let mut out = Vec::new();

        while let Some((key, item)) = cursor.next() {
            if let Some(ref end) = end_key
                && key > end
            {
                break;
            }
            if let Some(target_media) = media_id
                && item.media_id != Some(target_media)
            {
                continue;
            }
            out.push(item.clone());
            if let Some(max) = limit
                && out.len() >= max
            {
                break;
            }
        }

        out
    }

    /// Returns the item immediately preceding or at `time_secs` using `upper_bound`.
    pub fn latest_at_or_before(&self, time_secs: f64) -> Option<&DanmakuItem> {
        let key = TimelineKey::upper_key(time_secs);
        self.items
            .upper_bound(Bound::Included(&key))
            .peek_prev()
            .map(|(_, item)| item)
    }
}
