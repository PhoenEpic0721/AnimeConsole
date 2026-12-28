//! Checked publication and reversible moves. A failed operation never unlinks
//! an input, an independent archive or the previous version of an episode.
use super::*;
use super::{
    journal::Step,
    library::*,
    scan::{Change, Source},
    services::{Piece, Torrent},
    sidecar,
};
use crate::nfo::FileIdentity;

fn current_source(
    c: &Config,
    s: &Series,
    hash: &str,
    relative: &str,
    id: FileIdentity,
) -> R<(PathBuf, Vec<File>)> {
    let rows: Vec<Torrent> = c.qb_torrents(hash).map_err(|_| Fault("qb_unavailable"))?;
    let [t] = rows.as_slice() else {
        return Err(Fault("source_missing"));
    };
    require(t.hash == hash && t.belongs(s, c), "source_scope")?;
    let pieces = c.pieces(t)?;
    let f: &Piece = pieces
        .iter()
        .find(|f| f.name == relative)
        .ok_or(Fault("source_missing"))?;
    let p = t.file(f)?;
    require(
        f.size == id.bytes as i64 && crate::nfo_write::valid_path(&p),
        "source_size",
    )?;
    let mut guards = pins(p.parent().ok_or(Fault("path"))?)?;
    guards.push(checked_file(&p, id, true)?);
    Ok((p, guards))
}

pub(super) fn commit_nfo(
    db: &Db,
    command: &str,
    s: &Series,
    p: &Placement,
    content: &str,
    queued: Option<&Json>,
) -> R<()> {
    let sha = hash(content);
    let at = now();
    db.change("UPDATE placements SET nfo_state='clean',nfo_managed_hash=?,last_operation_id=?,updated_at=?,verified_at=?,revision=revision+1 WHERE show_id=? AND season=? AND number=? AND kind='main' AND file_id=? AND current_source_id=? AND link_state='linked' AND conflict=0",sql![&sha,command,&at,&at,&s.id,s.season,p.number,key(&p.identity),&p.source])?;
    db.change("INSERT INTO metadata(target_type,show_id,season,number,kind,content_hash,managed_hash,source,state,refresh_state,last_checked_at,last_written_at,extra_json,updated_at) VALUES('episode',?1,?2,?3,'main',?4,?4,'bangumi','clean',?5,?6,?6,?7,?6)
 ON CONFLICT(target_type,show_id,season,number,kind) DO UPDATE SET content_hash=excluded.content_hash,managed_hash=excluded.managed_hash,source=excluded.source,state='clean',refresh_state=excluded.refresh_state,last_checked_at=excluded.last_checked_at,last_written_at=excluded.last_written_at,extra_json=excluded.extra_json,updated_at=excluded.updated_at WHERE state IN ('pending','unknown') AND coalesce(managed_hash,'')=''",sql![&s.id,s.season,p.number,&sha,if queued.is_some(){"queued"}else{"done"},&at,json!({"operationId":command,"path":p.target.with_extension("nfo"),"fillOnly":true,"queued":queued}).to_string()])
}
fn fill(ctx: &Session, command: &str, s: &Series, change: &Change) -> R<()> {
    use sidecar::Comparison::*;
    let Change::Fill {
        number,
        source,
        media,
        content,
        old,
        expected,
        item,
        ..
    } = change
    else {
        return Err(Fault("effect"));
    };
    let p = s.episodes.get(number).ok_or(Fault("missing_episode"))?;
    require(
        !p.local && !p.hidden && p.identity == *media && p.managed.is_empty(),
        "protected",
    )?;
    let target = p.target.with_extension("nfo");
    let _dir = pins(&s.dir(&ctx.cfg))?;
    let series = ntfs::open(&s.dir(&ctx.cfg).join("tvshow.nfo"), false, 1)?;
    require(
        ntfs::info(&series)?.1 == 1
            && crate::series_nfo::matches(&ntfs::read(&series)?, u64::from(s.subject)),
        "series_owner",
    )?;
    let (src, _guard) = current_source(&ctx.cfg, s, &p.torrent, &p.relative, *media)?;
    let video = checked_file(&p.target, *media, true)?;
    require(
        src == *source && ntfs::info(&video)?.1 >= 2 && ntfs::absent(&target)?,
        "changed",
    )?;
    if let Some(it) = item {
        require(
            sidecar::fields(&ctx.cfg.detail(it)?)? == *old,
            "metadata_changed",
        )?;
    } else {
        require(
            ctx.cfg
                .index()?
                .lookup(&p.target, s.season, *number)?
                .is_none(),
            "index_changed",
        )?;
    }
    let subject = format!("episode/{}/{number}", s.id);
    let step = Step::start(
        ctx,
        command,
        "fill",
        &subject,
        &json!({"show":s.id,"change":change,"record":p}),
    )?;
    step.guard(|| {
        let (dir, _pin) = stage(&step)?;
        let file = publish_text(&dir, &target, content, Some(&step))?;
        let (nfo, bytes) = private_bytes(&target)?;
        require(
            ntfs::info(&nfo)?.0 == file && bytes == content.as_bytes(),
            "nfo_changed",
        )?;
        // A refresh is a separate durable effect. A retry is always a GET, even
        // after a process crash or timeout between dispatch and acknowledgement.
        let mut sent = false;
        if let Some(it) = item {
            let get = || -> R<sidecar::Comparison> {
                let fresh = sidecar::fields(&ctx.cfg.detail(it)?)?;
                Ok(sidecar::compare(old, expected, &fresh))
            };
            let first = get()?;
            require(first != Unexpected, "service_drift")?;
            if first != Expected {
                let refresh = Step::start(
                    ctx,
                    command,
                    "refresh_episode",
                    &format!("refresh/{}/{}", s.id, number),
                    &json!({"parent":step.id,"show":s.id,"change":change}),
                )?;
                refresh.guard(|| {
                    refresh.dispatch()?;
                    if first == Original {
                        let fresh = get()?;
                        require(fresh != Unexpected, "service_drift")?;
                        if fresh == Original {
                            sent = true;
                            let _result = ctx.cfg.jellyfin_post(&it.id, true);
                        }
                    }
                    verify_later(|| match get()? {
                        Unexpected => Err(Fault("service_drift")),
                        Expected => Ok(true),
                        _ => Ok(false),
                    })?;
                    refresh.confirm(&json!({"verified":true,"sent":sent}), |_| Ok(()))
                })?;
            }
        }
        require(
            ntfs::info(&video)?.0 == *media && file_hash(&target)? == hash(content),
            "identity_changed",
        )?;
        step.confirm(
            &json!({"file":file,"sha":hash(content),"verified":item.is_some(),"sent":sent}),
            |db| {
                commit_nfo(
                    db,
                    command,
                    s,
                    p,
                    content,
                    item.is_none().then_some(expected),
                )
            },
        )
    })
}
fn verify_later(mut f: impl FnMut() -> R<bool>) -> R<()> {
    for delay in [0, 400, 900, 1800, 3000, 4500] {
        if delay > 0 && !cfg!(test) {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        match f() {
            Ok(true) => return Ok(()),
            Ok(false) | Err(Fault("jellyfin_unavailable")) => (),
            Err(e) => return Err(e),
        }
    }
    Err(Fault("refresh_pending"))
}
/// A path match alone cannot acknowledge the metadata of a new episode.
/// Verify our own queued writes against a fresh, uniquely scoped service item.
pub(super) fn confirm_index(
    ctx: &Session,
    s: &Series,
    p: &Placement,
    item: &services::Item,
) -> R<()> {
    require(
        item.series_id
            .as_deref()
            .is_some_and(crate::site_read::valid_id),
        "index_mismatch",
    )?;
    let _dir = pins(&s.dir(&ctx.cfg))?;
    let _owner = s.check_series(&ctx.cfg)?;
    let _file = checked_file(&p.target, p.identity, false)?;
    for row in ctx.db.rows("SELECT extra_json,managed_hash FROM metadata WHERE target_type='episode' AND show_id=? AND season=? AND number=? AND kind='main' AND refresh_state='queued'",sql![&s.id,s.season,p.number])?{
  let doc=row.json(0)?;let expected=&doc["queued"];
  require(expected.is_object() && file_hash(&p.target.with_extension("nfo"))?==row.s(1)?,"nfo_changed")?;
  let actual=ctx.cfg.detail(item)?;
  require(actual["ProviderIds"]["Bangumi"]==expected["ProviderIds"]["Bangumi"] && actual["Name"]==expected["Name"] && (expected["Overview"]=="" || actual["Overview"]==expected["Overview"]),"metadata_pending")?;
 }
    for row in ctx.db.rows(
        "SELECT intent FROM ac02_steps WHERE subject=? AND kind='refresh' AND state='review'",
        sql![format!("index/{}/{}", s.id, p.number)],
    )? {
        let doc = row.json(0)?;
        let expected = &doc["effect"];
        let series = &expected["change"]["series_id"];
        require(
            doc["checksum"] == hash_json(expected)
                && expected["file"] == json!(p.identity)
                && (series.is_null() || *series == json!(item.series_id)),
            "index_mismatch",
        )?;
    }
    Ok(())
}
pub(super) fn indexed(db: &Db, s: &Series, p: &Placement) -> R<()> {
    db.exec("UPDATE metadata SET refresh_state='done',last_checked_at=?1,updated_at=?1 WHERE target_type='episode' AND show_id=?2 AND season=?3 AND number=?4 AND kind='main' AND refresh_state='queued'",sql![now(),&s.id,s.season,p.number])?;
    for row in db.rows("SELECT id,command_id FROM ac02_steps WHERE subject=? AND kind='refresh' AND state='review'",sql![format!("index/{}/{}",s.id,p.number)])?{
  db.change("UPDATE ac02_steps SET state='resolved',observation=?,updated=? WHERE id=? AND state='review'",sql![json!({"lateReadback":true}).to_string(),now(),row.s(0)?])?;
  db.exec("UPDATE ac02_commands SET state='resolved',updated=?1 WHERE id=?2 AND state='review' AND NOT EXISTS(SELECT 1 FROM ac02_steps WHERE command_id=?2 AND state='review')",sql![now(),row.s(1)?])?;
 }
    db.change("UPDATE placements SET index_state='indexed',index_checked_at=?1,updated_at=?1,revision=revision+1 WHERE show_id=?2 AND number=?3 AND season=?4 AND kind='main' AND current_source_id=?5 AND file_id=?6 AND link_state='linked'",sql![now(),&s.id,p.number,s.season,&p.source,key(&p.identity)])
}
pub(super) fn apply(ctx: &Session, command: &str, s: &Series, change: &Change) -> R<()> {
    ctx.external()?;
    match change {
        Change::Link { .. } => link(ctx, command, s, change),
        Change::Fill { .. } => fill(ctx, command, s, change),
        Change::Index {
            number,
            source,
            item_id,
        } => {
            let p = s.episodes.get(number).ok_or(Fault("missing_episode"))?;
            let latest = ctx.cfg.index()?;
            let item = latest
                .lookup(&p.target, s.season, *number)?
                .ok_or(Fault("index_changed"))?;
            require(&p.source == source && item.id == *item_id, "index_changed")?;
            confirm_index(ctx, s, p, item)?;
            ctx.db.transaction(true, || {
                indexed(&ctx.db, s, p)?;
                ctx.db.bump()
            })
        }
        Change::Refresh { number, series_id } => {
            let p = s.episodes.get(number).ok_or(Fault("missing_episode"))?;
            let _pins = pins(&s.dir(&ctx.cfg))?;
            let _owner = s.check_series(&ctx.cfg)?;
            let _video = checked_file(&p.target, p.identity, true)?;
            let latest = ctx.cfg.index()?;
            if let Some(it) = latest.lookup(&p.target, s.season, *number)? {
                confirm_index(ctx, s, p, it)?;
                return ctx.db.transaction(true, || {
                    indexed(&ctx.db, s, p)?;
                    ctx.db.bump()
                });
            }
            if let Some(series_id) = series_id {
                require(
                    s.episodes.values().any(|ep| {
                        latest
                            .lookup(&ep.target, s.season, ep.number)
                            .ok()
                            .flatten()
                            .is_some_and(|it| it.series_id.as_ref() == Some(series_id))
                    }),
                    "series_owner",
                )?;
            }
            let step = Step::start(
                ctx,
                command,
                "refresh",
                &format!("index/{}/{number}", s.id),
                &json!({"show":s.id,"change":change,"file":p.identity}),
            )?;
            step.guard(|| {
                step.dispatch()?;
                let _reply = ctx.cfg.notify_media(&p.target);
                verify_later(|| {
                    let latest = ctx.cfg.index()?;
                    let Some(it) = latest.lookup(&p.target, s.season, *number)? else {
                        return Ok(false);
                    };
                    require(
                        series_id.is_none() || &it.series_id == series_id,
                        "index_mismatch",
                    )?;
                    match confirm_index(ctx, s, p, it) {
                        Ok(()) => Ok(true),
                        Err(Fault("metadata_pending")) => Ok(false),
                        Err(e) => Err(e),
                    }
                })?;
                step.confirm(&json!({"indexed":true}), |db| indexed(db, s, p))
            })
        }
    }
}
fn stage(step: &Step<'_>) -> R<(PathBuf, File)> {
    let path = step.ctx.vault.join(&step.id);
    fs::create_dir(&path)?;
    let pin = ntfs::pin_dir(&path)?;
    Ok((path, pin))
}
/// Move a single verified hard link, without replacing another name. The old
/// path remains on the same volume in the operation's private directory.
pub(super) fn relocate(from: &Path, to: &Path, identity: FileIdentity, min_links: u32) -> R<()> {
    let f = ntfs::open(from, true, 1)?;
    let (id, n) = ntfs::info(&f)?;
    require(
        id == identity && n >= min_links && ntfs::absent(to)?,
        "move_changed",
    )?;
    ntfs::relocate(&f, to)?;
    drop(f);
    require(
        ntfs::absent(from)? && ntfs::info(&ntfs::open(to, false, 1)?)? == (id, n),
        "move_unverified",
    )
}
fn publish_text(
    dir: &Path,
    path: &Path,
    content: &str,
    step: Option<&Step<'_>>,
) -> R<FileIdentity> {
    let tmp = dir.join("staged.nfo");
    require(
        ntfs::absent(path)? && content.len() < 256 * 1024,
        "nfo_exists",
    )?;
    ntfs::create(&tmp, content.as_bytes())?;
    let f = ntfs::open(&tmp, true, 1)?;
    let (id, n) = ntfs::info(&f)?;
    require(
        n == 1 && ntfs::read(&f)? == content.as_bytes(),
        "stage_changed",
    )?;
    if let Some(step) = step {
        step.bind_file(id)?;
        step.dispatch()?;
    }
    ntfs::relocate(&f, path)?;
    drop(f);
    let f = ntfs::open(path, false, 1)?;
    require(
        ntfs::info(&f)? == (id, 1) && ntfs::read(&f)? == content.as_bytes(),
        "publish_unverified",
    )?;
    Ok(id)
}
fn series(ctx: &Session, command: &str, s: &Series) -> R<Vec<File>> {
    let dir = s.dir(&ctx.cfg);
    let side = dir.join("tvshow.nfo");
    if ntfs::absent(&dir)? || ntfs::absent(&side)? {
        require(s.episodes.is_empty() && s.subject > 0, "series_owner")?;
        let name = if s.romaji.is_empty() {
            &s.folder
        } else {
            &s.romaji
        };
        let escaped = quick_xml::escape::escape(name.as_str());
        let doc = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<tvshow><title>{escaped}</title><uniqueid type=\"Bangumi\" default=\"true\">{}</uniqueid></tvshow>\n",
            s.subject
        );
        require(
            crate::series_nfo::matches(doc.as_bytes(), s.subject.into()),
            "series_owner",
        )?;
        let step = Step::start(
            ctx,
            command,
            "series",
            &format!("series/{}", s.id),
            &json!({"show":s.id,"sha":hash(&doc),"subject":s.subject}),
        )?;
        step.guard(|| {
            step.dispatch()?;
            if ntfs::absent(&dir)? {
                fs::create_dir(&dir)?;
            }
            let _guard = pins(&dir)?;
            require(fs::read_dir(&dir)?.next().is_none(), "directory_occupied")?;
            let (staging, _stage) = stage(&step)?;
            let id = publish_text(&staging, &side, &doc, None)?;
            step.confirm(&json!({"file":id}), |_| Ok(()))
        })?;
    }
    let mut guards = pins(&dir)?;
    guards.push(s.check_series(&ctx.cfg)?);
    Ok(guards)
}
pub(super) fn commit_link(db: &Db, command: &str, s: &Series, change: &Change) -> R<()> {
    let Change::Link {
        number: n,
        target,
        source,
        previous,
    } = change
    else {
        return Err(Fault("effect"));
    };
    let Source {
        torrent,
        file,
        identity,
        id,
        version,
        repack,
    } = source.as_ref();
    let volume = format!("{:08X}", identity.volume);
    let fid = key(identity);
    let now = now();
    let sid = &s.id;
    let path = target.to_str().ok_or(Fault("path"))?;
    let parse = json!({"version":version,"repack":repack}).to_string();
    db.change("INSERT INTO releases(source_id,torrent_hash,relative_path,volume_serial,file_id,show_id,season,number,parse_status,parse_json,size_bytes,availability,last_checked_at,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'parsed',?9,?10,'completed',?11,?11,?11)
 ON CONFLICT(source_id) DO UPDATE SET volume_serial=excluded.volume_serial,file_id=excluded.file_id,show_id=excluded.show_id,season=excluded.season,number=excluded.number,parse_status='parsed',parse_json=excluded.parse_json,size_bytes=excluded.size_bytes,availability='completed',last_checked_at=excluded.last_checked_at,updated_at=excluded.updated_at,revision=revision+1
 WHERE source_kind='qb' AND torrent_hash=excluded.torrent_hash AND relative_path=excluded.relative_path AND (show_id IS NULL OR show_id=excluded.show_id) AND (file_id IS NULL OR file_id=excluded.file_id)",sql![id,&torrent.hash,&file.name,&volume,&fid,sid,s.season,*n,parse,file.size,&now])?;
    db.exec("INSERT INTO episodes(show_id,season,number,kind,episode_key,status,first_seen_at,updated_at) VALUES(?1,?2,?3,'main',?4,'known',?5,?5) ON CONFLICT(show_id,season,number,kind) DO UPDATE SET updated_at=excluded.updated_at,status='known'",sql![sid,s.season,*n,format!("S{:02}E{n:02}",s.season),&now])?;
    if let Some(old) = previous {
        db.change("UPDATE episode_sources SET relation='seeding_old',last_seen_at=? WHERE show_id=? AND season=? AND number=? AND kind='main' AND relation='winner' AND source_id=?",sql![&now,sid,s.season,*n,&old.source])?;
        db.change("UPDATE placements SET current_source_id=?,volume_serial=?,file_id=?,index_state='pending',link_state='linked',last_operation_id=?,revision=revision+1,updated_at=?,verified_at=? WHERE show_id=? AND season=? AND number=? AND kind='main' AND current_source_id=? AND revision=? AND file_id=?",sql![id,&volume,&fid,command,&now,&now,sid,s.season,*n,&old.source,old.revision,key(&old.identity)])?;
    } else {
        db.change("INSERT INTO placements(show_id,season,number,kind,current_source_id,target_path,volume_serial,file_id,link_state,nfo_state,index_state,last_operation_id,verified_at,created_at,updated_at) VALUES(?1,?2,?3,'main',?4,?5,?6,?7,'linked','pending','pending',?8,?9,?9,?9)",sql![sid,s.season,*n,id,path,&volume,&fid,command,&now])?;
    }
    db.change("INSERT INTO episode_sources(episode_source_id,show_id,season,number,kind,source_id,relation,reason,first_seen_at,last_seen_at) VALUES(?1,?2,?3,?4,'main',?5,'winner','ac02_verified',?6,?6) ON CONFLICT(show_id,season,number,kind,source_id) DO UPDATE SET relation='winner',last_seen_at=excluded.last_seen_at",sql![db.id()?,sid,s.season,*n,id,&now])?;
    db.change("INSERT INTO placement_history(show_id,season,number,kind,event,from_source_id,to_source_id,operation_id,actor,reason,revision,created_at) VALUES(?,?,?,'main',?,?,?,?,'AC02','verified_link',?,?)",sql![sid,s.season,*n,change.name(),previous.as_ref().map(|p|&p.source),id,command,db.revision()?,&now])
}
fn link(ctx: &Session, command: &str, s: &Series, change: &Change) -> R<()> {
    let Change::Link {
        number,
        target,
        source,
        previous,
    } = change
    else {
        return Err(Fault("effect"));
    };
    let (path, _src) = current_source(
        &ctx.cfg,
        s,
        &source.torrent.hash,
        &source.file.name,
        source.identity,
    )?;
    require(
        target.parent() == Some(s.dir(&ctx.cfg).as_path()) && crate::nfo_write::valid_path(target),
        "target_scope",
    )?;
    let _series = series(ctx, command, s)?;
    if let Some(old) = previous {
        require(
            !old.local
                && old.target == *target
                && old.identity != source.identity
                && old.number == *number,
            "protected",
        )?;
        current_source(&ctx.cfg, s, &old.torrent, &old.relative, old.identity)?;
    } else {
        require(
            ntfs::absent(target)? && ntfs::absent(&target.with_extension("nfo"))?,
            "target_exists",
        )?;
    }
    let subject = format!("episode/{}/{number}", s.id);
    let step = Step::start(
        ctx,
        command,
        change.name(),
        &subject,
        &json!({"show":s.id,"change":change}),
    )?;
    step.guard(|| {
        let (dir, _guard) = stage(&step)?;
        let temp = dir.join("incoming.link");
        let backup = dir.join("previous.link");
        step.dispatch()?;
        fs::hard_link(&path, &temp)?;
        let f = ntfs::open(&temp, false, 3)?;
        let (id, n) = ntfs::info(&f)?;
        drop(f);
        require(id == source.identity && n >= 2, "not_linked")?;
        // Our source pin denies delete sharing; the verified stage must now be movable.
        drop(_src);
        if let Some(old) = previous {
            relocate(target, &backup, old.identity, 2)?;
        }
        if let Err(e) = relocate(&temp, target, source.identity, 2) {
            if let Some(old) = previous
                && ntfs::absent(target)?
            {
                relocate(&backup, target, old.identity, 2)?;
            }
            return Err(e);
        }
        let (_src, _handles) = current_source(
            &ctx.cfg,
            s,
            &source.torrent.hash,
            &source.file.name,
            source.identity,
        )?;
        let live = checked_file(target, source.identity, true)?;
        require(ntfs::info(&live)?.1 >= 2, "not_linked")?;
        step.confirm(&json!({"file":id,"links":n}), |db| {
            commit_link(db, command, s, change)
        })
    })
}
