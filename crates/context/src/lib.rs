//! AFOT context: context inspector, compaction, and budgets.
//!
//! The [`Inspector`] tracks every context item (system prompt, transcript,
//! tool outputs, file reads, summaries, plans) with a token count and a pinned
//! flag. [`Compactor`] evicts the oldest unpinned, non-summarized items until a
//! token budget is met; pinned items are never evicted. [`Budget`] tracks usage
//! against a limit with a configurable pause threshold (default 85%).

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Opaque identifier for a context item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ItemId(pub u64);

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "item-{}", self.0)
    }
}

/// The kind of a context item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextKind {
    /// The system prompt.
    System,
    /// Transcript turns (user/assistant messages).
    Transcript,
    /// Tool output (always treated as untrusted data by consumers).
    ToolOutput,
    /// A file read, carrying the path that was read.
    FileRead { path: PathBuf },
    /// A machine-generated summary of another item.
    Summary { summarizes: ItemId },
    /// An approved plan.
    Plan,
}

/// One item in the context window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItem {
    pub id: ItemId,
    pub kind: ContextKind,
    /// Token count for this item.
    pub tokens: u64,
    /// Pinned items are never evicted by [`Compactor`].
    pub pinned: bool,
    /// Whether this item has been replaced by a summary.
    pub summarized: bool,
    /// Human-readable summary when `summarized` is true.
    pub summary: Option<String>,
}

impl ContextItem {
    pub fn new(kind: ContextKind, tokens: u64) -> Self {
        Self {
            id: ItemId(0), // filled in by the inspector
            kind,
            tokens,
            pinned: false,
            summarized: false,
            summary: None,
        }
    }
}

/// Errors produced by context operations.
#[derive(Debug, Error)]
pub enum ContextError {
    #[error("context item not found: {0}")]
    ItemNotFound(ItemId),
    #[error("context item is pinned and cannot be evicted: {0}")]
    ItemPinned(ItemId),
}

/// Convenience result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, ContextError>;

/// Inspector over context items in insertion order.
///
/// The inspector owns token accounting. Items are identified by [`ItemId`];
/// use [`Inspector::pin`] to protect an item from compaction and
/// [`Inspector::summarize`] to replace a long item with a short summary.
#[derive(Debug, Clone, Default)]
pub struct Inspector {
    items: HashMap<ItemId, ContextItem>,
    order: Vec<ItemId>,
    next_id: u64,
}

impl Inspector {
    /// An empty inspector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an item and return its assigned id.
    pub fn add(&mut self, kind: ContextKind, tokens: u64) -> ItemId {
        let id = ItemId(self.next_id);
        self.next_id += 1;
        self.order.push(id);
        self.items.insert(
            id,
            ContextItem {
                id,
                kind,
                tokens,
                pinned: false,
                summarized: false,
                summary: None,
            },
        );
        id
    }

    /// Total tokens across every item (summarized items count at their summary
    /// size).
    pub fn total_tokens(&self) -> u64 {
        self.items.values().map(|i| i.tokens).sum()
    }

    /// Look up an item by id.
    pub fn item(&self, id: ItemId) -> Option<&ContextItem> {
        self.items.get(&id)
    }

    /// Every item in insertion order.
    pub fn all(&self) -> Vec<&ContextItem> {
        self.order.iter().filter_map(|id| self.items.get(id)).collect()
    }
}

impl Inspector {
    /// Pin `id` so the compactor will never evict it.
    pub fn pin(&mut self, id: ItemId) -> Result<()> {
        match self.items.get_mut(&id) {
            Some(item) => {
                item.pinned = true;
                Ok(())
            }
            None => Err(ContextError::ItemNotFound(id)),
        }
    }

    /// Unpin `id` so it becomes eligible for eviction again.
    pub fn unpin(&mut self, id: ItemId) -> Result<()> {
        match self.items.get_mut(&id) {
            Some(item) => {
                item.pinned = false;
                Ok(())
            }
            None => Err(ContextError::ItemNotFound(id)),
        }
    }

    /// Evict `id` from the context. Fails if unknown or pinned.
    pub fn evict(&mut self, id: ItemId) -> Result<ContextItem> {
        if self.items.get(&id).is_some_and(|i| i.pinned) {
            return Err(ContextError::ItemPinned(id));
        }
        let item = match self.items.remove(&id) {
            Some(item) => item,
            None => return Err(ContextError::ItemNotFound(id)),
        };
        self.order.retain(|x| *x != id);
        Ok(item)
    }

    /// Replace `id` by a summary: its token count becomes `summary_tokens` and
    /// it is marked summarized, making it ineligible for future eviction.
    pub fn summarize(&mut self, id: ItemId, summary: impl Into<String>, summary_tokens: u64) -> Result<()> {
        match self.items.get_mut(&id) {
            Some(item) => {
                item.summarized = true;
                item.summary = Some(summary.into());
                item.tokens = summary_tokens;
                Ok(())
            }
            None => Err(ContextError::ItemNotFound(id)),
        }
    }

    /// Unpinned, non-summarized item ids from oldest to newest — the order in
    /// which [`Compactor`] evicts them.
    pub fn evictable_oldest_first(&self) -> Vec<ItemId> {
        self.order
            .iter()
            .filter(|id| {
                let item = &self.items[id];
                !item.pinned && !item.summarized
            })
            .copied()
            .collect()
    }

    /// Number of items tracked.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the inspector is empty.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Eviction strategy: oldest unpinned, non-summarized item first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compactor {
    /// Token budget for the context window.
    pub budget: u64,
}

impl Compactor {
    /// A compactor with the given token budget.
    pub fn new(budget: u64) -> Self {
        Self { budget }
    }

    /// Evict items from `inspector` until `total_tokens() <= budget`, oldest
    /// evictable item first. Pinned and summarized items are never evicted.
    /// Returns the ids that were evicted. If pinned items alone exceed the
    /// budget, every evictable item is removed and the remaining excess is
    /// left for the caller to handle (total may still exceed budget).
    pub fn compact(&self, inspector: &mut Inspector) -> Vec<ItemId> {
        let mut evicted = Vec::new();
        while inspector.total_tokens() > self.budget {
            let Some(id) = inspector.evictable_oldest_first().into_iter().next() else {
                break;
            };
            if inspector.evict(id).is_ok() {
                evicted.push(id);
            } else {
                break;
            }
        }
        evicted
    }

    /// Whether `inspector` is currently over budget.
    pub fn over_budget(&self, inspector: &Inspector) -> bool {
        inspector.total_tokens() > self.budget
    }
}

impl Default for Compactor {
    fn default() -> Self {
        Self::new(0)
    }
}

/// Budget status returned by [`Budget::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetStatus {
    /// Usage is below the pause threshold.
    Ok,
    /// Usage is at or above the pause threshold but below the limit.
    Paused,
    /// The limit is reached or exceeded.
    Exhausted,
}

/// Token budget with a pause threshold (default 85% of the limit).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    /// Hard token limit.
    pub limit: u64,
    /// Tokens used so far.
    pub used: u64,
    /// Percent of `limit` at which the budget pauses (default 85).
    pub pause_pct: u8,
    /// Accumulated cost in USD.
    pub cost_usd: f64,
}

impl Budget {
    /// A budget with the given token limit.
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            used: 0,
            pause_pct: 85,
            cost_usd: 0.0,
        }
    }

    /// Account for `tokens` more usage.
    pub fn record(&mut self, tokens: u64) {
        self.used = self.used.saturating_add(tokens);
    }

    /// Account for `usd` more spend.
    pub fn record_cost(&mut self, usd: f64) {
        if usd.is_finite() && usd > 0.0 {
            self.cost_usd += usd;
        }
    }

    /// Current budget status.
    pub fn status(&self) -> BudgetStatus {
        if self.limit == 0 || self.used >= self.limit {
            BudgetStatus::Exhausted
        } else if self.used * 100 >= self.limit * u64::from(self.pause_pct) {
            BudgetStatus::Paused
        } else {
            BudgetStatus::Ok
        }
    }

    /// Tokens remaining before exhaustion.
    pub fn remaining(&self) -> u64 {
        self.limit.saturating_sub(self.used)
    }

    /// Percent of the limit used, saturated at 100.
    pub fn pct_used(&self) -> u8 {
        self.used
            .checked_mul(100)
            .and_then(|v| v.checked_div(self.limit))
            .map_or(100, |v| v.min(100) as u8)
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_accumulates_tokens() {
        let mut insp = Inspector::new();
        let a = insp.add(ContextKind::System, 100);
        let b = insp.add(ContextKind::ToolOutput, 250);
        assert_eq!(a, ItemId(0));
        assert_eq!(b, ItemId(1));
        assert_eq!(insp.total_tokens(), 350);
    }

    #[test]
    fn pin_protects_from_eviction() {
        let mut insp = Inspector::new();
        let a = insp.add(ContextKind::Transcript, 50);
        let b = insp.add(
            ContextKind::FileRead {
                path: "src/lib.rs".into(),
            },
            50,
        );
        insp.pin(a).unwrap();
        assert!(matches!(insp.evict(a), Err(ContextError::ItemPinned(_))));
        assert_eq!(insp.total_tokens(), 100);
        insp.evict(b).unwrap();
        assert_eq!(insp.total_tokens(), 50);
        assert!(insp.item(b).is_none());
    }

    #[test]
    fn unpin_makes_evictable_again() {
        let mut insp = Inspector::new();
        let a = insp.add(ContextKind::Transcript, 50);
        insp.pin(a).unwrap();
        insp.unpin(a).unwrap();
        insp.evict(a).unwrap();
        assert!(insp.item(a).is_none());
    }

    #[test]
    fn summarize_shrinks_and_blocks_eviction() {
        let mut insp = Inspector::new();
        let a = insp.add(ContextKind::Transcript, 10_000);
        insp.summarize(a, "short summary", 20).unwrap();
        assert_eq!(insp.item(a).unwrap().tokens, 20);
        assert!(insp.item(a).unwrap().summarized);
        assert!(insp.evictable_oldest_first().is_empty());
    }

    #[test]
    fn compact_evicts_oldest_unpinned_first() {
        let mut insp = Inspector::new();
        let a = insp.add(ContextKind::System, 100);
        let b = insp.add(ContextKind::Transcript, 100);
        let c = insp.add(ContextKind::ToolOutput, 100);
        insp.pin(c).unwrap(); // c must survive

        let compactor = Compactor::new(150);
        let evicted = compactor.compact(&mut insp);
        assert_eq!(evicted, vec![a, b]);
        assert_eq!(insp.total_tokens(), 100);
        assert!(insp.item(c).is_some());
    }

    #[test]
    fn compact_stops_at_budget() {
        let mut insp = Inspector::new();
        insp.add(ContextKind::System, 40);
        insp.add(ContextKind::Transcript, 40);
        insp.add(ContextKind::ToolOutput, 40);

        let compactor = Compactor::new(100);
        let evicted = compactor.compact(&mut insp);
        assert_eq!(evicted, vec![ItemId(0)]);
        assert_eq!(insp.total_tokens(), 80);
    }

    #[test]
    fn budget_status_transitions() {
        let mut budget = Budget::new(1000);
        budget.record(500);
        assert_eq!(budget.status(), BudgetStatus::Ok);
        assert_eq!(budget.pct_used(), 50);

        budget.record(400); // 900/1000 -> paused at 85%
        assert_eq!(budget.status(), BudgetStatus::Paused);

        budget.record(200); // over limit
        assert_eq!(budget.status(), BudgetStatus::Exhausted);
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn zero_limit_is_exhausted() {
        let budget = Budget::new(0);
        assert_eq!(budget.status(), BudgetStatus::Exhausted);
        assert_eq!(budget.pct_used(), 100);
    }
}

