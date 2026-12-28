//! Read-only reconciliation. Partial data is reported as such, never as an empty success.
use super::*;
use library::{Placement, Series, checked_file, path_key};
use services::{Piece, Torrent, feed_present, rule_digest};
pub(super) fn verify_link(
    cfg: &Config,
    s: &Series,
    p: &Placement,
    t: &Torrent,
    f: &Piece,
) -> R<PathBuf> {
    require(
        t.belongs(s, cfg)
            && t.hash == p.torrent
            && f.name == p.relative
            && f.size == p.identity.bytes as i64,
        "source_mismatch",
    )?;
    let src = t.file(f)?;
    let _dirs = pins(src.parent().ok_or(Fault("path"))?)?;
    let _target_dirs = pins(&s.dir(cfg))?;
    let source = checked_file(&src, p.identity, false)?;
    let target = checked_file(&p.target, p.identity, false)?;
    require(
        ntfs::info(&source)?.1 >= 2 && ntfs::info(&target)?.1 >= 2,
        "not_linked",
    )?;
    Ok(src)
}
pub(super) fn rule_match(
    c: &Config,
    s: &Series,
    r: &Json,
    feed: &str,
    extra: &Json,
    enabled: bool,
) -> R<()> {
    let own = &extra["ruleOwnership"];
    require(
        own["showId"] == s.id
            && own["definitionDigest"] == rule_digest(r)?
            && own["endpointId"] == format!("{}/api/v2", c.qb_url.trim_end_matches('/'))
            && extra["readOnly"] == false,
        "rule_ownership",
    )?;
    require(
        r["enabled"] == enabled && r["affectedFeeds"] == json!([feed]),
        "rule_changed",
    )?;
    let dest = path_key(&s.source_dir(c));
    let mut matched = false;
    for path in [&r["savePath"], &r["torrentParams"]["save_path"]] {
        if let Some(p) = path.as_str().filter(|p| !p.is_empty()) {
            require(path_key(Path::new(p)) == dest, "rule_routing")?;
            matched = true;
        }
    }
    require(matched, "rule_routing")
}
pub(super) fn audit(ctx: &Session) -> R<Json> {
    let begin = std::time::Instant::now();
    let c = &ctx.cfg;
    let series = ctx.library()?;
    let torrents = c.torrents()?;
    let index = c.index()?;
    let rules = c.rules()?;
    let feeds = c.feeds()?;
    let mut counts = BTreeMap::<&'static str, usize>::new();
    let mut record = |code| {
        *counts.entry(code).or_default() += 1;
    };
    let mut details = Vec::new();
    let mut files = BTreeMap::new();
    for s in &series {
        let mut catalog = scan::Catalog::default();
        if !s.episodes.is_empty() {
            match s.check_series(c) {
                Ok(_) => record("series_verified"),
                Err(e) => record(e.0),
            }
        }
        for r in ctx.db.rows("SELECT rule_name,feed_ref,extra_json,enabled FROM subscriptions WHERE show_id=?1 AND status IN ('enabled','disabled','paused')",sql![&s.id])?{
   let name=r.s(0)?;let feed=r.s(1)?;
   let result=rules.get(name).ok_or(Fault("rule_missing")).and_then(|remote|rule_match(c,s,remote,feed,&r.json(2)?,r.flag(3)?));
   record(result.map_or_else(|e|e.0,|_|"rule_verified"));
   record(if feed_present(&feeds,feed){"feed_verified"}else{"feed_missing"});
  }
        for p in s.episodes.values() {
            record("placements");
            if p.hidden {
                record("hidden");
                continue;
            }
            let _pins = pins(&s.dir(c))?;
            if p.local {
                record(
                    checked_file(&p.target, p.identity, false)
                        .map_or_else(|e| e.0, |_| "local_verified"),
                );
            } else if let Some(t) = torrents.iter().find(|t| t.hash == p.torrent) {
                if !files.contains_key(&t.hash) {
                    files.insert(t.hash.clone(), c.pieces(t)?);
                }
                let f = files[&t.hash].iter().find(|f| f.name == p.relative);
                record(
                    f.ok_or(Fault("source_missing"))
                        .and_then(|f| verify_link(c, s, p, t, f))
                        .map_or_else(|e| e.0, |_| "link_verified"),
                );
            } else {
                record("download_missing");
            }
            let sidecar = p.target.with_extension("nfo");
            let exists = !ntfs::absent(&sidecar)?;
            record(if exists { "nfo_present" } else { "nfo_missing" });
            if exists && !p.managed.is_empty() {
                record(if file_hash(&sidecar).is_ok_and(|v| v == p.managed) {
                    "managed_verified"
                } else {
                    "managed_drift"
                });
            }
            match index.lookup(&p.target, s.season, p.number) {
                Ok(Some(item)) => {
                    record("indexed");
                    if p.pending || !exists {
                        let remote = c.detail(item)?;
                        let snapshot = catalog.resolve(s.subject, p.number, Some(item));
                        let bg = snapshot.as_ref().ok().copied();
                        let available = matches!(bg, Some(crate::metadata::Episode::Available(_)));
                        let mut provider = false;
                        let mut title = false;
                        let mut date = false;
                        let mut description = false;
                        if let Some(crate::metadata::Episode::Available(info)) = bg {
                            provider = remote["ProviderIds"]["Bangumi"].as_str()
                                == Some(info.id.to_string().as_str());
                            title = remote["Name"] == info.title;
                            date = remote["PremiereDate"]
                                .as_str()
                                .is_some_and(|v| v.starts_with(&info.airdate));
                            description = !info.description.is_empty();
                        }
                        details.push(json!({"subject":s.subject,"season":s.season,"episode":p.number,"exists":exists,"locked":remote["LockData"]!=false||remote["LockedFields"]!=json!([]),"hasOverview":remote.get("Overview").is_some(),"subjectReadable":snapshot.is_ok(),"available":available,"providerMatches":provider,"titleMatches":title,"dateMatches":date,"hasDescription":description}));
                    }
                }
                Ok(None) => record("not_indexed"),
                Err(e) => record(e.0),
            }
        }
    }
    let passed = counts.get("link_verified").copied().unwrap_or(0)
        + counts.get("local_verified").copied().unwrap_or(0)
        == counts.get("placements").copied().unwrap_or(0)
            - counts.get("hidden").copied().unwrap_or(0)
        && !counts.keys().any(|k| {
            !matches!(
                *k,
                "series_verified"
                    | "rule_verified"
                    | "feed_verified"
                    | "placements"
                    | "local_verified"
                    | "hidden"
                    | "link_verified"
                    | "nfo_present"
                    | "nfo_missing"
                    | "indexed"
                    | "managed_verified"
            )
        });
    Ok(
        json!({"at":now(),"build":BUILD_ID,"mode":if ctx.active{"active"}else{"probe"},"readOnly":true,"shows":series.len(),"managedRules":ctx.db.count("SELECT count(*) FROM subscriptions WHERE status IN ('enabled','disabled','paused')",&[])?,"inventory":counts,"pending":details,"indexTotal":index.total,"verified":passed,"durationMs":begin.elapsed().as_millis()}),
    )
}
