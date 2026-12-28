use super::*;
use crate::{
    metadata::Title,
    nfo_write::tests::{episode, fixture},
};
use std::cell::Cell;

const ISSUED: u64 = 1000;
const EXPIRES: u64 = 1030;

struct Mock {
    binding: String,
    observed: Readback,
    calls: u32,
    binding_calls: u32,
    baseline: String,
    fail_after_send: bool,
    readback_confirms: bool,
    advance_now: Option<std::rc::Rc<Cell<u64>>>,
}

impl Services for Mock {
    fn current_binding(&mut self, _: &Witness) -> io::Result<String> {
        self.binding_calls += 1;
        if let Some(t) = &self.advance_now {
            t.set(EXPIRES);
        }
        Ok(self.binding.clone())
    }

    fn readback(&mut self, plan: &Plan) -> io::Result<Readback> {
        assert!(plan.witness.target.with_extension("nfo").is_file());
        Ok(self.observed)
    }

    fn baseline(&mut self, _: &Plan) -> io::Result<String> {
        Ok(self.baseline.clone())
    }

    fn refresh_once(&mut self, plan: &Plan) -> io::Result<()> {
        assert!(plan.attempt_path().is_file());
        self.calls += 1;
        if self.readback_confirms {
            self.observed = Readback::Matches;
        }
        if self.fail_after_send {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "simulated lost response",
            ));
        }
        Ok(())
    }
}

fn setup() -> (Plan, Mock) {
    let (_, scope, witness) = fixture();
    let service_binding = hash(b"approved catalog, qB and Jellyfin identity");
    let plan = Plan::prepare(
        scope,
        witness,
        service_binding.clone(),
        &episode(),
        ISSUED,
        EXPIRES,
    )
    .unwrap();
    let mock = Mock {
        binding: service_binding,
        observed: Readback::Pending,
        calls: 0,
        binding_calls: 0,
        baseline: hash(b"pre-write Jellyfin state"),
        fail_after_send: false,
        readback_confirms: false,
        advance_now: None,
    };
    (plan, mock)
}

#[test]
fn rejects_unapproved_changed_and_expired_plans_before_publish() {
    let (plan, mut mock) = setup();
    assert!(plan.run(|| ISSUED, Some(&episode()), &mut mock).is_err());
    assert_eq!(mock.binding_calls, 0);
    plan.approve(ISSUED).unwrap();
    assert!(plan.approve(ISSUED).is_err());
    assert!(plan.approve(EXPIRES).is_err());
    let mut changed = plan.clone();
    changed.witness.subject += 1;
    assert!(changed.run(|| ISSUED, Some(&episode()), &mut mock).is_err());
    assert_eq!(
        plan.run(|| EXPIRES, None, &mut mock).unwrap(),
        Status::Expired
    );
    assert_eq!(mock.binding_calls, 0);
    let changed_title = Episode::Available(Title {
        id: 456,
        title: "unapproved title".into(),
        airdate: String::new(),
        description: String::new(),
    });
    assert!(
        plan.run(|| ISSUED, Some(&changed_title), &mut mock)
            .is_err()
    );
    mock.binding = hash(b"a changed selection");
    assert!(plan.run(|| ISSUED, Some(&episode()), &mut mock).is_err());
    assert!(!plan.witness.target.with_extension("nfo").exists());
    assert_eq!(mock.calls, 0);
}

#[test]
fn resamples_expiration_after_service_call_and_never_publishes_expired_stage() {
    let (plan, mut mock) = setup();
    plan.approve(ISSUED).unwrap();
    let shared = std::rc::Rc::new(Cell::new(ISSUED));
    mock.advance_now = Some(shared.clone());
    assert_eq!(
        plan.run(|| shared.get(), Some(&episode()), &mut mock)
            .unwrap(),
        Status::Expired
    );
    let writer = plan.writer().unwrap();
    assert!(!writer.has_journal().unwrap());
    create(
        &plan.baseline_path(),
        &serde_json::to_vec(&(&plan.witness.operation, &mock.baseline)).unwrap(),
    )
    .unwrap();
    writer.prepare(&episode()).unwrap();
    drop(writer);
    assert_eq!(
        plan.run(|| EXPIRES, None, &mut mock).unwrap(),
        Status::Expired
    );
    assert!(!plan.witness.target.with_extension("nfo").exists());
    assert_eq!(mock.calls, 0);
    assert_eq!(
        plan.withdraw_sidecar().unwrap(),
        Outcome::CancelledBeforePublication
    );
}

#[test]
fn published_unknown_refresh_reconciles_without_a_second_request() {
    let (plan, mut mock) = setup();
    plan.approve(ISSUED).unwrap();
    mock.observed = Readback::Unknown;
    assert_eq!(
        plan.run(|| ISSUED, Some(&episode()), &mut mock).unwrap(),
        Status::PublishedAwaitingReadback
    );
    mock.observed = Readback::Pending;
    mock.fail_after_send = true;
    assert_eq!(
        plan.run(|| ISSUED, None, &mut mock).unwrap(),
        Status::RefreshOutcomeUnknown
    );
    let reopened: Plan = serde_json::from_slice(&std::fs::read(plan.auth_path()).unwrap()).unwrap();
    let service_checks = mock.binding_calls;
    assert_eq!(
        reopened.run(|| ISSUED, None, &mut mock).unwrap(),
        Status::RefreshOutcomeUnknown
    );
    assert_eq!(mock.binding_calls, service_checks);
    mock.observed = Readback::Matches;
    assert_eq!(
        reopened.run(|| EXPIRES, None, &mut mock).unwrap(),
        Status::Confirmed
    );
    assert_eq!(mock.calls, 1);
    assert_eq!(reopened.withdraw_sidecar().unwrap(), Outcome::RolledBack);
    assert_eq!(
        reopened.withdraw_sidecar().unwrap(),
        Outcome::AlreadyRolledBack
    );
    assert!(reopened.run(|| ISSUED, None, &mut mock).is_err());
    assert_eq!(mock.calls, 1);
}

#[test]
fn fills_once_and_suppresses_refresh_with_unknown_or_already_matching_readback() {
    for observed in [Readback::Matches, Readback::Unknown, Readback::Pending] {
        let (plan, mut mock) = setup();
        plan.approve(ISSUED).unwrap();
        mock.observed = observed;
        mock.readback_confirms = true;
        let result = plan.run(|| ISSUED, Some(&episode()), &mut mock).unwrap();
        assert_eq!(
            result,
            if observed == Readback::Unknown {
                Status::PublishedAwaitingReadback
            } else {
                Status::Confirmed
            }
        );
        assert_eq!(mock.calls, u32::from(observed == Readback::Pending));
        assert_eq!(plan.attempt_path().exists(), observed == Readback::Pending);
        assert!(plan.witness.target.with_extension("nfo").is_file());
    }
}

#[test]
fn matching_series_digest_cannot_authorize_a_wrong_bangumi_subject() {
    let (_, scope, mut witness) = fixture();
    witness.subject += 1;
    let writer = Writer::acquire(scope, witness).unwrap();
    assert!(writer.prepare(&episode()).is_err());
    assert!(!writer.has_journal().unwrap());
}

#[test]
fn missing_or_changed_service_baseline_blocks_publication() {
    let (plan, mut mock) = setup();
    plan.approve(ISSUED).unwrap();
    let writer = plan.writer().unwrap();
    writer.prepare(&episode()).unwrap();
    drop(writer);
    assert!(plan.run(|| ISSUED, Some(&episode()), &mut mock).is_err());
    create(
        &plan.baseline_path(),
        &serde_json::to_vec(&(&plan.witness.operation, &mock.baseline)).unwrap(),
    )
    .unwrap();
    mock.baseline = hash(b"changed service metadata");
    assert!(plan.run(|| ISSUED, Some(&episode()), &mut mock).is_err());
    assert!(!plan.witness.target.with_extension("nfo").exists());
    assert_eq!(mock.calls, 0);
}

struct RestoreMock {
    expected: String,
    state: Restoration,
    calls: u32,
}

impl Compensation for RestoreMock {
    fn restoration(&mut self, plan: &Plan, baseline: &str) -> io::Result<Restoration> {
        assert_eq!(baseline, self.expected);
        assert!(!plan.witness.target.with_extension("nfo").exists());
        let e = plan.writer().err().expect("withdrawal holds writer lease");
        assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
        Ok(self.state)
    }

    fn refresh_after_withdrawal_once(&mut self, plan: &Plan) -> io::Result<()> {
        assert!(plan.withdrawal_attempt_path().is_file());
        self.calls += 1;
        Err(io::Error::new(io::ErrorKind::TimedOut, "lost response"))
    }
}

#[test]
fn lost_compensation_response_is_reconciled_without_resending() {
    let (plan, mut mock) = setup();
    plan.approve(ISSUED).unwrap();
    mock.readback_confirms = true;
    assert_eq!(
        plan.run(|| ISSUED, Some(&episode()), &mut mock).unwrap(),
        Status::Confirmed
    );
    let mut service = RestoreMock {
        expected: mock.baseline,
        state: Restoration::Unknown,
        calls: 0,
    };
    assert_eq!(
        plan.withdraw_and_reconcile(&mut service).unwrap(),
        Withdrawal::AwaitingReadback
    );
    assert_eq!(service.calls, 0);
    service.state = Restoration::NeedsRefresh;
    assert_eq!(
        plan.withdraw_and_reconcile(&mut service).unwrap(),
        Withdrawal::RefreshOutcomeUnknown
    );
    let reopened: Plan = serde_json::from_slice(&std::fs::read(plan.auth_path()).unwrap()).unwrap();
    assert_eq!(
        reopened.withdraw_and_reconcile(&mut service).unwrap(),
        Withdrawal::RefreshOutcomeUnknown
    );
    service.state = Restoration::Restored;
    assert_eq!(
        reopened.withdraw_and_reconcile(&mut service).unwrap(),
        Withdrawal::Restored
    );
    assert_eq!(service.calls, 1);
    assert!(plan.witness.target.is_file() && plan.witness.source.is_file());
}

#[test]
fn partial_or_review_never_requests_a_refresh_in_either_direction() {
    for (readback, status, restoration, withdrawal) in [
        (
            Readback::Partial,
            Status::PartialReadback,
            Restoration::Partial,
            Withdrawal::PartialReadback,
        ),
        (
            Readback::ReviewRequired,
            Status::ReviewRequired,
            Restoration::ReviewRequired,
            Withdrawal::ReviewRequired,
        ),
    ] {
        let (plan, mut mock) = setup();
        plan.approve(ISSUED).unwrap();
        mock.observed = readback;
        assert_eq!(
            plan.run(|| ISSUED, Some(&episode()), &mut mock).unwrap(),
            status
        );
        assert_eq!(mock.calls, 0);
        assert!(!plan.attempt_path().exists());

        // Use a distinct confirmed operation to check the withdrawal dispatch.
        let (plan, mut mock) = setup();
        plan.approve(ISSUED).unwrap();
        mock.readback_confirms = true;
        assert_eq!(
            plan.run(|| ISSUED, Some(&episode()), &mut mock).unwrap(),
            Status::Confirmed
        );
        let mut service = RestoreMock {
            expected: mock.baseline,
            state: restoration,
            calls: 0,
        };
        assert_eq!(
            plan.withdraw_and_reconcile(&mut service).unwrap(),
            withdrawal
        );
        assert_eq!(service.calls, 0);
        assert!(!plan.withdrawal_attempt_path().exists());
    }
}
