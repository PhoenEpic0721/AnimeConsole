//! Read-only reconciliation survives an expired UI ticket. A new decision is
//! valid only for the exact file identity and service projection just inspected.
use super::*;
use super::{
    journal::Step,
    library::{Placement, Series, checked_file},
    scan::Change,
    sidecar::{self, Comparison},
};
use crate::nfo::FileIdentity;
struct Record {
    id: String,
    command: String,
    kind: String,
    subject: String,
    effect: Json,
    series: Series,
}
fn record(ctx: &Session, id: &str) -> R<Record> {
    require(valid_hex(id, 32), "id")?;
    let row = ctx.db.one(
        "SELECT command_id,kind,subject,intent FROM ac02_steps WHERE id=? AND state='review'",
        sql![id],
    )?;
    let doc = row.json(3)?;
    let effect = doc["effect"].clone();
    require(hash_json(&effect) == doc["checksum"], "changed")?;
    let series = ctx
        .library()?
        .into_iter()
        .find(|s| effect["show"] == s.id)
        .ok_or(Fault("show"))?;
    Ok(Record {
        id: id.into(),
        command: row.string(0)?,
        kind: row.string(1)?,
        subject: row.string(2)?,
        effect,
        series,
    })
}
fn summary(v: &Json) -> Json {
    let title = v["Name"].as_str().filter(|s| !s.contains(['\\', '/']));
    json!({"title":title,"date":v["PremiereDate"],"hasOverview":v.get("Overview").is_some(),"overview":v["Overview"],"providers":v["ProviderIds"].as_object().map(|m|m.keys().collect::<Vec<_>>())})
}
fn observe(ctx: &Session, r: &Record) -> R<Json> {
    let e = &r.effect;
    let s = &r.series;
    let mut result = json!({"kind":r.kind,"showId":s.id,"title":s.folder,"accept":false,"restore":false,"scope":hash(&r.subject),"state":"manual"});
    match r.kind.as_str() {
        "fill" | "refresh_episode" => {
            let Change::Fill {
                number,
                source,
                media,
                content,
                item,
                old,
                expected,
                ..
            } = serde_json::from_value(e["change"].clone())?
            else {
                return Err(Fault("effect"));
            };
            let p = s.episodes.get(&number).ok_or(Fault("missing_episode"))?;
            require(
                !p.hidden && p.identity == media && source.starts_with(s.source_dir(&ctx.cfg)),
                "identity_changed",
            )?;
            let _dir = pins(&s.dir(&ctx.cfg))?;
            let _source_dir = pins(source.parent().ok_or(Fault("path"))?)?;
            let _series = s.check_series(&ctx.cfg)?;
            checked_file(&source, media, true)?;
            let video = checked_file(&p.target, media, true)?;
            require(ntfs::info(&video)?.1 >= 2, "identity_changed")?;
            let side = p.target.with_extension("nfo");
            let exists = !ntfs::absent(&side)?;
            let mut file = None;
            if exists {
                let (f, bytes) = private_bytes(&side)?;
                require(bytes == content.as_bytes(), "nfo_changed")?;
                file = Some(ntfs::info(&f)?.0);
                let witness = if r.kind == "fill" {
                    e["file"].clone()
                } else {
                    let parent=ctx.db.one("SELECT intent FROM ac02_steps WHERE id=? AND command_id=? AND kind='fill'",sql![e["parent"].as_str(),&r.command])?.json(0)?;
                    require(
                        parent["checksum"] == hash_json(&parent["effect"]),
                        "changed",
                    )?;
                    parent["effect"]["file"].clone()
                };
                require(witness == json!(file), "nfo_identity_changed")?;
            }
            let (actual, cmp) = if let Some(it) = item {
                let latest = sidecar::fields(&ctx.cfg.detail(&it)?)?;
                let cmp = sidecar::compare(&old, &expected, &latest);
                (latest, cmp)
            } else {
                (Json::Null, Comparison::Expected)
            };
            let state = match cmp {
                Comparison::Expected => "expected",
                Comparison::Original => "original",
                Comparison::Partial => "partial",
                Comparison::Unexpected => "unexpected",
            };
            let original = old == actual;
            result["state"] = json!(state);
            result["number"] = json!(number);
            result["file"] = json!(file);
            result["accept"] = json!(if exists {
                cmp == Comparison::Expected
            } else {
                original
            });
            result["restore"] = json!(exists && original && r.kind == "fill");
            result["before"] = summary(&old);
            result["after"] = summary(&expected);
            result["actual"] = summary(&actual);
            result["witness"] = json!(hash_json(&actual));
        }
        "link" | "upgrade" => {
            let Change::Link {
                number,
                target,
                source,
                previous,
            } = serde_json::from_value(e["change"].clone())?
            else {
                return Err(Fault("effect"));
            };
            require(
                target.parent() == Some(s.dir(&ctx.cfg).as_path())
                    && crate::nfo_write::valid_path(&target),
                "scope",
            )?;
            let _pins = pins(&s.dir(&ctx.cfg))?;
            let _series = s.check_series(&ctx.cfg)?;
            let from = source.torrent.file(&source.file)?;
            require(source.torrent.belongs(s, &ctx.cfg), "scope")?;
            let _src = pins(from.parent().ok_or(Fault("path"))?)?;
            checked_file(&from, source.identity, true)?;
            let current = if ntfs::absent(&target)? {
                None
            } else {
                Some(ntfs::info(&ntfs::open(&target, false, 1)?)?.0)
            };
            let same = current == previous.as_ref().map(|p| p.identity);
            let applied = current == Some(source.identity);
            result["state"] = json!(if same {
                "original"
            } else if applied {
                "expected"
            } else {
                "unexpected"
            });
            result["accept"] = json!(same || applied);
            result["number"] = json!(number);
            result["file"] = json!(current);
        }
        "rule" => {
            let inventory = ctx.cfg.rules()?;
            let name = e["name"].as_str().ok_or(Fault("rule"))?;
            let actual = inventory.get(name);
            let same = actual.unwrap_or(&Json::Null) == &e["before"];
            let verified = rules::observed(e, actual)?
                && services::feed_present(
                    &ctx.cfg.feeds()?,
                    e["mutation"]["feed"].as_str().ok_or(Fault("feed"))?,
                );
            result["accept"] = json!(same || verified);
            result["state"] = json!(if same {
                "original"
            } else if verified {
                "expected"
            } else {
                "manual"
            });
            result["witness"] = json!(hash_json(actual.unwrap_or(&Json::Null)));
            result["name"] = json!(name);
        }
        "cleanup" => {
            let task: services::Torrent = serde_json::from_value(e["task"].clone())?;
            require(task.belongs(s, &ctx.cfg), "scope")?;
            let found = ctx
                .cfg
                .torrents()?
                .into_iter()
                .find(|t| t.hash == task.hash);
            result["accept"] = json!(found.is_none() || found.as_ref() == Some(&task));
            result["state"] = json!(if found.is_none() {
                "expected"
            } else if found.as_ref() == Some(&task) {
                "original"
            } else {
                "manual"
            });
        }
        "feed" => {
            let feed = e["feed"].as_str().ok_or(Fault("feed"))?;
            let exists = services::feed_present(&ctx.cfg.feeds()?, feed);
            result["accept"] = json!(true);
            result["state"] = json!(if exists { "expected" } else { "original" });
        }
        "refresh" => {
            let number = positive(&e["change"]["number"])?;
            let p = s.episodes.get(&number).ok_or(Fault("missing_episode"))?;
            let latest = ctx.cfg.index()?;
            require(
                e["file"] == json!(p.identity) && !p.hidden,
                "identity_changed",
            )?;
            let _dir = pins(&s.dir(&ctx.cfg))?;
            let _owner = s.check_series(&ctx.cfg)?;
            checked_file(&p.target, p.identity, true)?;
            let verified = latest
                .lookup(&p.target, s.season, number)?
                .is_some_and(|v| publish::confirm_index(ctx, s, p, v).is_ok());
            result["accept"] = json!(verified);
            result["state"] = json!(if verified { "expected" } else { "manual" });
            result["number"] = json!(number);
        }
        "series" => {
            let _dir = pins(&s.dir(&ctx.cfg))?;
            s.check_series(&ctx.cfg)?;
            require(
                e["sha"] == file_hash(&s.dir(&ctx.cfg).join("tvshow.nfo"))?,
                "nfo_changed",
            )?;
            result["accept"] = json!(true);
            result["state"] = json!("expected");
        }
        "restore_nfo" => {
            let n = positive(&e["number"])?;
            let p = s.episodes.get(&n).ok_or(Fault("missing_episode"))?;
            let file: FileIdentity = serde_json::from_value(e["file"].clone())?;
            let _dir = pins(&s.dir(&ctx.cfg))?;
            let _vault = pins(&ctx.vault)?;
            let from = p.target.with_extension("nfo");
            let dest = ctx.vault.join(format!("{}.restored", r.id));
            let moved = ntfs::absent(&from)?;
            if moved {
                checked_file(&dest, file, true)?;
            } else {
                checked_file(&from, file, true)?;
                require(ntfs::absent(&dest)?, "move_changed")?;
            }
            result["accept"] = json!(true);
            result["state"] = json!(if moved { "expected" } else { "original" });
            result["number"] = json!(n);
        }
        "hide" | "restore" | "recover_visibility" => {
            let _dir = pins(&s.dir(&ctx.cfg))?;
            let _vault = pins(&ctx.vault)?;
            let mut changed = Vec::new();
            let records: Vec<Placement> = serde_json::from_value(e["items"].clone())?;
            for p in records {
                let Some(live) = s.episodes.get(&p.number) else {
                    return Err(Fault("missing_episode"));
                };
                require(
                    p.identity == live.identity && p.target == live.target,
                    "changed",
                )?;
                let stash = manage::hidden_path(ctx, s, live);
                let (from, to) = if e["hide"] == true {
                    (&p.target, &stash)
                } else {
                    (&stash, &p.target)
                };
                if ntfs::absent(from)? {
                    checked_file(to, p.identity, true)?;
                    changed.push(p.number);
                } else {
                    checked_file(from, p.identity, true)?;
                    require(ntfs::absent(to)?, "move_changed")?;
                }
            }
            let recovery = r.kind == "recover_visibility";
            result["remaining"] = json!(changed.len());
            result["episodes"] = json!(changed);
            result["accept"] = json!(changed.is_empty() || recovery);
            result["restore"] = json!(!changed.is_empty() && !recovery);
            result["state"] = json!(if changed.is_empty() {
                "original"
            } else {
                "partial"
            });
        }
        _ => (),
    }
    Ok(result)
}
pub(super) fn inspect(ctx: &Session, id: &str) -> R<Json> {
    observe(ctx, &record(ctx, id)?)
}
fn undo_visibility(ctx: &Session, cmd: &str, r: &Record, expected: &Json) -> R<Json> {
    let s = &r.series;
    let moved = expected["episodes"].as_array().ok_or(Fault("effect"))?;
    let hide = r.effect["hide"].as_bool().ok_or(Fault("effect"))?;
    let files = moved
        .iter()
        .map(|number| {
            s.episodes
                .get(&positive(number)?)
                .ok_or(Fault("missing_episode"))
        })
        .collect::<R<Vec<_>>>()?;
    let _dir = pins(&s.dir(&ctx.cfg))?;
    let _owner = s.check_series(&ctx.cfg)?;
    let step = Step::start(
        ctx,
        cmd,
        "recover_visibility",
        &format!("restore/{}", r.id),
        &json!({"show":s.id,"parent":r.id,"hide":hide,"items":files}),
    )?;
    step.guard(|| {
        let mut latest = observe(ctx, r)?;
        latest["step"] = json!(r.id);
        require(latest == *expected, "changed")?;
        step.dispatch()?;
        for p in files.iter().rev() {
            let stash = manage::hidden_path(ctx, s, p);
            let (from, to) = if hide {
                (&stash, &p.target)
            } else {
                (&p.target, &stash)
            };
            publish::relocate(from, to, p.identity, if p.local { 1 } else { 2 })?;
        }
        require(observe(ctx, r)?["state"] == "original", "move_changed")?;
        step.confirm(&json!({"restored":files.len()}), |db| {
            resolve(db, &r.id, r, cmd)
        })?;
        Ok(json!({"restored":files.len(),"preserveDownloads":true}))
    })
}
pub(super) fn proposal(ctx: &Session, kind: &str, input: &Json) -> R<Json> {
    let id = input["step"].as_str().ok_or(Fault("id"))?;
    let mut data = inspect(ctx, id)?;
    if kind == "reviewRestore" {
        ctx.external()?;
        require(data["restore"] == true, "review_required")?;
    } else {
        require(data["accept"] == true, "review_required")?;
    }
    data["step"] = json!(id);
    Ok(data)
}
fn resolve(db: &Db, id: &str, r: &Record, decision: &str) -> R<()> {
    db.change(
        "UPDATE ac02_steps SET state='resolved',updated=? WHERE id=? AND state='review'",
        sql![now(), id],
    )?;
    db.exec("UPDATE ac02_commands SET state='resolved',updated=?1,outcome=?2 WHERE id=?3 AND state='review' AND NOT EXISTS(SELECT 1 FROM ac02_steps WHERE command_id=?3 AND state='review')",sql![now(),json!({"review":decision}).to_string(),&r.command])
}
pub(super) fn apply(
    ctx: &Session,
    cmd: &str,
    kind: &str,
    input: &Json,
    expected: &Json,
) -> R<Json> {
    let id = input["step"].as_str().ok_or(Fault("id"))?;
    let r = record(ctx, id)?;
    require(proposal(ctx, kind, input)? == *expected, "changed")?;
    let s = &r.series;
    if kind == "reviewRestore" {
        if matches!(r.kind.as_str(), "hide" | "restore") {
            return undo_visibility(ctx, cmd, &r, expected);
        }
        let n = positive(&expected["number"])?;
        let p = s.episodes.get(&n).ok_or(Fault("missing_episode"))?;
        let file: FileIdentity = serde_json::from_value(expected["file"].clone())?;
        let step = Step::start(
            ctx,
            cmd,
            "restore_nfo",
            &format!("restore/{id}"),
            &json!({"show":s.id,"parent":id,"file":file,"number":n}),
        )?;
        return step.guard(|| {
            let _dir = pins(&s.dir(&ctx.cfg))?;
            let dest = ctx.vault.join(format!("{}.restored", step.id));
            step.dispatch()?;
            publish::relocate(&p.target.with_extension("nfo"), &dest, file, 1)?;
            require(observe(ctx, &r)?["accept"] == true, "service_drift")?;
            step.confirm(&json!({"verified":true}), |db| resolve(db, id, &r, cmd))?;
            Ok(json!({"restored":true}))
        });
    }
    let rule = if r.kind == "rule" && expected["state"] == "expected" {
        let name = r.effect["name"].as_str().ok_or(Fault("rule"))?;
        let actual = ctx.cfg.rules()?.remove(name);
        require(
            expected["witness"] == hash_json(actual.as_ref().unwrap_or(&Json::Null)),
            "rule_changed",
        )?;
        Some(actual)
    } else {
        None
    };
    ctx.db.transaction(true, || {
        if let Some(actual) = rule {
            rules::record(ctx, &r.command, s, &r.effect, actual.as_ref())?;
        }
        if expected["state"] == "expected" && expected["file"].is_object() {
            match r.kind.as_str() {
                "fill" => {
                    let Change::Fill {
                        number,
                        content,
                        item,
                        expected,
                        ..
                    } = serde_json::from_value(r.effect["change"].clone())?
                    else {
                        return Err(Fault("effect"));
                    };
                    let p = s.episodes.get(&number).ok_or(Fault("missing_episode"))?;
                    publish::commit_nfo(
                        &ctx.db,
                        &r.command,
                        s,
                        p,
                        &content,
                        item.is_none().then_some(&expected),
                    )?;
                }
                "link" | "upgrade" => publish::commit_link(
                    &ctx.db,
                    &r.command,
                    s,
                    &serde_json::from_value(r.effect["change"].clone())?,
                )?,
                _ => (),
            }
        }
        resolve(&ctx.db, id, &r, cmd)?;
        ctx.db.bump()?;
        Ok(json!({"accepted":true,"externalWrites":false}))
    })
}
