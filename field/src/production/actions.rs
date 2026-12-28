//! Durable preview, independent recomputation, exact confirmation, read-back.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    id: String,
    digest: String,
    confirm: bool,
}
fn compute(ctx: &Session, kind: &str, input: &Json) -> R<(Json, Option<scan::Batch>)> {
    let mut batch = None;
    let proposal = match kind {
        "sync" => {
            ctx.external()?;
            let target = scope(input)?;
            let pass = scan::scan(ctx, target)?;
            let view = pass.summary(true);
            batch = Some(pass);
            view
        }
        "pause" | "resume" => {
            let paused = ctx.db.paused()?;
            require((kind == "resume") == paused, "stale")?;
            json!({"paused":!paused,"localOnly":true})
        }
        "backup" => {
            json!({"localOnly":true,"shows":ctx.db.count("SELECT count(*) FROM shows",&[])?,"episodes":ctx.db.count("SELECT count(*) FROM placements",&[])?,"rules":ctx.db.count("SELECT count(*) FROM subscriptions",&[])?})
        }
        "subscribe" | "draft" | "pauseRule" | "resumeRule" | "unsubscribe" | "discardDraft" => {
            rules::proposal(ctx, kind, input)?
        }
        "reviewAccept" | "reviewRestore" => review::proposal(ctx, kind, input)?,
        _ => manage::proposal(ctx, kind, input)?,
    };
    Ok((proposal, batch))
}
fn scope(input: &Json) -> R<Option<&str>> {
    require(
        input
            .as_object()
            .is_some_and(|m| m.keys().all(|k| k == "id")),
        "scope",
    )?;
    input
        .get("id")
        .map(|v| v.as_str().filter(|s| !s.is_empty()).ok_or(Fault("scope")))
        .transpose()
}
pub(super) fn request(ctx: &Session, method: &str, input: &Json) -> R<Json> {
    let db = &ctx.db;
    match method {
        "plan" => {
            let kind = input["type"].as_str().ok_or(Fault("type"))?;
            let args = &input["input"];
            require(args.is_object(), "payload")?;
            let (proposal, _) = compute(ctx, kind, args)?;
            db.plan(kind, args, &proposal, false)
        }
        "cancel" => {
            let id = input["id"].as_str().ok_or(Fault("command"))?;
            require(valid_hex(id, 32), "command")?;
            db.change("UPDATE ac02_commands SET state='cancelled',updated=? WHERE id=? AND state='preview'",sql![now(),id])?;
            db.status(id)
        }
        "confirm" => {
            let Confirmation {
                id,
                digest,
                confirm,
            } = serde_json::from_value(input.clone())?;
            require(confirm, "confirmation")?;
            let t = db.ticket(&id)?;
            require(digest == t.digest, "changed")?;
            let status = db.status(&id)?;
            if status["state"] != "preview" {
                return Ok(status);
            }
            let args = &t.input;
            let kind = t.kind.as_str();
            let (proposal, batch) = compute(ctx, kind, args)?;
            require(proposal["blocked"] != true, "blocked")?;
            db.claim(&id, &t, &proposal)?;
            let result = (|| match kind {
                "sync" => {
                    runner::manual(ctx, &id, batch.ok_or(Fault("missing_plan"))?, scope(args)?)
                }
                "pause" | "resume" => db.transaction(true, || {
                    db.change(
                        "UPDATE ac02_profile SET paused=?,revision=revision+1 WHERE id=1",
                        sql![kind == "pause"],
                    )?;
                    Ok(json!({"paused":db.paused()?}))
                }),
                "backup" => backup(ctx, &id),
                "subscribe" | "draft" | "pauseRule" | "resumeRule" | "unsubscribe"
                | "discardDraft" => rules::apply(ctx, &id, kind, args, &proposal),
                "reviewAccept" | "reviewRestore" => review::apply(ctx, &id, kind, args, &proposal),
                _ => manage::apply(ctx, &id, kind, args, &proposal),
            })();
            db.finish(&id, result)
        }
        _ => Err(Fault("unknown_method")),
    }
}
pub(super) fn verify_backup(ctx: &Session, id: &str) -> R<Json> {
    require(valid_hex(id, 32), "command")?;
    let status = ctx.db.status(id)?;
    require(
        status["kind"] == "backup" && status["state"] == "succeeded",
        "backup_check",
    )?;
    let folder = ctx
        .data
        .parent()
        .ok_or(Fault("path"))?
        .join("backups")
        .join(id);
    let _guard = pins(&folder)?;
    let (_, raw) = private_bytes(&folder.join("verified.json"))?;
    let manifest: Json = serde_json::from_slice(&raw)?;
    let path = folder.join("state.db");
    let file = ntfs::open(&path, false, 1)?;
    require(
        manifest == status["result"]
            && manifest["configSha256"] == file_hash(&folder.join("config.json"))?
            && manifest["sha256"] == file_hash(&path)?
            && manifest["size"] == ntfs::info(&file)?.0.bytes,
        "backup_check",
    )?;
    let db = Db::open(&path, false)?;
    require(
        db.conn.scalar("PRAGMA quick_check")? == Cell::from("ok")
            && db.rows("PRAGMA foreign_key_check", &[])?.is_empty(),
        "backup_check",
    )?;
    let shows = db.count("SELECT count(*) FROM shows", &[])?;
    let episodes = db.count("SELECT count(*) FROM placements", &[])?;
    let revision = db.revision()?;
    let unchanged = ctx.db.revision()? == revision;
    Ok(
        json!({"verified":true,"id":id,"at":manifest["at"],"size":manifest["size"],"sha256":manifest["sha256"],"shows":shows,"episodes":episodes,"sameRevision":unchanged}),
    )
}
pub(super) fn backup(ctx: &Session, id: &str) -> R<Json> {
    require(valid_hex(id, 32), "command")?;
    let base = ctx.data.parent().ok_or(Fault("path"))?.join("backups");
    if ntfs::absent(&base)? {
        fs::create_dir(&base)?;
    }
    let _pin = pins(&base)?;
    let folder = base.join(id);
    fs::create_dir(&folder)?;
    let _guard = ntfs::pin_dir(&folder)?;
    let path = folder.join("state.db");
    ntfs::create(&path, &[])?;
    let mut dest = Connection::open(&path, true)?;
    ctx.db.conn.copy_to(&mut dest)?;
    require(
        dest.scalar("PRAGMA quick_check")? == Cell::from("ok")
            && dest.rows("PRAGMA foreign_key_check", &[])?.is_empty(),
        "backup_check",
    )?;
    drop(dest);
    let (_, cfg) = private_bytes(&ctx.data.join("config.json"))?;
    ntfs::create(&folder.join("config.json"), &cfg)?;
    let evidence = json!({"sha256":file_hash(&path)?,"configSha256":hash(&cfg),"size":fs::metadata(&path)?.len(),"build":BUILD_ID,"at":now(),"verified":true});
    ntfs::create(
        &folder.join("verified.json"),
        &serde_json::to_vec(&evidence)?,
    )?;
    Ok(evidence)
}
