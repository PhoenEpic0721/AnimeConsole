//! Small privacy-preserving DTOs. A database read never relies on live network access.
use super::library::Series;
use super::*;
fn series(s: &Series) -> Json {
    let mut episodes = Vec::with_capacity(s.episodes.len());
    let (mut last, mut total, mut max) = (None, 0usize, None);
    for p in s.episodes.values() {
        if !p.hidden {
            last = last.max(Some(&p.created));
            max = Some(p.number); // BTreeMap is ordered by episode number.
            total += 1;
        }
        episodes.push(json!({
            "n": p.number, "indexed": p.indexed, "pending": p.pending, "hidden": p.hidden,
            "local": p.local, "version": p.version, "bytes": p.identity.bytes,
            "created": p.created, "updated": p.updated, "managed": !p.managed.is_empty(),
        }));
    }
    let mut result = json!({
        "id": s.id, "title": s.folder, "romaji": s.romaji, "season": s.season,
        "subject": s.subject, "active": s.enabled, "archived": s.archived, "hidden": s.hidden,
        "note": s.note, "group": s.group, "aliases": s.aliases, "revision": s.revision,
        "last": last, "total": total, "max": max, "spec": s.spec, "offset": s.offset, "start": s.start,
    });
    result["episodes"] = Json::Array(episodes);
    result
}
pub(super) fn exercise(ctx: &Session) -> R<Json> {
    let v = overview(ctx)?;
    let shows = v["shows"].as_array().ok_or(Fault("schema"))?;
    let mut covers = 0;
    let mut episodes = 0;
    for s in shows {
        episodes += s["episodes"].as_array().ok_or(Fault("schema"))?.len();
        if s["subject"] != 0
            && discovery::poster(ctx, positive(&s["subject"])?)?["image"]
                .as_str()
                .is_some_and(|v| v.starts_with("data:image/jpeg;base64,"))
        {
            covers += 1;
        }
    }
    let s = shows
        .iter()
        .find(|s| s["active"] == true && s["hidden"] == false && s["total"] != 0)
        .ok_or(Fault("show"))?;
    let key = s["id"].as_str().ok_or(Fault("id"))?;
    let n = positive(&s["max"])?;
    let ep = episode(ctx, key, n)?;
    Ok(
        json!({"ok":true,"shows":shows.len(),"covers":covers,"episodes":episodes,"rules":v["rules"].as_array().map(Vec::len),"runs":v["runs"].as_array().map(Vec::len),"readOnly":true,"sampleEpisodeIndexed":ep["indexed"],"sampleDownloads":downloads(ctx,key)?["items"].as_array().map(Vec::len),"at":now()}),
    )
}
fn runs(db: &Db, before: i64) -> R<Vec<Json>> {
    db.rows(
        "SELECT rowid,status,coalesce(error_category,'none'),trigger_kind,started_at,
                coalesce(ended_at,''),changed_items,build_id,is_dry_run,counts_json
         FROM runs WHERE rowid<? ORDER BY rowid DESC LIMIT 60",
        sql![before],
    )?
    .into_iter()
    .map(|r| {
        let ours = r.s(7)? == BUILD_ID;
        let counts = if ours { r.json(9)? } else { Json::Null };
        Ok(json!({
            "cursor": r.n(0)?, "state": r.s(1)?, "code": r.s(2)?, "trigger": r.s(3)?,
            "started": r.s(4)?, "ended": r.s(5)?, "changes": r.n(6)?, "current": ours,
            "preview": r.flag(8)?, "counts": counts,
        }))
    })
    .collect()
}
fn alerts(db: &Db) -> R<Vec<Json>> {
    db.rows(
        "SELECT detail,updated FROM ac02_alerts WHERE resolved IS NULL
         ORDER BY updated DESC, rowid DESC LIMIT 500",
        &[],
    )?
    .into_iter()
    .map(|r| {
        let mut detail = r.json(0)?;
        detail
            .as_object_mut()
            .ok_or(Fault("schema"))?
            .insert("at".into(), json!(r.s(1)?));
        Ok(detail)
    })
    .collect()
}
fn operations(db: &Db) -> R<Vec<Json>> {
    db.rows(
        "SELECT id,kind,state,created,updated,coalesce(outcome,'null') FROM ac02_commands
         WHERE state!='preview' AND (kind!='scheduled' OR state!='succeeded')
         ORDER BY rowid DESC LIMIT 60",
        &[],
    )?
    .into_iter()
    .map(|r| {
        Ok(json!({
            "id": r.s(0)?, "type": r.s(1)?, "state": r.s(2)?, "created": r.s(3)?,
            "updated": r.s(4)?, "code": r.json(5)?["code"],
        }))
    })
    .collect()
}
fn review(db: &Db) -> R<Vec<Json>> {
    db.rows(
        "SELECT id,command_id,kind,state,intent,coalesce(observation,'{}'),updated FROM ac02_steps
         WHERE state IN ('review','prepared','dispatched') ORDER BY updated DESC, rowid DESC LIMIT 500",
        &[],
    )?.into_iter().map(|r| {
        let intent = r.json(4)?;
        let effect = &intent["effect"];
        Ok(json!({
            "id": r.s(0)?, "operation": r.s(1)?, "kind": r.s(2)?, "state": r.s(3)?,
            "showId": effect["show"], "number": effect["change"]["number"],
            "code": r.json(5)?["code"], "updated": r.s(6)?,
        }))
    }).collect()
}
fn backups(db: &Db) -> R<Vec<Json>> {
    db.rows(
        "SELECT id,updated,outcome FROM ac02_commands WHERE kind='backup' AND state='succeeded'
         ORDER BY rowid DESC LIMIT 20",
        &[],
    )?
    .into_iter()
    .map(|r| Ok(json!({"id": r.s(0)?, "created": r.s(1)?, "size": r.json(2)?["size"]})))
    .collect()
}
fn overview(ctx: &Session) -> R<Json> {
    let db = &ctx.db;
    // Read catalog, subscriptions and health from the same SQLite snapshot.
    db.transaction(false, || {
        let profile = db.one("SELECT settings,created_at,revision FROM ac02_profile WHERE id=1", &[])?;
        let mut result = json!({
            "version": VERSION, "revision": profile.n(2)?, "settings": profile.json(0)?, "migrated": profile.s(1)?,
            "history": {
                "partial": db.count("SELECT count(*) FROM operations WHERE status='partial'", &[])?,
                "pendingSteps": db.count("SELECT count(*) FROM operation_steps WHERE status='pending'", &[])?,
            },
        });
        // Move the arrays into the response without serializing a second copy.
        result["shows"] = ctx.library_snapshot()?.into_iter().map(|s| series(&s)).collect();
        result["rules"] = Json::Array(rules::overview(db)?);
        result["runs"] = Json::Array(runs(db, i64::MAX)?);
        result["alerts"] = Json::Array(alerts(db)?);
        result["operations"] = Json::Array(operations(db)?);
        result["review"] = Json::Array(review(db)?);
        result["health"] = runner::health_snapshot(ctx)?;
        result["backups"] = Json::Array(backups(db)?);
        Ok(result)
    })
}
fn downloads(ctx: &Session, id: &str) -> R<Json> {
    let series = ctx
        .library()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or(Fault("show"))?;
    let tasks = ctx.cfg.torrents()?;
    let mut entries = vec![];
    for t in tasks.iter().filter(|t| t.belongs(&series, &ctx.cfg)) {
        let affected = series
            .episodes
            .values()
            .filter(|p| p.torrent == t.hash)
            .map(|p| p.number)
            .collect::<Vec<_>>();
        let blocked = affected.is_empty() && matches!(t.state.as_str(), "missingFiles" | "error");
        entries.push(json!({"id":hash(&t.hash),"state":t.state,"progress":t.progress,"episodes":affected,"invalid":blocked,"ready":t.ready()}));
    }
    Ok(json!({"items":entries,"checked":now()}))
}
fn episode(ctx: &Session, id: &str, n: u32) -> R<Json> {
    let s = ctx
        .library()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or(Fault("show"))?;
    let p = s.episodes.get(&n).ok_or(Fault("missing_episode"))?;
    require(!p.hidden, "hidden")?;
    let _dir = pins(&s.dir(&ctx.cfg))?;
    let file = library::checked_file(&p.target, p.identity, false)?;
    let side = p.target.with_extension("nfo");
    let exists = !ntfs::absent(&side)?;
    let managed = exists && !p.managed.is_empty() && file_hash(&side).is_ok_and(|h| h == p.managed);
    let indexed = ctx.cfg.index()?;
    let item = indexed.lookup(&p.target, s.season, p.number)?;
    let mut status = "archive";
    if !p.local {
        let tasks: Vec<services::Torrent> = ctx
            .cfg
            .qb_torrents(&p.torrent)
            .map_err(|_| Fault("qb_unavailable"))?;
        let [t] = tasks.as_slice() else {
            return Err(Fault("source_missing"));
        };
        let files = ctx.cfg.pieces(t)?;
        let piece = files
            .iter()
            .find(|f| f.name == p.relative)
            .ok_or(Fault("source_missing"))?;
        inspect::verify_link(&ctx.cfg, &s, p, t, piece)?;
        status = "linked";
    }
    let variants=ctx.db.rows("SELECT relation,availability,size_bytes,parse_json,last_seen_at FROM episode_sources e JOIN releases r USING(source_id) WHERE e.show_id=? AND e.season=? AND e.number=? AND e.kind='main' AND relation!='winner' ORDER BY e.last_seen_at DESC LIMIT 200",sql![id,s.season,n])?.iter().map(|r|{
  let parsed=r.json(3)?;
  Ok(json!({"relation":r.s(0)?,"available":r.s(1)?,"bytes":r.n(2).ok(),"version":parsed["version"],"seen":r.s(4)?}))
 }).collect::<R<Vec<_>>>()?;
    let mut out = json!({"status":status,"links":ntfs::info(&file)?.1,"indexed":item.is_some(),"nfo":exists,"managed":managed,"variants":variants,"at":now()});
    if let Some(i) = item {
        let fresh = ctx.cfg.detail(i)?;
        if fresh["Name"] != p.target.file_stem().and_then(|v| v.to_str()).unwrap_or("") {
            out["name"] = fresh["Name"].clone();
        }
        out["date"] = fresh["PremiereDate"].clone();
        out["overview"] = fresh["Overview"].clone();
        out["locked"] = json!(fresh["LockData"] != false || fresh["LockedFields"] != json!([]));
        out["providers"] = json!(
            fresh["ProviderIds"]
                .as_object()
                .map(|m| m.keys().collect::<Vec<_>>())
        );
    }
    Ok(out)
}
pub(super) fn read(ctx: &Session, method: &str, input: &Json) -> R<Json> {
    let id = || input["id"].as_str().ok_or(Fault("id"));
    match method {
        "overview" => overview(ctx),
        "health" => runner::health(ctx),
        "audit" => inspect::audit(ctx),
        "feeds" => maintenance::feeds(ctx),
        "history" => {
            Ok(json!({"items":runs(&ctx.db,input["before"].as_i64().ok_or(Fault("cursor"))?)?}))
        }
        "downloads" => downloads(ctx, id()?),
        "episode" => episode(ctx, id()?, positive(&input["number"])?),
        "previewSync" => {
            Ok(scan::scan(ctx, input.get("id").map(|_| id()).transpose()?)?.summary(true))
        }
        "status" => ctx.db.status(id()?),
        "review" => review::inspect(ctx, id()?),
        "backupCheck" => actions::verify_backup(ctx, id()?),
        "poster" => discovery::poster(ctx, positive(&input["subject"])?),
        "search" | "calendar" | "seasons" | "groups" | "subject" => {
            discovery::lookup(method, input)
        }
        "coverage" => rules::coverage(ctx, input),
        "draft" => rules::draft(ctx, id()?),
        _ => Err(Fault("unknown_method")),
    }
}
