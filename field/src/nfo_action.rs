//! App-private authorization and recovery for a single fill-only sidecar action.
//! A production caller must supply trusted catalog and service adapters and
//! control access to the private journal. Only the opt-in lab exercises writes.
use crate::{
    metadata::Episode,
    nfo::{Decision, Facts, Sidecar, decide},
    nfo_write::{Outcome, Scope, Witness, Writer},
    ntfs::{absent, create, info, open, read, require},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io, path::PathBuf};

const MAX_LIFETIME: u64 = 900;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub scope: Scope,
    pub witness: Witness,
    /// Adapter digest of catalog episode, selected download and Jellyfin item.
    pub service_binding: String,
    pub nfo_sha256: String,
    pub issued_utc: u64,
    pub expires_utc: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Readback {
    Matches,
    Pending,
    Partial,
    ReviewRequired,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Confirmed,
    Expired,
    PublishedAwaitingReadback,
    RefreshOutcomeUnknown,
    PartialReadback,
    ReviewRequired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Restoration {
    Restored,
    NeedsRefresh,
    Partial,
    ReviewRequired,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Withdrawal {
    Restored,
    AwaitingReadback,
    RefreshOutcomeUnknown,
    PartialReadback,
    ReviewRequired,
}

/// The caller validates service responses against the exact subject, episode,
/// item, selected torrent file and catalog claim, and computes their binding.
pub trait Services {
    fn current_binding(&mut self, witness: &Witness) -> io::Result<String>;
    /// Snapshot the exact restorable service state for this item before writing.
    fn baseline(&mut self, plan: &Plan) -> io::Result<String>;
    fn readback(&mut self, plan: &Plan) -> io::Result<Readback>;
    /// The transport must send at most once and must not automatically retry.
    fn refresh_once(&mut self, plan: &Plan) -> io::Result<()>;
}

pub trait Compensation {
    /// NeedsRefresh means the exact affected item still carries the action's
    /// metadata. Unknown includes drift or inability to distinguish the effect.
    fn restoration(&mut self, plan: &Plan, baseline: &str) -> io::Result<Restoration>;
    /// Revalidate the target and permission at send time. Never retry a POST.
    fn refresh_after_withdrawal_once(&mut self, plan: &Plan) -> io::Result<()>;
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Plan {
    pub fn prepare(
        scope: Scope,
        mut witness: Witness,
        service_binding: String,
        episode: &Episode,
        issued_utc: u64,
        expires_utc: u64,
    ) -> io::Result<Self> {
        let nfo_sha256 = Self::content_hash(&witness, episode)?;
        witness.operation.clear();
        let mut result = Self {
            scope,
            witness,
            service_binding,
            nfo_sha256,
            issued_utc,
            expires_utc,
        };
        result.witness.operation = result.id()?;
        result.validate()?;
        Ok(result)
    }

    fn content_hash(w: &Witness, episode: &Episode) -> io::Result<String> {
        let facts = Facts {
            season: w.season,
            episode: w.episode,
            recorded: w.video,
            target: w.video,
            source: w.video,
            target_links: 2,
            sidecar: Sidecar::Absent,
        };
        match decide(&facts, Some(episode)) {
            Decision::Prepare { sha256, .. } => Ok(sha256),
            _ => Err(io::Error::other("episode metadata is not eligible")),
        }
    }

    fn id(&self) -> io::Result<String> {
        let mut body = self.clone();
        body.witness.operation.clear();
        Ok(hash(&serde_json::to_vec(&(
            "ac02-nfo-authorization-v1",
            body,
        ))?))
    }

    fn validate(&self) -> io::Result<()> {
        require(
            valid_hash(&self.service_binding)
                && valid_hash(&self.nfo_sha256)
                && self.issued_utc > 0
                && self.expires_utc > self.issued_utc
                && self.expires_utc - self.issued_utc <= MAX_LIFETIME
                && self.id()? == self.witness.operation,
            "invalid action authorization",
        )
    }

    pub(super) fn fresh(&self, now: u64) -> bool {
        (self.issued_utc..self.expires_utc).contains(&now)
    }

    fn auth_path(&self) -> PathBuf {
        self.scope
            .journal
            .join(format!("{}.approved.json", self.witness.operation))
    }

    fn attempt_path(&self) -> PathBuf {
        self.scope
            .journal
            .join(format!("{}.refresh-attempt", self.witness.operation))
    }

    fn baseline_path(&self) -> PathBuf {
        self.scope
            .journal
            .join(format!("{}.baseline.json", self.witness.operation))
    }

    fn withdrawal_attempt_path(&self) -> PathBuf {
        self.scope
            .journal
            .join(format!("{}.withdrawal-attempt", self.witness.operation))
    }

    pub(super) fn read_baseline(&self) -> io::Result<String> {
        let f = open(&self.baseline_path(), false, 1)?;
        let (operation, snapshot): (String, String) = serde_json::from_slice(&read(&f)?)?;
        require(
            info(&f)?.1 == 1 && operation == self.witness.operation && valid_hash(&snapshot),
            "invalid service baseline",
        )?;
        Ok(snapshot)
    }

    fn writer(&self) -> io::Result<Writer> {
        self.validate()?;
        Writer::acquire(self.scope.clone(), self.witness.clone())
    }

    /// Called only following explicit approval of this exact plan by the owner
    /// of the journal. A read-only observation must never call this entry point.
    pub fn approve(&self, now: u64) -> io::Result<()> {
        self.validate()?;
        require(self.fresh(now), "authorization window is closed")?;
        let _writer = self.writer()?;
        create(&self.auth_path(), &serde_json::to_vec(self)?)
    }

    fn check_file(path: &std::path::Path, expected: &[u8]) -> io::Result<()> {
        let f = open(path, false, 1)?;
        require(
            info(&f)?.1 == 1 && read(&f)? == expected,
            "action record changed",
        )
    }

    /// Run or reconcile the approved action under the file mutation lease.
    /// The clock callback is resampled after service calls. Expired plans may
    /// only verify an already-published sidecar and read existing service state.
    pub fn run(
        &self,
        clock: impl Fn() -> u64,
        episode: Option<&Episode>,
        services: &mut impl Services,
    ) -> io::Result<Status> {
        let writer = self.writer()?;
        Self::check_file(&self.auth_path(), &serde_json::to_vec(self)?)?;
        let attempt = self.attempt_path();
        let had_attempt = !absent(&attempt)?;
        if had_attempt {
            Self::check_file(&attempt, self.witness.operation.as_bytes())?;
        }
        if !writer.has_journal()? && (!self.fresh(clock()) || had_attempt) {
            require(!had_attempt, "refresh attempt without a media journal")?;
            return Ok(Status::Expired);
        }

        let published = writer.is_published(&self.nfo_sha256)?;
        if !published {
            require(!had_attempt, "refresh attempt without a verified sidecar")?;
            if !self.fresh(clock()) {
                return Ok(Status::Expired);
            }
            let episode = episode.ok_or_else(|| io::Error::other("fresh metadata required"))?;
            require(
                Self::content_hash(&self.witness, episode)? == self.nfo_sha256
                    && services.current_binding(&self.witness)? == self.service_binding,
                "episode or service identity changed",
            )?;
            let baseline = services.baseline(self)?;
            require(valid_hash(&baseline), "invalid service baseline")?;
            if !self.fresh(clock()) {
                return Ok(Status::Expired);
            }
            if absent(&self.baseline_path())? {
                require(
                    !writer.has_journal()?,
                    "staged operation has no service baseline",
                )?;
                create(
                    &self.baseline_path(),
                    &serde_json::to_vec(&(&self.witness.operation, &baseline))?,
                )?;
            } else {
                require(
                    self.read_baseline()? == baseline,
                    "service baseline changed",
                )?;
            }
            if !writer.has_journal()? {
                writer.prepare(episode)?;
            }
            if !self.fresh(clock()) {
                return Ok(Status::Expired);
            }
            writer.publish_bound(&self.nfo_sha256, true)?;
        }

        // A service round-trip can outlive the initial file check. Keep the
        // verified sidecar read-shared only through the complete refresh.
        let _published = writer.pin_published(&self.nfo_sha256)?;
        self.read_baseline()?;
        match services.readback(self) {
            Ok(Readback::Matches) => return Ok(Status::Confirmed),
            Ok(Readback::Partial) => return Ok(Status::PartialReadback),
            Ok(Readback::ReviewRequired) => return Ok(Status::ReviewRequired),
            _ if had_attempt => return Ok(Status::RefreshOutcomeUnknown),
            Ok(Readback::Pending) => (),
            _ => return Ok(Status::PublishedAwaitingReadback),
        }
        if !self.fresh(clock()) {
            return Ok(Status::PublishedAwaitingReadback);
        }
        require(
            services.current_binding(&self.witness)? == self.service_binding,
            "service binding changed before refresh",
        )?;
        if !self.fresh(clock()) {
            return Ok(Status::PublishedAwaitingReadback);
        }
        writer.publish_bound(&self.nfo_sha256, false)?;
        create(&attempt, self.witness.operation.as_bytes())?;
        if !self.fresh(clock()) {
            return Ok(Status::RefreshOutcomeUnknown);
        }
        let sent = services.refresh_once(self);
        match services.readback(self) {
            Ok(Readback::Matches) => Ok(Status::Confirmed),
            Ok(Readback::Partial) => Ok(Status::PartialReadback),
            Ok(Readback::ReviewRequired) => Ok(Status::ReviewRequired),
            Ok(Readback::Pending) if sent.is_ok() => Ok(Status::PublishedAwaitingReadback),
            _ => Ok(Status::RefreshOutcomeUnknown),
        }
    }

    /// Explicit compensation of the file effect. Jellyfin compensation remains
    /// a separate action because refresh effects cannot be rolled back locally.
    pub fn withdraw_sidecar(&self) -> io::Result<Outcome> {
        let writer = self.writer()?;
        Self::check_file(&self.auth_path(), &serde_json::to_vec(self)?)?;
        writer.rollback_bound(&self.nfo_sha256)
    }

    /// Called only after approval to compensate this operation. Keep the media
    /// lease from local withdrawal through remote readback. An absent baseline
    /// permits manual file-only recovery and prevents automated service writes.
    pub fn withdraw_and_reconcile(
        &self,
        services: &mut impl Compensation,
    ) -> io::Result<Withdrawal> {
        let writer = self.writer()?;
        Self::check_file(&self.auth_path(), &serde_json::to_vec(self)?)?;
        let baseline = self.read_baseline()?;
        let attempt = self.withdrawal_attempt_path();
        let had_attempt = !absent(&attempt)?;
        if had_attempt {
            Self::check_file(&attempt, self.witness.operation.as_bytes())?;
        }
        let _ = writer.rollback_bound(&self.nfo_sha256)?;
        match services.restoration(self, &baseline) {
            Ok(Restoration::Restored) => return Ok(Withdrawal::Restored),
            Ok(Restoration::Partial) => return Ok(Withdrawal::PartialReadback),
            Ok(Restoration::ReviewRequired) => return Ok(Withdrawal::ReviewRequired),
            _ if had_attempt => return Ok(Withdrawal::RefreshOutcomeUnknown),
            Ok(Restoration::NeedsRefresh) => (),
            _ => return Ok(Withdrawal::AwaitingReadback),
        }
        require(
            !absent(&self.attempt_path())?,
            "no recorded original refresh",
        )?;
        Self::check_file(&self.attempt_path(), self.witness.operation.as_bytes())?;
        create(&attempt, self.witness.operation.as_bytes())?;
        let sent = services.refresh_after_withdrawal_once(self);
        match services.restoration(self, &baseline) {
            Ok(Restoration::Restored) => Ok(Withdrawal::Restored),
            Ok(Restoration::Partial) => Ok(Withdrawal::PartialReadback),
            Ok(Restoration::ReviewRequired) => Ok(Withdrawal::ReviewRequired),
            Ok(Restoration::NeedsRefresh) if sent.is_ok() => Ok(Withdrawal::AwaitingReadback),
            _ => Ok(Withdrawal::RefreshOutcomeUnknown),
        }
    }
}

#[cfg(test)]
mod tests;
