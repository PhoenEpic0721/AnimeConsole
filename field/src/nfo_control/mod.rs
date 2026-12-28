//! Single-episode command boundary. Only the isolated fixture can instantiate it.
//! Never deserialize a caller's Plan, destination, URL, or journal location.
mod fixture;
mod jellyfin;
mod loopback;
mod recovery;

use crate::{
    metadata::Episode,
    nfo_action::{Compensation, Plan, Readback, Restoration, Services, Status, Withdrawal},
    nfo_write::{Scope, Witness},
    ntfs::{self, absent, create, require},
};
use fixture::Lab;
use jellyfin::{Fields, Http, Target};
use recovery::{Direction, Evidence, Observation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const LIFETIME: u64 = 600;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn digest(value: &impl Serialize) -> io::Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn single(path: &Path) -> io::Result<Vec<u8>> {
    let f = ntfs::open(path, false, 1)?;
    require(ntfs::info(&f)?.1 == 1, "unexpected extra file link")?;
    ntfs::read(&f)
}

struct Selection {
    scope: Scope,
    witness: Witness,
    episode: Episode,
    source_digest: String,
    target: Target,
}

impl Selection {
    fn binding(&self, before: &Fields) -> io::Result<String> {
        digest(&(
            "ac02-episode-v1",
            &self.scope,
            &self.witness,
            &self.episode,
            &self.source_digest,
            &self.target,
            before,
        ))
    }
}

trait Source: Http {
    fn select(&self) -> io::Result<Selection>;
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepared {
    issued: u64,
    before: Fields,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WithdrawalGrant {
    operation: String,
    issued: u64,
}

struct Action<'a, S> {
    source: &'a S,
    plan: Plan,
    target: Target,
    before: Fields,
    expected: Fields,
    evidence: Option<Evidence>,
    clock: fn() -> u64,
}

impl<'a, S: Source> Action<'a, S> {
    fn bind(
        source: &'a S,
        selection: Selection,
        prepared: Prepared,
        clock: fn() -> u64,
    ) -> io::Result<Self> {
        let binding = selection.binding(&prepared.before)?;
        let expected = prepared.before.expected(&selection.episode)?;
        let plan = Plan::prepare(
            selection.scope,
            selection.witness,
            binding,
            &selection.episode,
            prepared.issued,
            prepared.issued.saturating_add(LIFETIME),
        )?;
        Ok(Self {
            source,
            plan,
            target: selection.target,
            before: prepared.before,
            expected,
            evidence: None,
            clock,
        })
    }

    fn prepare(source: &'a S, clock: fn() -> u64) -> io::Result<Self> {
        let selected = source.select()?;
        require(
            absent(&selected.witness.target.with_extension("nfo"))?,
            "sidecar already exists",
        )?;
        let prepared = Prepared {
            issued: clock(),
            before: selected.target.read(source, &selected.witness)?,
        };
        let bytes = serde_json::to_vec(&prepared)?;
        let action = Self::bind(source, selected, prepared, clock)?;
        create(&action.plan.scope.journal.join("prepared.json"), &bytes)?;
        Ok(action)
    }

    fn reopen(source: &'a S, operation: &str, clock: fn() -> u64) -> io::Result<Self> {
        let selected = source.select()?;
        let prepared =
            serde_json::from_slice(&single(&selected.scope.journal.join("prepared.json"))?)?;
        let bound = Self::bind(source, selected, prepared, clock)?;
        require(
            bound.id() == operation,
            "different operation or changed evidence",
        )?;
        Ok(bound)
    }

    fn id(&self) -> &str {
        &self.plan.witness.operation
    }

    fn record(&self, suffix: &str) -> std::path::PathBuf {
        self.plan
            .scope
            .journal
            .join(format!("{}.{suffix}", self.id()))
    }

    fn verify_selection(&self) -> io::Result<()> {
        require(
            self.source.select()?.binding(&self.before)? == self.plan.service_binding,
            "episode evidence changed",
        )
    }

    fn current(&self) -> io::Result<Fields> {
        let actual = self.target.read(self.source, &self.plan.witness)?;
        self.verify_selection()?;
        Ok(actual)
    }

    fn verify_baseline(&self) -> io::Result<()> {
        require(
            self.plan.read_baseline()? == digest(&self.before)?,
            "service baseline drift",
        )
    }

    // Grants are immutable. Renewal requires a separate explicit approval,
    // never a silent extension when an interrupted command is retried.
    fn withdrawal_grant(&self) -> io::Result<(Option<WithdrawalGrant>, std::path::PathBuf)> {
        let mut previous: Option<WithdrawalGrant> = None;
        for index in 0_u64.. {
            let path = self.record(&format!("withdraw-{index}.json"));
            if absent(&path)? {
                return Ok((previous, path));
            }
            let grant: WithdrawalGrant = serde_json::from_slice(&single(&path)?)?;
            require(
                grant.operation == self.id()
                    && grant.issued >= self.plan.issued_utc
                    && previous
                        .as_ref()
                        .is_none_or(|g| grant.issued >= g.issued.saturating_add(LIFETIME)),
                "withdrawal grant changed",
            )?;
            previous = Some(grant);
        }
        Err(io::Error::other("withdrawal history requires review"))
    }

    fn grant(&self) -> io::Result<()> {
        let (grant, _) = self.withdrawal_grant()?;
        require(
            grant.is_some_and(|g| {
                (g.issued..g.issued.saturating_add(LIFETIME)).contains(&(self.clock)())
            }),
            "withdrawal grant missing or expired",
        )
    }

    fn execute(&mut self, command: &str) -> io::Result<&'static str> {
        if self.stopped(command)? {
            return Ok("review_required");
        }
        let withdrawal = self.record("withdraw-0.json");
        let confirmed = self.record("confirmed");
        let plan = self.plan.clone();
        match command {
            "approve" => {
                require(
                    absent(&withdrawal)?
                        && absent(&plan.witness.target.with_extension("nfo"))?
                        && self.current()? == self.before,
                    "approval evidence changed",
                )?;
                plan.approve((self.clock)())?;
                Ok("approved")
            }
            "apply" => {
                require(absent(&withdrawal)?, "withdrawal already authorized")?;
                let current = self.source.select()?;
                require(
                    current.binding(&self.before)? == plan.service_binding,
                    "selection changed",
                )?;
                let result = plan.run(self.clock, Some(&current.episode), self)?;
                match result {
                    Status::Confirmed => {
                        if absent(&confirmed)? {
                            create(&confirmed, self.id().as_bytes())?;
                        }
                        require(
                            single(&confirmed)? == self.id().as_bytes(),
                            "confirmation changed",
                        )?;
                        Ok("confirmed")
                    }
                    Status::Expired => Ok("expired"),
                    Status::PublishedAwaitingReadback => Ok("awaiting_readback"),
                    Status::RefreshOutcomeUnknown => Ok("refresh_unknown"),
                    Status::PartialReadback => Ok("partial_readback"),
                    Status::ReviewRequired => Ok("review_required"),
                }
            }
            "approve-withdraw" => {
                self.verify_baseline()?;
                require(
                    single(&self.record("approved.json"))? == serde_json::to_vec(&plan)?
                        && single(&confirmed)? == self.id().as_bytes(),
                    "missing original approval or confirmation",
                )?;
                let (previous, path) = self.withdrawal_grant()?;
                let actual = self.current()?;
                require(
                    actual == self.expected || (previous.is_some() && actual == self.before),
                    "unconfirmed effect or changed item",
                )?;
                let grant = WithdrawalGrant {
                    operation: self.id().into(),
                    issued: (self.clock)(),
                };
                require(
                    grant.issued >= plan.issued_utc
                        && previous
                            .is_none_or(|p| grant.issued >= p.issued.saturating_add(LIFETIME)),
                    "invalid withdrawal time or grant still active",
                )?;
                create(&path, &serde_json::to_vec(&grant)?)?;
                Ok("withdrawal_approved")
            }
            "withdraw" => {
                self.verify_baseline()?;
                self.grant()?;
                require(
                    single(&confirmed)? == self.id().as_bytes(),
                    "missing confirmation",
                )?;
                if !absent(&plan.witness.target.with_extension("nfo"))? {
                    // Refuse drift before the first local move. After a crash,
                    // the journal determines whether rollback already occurred.
                    require(
                        self.current()? == self.expected,
                        "changed withdrawal target",
                    )?;
                    self.grant()?;
                }
                match plan.withdraw_and_reconcile(self)? {
                    Withdrawal::Restored => {
                        let restored = self.record("restored");
                        if absent(&restored)? {
                            create(&restored, self.id().as_bytes())?;
                        }
                        require(
                            single(&restored)? == self.id().as_bytes(),
                            "restoration record changed",
                        )?;
                        Ok("restored")
                    }
                    Withdrawal::AwaitingReadback => Ok("awaiting_restoration"),
                    Withdrawal::RefreshOutcomeUnknown => Ok("compensation_unknown"),
                    Withdrawal::PartialReadback => Ok("partial_restoration"),
                    Withdrawal::ReviewRequired => Ok("review_required"),
                }
            }
            _ => Err(io::Error::other("unsupported command")),
        }
    }
}

impl<S: Source> Services for Action<'_, S> {
    fn current_binding(&mut self, _: &Witness) -> io::Result<String> {
        self.source.select()?.binding(&self.before)
    }

    fn baseline(&mut self, _: &Plan) -> io::Result<String> {
        require(
            self.current()? == self.before,
            "Jellyfin changed before publication",
        )?;
        digest(&self.before)
    }

    fn readback(&mut self, _: &Plan) -> io::Result<Readback> {
        self.verify_baseline()?;
        Ok(match self.observe(Direction::Fill)? {
            Observation::Complete => Readback::Matches,
            Observation::Unchanged => Readback::Pending,
            Observation::Partial => Readback::Partial,
            Observation::Unknown => Readback::Unknown,
            Observation::Review => Readback::ReviewRequired,
        })
    }

    fn refresh_once(&mut self, plan: &Plan) -> io::Result<()> {
        require(
            self.current()? == self.before
                && absent(&self.record("withdraw-0.json"))?
                && plan.fresh((self.clock)()),
            "refresh no longer safe",
        )?;
        self.target.refresh(self.source)
    }
}

impl<S: Source> Compensation for Action<'_, S> {
    fn restoration(&mut self, _: &Plan, baseline: &str) -> io::Result<Restoration> {
        require(
            baseline == digest(&self.before)?,
            "withdrawal baseline changed",
        )?;
        Ok(match self.observe(Direction::Restore)? {
            Observation::Complete => Restoration::Restored,
            Observation::Unchanged => Restoration::NeedsRefresh,
            Observation::Partial => Restoration::Partial,
            Observation::Unknown => Restoration::Unknown,
            Observation::Review => Restoration::ReviewRequired,
        })
    }

    fn refresh_after_withdrawal_once(&mut self, plan: &Plan) -> io::Result<()> {
        require(
            self.current()? == self.expected && absent(&plan.witness.target.with_extension("nfo"))?,
            "withdrawal target changed",
        )?;
        self.grant()?;
        self.target.refresh(self.source)
    }
}

/// The only exported entry point. This executable has no production binding.
pub fn run_lab(args: &[String]) -> io::Result<serde_json::Value> {
    let (lab, state, operation, planned, evidence) = match args {
        [command, mode] if command == "prepare" => {
            let lab = Lab::new(mode)?;
            let action = Action::prepare(&lab, now)?;
            let planned = action.before.difference(&action.before, &action.expected);
            let operation = action.id().to_owned();
            (lab, "prepared", operation, Some(planned), None)
        }
        [command, session, operation] => {
            let lab = Lab::open(session)?;
            let mut action = Action::reopen(&lab, operation, now)?;
            let state = action.execute(command)?;
            let evidence = action.evidence;
            (lab, state, operation.clone(), None, evidence)
        }
        _ => {
            return Err(io::Error::other(
                "expected prepare MODE or COMMAND SESSION OPERATION",
            ));
        }
    };
    Ok(
        serde_json::json!({"session":lab.id, "operation":operation, "state":state,
        "planned":planned, "evidence":evidence,
        "isolated":true, "productionWrites":false, "service":"owned-loopback-fixture"}),
    )
}

#[cfg(test)]
mod tests;
