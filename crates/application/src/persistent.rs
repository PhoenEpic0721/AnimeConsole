//! Durable mode shares the volatile observation rules. A validated history is
//! rebuilt inside each transaction and is never cached across commits.
use super::*;
use anime_storage::{SnapshotEntry, SnapshotLog};

pub type PersistentApplication = Application<SnapshotLog>;

// These are the four synthetic payloads, not live-service response schemas.
// Deserializing concrete structs rejects duplicate fields and unknown fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Qb {
    torrents: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feed {
    items: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Series {
    title: String,
    season: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Library {
    episodes: u32,
}

pub(super) fn valid_payload(snapshot: &TrustedSnapshot) -> bool {
    let text = &snapshot.payload;
    if snapshot.state == SnapshotState::TrustedEmpty {
        return text == "[]";
    }
    // Serde can deserialize a struct from a positional array. The synthetic
    // contract always requires named fields, even for single-field replies.
    if !valid_text(text, MAX_PAYLOAD) || !text.trim_start().starts_with('{') {
        return false;
    }
    match snapshot.service {
        ServiceKind::Qbittorrent => serde_json::from_str::<Qb>(text).is_ok_and(|q| q.torrents > 0),
        ServiceKind::Rss => serde_json::from_str::<Feed>(text).is_ok_and(|f| {
            !f.items.is_empty() && f.items.iter().all(|s| valid_text(s, MAX_PAYLOAD))
        }),
        ServiceKind::Bangumi => serde_json::from_str::<Series>(text)
            .is_ok_and(|s| s.season > 0 && valid_text(&s.title, MAX_PAYLOAD)),
        ServiceKind::Jellyfin => {
            serde_json::from_str::<Library>(text).is_ok_and(|l| l.episodes > 0)
        }
    }
}

pub(super) fn corrupt() -> AppError {
    AppError::Storage(StorageError::Corrupt)
}

impl MemoryHistory {
    pub(super) fn restore(rows: &[SnapshotEntry]) -> Result<Self, AppError> {
        let mut history = Self::default();
        for row in rows {
            let receipt: RequestReceipt =
                serde_json::from_str(&row.receipt).map_err(|_| corrupt())?;
            if serde_json::to_string(&receipt).map_err(|_| corrupt())? != row.receipt {
                return Err(corrupt());
            }
            history.restore_receipt(&row.key, receipt)?;
        }
        Ok(history)
    }

    pub(super) fn restore_receipt(
        &mut self,
        key: &str,
        receipt: RequestReceipt,
    ) -> Result<(), AppError> {
        let s = &receipt.snapshot;
        let expected = self
            .snapshots
            .get(&s.service)
            .map_or(0, |prior| prior.version);
        if !valid_text(key, MAX_KEY)
            || self.receipts.contains_key(key)
            || receipt.expected_version != expected
            || receipt.request_hash != request_digest(key, s.service, expected)
            || s.identity != s.service.synthetic_identity()
            || s.version <= expected
            || !valid_payload(s)
            || s.digest != digest(&(s.service, s.version, &s.state, &s.payload))
        {
            return Err(corrupt());
        }
        self.snapshots.insert(s.service, s.clone());
        self.receipts.insert(key.into(), receipt);
        Ok(())
    }
}

impl PersistentApplication {
    /// Explicitly create a new history. Retain both the store ID and log ID.
    pub fn create(store: Store, services: FakeServices) -> Result<Self, AppError> {
        let history = SnapshotLog::create(&store)?;
        Ok(Self {
            store,
            services,
            history,
        })
    }

    /// Missing, mismatched and unreadable logs are errors, even on first use.
    pub fn open(store: Store, services: FakeServices, id: &str) -> Result<Self, AppError> {
        let history = SnapshotLog::open(&store, id)?;
        let app = Self {
            store,
            services,
            history,
        };
        app.snapshots()?;
        Ok(app)
    }

    pub fn log_id(&self) -> &str {
        self.history.id()
    }

    pub fn snapshots(&self) -> Result<BTreeMap<ServiceKind, TrustedSnapshot>, AppError> {
        Ok(MemoryHistory::restore(&self.history.read()?)?.snapshots)
    }

    pub fn snapshot(&self, kind: ServiceKind) -> Result<Option<TrustedSnapshot>, AppError> {
        Ok(self.snapshots()?.remove(&kind))
    }

    pub fn observe(
        &mut self,
        key: &str,
        kind: ServiceKind,
        expected_version: u64,
    ) -> Result<ObserveOutcome, AppError> {
        self.history.observe(|rows| {
            let mut history = MemoryHistory::restore(rows)?;
            let outcome = history.observe(&mut self.services, key, kind, expected_version)?;
            let entry = match &outcome {
                ObserveOutcome::Replayed(_) => None,
                ObserveOutcome::Applied(snapshot) => {
                    if !valid_payload(snapshot) {
                        return Err(AppError::InvalidRequest);
                    }
                    let receipt = history.receipts.get(key).ok_or_else(corrupt)?;
                    Some(SnapshotEntry {
                        key: key.into(),
                        receipt: serde_json::to_string(receipt).map_err(|_| corrupt())?,
                    })
                }
            };
            Ok((outcome, entry))
        })
    }
}

#[cfg(test)]
mod tests;
