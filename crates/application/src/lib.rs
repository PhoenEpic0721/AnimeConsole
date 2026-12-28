//! Observe fixed in-process services. The caller explicitly chooses volatile
//! history, a durable snapshot log, or a synthetic schedule with its own log.
#![forbid(unsafe_code)]

pub mod host;
mod persistent;
pub mod recovery;
pub mod runtime;
pub mod scheduler;
pub mod shadow;
pub use persistent::PersistentApplication;

use anime_storage::{Error as StorageError, State, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const MAX_KEY: usize = 128;
const MAX_PAYLOAD: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum ServiceKind {
    Qbittorrent,
    Rss,
    Bangumi,
    Jellyfin,
}

impl ServiceKind {
    pub const ALL: [Self; 4] = [Self::Qbittorrent, Self::Rss, Self::Bangumi, Self::Jellyfin];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Qbittorrent => "qbittorrent",
            Self::Rss => "rss",
            Self::Bangumi => "bangumi",
            Self::Jellyfin => "jellyfin",
        }
    }

    pub const fn synthetic_identity(self) -> &'static str {
        match self {
            Self::Qbittorrent => "synthetic://qbittorrent",
            Self::Rss => "synthetic://rss",
            Self::Bangumi => "synthetic://bangumi",
            Self::Jellyfin => "synthetic://jellyfin",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Permission {
    Read,
    Denied,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum FailureKind {
    Unavailable,
    Timeout,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Reply {
    Current { version: u64, payload: String },
    Empty { version: u64 },
    Failed(FailureKind),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ServiceReply {
    pub identity: String,
    pub permission: Permission,
    pub reply: Reply,
}

impl ServiceReply {
    pub fn current(identity: impl Into<String>, version: u64, payload: impl Into<String>) -> Self {
        Self {
            identity: identity.into(),
            permission: Permission::Read,
            reply: Reply::Current {
                version,
                payload: payload.into(),
            },
        }
    }

    pub fn empty(identity: impl Into<String>, version: u64) -> Self {
        Self {
            identity: identity.into(),
            permission: Permission::Read,
            reply: Reply::Empty { version },
        }
    }

    pub fn failure(identity: impl Into<String>, failure: FailureKind) -> Self {
        Self {
            identity: identity.into(),
            permission: Permission::Read,
            reply: Reply::Failed(failure),
        }
    }

    pub fn denied(identity: impl Into<String>, version: u64, payload: impl Into<String>) -> Self {
        Self {
            identity: identity.into(),
            permission: Permission::Denied,
            reply: Reply::Current {
                version,
                payload: payload.into(),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct FakeServices {
    replies: BTreeMap<ServiceKind, ServiceReply>,
    reads: BTreeMap<ServiceKind, u32>,
    advance: bool,
}

impl FakeServices {
    /// Four fixed in-process services. The identities are synthetic constants,
    /// and no address or credential can be supplied to this constructor.
    pub fn synthetic() -> Self {
        let mut replies = BTreeMap::new();
        for kind in ServiceKind::ALL {
            let payload = match kind {
                ServiceKind::Qbittorrent => r#"{"torrents":1}"#,
                ServiceKind::Rss => r#"{"items":["S01E01"]}"#,
                ServiceKind::Bangumi => r#"{"title":"合成番剧","season":1}"#,
                ServiceKind::Jellyfin => r#"{"episodes":1}"#,
            };
            replies.insert(
                kind,
                ServiceReply::current(kind.synthetic_identity(), 1, payload),
            );
        }
        Self {
            replies,
            reads: BTreeMap::new(),
            advance: false,
        }
    }

    /// Only the desktop demo uses a changing sequence of in-memory revisions.
    /// Static fixtures retain strict stale-response behavior.
    pub fn advancing_demo() -> Self {
        Self {
            advance: true,
            ..Self::synthetic()
        }
    }

    pub fn set(&mut self, kind: ServiceKind, reply: ServiceReply) {
        self.replies.insert(kind, reply);
    }

    pub fn read_count(&self, kind: ServiceKind) -> u32 {
        self.reads.get(&kind).copied().unwrap_or(0)
    }

    fn read(&mut self, kind: ServiceKind) -> Result<ServiceReply, AppError> {
        let count = self.reads.entry(kind).or_default();
        *count = count.checked_add(1).ok_or(AppError::InvalidRequest)?;
        let reply = self.replies.get_mut(&kind).ok_or(AppError::Unavailable)?;
        let current = reply.clone();
        if self.advance {
            if let Reply::Current { version, .. } = &mut reply.reply {
                *version = version.checked_add(1).ok_or(AppError::InvalidRequest)?;
            }
        }
        Ok(current)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum SnapshotState {
    Current,
    TrustedEmpty,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedSnapshot {
    pub service: ServiceKind,
    pub identity: String,
    pub version: u64,
    pub state: SnapshotState,
    pub payload: String,
    pub digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ObserveOutcome {
    Applied(TrustedSnapshot),
    Replayed(TrustedSnapshot),
}

#[derive(Debug, Eq, PartialEq)]
pub enum AppError {
    Storage(StorageError),
    InvalidRequest,
    ClockReversed,
    PermissionDenied,
    IdentityMismatch,
    StaleVersion,
    KeyReused,
    Unavailable,
    Timeout,
}

impl From<StorageError> for AppError {
    fn from(error: StorageError) -> Self {
        Self::Storage(error)
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AC02 application: {self:?}")
    }
}

impl std::error::Error for AppError {}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RequestReceipt {
    expected_version: u64,
    request_hash: String,
    snapshot: TrustedSnapshot,
}

#[derive(Clone, Debug, Default)]
pub struct MemoryHistory {
    snapshots: BTreeMap<ServiceKind, TrustedSnapshot>,
    receipts: BTreeMap<String, RequestReceipt>,
}

#[derive(Clone, Debug)]
pub struct Application<H = MemoryHistory> {
    store: Store,
    services: FakeServices,
    history: H,
}

impl<H> Application<H> {
    /// Reads the durable synthetic shelf. Service observations do not mutate it.
    pub fn shelf(&self) -> Result<State, AppError> {
        Ok(self.store.read()?)
    }

    /// The only mutable dependency exposed by this crate is the in-process
    /// fake-service set used by offline tests and examples.
    pub fn fake_services_mut(&mut self) -> &mut FakeServices {
        &mut self.services
    }
}

impl Application {
    /// Volatile mode for the original in-process checks. No fallback from disk.
    pub fn new(store: Store, services: FakeServices) -> Self {
        Self {
            store,
            services,
            history: MemoryHistory::default(),
        }
    }

    pub fn snapshot(&self, kind: ServiceKind) -> Option<TrustedSnapshot> {
        self.history.snapshots.get(&kind).cloned()
    }

    /// Observe one fake service. A successful current or empty response is
    /// committed to the in-process trusted snapshot map. Failures, permission
    /// errors, identity mismatches, stale versions, and malformed payloads do
    /// not replace the last trusted snapshot or the durable shelf.
    pub fn observe(
        &mut self,
        key: &str,
        kind: ServiceKind,
        expected_version: u64,
    ) -> Result<ObserveOutcome, AppError> {
        self.history
            .observe(&mut self.services, key, kind, expected_version)
    }
}

fn request_digest(key: &str, kind: ServiceKind, expected_version: u64) -> String {
    digest(&("ac02-service-v1", key, kind, expected_version))
}

impl MemoryHistory {
    fn observe(
        &mut self,
        services: &mut FakeServices,
        key: &str,
        kind: ServiceKind,
        expected_version: u64,
    ) -> Result<ObserveOutcome, AppError> {
        if !valid_text(key, MAX_KEY) {
            return Err(AppError::InvalidRequest);
        }
        let request_hash = request_digest(key, kind, expected_version);
        if let Some(receipt) = self.receipts.get(key) {
            return if receipt.request_hash == request_hash {
                Ok(ObserveOutcome::Replayed(receipt.snapshot.clone()))
            } else {
                Err(AppError::KeyReused)
            };
        }

        let prior_version = self.snapshots.get(&kind).map_or(0, |s| s.version);
        if prior_version != expected_version {
            return Err(AppError::StaleVersion);
        }
        let reply = services.read(kind)?;
        if reply.permission != Permission::Read {
            return Err(AppError::PermissionDenied);
        }
        if reply.identity != kind.synthetic_identity() {
            return Err(AppError::IdentityMismatch);
        }
        let (version, state, payload) = match reply.reply {
            Reply::Current { version, payload } => {
                if !valid_text(&payload, MAX_PAYLOAD) {
                    return Err(AppError::InvalidRequest);
                }
                (version, SnapshotState::Current, payload)
            }
            Reply::Empty { version } => (version, SnapshotState::TrustedEmpty, "[]".into()),
            Reply::Failed(FailureKind::Unavailable) => return Err(AppError::Unavailable),
            Reply::Failed(FailureKind::Timeout) => return Err(AppError::Timeout),
        };
        if version <= expected_version {
            return Err(AppError::StaleVersion);
        }
        let snapshot_digest = digest(&(kind, version, &state, &payload));
        let snapshot = TrustedSnapshot {
            service: kind,
            identity: reply.identity,
            version,
            state,
            payload,
            digest: snapshot_digest,
        };
        self.snapshots.insert(kind, snapshot.clone());
        self.receipts.insert(
            key.into(),
            RequestReceipt {
                expected_version,
                request_hash,
                snapshot: snapshot.clone(),
            },
        );
        Ok(ObserveOutcome::Applied(snapshot))
    }
}

fn valid_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
}

fn digest(data: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(data).expect("synthetic application values serialize");
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anime_storage::{Episode, Outcome};

    fn app() -> Result<Application, AppError> {
        Ok(Application::new(
            Store::create()?,
            FakeServices::synthetic(),
        ))
    }

    fn shelf_episode() -> Episode {
        Episode {
            show_id: "synthetic-show".into(),
            season: 1,
            number: 1,
            stable_key: "synthetic|S01E01.mkv".into(),
            revision: None,
        }
    }

    #[test]
    fn all_four_services_have_readable_trusted_snapshots() -> Result<(), AppError> {
        let mut app = app()?;
        for kind in ServiceKind::ALL {
            let outcome = app.observe(&format!("observe-{}", kind.name()), kind, 0)?;
            assert!(matches!(outcome, ObserveOutcome::Applied(_)));
            let snapshot = app.snapshot(kind).expect("snapshot is stored");
            assert_eq!(snapshot.identity, kind.synthetic_identity());
            assert_eq!(snapshot.version, 1);
        }
        assert_eq!(app.shelf()?.generation, 0);
        Ok(())
    }

    #[test]
    fn trusted_empty_does_not_clear_the_durable_shelf() -> Result<(), AppError> {
        let store = Store::create()?;
        store.record("shelf", 0, &shelf_episode())?;
        let mut app = Application::new(store, FakeServices::synthetic());
        let before = app.shelf()?;
        app.fake_services_mut().set(
            ServiceKind::Rss,
            ServiceReply::empty(ServiceKind::Rss.synthetic_identity(), 1),
        );
        let outcome = app.observe("empty-rss", ServiceKind::Rss, 0)?;
        assert!(matches!(outcome, ObserveOutcome::Applied(_)));
        assert_eq!(
            app.snapshot(ServiceKind::Rss).unwrap().state,
            SnapshotState::TrustedEmpty
        );
        assert_eq!(app.shelf()?, before);
        Ok(())
    }

    #[test]
    fn failed_read_keeps_last_trusted_snapshot_and_shelf() -> Result<(), AppError> {
        let mut app = app()?;
        app.observe("first", ServiceKind::Bangumi, 0)?;
        let snapshot = app.snapshot(ServiceKind::Bangumi).unwrap();
        let shelf = app.shelf()?;
        app.fake_services_mut().set(
            ServiceKind::Bangumi,
            ServiceReply::failure(
                ServiceKind::Bangumi.synthetic_identity(),
                FailureKind::Timeout,
            ),
        );
        assert_eq!(
            app.observe("timeout", ServiceKind::Bangumi, 1),
            Err(AppError::Timeout)
        );
        assert_eq!(app.snapshot(ServiceKind::Bangumi).unwrap(), snapshot);
        assert_eq!(app.shelf()?, shelf);
        Ok(())
    }

    #[test]
    fn permission_and_identity_are_rejected_without_a_snapshot() -> Result<(), AppError> {
        let mut app = app()?;
        app.fake_services_mut().set(
            ServiceKind::Qbittorrent,
            ServiceReply::denied(ServiceKind::Qbittorrent.synthetic_identity(), 1, "{}"),
        );
        assert_eq!(
            app.observe("denied", ServiceKind::Qbittorrent, 0),
            Err(AppError::PermissionDenied)
        );
        assert!(app.snapshot(ServiceKind::Qbittorrent).is_none());
        app.fake_services_mut().set(
            ServiceKind::Qbittorrent,
            ServiceReply::current("synthetic://other", 1, "{}"),
        );
        assert_eq!(
            app.observe("wrong-identity", ServiceKind::Qbittorrent, 0),
            Err(AppError::IdentityMismatch)
        );
        assert!(app.snapshot(ServiceKind::Qbittorrent).is_none());
        Ok(())
    }

    #[test]
    fn stale_versions_are_rejected_and_previous_state_is_retained() -> Result<(), AppError> {
        let mut app = app()?;
        app.fake_services_mut().set(
            ServiceKind::Jellyfin,
            ServiceReply::current(ServiceKind::Jellyfin.synthetic_identity(), 2, "{\"v\":2}"),
        );
        app.observe("first-jellyfin", ServiceKind::Jellyfin, 0)?;
        let snapshot = app.snapshot(ServiceKind::Jellyfin).unwrap();
        app.fake_services_mut().set(
            ServiceKind::Jellyfin,
            ServiceReply::current(ServiceKind::Jellyfin.synthetic_identity(), 1, "{\"v\":1}"),
        );
        assert_eq!(
            app.observe("stale-jellyfin", ServiceKind::Jellyfin, 2),
            Err(AppError::StaleVersion)
        );
        assert_eq!(app.snapshot(ServiceKind::Jellyfin).unwrap(), snapshot);
        Ok(())
    }

    #[test]
    fn retry_replays_without_a_second_fake_service_read() -> Result<(), AppError> {
        let mut app = app()?;
        let first = app.observe("retry", ServiceKind::Rss, 0)?;
        assert_eq!(app.fake_services_mut().read_count(ServiceKind::Rss), 1);
        app.fake_services_mut().set(
            ServiceKind::Rss,
            ServiceReply::current(ServiceKind::Rss.synthetic_identity(), 2, "{\"new\":true}"),
        );
        let second = app.observe("retry", ServiceKind::Rss, 0)?;
        assert!(matches!(second, ObserveOutcome::Replayed(_)));
        assert_eq!(
            first,
            match second {
                ObserveOutcome::Replayed(snapshot) => ObserveOutcome::Applied(snapshot),
                other => other,
            }
        );
        assert_eq!(app.fake_services_mut().read_count(ServiceKind::Rss), 1);
        assert_eq!(
            app.observe("retry", ServiceKind::Rss, 1),
            Err(AppError::KeyReused)
        );
        Ok(())
    }

    #[test]
    fn malformed_payload_is_rejected_without_replacing_state() -> Result<(), AppError> {
        let mut app = app()?;
        app.observe("good", ServiceKind::Rss, 0)?;
        let old = app.snapshot(ServiceKind::Rss).unwrap();
        app.fake_services_mut().set(
            ServiceKind::Rss,
            ServiceReply::current(ServiceKind::Rss.synthetic_identity(), 2, "bad\nvalue"),
        );
        assert_eq!(
            app.observe("bad", ServiceKind::Rss, 1),
            Err(AppError::InvalidRequest)
        );
        assert_eq!(app.snapshot(ServiceKind::Rss).unwrap(), old);
        Ok(())
    }

    #[test]
    fn shelf_write_remains_explicitly_owned_by_storage() -> Result<(), AppError> {
        let mut app = app()?;
        let before = app.shelf()?;
        app.observe("observe-only", ServiceKind::Bangumi, 0)?;
        assert_eq!(app.shelf()?.digest(), before.digest());
        assert_eq!(app.shelf()?.operations.len(), 0);
        assert_eq!(app.shelf()?.episodes.len(), 0);
        let store = app.store.clone();
        assert_eq!(
            store.record("explicit", 0, &shelf_episode())?,
            Outcome::Applied(1)
        );
        assert_eq!(app.shelf()?.generation, 1);
        Ok(())
    }
}
