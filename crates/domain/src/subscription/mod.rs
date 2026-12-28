//! Offline qB rule templates, sample classification and comparison with supplied evidence.
//! All inputs are values. There is no operation executor or persistent ledger here.
mod evidence;
mod rule;
mod snapshot;

use crate::{Context, Error, MAX_BATCH, MAX_NAME_BYTES, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub use evidence::{ExistingRule, IdempotencyDecision, PriorOperation, RuleComparison};
use rule::Rule;
pub use rule::SubscriptionIntent;
use snapshot::Snapshot;
pub use snapshot::{Decision, EpisodeHit, Measurements, RssItem, SampleRow};

pub const SUBSCRIPTION_COMPILER_VERSION: &str = "ac02-subscriptions-3";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SubscriptionRequest {
    pub intent: SubscriptionIntent,
    pub items: Option<Vec<RssItem>>,
    pub snapshot_status: Option<String>,
    pub snapshot_feed_url: Option<String>,
    pub snapshot_complete: Option<bool>,
    pub snapshot_fresh: Option<bool>,
    pub snapshot_age_seconds: Option<u64>,
    pub snapshot_window_limit: Option<usize>,
    pub existing_rules: Option<Vec<ExistingRule>>,
    pub prior_operations: Option<Vec<PriorOperation>>,
    pub idempotency_key: Option<String>,
    pub owned_episodes: Option<Vec<u32>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SubscriptionBatchRequest {
    pub requests: Vec<SubscriptionRequest>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledSubscription {
    pub compiler_version: &'static str,
    pub source_binding: Value,
    pub disabled_rule_def: Value,
    pub enabled_rule_def: Value,
    pub disabled_rule_hash: String,
    pub enabled_rule_hash: String,
    pub target_enabled: bool,
    pub snapshot_hash: String,
    pub snapshot_samples_hash: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionPreview {
    pub snapshot_status: Option<String>,
    pub snapshot_known: bool,
    pub snapshot_complete: Option<bool>,
    pub snapshot_fresh: Option<bool>,
    pub snapshot_age_seconds: Option<u64>,
    pub shared_feed: bool,
    pub season: Option<u32>,
    pub positive_terms: Vec<String>,
    pub exclude_terms: Vec<String>,
    #[serde(flatten)]
    pub measurements: Measurements,
    pub can_save_draft: bool,
    pub rule_checks_pass: bool,
    pub enable_checks_pass: bool,
    pub draft_only: bool,
    pub write_blockers: Vec<String>,
    pub enable_blockers: Vec<String>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionResult {
    pub status: &'static str,
    pub show_id: String,
    pub rule_name: String,
    pub compile_hash: String,
    pub compiled: CompiledSubscription,
    pub preview: SubscriptionPreview,
    pub existing: RuleComparison,
    pub idempotency: IdempotencyDecision,
    pub can_execute: bool,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionBatchResult {
    pub compiler_version: &'static str,
    pub results: Vec<SubscriptionResult>,
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
// Only JSON values reach this function. serde_json's sorted map and compact UTF-8
// representation match the pinned P5 canonical JSON for the templates and samples.
fn digest(value: &Value) -> String {
    digest_bytes(value.to_string().as_bytes())
}

fn check_limits(reqs: &[SubscriptionRequest]) -> Result<()> {
    let mut item_count = 0;
    if reqs.is_empty() || reqs.len() > MAX_BATCH {
        return Err(Error("subscription_batch_size"));
    }
    for req in reqs {
        if req
            .snapshot_window_limit
            .is_some_and(|n| !(1..=MAX_BATCH).contains(&n))
        {
            return Err(Error("invalid_snapshot_window"));
        }
        item_count += req.items.as_ref().map_or(0, Vec::len);
        if item_count > MAX_BATCH
            || req
                .existing_rules
                .as_ref()
                .is_some_and(|v| v.len() > MAX_BATCH)
            || req
                .prior_operations
                .as_ref()
                .is_some_and(|v| v.len() > MAX_BATCH)
            || req
                .owned_episodes
                .as_ref()
                .is_some_and(|v| v.len() > MAX_BATCH || v.contains(&0))
        {
            return Err(Error("subscription_batch_size"));
        }
    }
    Ok(())
}

struct Prepared {
    request: SubscriptionRequest,
    snapshot: Snapshot,
}
impl Prepared {
    fn new(raw: &SubscriptionRequest) -> Result<Self> {
        let mut request = raw.clone();
        request.intent.normalize()?;
        if let Some(url) = &mut request.snapshot_feed_url {
            *url = rule::normalize_feed(url)?;
        }
        for item in request.items.iter_mut().flatten() {
            if let Some(url) = &mut item.feed_url {
                *url = rule::normalize_feed(url)?;
            }
        }
        // A full set of item-level bindings proves the same source as an explicit
        // snapshot binding. Normalize redundant fields before comparing snapshots.
        if let Some(items) = &mut request.items {
            if request.snapshot_feed_url.is_none()
                && !items.is_empty()
                && items
                    .iter()
                    .all(|it| it.feed_url.as_ref() == Some(&request.intent.feed_url))
            {
                request.snapshot_feed_url = Some(request.intent.feed_url.clone());
            }
            for item in items {
                if item.feed_url == request.snapshot_feed_url {
                    item.feed_url = None;
                }
            }
        }
        if let Some(owned) = &mut request.owned_episodes {
            owned.sort_unstable();
            owned.dedup();
        }
        let snapshot = Snapshot::new(&request)?;
        Ok(Self { request, snapshot })
    }
}

#[derive(Default)]
struct Scope {
    shared: bool,
    history_conflict: bool,
    blockers: Vec<String>,
}

fn sample_checks(snap: &Snapshot, rule: &Rule, m: &Measurements, blockers: &mut Vec<String>) {
    if !snap.known {
        blockers.push("snapshot_not_fresh_or_incomplete".into());
    }
    if m.total_samples == Some(0) {
        blockers.push("no_samples_available_can_save_draft_only".into());
    }
    if snap.missing_titles > 0 {
        blockers.push("sample_title_missing_cannot_prove_rule_safety".into());
    }
    if let Some(n) = m.unrecognized_count.filter(|&n| n > 0) {
        blockers.push(format!("unrecognized_samples_present:{n}"));
    }
    if let Some(n) = m.qb_vs_intent_gap_count.filter(|&n| n > 0) {
        blockers.push(format!("qb_filter_intent_mismatch:{n}"));
    }
    if !rule.supported {
        blockers.push("episode_filter_not_safely_modeled".into());
    }
}

fn compile(prepared: Prepared, mut scope: Scope) -> Result<SubscriptionResult> {
    let Prepared {
        request: req,
        snapshot: snap,
    } = prepared;
    let i = &req.intent;
    let rule = Rule::build(i)?;
    let mut enabled = rule.template.clone();
    enabled["enabled"] = Value::Bool(true);
    let target = if i.enabled { &enabled } else { &rule.template };
    let existing = evidence::compare_rule(&req, target, &mut scope.blockers)?;
    scope.shared |= evidence::shared_feed(&req);
    let m = snapshot::measure(&req, &snap, &rule, scope.shared)?;
    sample_checks(&snap, &rule, &m, &mut scope.blockers);
    if i.season.is_none() {
        scope.blockers.push("season_unspecified".into());
    }
    if i.save_path.is_empty() {
        scope.blockers.push("save_path_missing".into());
    }
    let binding = json!({"showId":i.show_id,"ruleName":i.rule_name,"feedUrl":i.feed_url,
        "sourceId":i.source_id,"bangumiId":i.bangumi_id,"mikanBangumiId":i.mikan_bangumi_id,"subgroupId":i.subgroup_id});
    // The history being queried is deliberately outside its own lookup hash.
    let request_hash = digest(
        &json!({"compilerVersion":SUBSCRIPTION_COMPILER_VERSION,"intent":i,
        "sourceBinding":binding,"sharedFeed":scope.shared,"snapshotHash":snap.hash,
        "ownedEpisodes":req.owned_episodes,"target":target}),
    );
    // A past success does not prove that the rule still exists or matches today.
    let target_confirmed = existing.state == "unchanged"
        && scope.blockers.as_slice() == ["same_name_rule_already_exists"]
        && (!i.enabled || m.matched_count.is_some_and(|n| n > 0));
    let idempotency = evidence::replay(
        &req,
        request_hash,
        target_confirmed,
        scope.history_conflict,
        &mut scope.blockers,
    )?;
    let write_blockers = scope.blockers;
    let mut enable_blockers = write_blockers.clone();
    if m.matched_count == Some(0) {
        enable_blockers.push("zero_matched_samples".into());
    }
    if m.qb_may_download_unrecognized
        .as_ref()
        .is_some_and(|v| !v.is_empty())
    {
        enable_blockers.push("qb_filter_would_download_unrecognized_samples".into());
    }
    let rule_checks_pass = write_blockers.is_empty();
    let enable_checks_pass = i.enabled && enable_blockers.is_empty();
    let blocked = !rule_checks_pass || (i.enabled && !enable_checks_pass);
    let status = if !snap.known {
        "unknown"
    } else if idempotency.state == "replay" && idempotency.replay_safe {
        "replay"
    } else if target_confirmed && write_blockers.len() == 1 {
        "unchanged"
    } else if blocked {
        "blocked"
    } else {
        "preview"
    };
    let compile_hash = digest(&json!({"requestHash":idempotency.current_request_hash,
        "existing":existing,"writeBlockers":write_blockers,"enableBlockers":enable_blockers}));
    let preview = SubscriptionPreview {
        snapshot_status: req.snapshot_status,
        snapshot_known: snap.known,
        snapshot_complete: req.snapshot_complete,
        snapshot_fresh: req.snapshot_fresh,
        snapshot_age_seconds: req.snapshot_age_seconds,
        shared_feed: scope.shared,
        season: i.season,
        positive_terms: rule.positive,
        exclude_terms: rule.negative,
        measurements: m,
        can_save_draft: snap.known,
        rule_checks_pass,
        enable_checks_pass,
        draft_only: !rule_checks_pass,
        write_blockers,
        enable_blockers,
    };
    let compiled = CompiledSubscription {
        compiler_version: SUBSCRIPTION_COMPILER_VERSION,
        source_binding: binding,
        disabled_rule_hash: digest(&rule.template),
        enabled_rule_hash: digest(&enabled),
        disabled_rule_def: rule.template,
        enabled_rule_def: enabled,
        target_enabled: i.enabled,
        snapshot_hash: snap.hash,
        snapshot_samples_hash: snap.samples_hash,
    };
    Ok(SubscriptionResult {
        status,
        show_id: req.intent.show_id,
        rule_name: req.intent.rule_name,
        compile_hash,
        compiled,
        preview,
        existing,
        idempotency,
        can_execute: false,
    })
}

pub fn compile_subscription(req: &SubscriptionRequest) -> Result<SubscriptionResult> {
    check_limits(std::slice::from_ref(req))?;
    compile(Prepared::new(req)?, Scope::default())
}

pub fn compile_subscription_batch(
    req: &SubscriptionBatchRequest,
) -> Result<SubscriptionBatchResult> {
    check_limits(&req.requests)?;
    let mut ordered = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut feeds: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for raw in &req.requests {
        let prepared = Prepared::new(raw)?;
        let i = &prepared.request.intent;
        if let Some(key) = &raw.idempotency_key {
            if !keys.insert(key) {
                return Err(Error("duplicate_batch_idempotency_key"));
            }
        }
        *names.entry(i.rule_name.to_lowercase()).or_insert(0) += 1;
        let (owners, snapshots) = feeds.entry(i.feed_url.clone()).or_default();
        owners.insert(i.show_id.clone());
        snapshots.insert(prepared.snapshot.hash.clone());
        let key = (i.show_id.clone(), i.rule_name.clone(), i.feed_url.clone());
        if ordered.insert(key, prepared).is_some() {
            return Err(Error("duplicate_subscription_identity"));
        }
    }
    let mut results = Vec::with_capacity(ordered.len());
    let observed = evidence::BatchEvidence::collect(&req.requests);
    for ((_, name, feed), prepared) in ordered {
        let (owners, snapshots) = &feeds[&feed];
        let mut scope = Scope {
            shared: owners.len() > 1,
            ..Default::default()
        };
        if snapshots.len() > 1 {
            scope.blockers.push("inconsistent_feed_snapshots".into());
        }
        if names[&name.to_lowercase()] > 1 {
            scope.blockers.push("batch_rule_name_collision".into());
        }
        observed.check(&prepared.request, &mut scope);
        results.push(compile(prepared, scope)?);
    }
    Ok(SubscriptionBatchResult {
        compiler_version: SUBSCRIPTION_COMPILER_VERSION,
        results,
    })
}
