//! Receipt-safe diagnostics. The journal retains before/after values privately.
//! Only verdicts, operation identifiers and content hashes leave this adapter.
use super::scan::Change;
use super::*;

pub(super) fn feeds(ctx: &Session) -> R<Json> {
    fn collect<'a>(node: &'a Json, catalog: &mut BTreeMap<&'a str, &'a Json>, depth: u8) -> R<()> {
        require(depth < 24, "feeds_schema")?;
        for item in node.as_object().ok_or(Fault("feeds_schema"))?.values() {
            if let Some(url) = item["url"].as_str() {
                require(catalog.insert(url, item).is_none(), "feed_duplicate")?;
            } else {
                collect(item, catalog, depth + 1)?;
            }
        }
        Ok(())
    }
    let settings: Json = ctx
        .cfg
        .get(true, "/api/v2/app/preferences")
        .map_err(|_| Fault("qb_unavailable"))?;
    let processing = settings["rss_processing_enabled"]
        .as_bool()
        .ok_or(Fault("rss_preferences"))?;
    let automatic = settings["rss_auto_downloading_enabled"]
        .as_bool()
        .ok_or(Fault("rss_preferences"))?;
    let tree: Json = ctx
        .cfg
        .get(true, "/api/v2/rss/items?withData=true")
        .map_err(|_| Fault("feeds_unavailable"))?;
    let mut catalog = BTreeMap::new();
    collect(&tree, &mut catalog, 0)?;
    let rows = ctx.db.rows(
        "SELECT DISTINCT feed_ref FROM subscriptions WHERE status='enabled' AND enabled=1",
        &[],
    )?;
    let mut available = 0;
    let mut no_error = 0;
    let mut articles = 0;
    for row in &rows {
        if let Some(node) = catalog.get(row.s(0)?) {
            available += 1;
            if node["hasError"] == false {
                no_error += 1;
            }
            if node["articles"].as_array().is_some_and(|a| !a.is_empty()) {
                articles += 1;
            }
        }
    }
    Ok(
        json!({"at":now(),"readOnly":true,"enabledSources":rows.len(),"processing":processing,"automatic":automatic,"present":available,"noError":no_error,"withArticles":articles,"verified":automatic && processing && no_error==rows.len()}),
    )
}

pub(super) fn check_writer(ctx: &Session) -> R<Json> {
    require(ctx.active && ctx.write, "read_only")?;
    ctx.db.transaction(true,||{
  require(ctx.db.conn.scalar("PRAGMA query_only")?==Cell::from(0) && ctx.db.conn.scalar("PRAGMA foreign_keys")?==Cell::from(1),"database")?;
  Ok(json!({"ok":true,"release":ctx.release,"exclusive":true,"paused":ctx.db.paused()?,"revision":ctx.db.revision()?,"at":now()}))
 })
}
pub(super) fn evidence(ctx: &Session) -> R<Json> {
    let rows=ctx.db.rows("SELECT id,command_id,state,intent FROM ac02_steps WHERE kind='fill' AND state IN('verified','review','resolved','dispatched') ORDER BY rowid DESC LIMIT 32",&[])?;
    let shows = ctx.library()?;
    let mut checks = Vec::new();
    for row in rows {
        let doc = row.json(3)?;
        let effect = &doc["effect"];
        require(hash_json(effect) == doc["checksum"], "changed")?;
        let Change::Fill {
            number,
            source,
            media,
            content,
            item,
            old,
            expected,
            preserve_date,
        } = serde_json::from_value(effect["change"].clone())?
        else {
            return Err(Fault("effect"));
        };
        let s = shows
            .iter()
            .find(|s| effect["show"] == s.id)
            .ok_or(Fault("show"))?;
        let p = s.episodes.get(&number).ok_or(Fault("missing_episode"))?;
        require(
            p.identity == media && source.starts_with(s.source_dir(&ctx.cfg)) && !p.hidden,
            "identity_changed",
        )?;
        let _dir = pins(&s.dir(&ctx.cfg))?;
        let _series = s.check_series(&ctx.cfg)?;
        let _source_dir = pins(source.parent().ok_or(Fault("path"))?)?;
        let _download = library::checked_file(&source, media, false)?;
        let video = library::checked_file(&p.target, media, false)?;
        let links = ntfs::info(&video)?.1;
        let side = p.target.with_extension("nfo");
        let mut same_file = false;
        let mut same_bytes = false;
        if !ntfs::absent(&side)? {
            let (file, bytes) = private_bytes(&side)?;
            same_file = effect["file"] == json!(ntfs::info(&file)?.0);
            same_bytes = bytes == content.as_bytes();
        }
        let digest = hash(&content);
        let step = row.s(0)?;
        let cmd = row.s(1)?;
        let refresh_count=ctx.db.count("SELECT count(*) FROM ac02_steps WHERE command_id=? AND subject=? AND kind='refresh_episode'",sql![cmd,format!("refresh/{}/{number}",s.id)])?;
        let database = p.managed == digest && !p.pending && p.indexed;
        let mut report = json!({"step":step,"command":cmd,"state":row.s(2)?,"episode":number,"season":s.season,"sourceAndTargetSame":links>=2,"nfoIdentity":same_file,"nfoContent":same_bytes,"nfoSha256":digest,"catalog":database,"refreshSteps":refresh_count,"omittedConflictingDate":preserve_date && !content.contains("<aired>"),"verified":false});
        if let Some(item) = item {
            let actual = sidecar::fields(&ctx.cfg.detail(&item)?)?;
            let comparison = sidecar::compare(&old, &expected, &actual);
            report["comparison"] = json!(format!("{comparison:?}"));
            report["datePreserved"] = json!(old["PremiereDate"] == actual["PremiereDate"]);
            report["sourcesPreserved"] = json!(old["ProviderIds"] == actual["ProviderIds"]);
            report["sourceCount"] = json!(actual["ProviderIds"].as_object().map(|v| v.len()));
            report["titleVerified"] = json!(actual["Name"] == expected["Name"]);
            report["changedPlaceholder"] = json!(
                old["Name"] == p.target.file_stem().and_then(|v| v.to_str()).unwrap_or("")
                    && actual["Name"] != old["Name"]
            );
            report["overviewVerified"] = json!(sidecar::overview_matches(&old, &expected, &actual));
            report["overviewAdded"] = json!(
                old.get("Overview").is_none()
                    && actual["Overview"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
            );
            report["verified"] = json!(
                comparison == sidecar::Comparison::Expected
                    && database
                    && same_file
                    && same_bytes
                    && links >= 2
                    && refresh_count <= 1
            );
        } else if let Some(item) = ctx.cfg.index()?.lookup(&p.target, s.season, p.number)? {
            let actual = ctx.cfg.detail(item)?;
            report["verified"] = json!(
                database
                    && same_file
                    && same_bytes
                    && links >= 2
                    && expected["ProviderIds"]["Bangumi"] == actual["ProviderIds"]["Bangumi"]
                    && expected["Name"] == actual["Name"]
                    && (expected["Overview"] == "" || expected["Overview"] == actual["Overview"])
            );
        }
        checks.push(report);
    }
    let pending = ctx.db.count(
        "SELECT count(*) FROM ac02_steps WHERE state IN ('prepared','dispatched','review')",
        &[],
    )?;
    Ok(
        json!({"at":now(),"readOnly":true,"pending":pending,"verified":!checks.is_empty()&&checks.iter().all(|v|v["verified"]==true)&&pending==0,"items":checks}),
    )
}
