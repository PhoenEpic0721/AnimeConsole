//! The scheduler is independent of the desktop. One invocation, one observed
//! outcome. A missing service or an unresolved side effect cannot be healthy.
use super::*;
use scan::Batch;
fn update_alerts(db: &Db, issues: &[Json], scope: Option<&str>, at: &str) -> R<()> {
    db.exec(
        "UPDATE ac02_alerts SET resolved=?1 WHERE resolved IS NULL AND (?2 IS NULL OR show_id=?2)",
        sql![at, scope],
    )?;
    for v in issues {
        let id = hash(v.to_string());
        let code = v["code"].as_str().ok_or(Fault("alert"))?;
        db.exec("INSERT INTO ac02_alerts(key,kind,show_id,number,detail,first_seen,updated) VALUES(?1,?2,?3,?4,?5,?6,?6) ON CONFLICT(key) DO UPDATE SET updated=excluded.updated,resolved=NULL",sql![id,code,v["showId"].as_str(),v["number"].as_i64(),v.to_string(),at])?;
    }
    Ok(())
}
fn start(db: &Db, id: &str, trigger: &str) -> R<()> {
    let at = now();
    db.change("INSERT INTO runs(run_id,source,build_id,trigger_kind,status,stage,started_at,heartbeat_at,created_at) VALUES(?1,'AC02',?2,?3,'running','read',?4,?4,?4)",sql![id,BUILD_ID,trigger,at])
}
// The caller owns the transaction. Scheduled commands commit their outcome
// together with the run and alerts read by the watchdog.
fn record_result(db: &Db, id: &str, mut report: Json, scope: Option<&str>) -> R<Json> {
    let at = now();
    if report.get("counts").is_none() {
        report["counts"] = json!({});
    }
    let unresolved = db.count(
        "SELECT count(*) FROM ac02_steps WHERE state IN ('prepared','dispatched','review')",
        &[],
    )?;
    if unresolved > 0 {
        report["ok"] = json!(false);
        report["review"] = json!(unresolved);
    }
    let good = report["ok"] == true;
    let changed = report["changed"].as_i64().unwrap_or_default();
    let category = if good {
        "none"
    } else if unresolved > 0 {
        "review_required"
    } else {
        report["code"]
            .as_str()
            .or_else(|| report["issues"][0]["code"].as_str())
            .unwrap_or("sync_failed")
    };
    let affected = report["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["showId"].as_str())
        .collect::<BTreeSet<_>>();
    if let Some(items) = report["issues"].as_array() {
        update_alerts(db, items, scope, &at)?;
    }
    let status = match (good, changed > 0) {
        (true, _) => "succeeded",
        (false, true) => "partial",
        (false, false) => "failed",
    };
    db.change(
        "UPDATE runs SET status=?1,stage='complete',ended_at=?2,heartbeat_at=?2,
         counts_json=?3,changed_items=?4,error_category=?5,affected_show_ids_json=?6,
         revision=revision+1 WHERE run_id=?7 AND ended_at IS NULL",
        sql![
            status,
            &at,
            report["counts"].to_string(),
            changed,
            category,
            json!(affected).to_string(),
            id
        ],
    )?;
    report["id"] = json!(id);
    report["finished"] = json!(at);
    Ok(report)
}
fn process(ctx: &Session, command: &str, mut batch: Batch) -> R<Json> {
    let mut change_count = 0;
    let mut stopped = BTreeSet::new();
    for (i, change) in std::mem::take(&mut batch.actions) {
        let s = &batch.shows[i];
        let n = change.number();
        if stopped.contains(&i)
            || batch
                .issues
                .iter()
                .any(|v| v["showId"] == s.id && (v["number"] == 0 || v["number"] == n))
        {
            continue;
        }
        ctx.db.change(
            "UPDATE runs SET stage=?,heartbeat_at=? WHERE run_id=? AND ended_at IS NULL",
            sql![change.name(), now(), command],
        )?;
        if ctx.db.uncertain(&format!("episode/{}/{n}", s.id))?
            || ctx.db.uncertain(&format!("show/{}", s.id))?
        {
            batch
                .issues
                .push(json!({"showId":s.id,"number":n,"code":"review_required"}));
            continue;
        }
        match publish::apply(ctx, command, s, &change) {
            Ok(()) => {
                change_count += 1;
            }
            Err(Fault(code)) => {
                stopped.insert(i);
                batch
                    .issues
                    .push(json!({"showId":s.id,"number":n,"code":code}));
            }
        }
    }
    let mut report = batch.summary(false);
    report["changed"] = json!(change_count);
    report["actions"] = json!(change_count);
    report["readOnly"] = json!(false);
    Ok(report)
}
pub(super) fn manual(ctx: &Session, command: &str, batch: Batch, scope: Option<&str>) -> R<Json> {
    start(&ctx.db, command, "manual")?;
    let result = process(ctx, command, batch).unwrap_or_else(|e| json!({"ok":false,"code":e.0}));
    ctx.db
        .transaction(true, || record_result(&ctx.db, command, result, scope))
}
pub(super) fn scheduled(ctx: &Session) -> R<Json> {
    let db = &ctx.db;
    require(ctx.write && ctx.active, "read_only")?;
    db.interrupt()?;
    if db.paused()? {
        return Ok(json!({"ok":true,"paused":true,"executed":false}));
    }
    let id = db.transaction(true, || {
        let record = db.plan(
            "scheduled",
            &json!({}),
            &json!({"policy":"fill_missing_only"}),
            true,
        )?;
        let id = record["id"].as_str().ok_or(Fault("command"))?;
        start(db, id, "scheduled")?;
        Ok(id.to_owned())
    })?;
    // Never keep a SQLite write transaction open across network requests or
    // file operations. Individual side effects retain their durable journal.
    let report = scan::scan(ctx, None)
        .and_then(|batch| process(ctx, &id, batch))
        .unwrap_or_else(|e| json!({"ok":false,"code":e.0}));
    db.transaction(true, || {
        let report = record_result(db, &id, report, None)?;
        db.finish(&id, Ok(report.clone()))?;
        Ok(report)
    })
}
pub(super) fn health(ctx: &Session) -> R<Json> {
    ctx.db.transaction(false, || health_snapshot(ctx))
}
pub(super) fn health_snapshot(ctx: &Session) -> R<Json> {
    let db = &ctx.db;
    // The ended_at index sorts unfinished rows before completed ones. Walk
    // insertion order backwards to stop at the first matching run without
    // sorting the entire history or hiding an in-progress attempt.
    let rows = db.rows(
        "SELECT status,coalesce(ended_at,''),coalesce(error_category,''),changed_items,
                counts_json,heartbeat_at,started_at,stage
         FROM runs NOT INDEXED WHERE is_dry_run=0 AND trigger_kind='scheduled' AND build_id=?
         ORDER BY rowid DESC LIMIT 1",
        sql![BUILD_ID],
    )?;
    let mut latest = Json::Null;
    let mut fresh = false;
    let mut success = false;
    if let Some(row) = rows.first() {
        let observed = time();
        let heartbeat = DateTime::parse_from_rfc3339(row.s(5)?).map_err(|_| Fault("time"))?;
        let started = DateTime::parse_from_rfc3339(row.s(6)?).map_err(|_| Fault("time"))?;
        let age = observed.timestamp() - heartbeat.timestamp();
        let elapsed = if row.s(1)?.is_empty() {
            observed.signed_duration_since(started)
        } else {
            DateTime::parse_from_rfc3339(row.s(1)?)
                .map_err(|_| Fault("time"))?
                .signed_duration_since(started)
        };
        fresh = (0..=300).contains(&age);
        success = row.s(0)? == "succeeded" && row.s(2)? == "none" && !row.s(1)?.is_empty();
        latest = json!({
            "state": row.s(0)?, "ended": row.s(1)?, "code": row.s(2)?,
            "changed": row.n(3)?, "counts": row.json(4)?, "age": age,
            "started": row.s(6)?, "stage": row.s(7)?,
            "durationMs": u64::try_from(elapsed.num_milliseconds()).ok(),
        });
    }
    let review = db.count(
        "SELECT count(*) FROM ac02_steps WHERE state IN ('prepared','dispatched','review')",
        &[],
    )?;
    let alerts = db.count(
        "SELECT count(*) FROM ac02_alerts WHERE resolved IS NULL",
        &[],
    )?;
    let index_pending=db.count("SELECT count(*) FROM placements p JOIN shows s USING(show_id) WHERE s.enabled=1 AND link_state='linked' AND (index_state!='indexed' OR conflict!=0)",&[])?;
    let metadata_pending=db.count("SELECT count(*) FROM placements p JOIN shows s USING(show_id) LEFT JOIN metadata m ON m.target_type='episode' AND (m.show_id,m.season,m.number,m.kind)=(p.show_id,p.season,p.number,p.kind) WHERE s.enabled=1 AND link_state='linked' AND ((p.nfo_state='pending' AND coalesce(m.state,'')!='clean') OR m.refresh_state='queued')",&[])?;
    let suspended = db.paused()?;
    let ok = ctx.active
        && !suspended
        && success
        && fresh
        && review + alerts + index_pending + metadata_pending == 0;
    let last_success=db.one("SELECT coalesce(max(ended_at),'') FROM runs WHERE build_id=? AND status='succeeded' AND trigger_kind='scheduled' AND is_dry_run=0",sql![BUILD_ID])?.string(0)?;
    Ok(
        json!({"build":BUILD_ID,"release":ctx.release,"ok":ok,"active":ctx.active,"paused":suspended,"fresh":fresh,"latest":latest,"lastSuccess":last_success,"review":review,"alerts":alerts,"indexPending":index_pending,"metadataPending":metadata_pending,"at":now()}),
    )
}
