//! qBittorrent RSS rules: bind to a single show, verify a disabled definition
//! before enabling it, and never remove an existing feed on a rule operation.
use super::*;
use super::{
    discovery::{self, encode},
    inspect::rule_match,
    journal::Step,
    library::{Series, path_key},
    services::{feed_present, rule_digest},
};
use anime_domain::{SubscriptionRequest, SubscriptionResult};

const MAX_RULES: u32 = 10_000;

/// History stays in SQLite and backups. These terminal statuses are not
/// actionable in the desktop. Keep unknown statuses subject to the capacity guard.
pub(super) fn overview(db: &Db) -> R<Vec<Json>> {
    let rows = db.rows(
        "SELECT subscription_id,show_id,rule_name,coalesce(subgroup,''),enabled,status,
                spec_json,revision,updated_at,extra_json FROM subscriptions
         WHERE status NOT IN ('discarded','converted','unsubscribed')
         ORDER BY updated_at DESC,subscription_id LIMIT ?",
        sql![MAX_RULES + 1],
    )?;
    require(rows.len() <= MAX_RULES as usize, "too_many")?;
    rows.into_iter()
        .map(|row| {
            let extra = row.json(9)?;
            let owner = &extra["ruleOwnership"];
            Ok(json!({
                "id": row.s(0)?, "showId": row.s(1)?, "name": row.s(2)?, "group": row.s(3)?,
                "enabled": row.flag(4)?, "state": row.s(5)?, "spec": row.json(6)?,
                "rev": row.n(7)?, "updated": row.s(8)?,
                "adopted": owner["origin"] == "adopted_existing",
                "bound": owner["showId"] == row.s(1)? && extra["readOnly"] == false,
            }))
        })
        .collect()
}

fn require_space(db: &Db, intent: &Intent) -> R<()> {
    // Editing or converting an existing draft consumes no additional slot.
    if intent.draft_id.is_none() {
        let count = db.count(
            "SELECT count(*) FROM subscriptions WHERE status NOT IN ('discarded','converted','unsubscribed')",
            &[],
        )?;
        require(count < i64::from(MAX_RULES), "too_many")?;
    }
    Ok(())
}

fn rule_owners(db: &Db) -> R<BTreeMap<String, String>> {
    // The remote snapshot may contain shared or foreign rules. A name is
    // attributable only when there is exactly one local owner.
    db.rows(
        "SELECT rule_name,min(show_id) FROM subscriptions
         WHERE status IN ('enabled','disabled','paused') GROUP BY rule_name HAVING count(*)=1",
        &[],
    )?
    .into_iter()
    .map(|row| Ok((row.string(0)?, row.string(1)?)))
    .collect()
}

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields, default, rename_all = "camelCase")]
struct Intent {
    id: String,
    mikan: u32,
    group: u32,
    group_name: String,
    rule: String,
    include: String,
    exclude: Vec<String>,
    filter: String,
    subtitle: Option<String>,
    spec: anime_domain::Intent,
    enabled: bool,
    draft_id: Option<String>,
}
fn find(ctx: &Session, id: &str) -> R<Series> {
    ctx.library()?
        .into_iter()
        .find(|s| s.id == id && !s.archived)
        .ok_or(Fault("show"))
}
fn validate(ctx: &Session, input: &Json) -> R<(Series, Intent)> {
    let mut i: Intent = serde_json::from_value(input.clone())?;
    let s = find(ctx, &i.id)?;
    if i.rule.trim().is_empty() {
        i.rule = s.folder.clone();
    }
    require(
        normal(&i.rule)
            && i.rule.trim() == i.rule
            && i.rule.len() <= 256
            && i.group_name.len() <= 256
            && !i.group_name.chars().any(char::is_control)
            && i.mikan > 0
            && i.group > 0
            && i.exclude.len() <= 100
            && i.exclude.iter().all(|a| a.len() <= 200)
            && i.include.len() <= 512
            && i.filter.len() <= 120,
        "intent",
    )?;
    if let Some(draft) = &i.draft_id {
        require(ctx.db.count("SELECT count(*) FROM subscriptions WHERE show_id=? AND subscription_id=? AND status='draft'",sql![&s.id,draft])?==1,"draft_missing")?;
    }
    Ok((s, i))
}
fn compile(
    ctx: &Session,
    s: &Series,
    i: &Intent,
    owned: Option<&Json>,
) -> R<(SubscriptionResult, String, Json)> {
    let (groups, samples) = std::thread::scope(|scope| {
        let feed = scope.spawn(|| discovery::rss(i.mikan, i.group));
        let groups = discovery::groups(i.mikan);
        (groups, feed.join().unwrap_or(Err(Fault("rss_incomplete"))))
    });
    let groups = groups?;
    let group = groups["groups"]
        .as_array()
        .and_then(|a| a.iter().find(|g| g["id"] == i.group))
        .ok_or(Fault("group"))?;
    require(
        (i.group_name.is_empty() || group["name"] == i.group_name)
            && (groups["subject"].is_null() || groups["subject"] == s.subject),
        "subject_mismatch",
    )?;
    // The Mikan subgroup ID scopes the feed. Do not replace a parsed release
    // group with its display name: a leading episode bracket is not a group.
    let samples = samples?;
    let mut current = ctx.cfg.rules()?;
    if let Some(rule) = owned {
        require(
            current.remove(&i.rule).as_ref() == Some(rule),
            "rule_changed",
        )?;
    }
    let feed = format!(
        "https://mikanani.me{}",
        discovery::feed_path(i.mikan, i.group)
    );
    let mut existing = vec![];
    let mut shared = false;
    let owners = rule_owners(&ctx.db)?;
    for (name, rule) in &current {
        let owner = owners.get(name).map_or("foreign", String::as_str);
        for f in rule["affectedFeeds"]
            .as_array()
            .ok_or(Fault("rules_schema"))?
        {
            let url = f.as_str().ok_or(Fault("rules_schema"))?;
            if url.replace("https://mikanime.tv/", "https://mikanani.me/") == feed {
                shared = true;
            }
        }
        existing.push(json!({"showId":owner,"ruleName":name,"ruleDef":rule}));
    }
    let request: SubscriptionRequest = serde_json::from_value(
        json!({"intent":{"showId":s.id,"folder":s.folder,"ruleName":i.rule,"downloadRoot":ctx.cfg.downloads_root,"feedUrl":feed,"mikanBangumiId":i.mikan,"bangumiId":s.subject,"subgroupId":i.group,"season":s.season,"episodeOffset":s.offset,"cumulativeStart":(s.start>0).then_some(s.start),"romajiTitle":s.romaji,"mustContain":i.include,"extraExclude":i.exclude,"episodeFilter":i.filter,"subPref":i.subtitle,"spec":i.spec,"enabled":i.enabled},"snapshotStatus":"current","snapshotComplete":true,"snapshotFresh":true,"snapshotAgeSeconds":0,"snapshotWindowLimit":30,"snapshotFeedUrl":feed,"items":samples,"ownedEpisodes":s.episodes.keys().collect::<Vec<_>>(),"existingRules":existing}),
    )?;
    let result = anime_domain::compile_subscription(&request).map_err(|e| Fault(e.0))?;
    let mut p = serde_json::to_value(&result.preview)?;
    let blocked = !result.preview.rule_checks_pass
        || (i.enabled && !result.preview.enable_checks_pass)
        || shared
        || current.keys().any(|n| n.eq_ignore_ascii_case(&i.rule))
        || s.subject == 0;
    p["blocked"] = json!(blocked);
    p["sharedFeed"] = json!(shared || result.preview.shared_feed);
    p["fingerprint"] = json!(result.compile_hash);
    p["name"] = json!(i.rule);
    p["enabled"] = json!(i.enabled);
    p["group"] = group["name"].clone();
    p["showId"] = json!(s.id);
    p["associated"] = json!(groups["subject"] == s.subject);
    if !p["associated"].as_bool().unwrap_or(false) {
        p["blocked"] = json!(true);
    }
    if let Some(rows) = p["rows"].as_array_mut() {
        for row in rows.iter_mut() {
            if let Some(m) = row.as_object_mut() {
                m.remove("feedUrl");
                m.remove("guid");
            }
        }
    }
    Ok((result, feed, p))
}
pub(super) fn coverage(ctx: &Session, input: &Json) -> R<Json> {
    let (s, i) = validate(ctx, input)?;
    require_space(&ctx.db, &i)?;
    Ok(compile(ctx, &s, &i, None)?.2)
}
pub(super) fn draft(ctx: &Session, id: &str) -> R<Json> {
    let row = ctx.db.one(
        "SELECT extra_json FROM subscriptions WHERE subscription_id=? AND status='draft'",
        sql![id],
    )?;
    let mut intent: Intent = serde_json::from_value(row.json(0)?["intent"].clone())?;
    intent.draft_id = Some(id.to_owned());
    Ok(serde_json::to_value(intent)?)
}
struct Remote {
    show: Series,
    id: String,
    name: String,
    feed: String,
    rule: Json,
    enabled: bool,
    revision: i64,
    extra: Json,
}
fn remote(ctx: &Session, input: &Json) -> R<Remote> {
    require(input.as_object().is_some_and(|m| m.len() == 2), "scope")?;
    let id = input["ruleId"].as_str().ok_or(Fault("scope"))?;
    let show = find(ctx, input["id"].as_str().ok_or(Fault("scope"))?)?;
    let row=ctx.db.one("SELECT rule_name,feed_ref,enabled,extra_json,revision FROM subscriptions WHERE subscription_id=? AND show_id=? AND status IN ('enabled','disabled','paused')",sql![id,&show.id])?;
    let name = row.string(0)?;
    let feed = row.string(1)?;
    let enabled = row.flag(2)?;
    require(ctx.db.count("SELECT count(*) FROM subscriptions WHERE lower(rule_name)=lower(?) AND status IN ('enabled','disabled','paused')",sql![&name])?==1,"shared_rule")?;
    let mut inventory = ctx.cfg.rules()?;
    let rule = inventory.remove(&name).ok_or(Fault("rule_missing"))?;
    rule_match(&ctx.cfg, &show, &rule, &feed, &row.json(3)?, enabled)?;
    require(feed_present(&ctx.cfg.feeds()?, &feed), "feed_missing")?;
    Ok(Remote {
        show,
        id: id.into(),
        name,
        feed,
        rule,
        enabled,
        revision: row.n(4)?,
        extra: row.json(3)?,
    })
}
fn transition(ctx: &Session, r: &Remote, kind: &str) -> R<Json> {
    require(
        matches!(
            (kind, r.enabled),
            ("pauseRule", true) | ("resumeRule", false) | ("unsubscribe", _)
        ),
        "stale",
    )?;
    let mut result = json!({"showId":r.show.id,"ruleId":r.id,"name":r.name,"enabled":kind=="resumeRule","before":r.enabled,"revision":r.revision,"definition":rule_digest(&r.rule)?,"preserveFeed":true,"preserveFiles":true});
    if kind == "resumeRule" && r.extra["ruleOwnership"]["origin"] == "created_ac02" {
        let mut i: Intent = serde_json::from_value(r.extra["intent"].clone())?;
        i.enabled = true;
        let (compiled, feed, check) = compile(ctx, &r.show, &i, Some(&r.rule))?;
        require(
            check["blocked"] == false
                && feed == r.feed
                && equivalent(&r.rule, &compiled.compiled.disabled_rule_def),
            "rule_unsafe",
        )?;
        result["coverage"] = check;
    }
    Ok(result)
}
pub(super) fn proposal(ctx: &Session, kind: &str, input: &Json) -> R<Json> {
    match kind {
        "draft" => {
            let (s, i) = validate(ctx, input)?;
            require_space(&ctx.db, &i)?;
            Ok(
                json!({"showId":s.id,"name":i.rule,"localOnly":true,"intent":hash(input.to_string())}),
            )
        }
        "discardDraft" => {
            let id = input["ruleId"].as_str().ok_or(Fault("id"))?;
            let d = draft(ctx, id)?;
            require(input["id"] == d["id"], "scope")?;
            Ok(json!({"showId":d["id"],"name":d["rule"],"localOnly":true}))
        }
        "subscribe" => {
            ctx.external()?;
            coverage(ctx, input)
        }
        _ => {
            ctx.external()?;
            let r = remote(ctx, input)?;
            transition(ctx, &r, kind)
        }
    }
}
fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}
fn equivalent(actual: &Json, goal: &Json) -> bool {
    for k in [
        "enabled",
        "affectedFeeds",
        "mustContain",
        "mustNotContain",
        "useRegex",
        "episodeFilter",
        "assignedCategory",
        "addPaused",
        "smartFilter",
        "ignoreDays",
    ] {
        if actual[k] != goal[k] {
            return false;
        }
    }
    for key in ["savePath", "torrentParams"] {
        let at = |doc: &Json| -> Option<String> {
            let v = if key == "savePath" {
                &doc[key]
            } else {
                &doc[key]["save_path"]
            };
            Some(path_key(Path::new(v.as_str()?)))
        };
        if at(goal).is_none() || at(actual) != at(goal) {
            return false;
        }
    }
    ["category", "tags"]
        .iter()
        .all(|k| actual["torrentParams"][k] == goal["torrentParams"][k])
}
/// The private record describes the local update as well as the remote change.
/// Recovery reads and verifies the current rule. It never repeats a POST.
pub(super) fn observed(effect: &Json, actual: Option<&Json>) -> R<bool> {
    let goal = &effect["expected"];
    Ok(match actual {
        Some(_) if goal.is_null() => false,
        Some(rule) if effect["before"].is_null() => equivalent(rule, goal),
        Some(rule) => {
            rule_digest(rule)? == rule_digest(goal)? && rule["enabled"] == goal["enabled"]
        }
        None => goal.is_null(),
    })
}
pub(super) fn record(
    ctx: &Session,
    cmd: &str,
    s: &Series,
    e: &Json,
    actual: Option<&Json>,
) -> R<()> {
    let db = &ctx.db;
    let mutation = &e["mutation"];
    let id = mutation["id"].as_str().ok_or(Fault("rule"))?;
    let name = e["name"].as_str().ok_or(Fault("rule"))?;
    let feed = mutation["feed"].as_str().ok_or(Fault("feed"))?;
    require(e["show"] == s.id && observed(e, actual)?, "rule_changed")?;
    if e["before"].is_null() {
        let rule = actual.ok_or(Fault("rule_missing"))?;
        let i: Intent = serde_json::from_value(mutation["intent"].clone())?;
        require(i.id == s.id && i.rule == name && valid_hex(id, 32), "scope")?;
        require_space(db, &i)?;
        let extra = json!({"readOnly":false,"feeds":[feed],"ruleOwnership":{"showId":s.id,"origin":"created_ac02","operationId":cmd,"definitionDigest":rule_digest(rule)?,"endpointId":format!("{}/api/v2",ctx.cfg.qb_url.trim_end_matches('/'))},"intent":i});
        rule_match(&ctx.cfg, s, rule, feed, &extra, false)?;
        db.change("INSERT INTO subscriptions(subscription_id,show_id,source_key,rule_name,feed_ref,subgroup,spec_json,enabled,status,extra_json,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,0,'disabled',?8,?9,?9)",sql![id,&s.id,format!("{}-{id}",hash(feed)),name,feed,mutation["group"].as_str(),serde_json::to_string(&i.spec)?,extra.to_string(),now()])?;
        if let Some(draft) = &i.draft_id {
            db.change("UPDATE subscriptions SET status='converted',revision=revision+1,updated_at=? WHERE subscription_id=? AND show_id=? AND status='draft'",sql![now(),draft,&s.id])?;
        }
    } else {
        let enabled = e["expected"]["enabled"] == true;
        let state = if actual.is_none() {
            "unsubscribed"
        } else if enabled {
            "enabled"
        } else {
            "disabled"
        };
        db.change("UPDATE subscriptions SET enabled=?,status=?,revision=revision+1,updated_at=? WHERE subscription_id=? AND revision=? AND show_id=? AND rule_name=? AND feed_ref=?",sql![enabled,state,now(),id,mutation["revision"].as_i64(),&s.id,name,feed])?;
    }
    Ok(())
}
fn submit(
    ctx: &Session,
    cmd: &str,
    s: &Series,
    name: &str,
    old: Option<Json>,
    goal: Option<Json>,
    mutation: Json,
) -> R<()> {
    let (action, body) = if let Some(rule) = &goal {
        (
            "rss/setRule",
            form(&[("ruleName", name), ("ruleDef", &rule.to_string())]),
        )
    } else {
        ("rss/removeRule", form(&[("ruleName", name)]))
    };
    let topic = format!("rule/{}", hash(name));
    let effect = json!({"show":s.id,"name":name,"before":old,"expected":goal,"mutation":mutation});
    let step = Step::start(ctx, cmd, "rule", &topic, &effect)?;
    step.guard(|| {
        let feed = effect["mutation"]["feed"].as_str().ok_or(Fault("feed"))?;
        require(feed_present(&ctx.cfg.feeds()?, feed), "feed_missing")?;
        let before = ctx.cfg.rules()?;
        require(before.get(name) == old.as_ref(), "rule_changed")?;
        if old.is_none() {
            require(
                !before.iter().any(|(other, rule)| {
                    other.eq_ignore_ascii_case(name)
                        || rule["affectedFeeds"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Json::as_str)
                            .any(|f| {
                                f.replace("https://mikanime.tv/", "https://mikanani.me/") == feed
                            })
                }),
                "shared_rule",
            )?;
        }
        step.dispatch()?;
        let _reply = ctx.cfg.qb_post(action, body);
        let fresh = ctx.cfg.rules()?;
        let actual = fresh.get(name);
        require(observed(&effect, actual)?, "rule_unverified")?;
        require(feed_present(&ctx.cfg.feeds()?, feed), "feed_missing")?;
        step.confirm(&json!({"rule":actual}), |_| {
            record(ctx, cmd, s, &effect, actual)
        })
    })
}
fn create(ctx: &Session, cmd: &str, input: &Json, proposal: &Json) -> R<Json> {
    let (s, i) = validate(ctx, input)?;
    require_space(&ctx.db, &i)?;
    let (result, feed, fresh) = compile(ctx, &s, &i, None)?;
    require(fresh == *proposal && fresh["blocked"] == false, "stale")?;
    if !feed_present(&ctx.cfg.feeds()?, &feed) {
        let step = Step::start(
            ctx,
            cmd,
            "feed",
            &format!("feed/{}", hash(&feed)),
            &json!({"show":s.id,"feed":feed}),
        )?;
        step.guard(|| {
            step.dispatch()?;
            let _reply = ctx.cfg.qb_post("rss/addFeed", form(&[("url", &feed)]));
            require(feed_present(&ctx.cfg.feeds()?, &feed), "feed_missing")?;
            step.confirm(&json!({"verified":true}), |_| Ok(()))
        })?;
    }
    let id = ctx.db.id()?;
    submit(
        ctx,
        cmd,
        &s,
        &i.rule,
        None,
        Some(result.compiled.disabled_rule_def),
        json!({"id":id,"feed":feed,"intent":i,"group":fresh["group"]}),
    )?;
    if i.enabled {
        let r = remote(ctx, &json!({"id":s.id,"ruleId":id}))?;
        let check = transition(ctx, &r, "resumeRule")?;
        require(check["coverage"] == fresh, "stale")?;
        send_transition(ctx, cmd, "resumeRule", r)?;
    }
    Ok(json!({"ruleId":id,"enabled":i.enabled,"verified":true}))
}
fn send_transition(ctx: &Session, cmd: &str, kind: &str, r: Remote) -> R<Json> {
    let enabled = kind == "resumeRule";
    let state = if kind == "unsubscribe" {
        "unsubscribed"
    } else if enabled {
        "enabled"
    } else {
        "disabled"
    };
    let goal = if state == "unsubscribed" {
        None
    } else {
        let mut v = r.rule.clone();
        v["enabled"] = json!(enabled);
        Some(v)
    };
    submit(
        ctx,
        cmd,
        &r.show,
        &r.name,
        Some(r.rule),
        goal,
        json!({"id":r.id,"revision":r.revision,"feed":r.feed}),
    )?;
    Ok(json!({"ruleId":r.id,"enabled":enabled,"verified":true}))
}
pub(super) fn apply(
    ctx: &Session,
    cmd: &str,
    kind: &str,
    input: &Json,
    proposal: &Json,
) -> R<Json> {
    let db = &ctx.db;
    match kind {
        "subscribe" => create(ctx, cmd, input, proposal),
        "draft" => {
            let (s, i) = validate(ctx, input)?;
            let extra = json!({"intent":i}).to_string();
            db.transaction(true, || {
                let id = if let Some(id) = i.draft_id {
                    db.change(
                        "UPDATE subscriptions SET rule_name=?,subgroup=?,extra_json=?,revision=revision+1,updated_at=?
                         WHERE subscription_id=? AND status='draft' AND show_id=?",
                        sql![i.rule,i.group_name,extra,now(),&id,&s.id],
                    )?;
                    id
                } else {
                    require_space(db, &i)?;
                    let id = db.id()?;
                    db.change(
                        "INSERT INTO subscriptions(subscription_id,show_id,source_key,rule_name,subgroup,
                         enabled,status,extra_json,created_at,updated_at) VALUES(?1,?2,?1,?3,?4,0,'draft',?5,?6,?6)",
                        sql![&id,&s.id,i.rule,i.group_name,extra,now()],
                    )?;
                    id
                };
                db.bump()?;
                Ok(json!({"ruleId":id}))
            })
        }
        "discardDraft" => db.transaction(true, || {
            db.change(
                "UPDATE subscriptions SET status='discarded',updated_at=?,revision=revision+1
                 WHERE subscription_id=? AND status='draft'",
                sql![now(), input["ruleId"].as_str()],
            )?;
            db.bump()?;
            Ok(json!({"localOnly":true}))
        }),
        "pauseRule" | "resumeRule" | "unsubscribe" => {
            let r = remote(ctx, input)?;
            require(transition(ctx, &r, kind)? == *proposal, "rule_changed")?;
            send_transition(ctx, cmd, kind, r)
        }
        _ => Err(Fault("unknown_action")),
    }
}
