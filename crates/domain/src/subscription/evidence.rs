//! Compare caller-supplied observations only. Never return an existing raw template.
use super::*;

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExistingRule {
    pub show_id: String,
    pub rule_name: String,
    pub rule_def: serde_json::Map<String, Value>,
}
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PriorOperation {
    pub idempotency_key: String,
    pub request_hash: String,
    pub status: String,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdempotencyDecision {
    pub state: &'static str,
    pub current_request_hash: String,
    pub replay_safe: bool,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleComparison {
    pub state: &'static str,
    pub observed_hash: Option<String>,
    pub changed_fields: Option<Vec<String>>,
}

fn affected_feeds(rule: &ExistingRule) -> impl Iterator<Item = String> + '_ {
    rule.rule_def
        .get("affectedFeeds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| rule::normalize_feed(v.as_str()?).ok())
}

// Other requests may contain evidence omitted or contradicted by this one. It
// can prevent a positive decision, but never supplies a missing inventory.
#[derive(Default)]
pub(super) struct BatchEvidence<'a> {
    rules: BTreeMap<String, Vec<&'a ExistingRule>>,
    operations: BTreeMap<&'a str, Vec<&'a PriorOperation>>,
    owners: BTreeMap<String, BTreeSet<&'a str>>,
}

impl<'a> BatchEvidence<'a> {
    pub fn collect(requests: &'a [SubscriptionRequest]) -> Self {
        let mut batch = Self::default();
        for req in requests {
            for rule in req.existing_rules.iter().flatten() {
                batch
                    .rules
                    .entry(rule.rule_name.to_lowercase())
                    .or_default()
                    .push(rule);
                for feed in affected_feeds(rule) {
                    batch.owners.entry(feed).or_default().insert(&rule.show_id);
                }
            }
            for op in req.prior_operations.iter().flatten() {
                batch
                    .operations
                    .entry(&op.idempotency_key)
                    .or_default()
                    .push(op);
            }
        }
        batch
    }

    pub fn check(&self, req: &SubscriptionRequest, scope: &mut Scope) {
        let i = &req.intent;
        scope.shared |= self
            .owners
            .get(&i.feed_url)
            .is_some_and(|owners| owners.iter().any(|owner| *owner != i.show_id));
        let name = i.rule_name.to_lowercase();
        if let (Some(inventory), Some(seen)) = (&req.existing_rules, self.rules.get(&name)) {
            let own = inventory
                .iter()
                .find(|r| r.rule_name.to_lowercase() == name);
            if seen.iter().any(|r| Some(*r) != own) {
                scope.blockers.push("inconsistent_rule_inventory".into());
            }
        }
        if let (Some(key), Some(history)) = (&req.idempotency_key, &req.prior_operations) {
            let own = history.iter().find(|op| &op.idempotency_key == key);
            scope.history_conflict = self
                .operations
                .get(key.as_str())
                .is_some_and(|seen| seen.iter().any(|op| Some(*op) != own));
        }
    }
}

pub(super) fn shared_feed(req: &SubscriptionRequest) -> bool {
    let i = &req.intent;
    req.items.iter().flatten().any(|row| {
        row.feed_url.as_ref().is_none_or(|url| url == &i.feed_url)
            && row.show_id.as_ref().is_some_and(|sid| sid != &i.show_id)
    }) || req
        .existing_rules
        .iter()
        .flatten()
        .any(|r| r.show_id != i.show_id && affected_feeds(r).any(|url| url == i.feed_url))
}

fn differences(
    old: &serde_json::Map<String, Value>,
    target: &Value,
    prefix: &str,
    fields: &mut Vec<String>,
) {
    if let Some(desired) = target.as_object() {
        for (name, value) in desired {
            if old.get(name) == Some(value) {
                continue;
            }
            let field = format!("{prefix}{name}");
            if let Some(map) = old
                .get(name)
                .and_then(Value::as_object)
                .filter(|_| value.is_object())
            {
                differences(map, value, &format!("{field}."), fields);
            } else {
                fields.push(field);
            }
        }
        if old.keys().any(|name| !desired.contains_key(name)) {
            fields.push(format!("{prefix}<extra>"));
        }
    }
}

pub(super) fn compare_rule(
    req: &SubscriptionRequest,
    target: &Value,
    blockers: &mut Vec<String>,
) -> Result<RuleComparison> {
    let i = &req.intent;
    let mut result = RuleComparison {
        state: "unknown",
        observed_hash: None,
        changed_fields: None,
    };
    let Some(rules) = &req.existing_rules else {
        blockers.push("existing_rules_unknown".into());
        return Ok(result);
    };
    let mut seen = BTreeSet::new();
    result.state = "absent";
    for r in rules {
        let name = r.rule_name.to_lowercase();
        if !rule::valid_id(&r.show_id) || !rule::segment(&r.rule_name) || !seen.insert(name.clone())
        {
            return Err(Error("ambiguous_rule_inventory"));
        }
        if name != i.rule_name.to_lowercase() {
            continue;
        }
        if r.show_id != i.show_id || r.rule_name != i.rule_name {
            result.state = "collision";
            blockers.push("rule_name_collision".into());
            continue;
        }
        let mut changed = vec![];
        differences(&r.rule_def, target, "", &mut changed);
        result.state = if changed.is_empty() {
            "unchanged"
        } else {
            "changed"
        };
        result.observed_hash = Some(digest(&json!(r.rule_def)));
        result.changed_fields = Some(changed);
        blockers.push("same_name_rule_already_exists".into());
    }
    Ok(result)
}

pub(super) fn replay(
    req: &SubscriptionRequest,
    hash: String,
    target_confirmed: bool,
    history_conflict: bool,
    blockers: &mut Vec<String>,
) -> Result<IdempotencyDecision> {
    let mut decision = IdempotencyDecision {
        state: "missing_key",
        current_request_hash: hash,
        replay_safe: false,
    };
    let Some(key) = &req.idempotency_key else {
        return Ok(decision);
    };
    if !rule::valid_id(key) {
        return Err(Error("invalid_idempotency_key"));
    }
    if history_conflict {
        decision.state = "needs_verification";
        blockers.push("inconsistent_operation_history".into());
        return Ok(decision);
    }
    let Some(ops) = &req.prior_operations else {
        decision.state = "unknown";
        blockers.push("operation_history_unknown".into());
        return Ok(decision);
    };
    let mut seen = BTreeSet::new();
    decision.state = "new";
    for op in ops {
        if !rule::valid_id(&op.idempotency_key) || !seen.insert(&op.idempotency_key) {
            return Err(Error("ambiguous_operation_history"));
        }
        if &op.idempotency_key != key {
            continue;
        }
        if op.request_hash != decision.current_request_hash {
            decision.state = "key_reused";
            blockers.push("idempotency_key_reused_with_different_payload".into());
        } else if matches!(op.status.as_str(), "succeeded" | "completed") && target_confirmed {
            decision.state = "replay";
            decision.replay_safe = true;
            blockers.push("return_previous_result_only".into());
        } else {
            decision.state = "needs_verification";
            blockers.push("previous_operation_not_replay_safe".into());
        }
    }
    Ok(decision)
}
