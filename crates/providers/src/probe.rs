//! Capability probing: run one cheap request per model and cache the result.
//!
//! Probing is intentionally conservative: it issues a tiny completion and, on
//! success, records the inferred [`Capabilities`] together with a timestamp.
//! The cache age is exposed so callers can decide when to re-probe.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::error::Result;
use crate::models::Capabilities;
use crate::provider::Provider;
use crate::types::{ChatRequest, Message};

/// How long a probe result is considered valid before re-probing.
pub const PROBE_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug)]
struct ProbeEntry {
    probed_at: Instant,
    capabilities: Capabilities,
}

/// Runs and caches capability probes keyed by model id.
#[derive(Debug, Default)]
pub struct CapabilityProbe {
    cache: Mutex<HashMap<String, ProbeEntry>>,
}

impl CapabilityProbe {
    /// Create an empty probe cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Probe `model` via `provider`, returning cached capabilities if fresh.
    ///
    /// A cheap one-token request is sent; success implies the model is
    /// reachable and its capabilities are inferred from the model id.
    pub async fn probe(&self, provider: &dyn Provider, model: &str) -> Result<Capabilities> {
        if let Some(cached) = self.cached(model) {
            return Ok(cached);
        }

        let req = ChatRequest::new(model).with_message(Message::user("ping"));
        let capabilities = match provider.complete(&req).await {
            Ok(_) => Capabilities::infer(model),
            Err(_) => Capabilities::default(),
        };

        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(
                model.to_string(),
                ProbeEntry {
                    probed_at: Instant::now(),
                    capabilities,
                },
            );
        }
        Ok(capabilities)
    }

    /// Age of the cached probe for `model`, or `None` if never probed.
    pub fn cache_age(&self, model: &str) -> Option<Duration> {
        let cache = self.cache.lock().ok()?;
        cache
            .get(model)
            .map(|entry| entry.probed_at.elapsed())
    }

    fn cached(&self, model: &str) -> Option<Capabilities> {
        let cache = self.cache.lock().ok()?;
        let entry = cache.get(model)?;
        if entry.probed_at.elapsed() < PROBE_TTL {
            Some(entry.capabilities)
        } else {
            None
        }
    }
}
