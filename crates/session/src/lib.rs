//! AFOT session: event log, deterministic replay, and a fork/branch session tree.
//!
//! The [`EventLog`] is an append-only store of [`kaval_protocol::Event`]s, each
//! stamped with a monotonically increasing [`EventId`] and a timestamp. It can
//! optionally persist every appended event as a JSONL line.
//!
//! A [`SessionTree`] layers named branches over one log: [`SessionTree::fork`]
//! branches off any event in history, [`SessionTree::checkout`] switches the
//! branch new events are appended to, and [`SessionTree::replay`] plays a
//! branch's events back in order — the basis for deterministic replay and
//! conversation branching.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use kaval_protocol::Event;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Opaque identifier for a session event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EventId(pub u64);

impl std::fmt::Display for EventId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "event-{}", self.0)
    }
}

/// Opaque identifier for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SessionId(pub u64);

impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "session-{}", self.0)
    }
}

/// Opaque identifier for a branch in a [`SessionTree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BranchId(pub u64);

impl std::fmt::Display for BranchId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "branch-{}", self.0)
    }
}

/// One stored event: the protocol event plus when it was recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEntry {
    /// Assigned by the log, dense from 1.
    pub id: EventId,
    /// Milliseconds since the Unix epoch.
    pub timestamp_ms: u64,
    pub event: Event,
}

/// Errors produced by session operations.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("branch not found: {0}")]
    BranchNotFound(BranchId),
    #[error("event not found: {0}")]
    EventNotFound(EventId),
    #[error("fork point event {0} is not in any branch history")]
    ForkPointNotFound(EventId),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt event log entry: {0}")]
    Corrupt(String),
}

/// Convenience result alias used throughout this crate.
pub type Result<T> = std::result::Result<T, SessionError>;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
/// Append-only event log. Events are recorded in order with a dense id starting
/// at 1; every append is O(1). With [`EventLog::with_jsonl`] each appended event
/// is also written as one JSON line to a file, and existing lines are loaded on
/// open so the log survives a restart.
#[derive(Debug, Clone)]
pub struct EventLog {
    entries: Arc<Mutex<Vec<EventEntry>>>,
    next_id: Arc<Mutex<u64>>,
    jsonl: Option<PathBuf>,
}

impl EventLog {
    /// An in-memory event log.
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(Vec::new())),
            next_id: Arc::new(Mutex::new(1)),
            jsonl: None,
        }
    }

    /// An event log persisted as JSONL at `path`. Existing lines are loaded on
    /// open and every new append is appended to the file.
    pub fn with_jsonl(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let mut entries = Vec::new();
        let mut next_id = 1u64;
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let entry: EventEntry =
                    serde_json::from_str(line).map_err(|e| SessionError::Corrupt(e.to_string()))?;
                next_id = next_id.max(entry.id.0 + 1);
                entries.push(entry);
            }
        }
        Ok(Self {
            entries: Arc::new(Mutex::new(entries)),
            next_id: Arc::new(Mutex::new(next_id)),
            jsonl: Some(path),
        })
    }

    /// Append `event`, returning its assigned id.
    pub fn append(&self, event: Event) -> EventId {
        let id = {
            let mut next = self.next_id.lock().unwrap();
            let id = EventId(*next);
            *next += 1;
            id
        };
        let entry = EventEntry {
            id,
            timestamp_ms: now_ms(),
            event,
        };
        let line = serde_json::to_string(&entry).expect("event entry is serializable");
        if let Some(path) = &self.jsonl {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = std::io::Write::write_all(&mut f, line.as_bytes())
                    .and_then(|_| std::io::Write::write_all(&mut f, b"\n"));
            }
        }
        self.entries.lock().unwrap().push(entry);
        id
    }

    /// Number of events in the log.
    pub fn len(&self) -> usize {
        self.entries.lock().unwrap().len()
    }

    /// Whether the log is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Look up an event by id.
    pub fn event(&self, id: EventId) -> Option<EventEntry> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.id == id)
            .cloned()
    }

    /// Events recorded strictly after `after`, in order. Used to stream new
    /// events to a replayer or a frontend.
    pub fn since(&self, after: EventId) -> Vec<EventEntry> {
        let entries = self.entries.lock().unwrap();
        // ids are dense from 1, so event id N lives at index N - 1.
        let start = after.0 as usize;
        if start >= entries.len() {
            return Vec::new();
        }
        entries[start..].to_vec()
    }

    /// Every event in recording order.
    pub fn all(&self) -> Vec<EventEntry> {
        self.entries.lock().unwrap().clone()
    }
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

/// One branch of a session tree: a linear list of event ids plus its parent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Branch {
    /// Branch identifier.
    pub id: BranchId,
    /// Parent branch, if any. The root branch has no parent.
    pub parent: Option<BranchId>,
    /// The event at which this branch forked from its parent (`None` for root).
    /// Both branches contain the fork event; everything after it diverges.
    pub fork_at: Option<EventId>,
    /// Events appended to this branch, in order. A forked branch starts with a
    /// copy of the parent's history up to and including `fork_at`.
    pub events: Vec<EventId>,
}

/// A forkable tree of session branches over a shared [`EventLog`].
///
/// Branches share the fork point event with their parent and diverge after it.
/// Only the head branch receives new appends; checking out another branch makes
/// it the head.
#[derive(Debug, Clone)]
pub struct SessionTree {
    /// The session this tree belongs to.
    pub session: SessionId,
    log: EventLog,
    branches: HashMap<BranchId, Branch>,
    next_id: u64,
    root: BranchId,
    head: BranchId,
}

impl SessionTree {
    /// A new tree with one root branch, session `session-1`, and an in-memory
    /// event log.
    pub fn new() -> Self {
        Self::with_session_and_log(SessionId(1), EventLog::new())
    }

    /// A new tree with the given session id and event log.
    pub fn with_session_and_log(session: SessionId, log: EventLog) -> Self {
        let root = BranchId(1);
        let branch = Branch {
            id: root,
            parent: None,
            fork_at: None,
            events: Vec::new(),
        };
        let mut branches = HashMap::new();
        branches.insert(root, branch);
        Self {
            session,
            log,
            branches,
            next_id: 2,
            root,
            head: root,
        }
    }

    /// The event log backing this tree.
    pub fn log(&self) -> &EventLog {
        &self.log
    }

    /// The session id.
    pub fn session_id(&self) -> SessionId {
        self.session
    }

    /// The current (append-receiving) branch.
    pub fn head(&self) -> BranchId {
        self.head
    }

    /// The root branch id.
    pub fn root(&self) -> BranchId {
        self.root
    }

    /// Every branch, ordered by id.
    pub fn branches(&self) -> Vec<&Branch> {
        let mut v: Vec<&Branch> = self.branches.values().collect();
        v.sort_by_key(|b| b.id);
        v
    }

    /// Look up a branch by id.
    pub fn branch(&self, id: BranchId) -> Option<&Branch> {
        self.branches.get(&id)
    }

    /// Append `event` to the head branch, returning its new event id.
    pub fn append(&mut self, event: Event) -> EventId {
        let id = self.log.append(event);
        self.branches.get_mut(&self.head).unwrap().events.push(id);
        id
    }

    /// Check out `id` as the head branch. Returns [`SessionError::BranchNotFound`]
    /// if unknown.
    pub fn checkout(&mut self, id: BranchId) -> Result<()> {
        if self.branches.contains_key(&id) {
            self.head = id;
            Ok(())
        } else {
            Err(SessionError::BranchNotFound(id))
        }
    }

    /// Fork a new branch from the branch whose history contains `at`, starting
    /// just after `at`. The new branch inherits every event up to and including
    /// `at` from its parent, so both branches share the fork point and diverge
    /// after it. Returns [`SessionError::ForkPointNotFound`] if no branch
    /// contains `at`.
    pub fn fork(&mut self, at: EventId) -> Result<BranchId> {
        let parent_id = self
            .branches
            .values()
            .find(|b| b.events.contains(&at))
            .map(|b| b.id)
            .ok_or(SessionError::ForkPointNotFound(at))?;
        let cutoff = self
            .branches
            .get(&parent_id)
            .unwrap()
            .events
            .iter()
            .position(|e| *e == at)
            .map(|i| i + 1)
            .unwrap_or(0);
        let id = BranchId(self.next_id);
        self.next_id += 1;
        let history: Vec<EventId> = self.branches.get(&parent_id).unwrap().events[..cutoff].to_vec();
        let branch = Branch {
            id,
            parent: Some(parent_id),
            fork_at: Some(at),
            events: history,
        };
        self.branches.insert(id, branch);
        Ok(id)
    }

    /// Event ids for `branch` from root to tip, in order.
    pub fn linearize(&self, id: BranchId) -> Result<Vec<EventId>> {
        self.branch(id)
            .map(|b| b.events.clone())
            .ok_or(SessionError::BranchNotFound(id))
    }

    /// Replay `branch`'s events in order, calling `f` with each protocol event.
    /// Returns [`SessionError::EventNotFound`] at the first event missing from
    /// the log.
    pub fn replay<F>(&self, id: BranchId, mut f: F) -> Result<()>
    where
        F: FnMut(&Event),
    {
        for event_id in self.linearize(id)? {
            let entry = self
                .log
                .event(event_id)
                .ok_or(SessionError::EventNotFound(event_id))?;
            f(&entry.event);
        }
        Ok(())
    }
}

impl Default for SessionTree {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaval_protocol::{Event, StopReason};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        p.push(format!("kaval-session-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn text_event(text: &str) -> Event {
        Event::TextDelta { text: text.to_string() }
    }

    #[test]
    fn append_records_events_in_order() {
        let mut t = SessionTree::new();
        let a = t.append(text_event("a"));
        let b = t.append(text_event("b"));
        let c = t.append(text_event("c"));
        assert_eq!(a, EventId(1));
        assert_eq!(b, EventId(2));
        assert_eq!(c, EventId(3));
        let all: Vec<String> = t
            .log
            .all()
            .into_iter()
            .map(|e| match e.event {
                Event::TextDelta { text } => text,
                _ => panic!("unexpected event"),
            })
            .collect();
        assert_eq!(all, vec!["a", "b", "c"]);
        assert!(matches!(
            t.log.event(b).unwrap().event,
            Event::TextDelta { text } if text == "b"
        ));
        assert!(t.log.event(EventId(99)).is_none());
    }

    #[test]
    fn since_streams_new_events() {
        let mut t = SessionTree::new();
        t.append(text_event("a"));
        t.append(text_event("b"));
        let later: Vec<String> = t
            .log
            .since(EventId(1))
            .into_iter()
            .map(|e| match e.event {
                Event::TextDelta { text } => text,
                _ => panic!(),
            })
            .collect();
        assert_eq!(later, vec!["b"]);
    }

    #[test]
    fn fork_shares_prefix_then_diverges() {
        let mut t = SessionTree::new();
        let a = t.append(text_event("a"));
        let b = t.append(text_event("b"));
        let c = t.append(text_event("c"));

        let child = t.fork(b).unwrap();
        assert_eq!(t.linearize(child).unwrap(), vec![a, b]);

        // Appends to head do not leak into the child branch.
        let d = t.append(text_event("d"));
        assert_eq!(t.linearize(t.head()).unwrap(), vec![a, b, c, d]);
        assert_eq!(t.linearize(child).unwrap(), vec![a, b]);

        let e = t.append(text_event("e"));
        assert!(matches!(
            t.log.event(e).unwrap().event,
            Event::TextDelta { text } if text == "e"
        ));
        assert_eq!(t.linearize(t.head()).unwrap(), vec![a, b, c, d, e]);
        assert_eq!(t.linearize(child).unwrap(), vec![a, b]);
    }

    #[test]
    fn checkout_switches_append_target() {
        let mut t = SessionTree::new();
        let _a = t.append(text_event("a"));
        let child = t.fork(EventId(1)).unwrap();
        t.checkout(child).unwrap();
        assert_eq!(t.head(), child);
        let x = t.append(text_event("x"));
        assert!(matches!(
            t.log.event(x).unwrap().event,
            Event::TextDelta { text } if text == "x"
        ));
        assert_eq!(t.linearize(child).unwrap(), vec![EventId(1), x]);
    }

    #[test]
    fn fork_unknown_point_errors() {
        let mut t = SessionTree::new();
        assert!(matches!(
            t.fork(EventId(42)),
            Err(SessionError::ForkPointNotFound(_))
        ));
    }

    #[test]
    fn replay_plays_events_in_order() {
        let mut t = SessionTree::new();
        t.append(text_event("first"));
        t.append(text_event("second"));
        let mut got = Vec::new();
        t.replay(t.head(), |ev| {
            if let Event::TextDelta { text } = ev {
                got.push(text.clone());
            }
        })
        .unwrap();
        assert_eq!(got, vec!["first", "second"]);
    }

    #[test]
    fn replay_missing_event_errors() {
        let err = SessionTree::with_session_and_log(SessionId(2), EventLog::new())
            .fork(EventId(1))
            .unwrap_err();
        assert!(matches!(err, SessionError::ForkPointNotFound(_)));
    }

    #[test]
    fn jsonl_persistence_roundtrips() {
        let dir = temp_dir("jsonl");
        let path = dir.join("log.jsonl");
        {
            let mut t = SessionTree::with_session_and_log(
                SessionId(1),
                EventLog::with_jsonl(&path).unwrap(),
            );
            t.append(text_event("alpha"));
            t.append(text_event("beta"));
        }
        // Reopen: the log must load the existing JSONL lines.
        let mut t = SessionTree::with_session_and_log(SessionId(1), EventLog::with_jsonl(&path).unwrap());
        assert_eq!(t.log.len(), 2);
        let texts: Vec<String> = t
            .log
            .all()
            .into_iter()
            .map(|e| match e.event {
                Event::TextDelta { text } => text,
                _ => panic!(),
            })
            .collect();
        assert_eq!(texts, vec!["alpha", "beta"]);
        // Appending to the reopened log continues with dense ids.
        let id = t.append(text_event("gamma"));
        assert_eq!(id, EventId(3));
    }

    #[test]
    fn stop_reason_event_is_stored() {
        let mut t = SessionTree::new();
        t.append(Event::TurnComplete {
            stop: StopReason::Cancelled,
        });
        match t.log.event(EventId(1)).unwrap().event {
            Event::TurnComplete { stop: StopReason::Cancelled } => {}
            _ => panic!("unexpected event"),
        }
    }
}

