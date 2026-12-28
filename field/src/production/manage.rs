//! Local registration and reversible library management. A show-level mask
//! does not consume or override individual episode masks.
use super::*;
use super::{journal::Step, library::*};
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Edit {
    #[serde(default)]
    id: String,
    title: String,
    romaji: String,
    season: u32,
    subject: u32,
    #[serde(default)]
    group: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    offset: i32,
    #[serde(default)]
    start: u32,
    #[serde(default)]
    spec: anime_domain::Intent,
}
impl Edit {
    fn check(&self, ctx: &Session, list: &[Series], s: Option<&Series>) -> R<()> {
        require(
            normal(&self.title)
                && self.title.trim() == self.title
                && self.title.encode_utf16().count() <= 120
                && self.romaji.len() <= 400
                && !self.romaji.is_empty()
                && normal(&self.romaji)
                && self.group.len() <= 200
                && !self.group.chars().any(char::is_control)
                && self.note.len() <= 2000
                && self.offset.unsigned_abs() <= 10000
                && self.start <= 100000
                && (1..=999).contains(&self.season)
                && (1..=999999999).contains(&self.subject),
            "registration",
        )?;
        if s.is_none() {
            require(list.len() < MAX_SHOWS as usize, "too_many")?;
        }
        let title = self.title.to_lowercase();
        require(
            !list.iter().any(|v| {
                v.id != self.id
                    && (v.folder.to_lowercase() == title
                        || (!v.archived && v.subject == self.subject))
            }),
            "duplicate_show",
        )?;
        if let Some(old) = s {
            require(
                !old.archived && old.id == self.id && self.title == old.folder,
                "fixed_folder",
            )?;
            if !old.episodes.is_empty()
                || ctx.db.count(
                    "SELECT count(*) FROM subscriptions WHERE show_id=? AND status IN ('enabled','disabled','paused')",
                    sql![&old.id],
                )? > 0
            {
                require(
                    self.season == old.season
                        && self.subject == old.subject
                        && self.offset == old.offset
                        && self.start == old.start,
                    "protected_mapping",
                )?;
            }
        } else {
            require(self.id.is_empty(), "scope")?;
            for p in [&ctx.cfg.library_root, &ctx.cfg.downloads_root] {
                require(ntfs::absent(&p.join(&self.title))?, "directory_occupied")?;
            }
        }
        let request: anime_domain::PlanRequest = serde_json::from_value(
            json!({"showId":"check","context":{"season":self.season},"candidates":[],"spec":self.spec}),
        )?;
        anime_domain::plan(&request).map_err(|e| Fault(e.0))?;
        Ok(())
    }
}
fn find<'a>(ctx: &Session, list: &'a [Series], input: &Json) -> R<&'a Series> {
    let id = input["id"].as_str().ok_or(Fault("id"))?;
    let s = list.iter().find(|v| v.id == id).ok_or(Fault("show"))?;
    require(!ctx.db.uncertain(&format!("show/{id}"))?, "review_required")?;
    Ok(s)
}
fn number(input: &Json) -> R<Option<u32>> {
    input.get("number").map(positive).transpose()
}
fn selected(s: &Series, n: Option<u32>, hide: bool) -> R<Vec<&Placement>> {
    if let Some(n) = n {
        let p = s.episodes.get(&n).ok_or(Fault("missing_episode"))?;
        require(!s.hidden && hide != p.individual, "visibility")?;
        Ok(vec![p])
    } else {
        require(s.hidden != hide, "visibility")?;
        Ok(s.episodes.values().filter(|p| !p.individual).collect())
    }
}
pub(super) fn hidden_path(ctx: &Session, s: &Series, p: &Placement) -> PathBuf {
    ctx.vault
        .join(format!("shelf-{}-{:05}", &hash(&s.id)[..24], p.number))
}
fn inspect_move(ctx: &Session, s: &Series, p: &Placement, hide: bool) -> R<()> {
    let path = hidden_path(ctx, s, p);
    require(
        !ctx.db
            .uncertain(&format!("episode/{}/{}", s.id, p.number))?,
        "review_required",
    )?;
    let (from, to) = if hide {
        (&p.target, &path)
    } else {
        (&path, &p.target)
    };
    let file = checked_file(from, p.identity, false)?;
    require(
        ntfs::absent(to)? && (p.local || ntfs::info(&file)?.1 >= 2),
        "move_changed",
    )?;
    if !p.local {
        let tasks: Vec<services::Torrent> = ctx
            .cfg
            .qb_torrents(&p.torrent)
            .map_err(|_| Fault("qb_unavailable"))?;
        let [task] = tasks.as_slice() else {
            return Err(Fault("source_missing"));
        };
        require(
            task.belongs(s, &ctx.cfg) && task.hash == p.torrent,
            "source_scope",
        )?;
        let files = ctx.cfg.pieces(task)?;
        let piece = files
            .iter()
            .find(|f| f.name == p.relative)
            .ok_or(Fault("source_missing"))?;
        let src = task.file(piece)?;
        let _guards = pins(src.parent().ok_or(Fault("path"))?)?;
        checked_file(&src, p.identity, false)?;
    }
    Ok(())
}
fn invalid_task(ctx: &Session, s: &Series, input: &Json) -> R<services::Torrent> {
    let id = input["task"].as_str().ok_or(Fault("scope"))?;
    require(valid_hex(id, 64), "scope")?;
    let task = ctx
        .cfg
        .torrents()?
        .into_iter()
        .find(|v| hash(&v.hash) == id)
        .ok_or(Fault("task_missing"))?;
    require(
        task.belongs(s, &ctx.cfg)
            && matches!(task.state.as_str(), "missingFiles" | "error")
            && task.progress < 1.
            && !s.episodes.values().any(|p| p.torrent == task.hash),
        "shared_download",
    )?;
    require(ctx.db.count("SELECT count(*) FROM releases WHERE torrent_hash=?1 AND show_id=?2",sql![&task.hash,&s.id])?>0 && ctx.db.count("SELECT count(*) FROM releases r LEFT JOIN placements p ON r.source_id=p.current_source_id WHERE r.torrent_hash=?1 AND (coalesce(r.show_id,'')!=?2 OR p.current_source_id IS NOT NULL)",sql![&task.hash,&s.id])?==0,"unowned_task")?;
    for f in ctx.cfg.pieces(&task)? {
        let p = task.save_path.join(component_path(&f.name)?);
        require(ntfs::absent(&p)?, "existing_source")?;
    }
    Ok(task)
}
pub(super) fn proposal(ctx: &Session, kind: &str, input: &Json) -> R<Json> {
    let list = ctx.library()?;
    if matches!(kind, "register" | "edit") {
        let edit: Edit = serde_json::from_value(input.clone())?;
        let old = if kind == "edit" {
            Some(find(ctx, &list, input)?)
        } else {
            None
        };
        edit.check(ctx, &list, old)?;
        return Ok(
            json!({"localOnly":true,"title":edit.title,"season":edit.season,"subject":edit.subject,"registration":hash(input.to_string()),"revision":old.map(|s|s.revision)}),
        );
    }
    let s = find(ctx, &list, input)?;
    let n = number(input)?;
    let db = &ctx.db;
    require(
        input.as_object().is_some_and(|o| {
            o.keys().all(|k| {
                k == "id"
                    || (k == "number" && matches!(kind, "hide" | "restore"))
                    || (k == "task" && kind == "cleanup")
            })
        }),
        "scope",
    )?;
    let mut proposal = json!({"showId":s.id,"title":s.folder,"number":n,"revision":s.revision,"preserveFiles":true});
    match kind {
        "pauseSort" | "resumeSort" => {
            require(!s.archived && s.enabled == (kind == "pauseSort"), "stale")?;
            proposal["localOnly"] = json!(true);
        }
        "archive" | "unarchive" => {
            require(s.archived == (kind == "unarchive"), "stale")?;
            if !s.archived {
                require(db.count("SELECT count(*) FROM subscriptions WHERE show_id=? AND status IN ('enabled','disabled','paused','draft')",sql![&s.id])?==0,"subscriptions_exist")?;
            } else {
                require(
                    db.count(
                        "SELECT count(*) FROM shows WHERE bangumi_id=? AND lifecycle='active'",
                        sql![s.subject],
                    )? == 0,
                    "duplicate_show",
                )?;
            }
            proposal["localOnly"] = json!(true);
        }
        "hide" | "restore" => {
            ctx.external()?;
            let hide = kind == "hide";
            let list = selected(s, n, hide)?;
            if !list.is_empty() {
                let _guard = pins(&s.dir(&ctx.cfg))?;
                s.check_series(&ctx.cfg)?;
                for p in &list {
                    inspect_move(ctx, s, p, hide)?;
                }
            }
            proposal["count"] = json!(list.len());
            proposal["episodes"] = json!(list.iter().map(|p| p.number).collect::<Vec<_>>());
            proposal["selection"] = json!(hash(serde_json::to_vec(&list)?));
        }
        "cleanup" => {
            ctx.external()?;
            let t = invalid_task(ctx, s, input)?;
            proposal["task"] = json!(hash(t.hash));
            proposal["state"] = json!(t.state);
        }
        _ => return Err(Fault("unknown_action")),
    }
    Ok(proposal)
}
fn registration(ctx: &Session, kind: &str, input: &Json) -> R<Json> {
    let edit: Edit = serde_json::from_value(input.clone())?;
    let db = &ctx.db;
    let spec = serde_json::to_string(&edit.spec)?;
    let new = kind == "register";
    let id = if new {
        format!("ac02_{}", db.id()?)
    } else {
        edit.id
    };
    let now = now();
    db.transaction(true, || {
        if new {
            require(
                db.count("SELECT count(*) FROM shows", &[])? < i64::from(MAX_SHOWS),
                "too_many",
            )?;
            db.change(
                "INSERT INTO shows(show_id,folder,romaji_title,season,group_name,bangumi_id,
                 episode_offset,cumulative_start,spec_json,note,source,source_order,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'AC02',
                 (SELECT coalesce(max(source_order),0)+1 FROM shows),?11,?11)",
                sql![&id, edit.title, edit.romaji, edit.season, edit.group, edit.subject,
                     edit.offset, edit.start, spec, edit.note, &now],
            )?;
        } else {
            db.change(
                "UPDATE shows SET romaji_title=?,season=?,group_name=?,bangumi_id=?,episode_offset=?,
                 cumulative_start=?,spec_json=?,note=?,updated_at=?,revision=revision+1
                 WHERE show_id=? AND lifecycle='active'",
                sql![edit.romaji, edit.season, edit.group, edit.subject, edit.offset, edit.start,
                     spec, edit.note, &now, &id],
            )?;
        }
        db.bump()?;
        Ok(json!({"showId":id}))
    })
}
fn visibility(ctx: &Session, id: &str, s: &Series, n: Option<u32>, hide: bool) -> R<Json> {
    let selected = selected(s, n, hide)?;
    let step = Step::start(
        ctx,
        id,
        if hide { "hide" } else { "restore" },
        &format!("show/{}", s.id),
        &json!({"show":s.id,"number":n,"items":selected,"hide":hide}),
    )?;
    step.guard(||{
  let _guard=if selected.is_empty(){vec![]}else{pins(&s.dir(&ctx.cfg))?};
  if !selected.is_empty(){s.check_series(&ctx.cfg)?;}
  for p in &selected{inspect_move(ctx,s,p,hide)?;}
  step.dispatch()?;
  let mut moved=Vec::new();
  for p in &selected{
   let stash=hidden_path(ctx,s,p);let (a,b)=if hide{(&p.target,&stash)}else{(&stash,&p.target)};
   if let Err(error)=publish::relocate(a,b,p.identity,if p.local{1}else{2}){
    for (x,y,fid,min) in moved.into_iter().rev(){publish::relocate(Path::new(&y),Path::new(&x),fid,min)?;}
    return Err(error);
   }
   moved.push((a.clone(),b.clone(),p.identity,if p.local{1}else{2}));
  }
  let at=now();
  step.confirm(&json!({"moved":moved.len()}),|db|{
   for p in &selected{db.change("UPDATE placements SET link_state=?,index_state=?,revision=revision+1,updated_at=?,last_operation_id=? WHERE show_id=? AND season=? AND number=? AND kind='main' AND file_id=? AND revision=?",sql![if hide{"unlinked"}else{"linked"},if hide{"hidden"}else{"pending"},&at,id,&s.id,s.season,p.number,key(&p.identity),p.revision])?;}
   db.change("INSERT INTO visibility_intents(scope,show_id,season,number,kind,hidden,reason,updated_at) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(scope,show_id,season,number,kind) DO UPDATE SET hidden=excluded.hidden,reason=excluded.reason,updated_at=excluded.updated_at,revision=revision+1",sql![if n.is_some(){"episode"}else{"show"},&s.id,n.map_or(-1,|_|i64::from(s.season)),n.map_or(-1,i64::from),if n.is_some(){"main"}else{""},hide,id,&at])
  })?;
  Ok(json!({"moved":moved.len(),"preserveDownloads":true,"index":"pending"}))
 })
}
pub(super) fn apply(
    ctx: &Session,
    id: &str,
    kind: &str,
    input: &Json,
    _proposal: &Json,
) -> R<Json> {
    if matches!(kind, "register" | "edit") {
        return registration(ctx, kind, input);
    }
    let list = ctx.library()?;
    let s = find(ctx, &list, input)?;
    if matches!(kind, "hide" | "restore") {
        return visibility(ctx, id, s, number(input)?, kind == "hide");
    }
    if kind == "cleanup" {
        let t = invalid_task(ctx, s, input)?;
        let payload = format!("hashes={}&deleteFiles=false", t.hash);
        let step = Step::start(
            ctx,
            id,
            "cleanup",
            &format!("show/{}", s.id),
            &json!({"show":s.id,"task":t}),
        )?;
        return step.guard(|| {
            step.dispatch()?;
            let _response = ctx.cfg.qb_post("torrents/delete", payload.into_bytes());
            require(
                !ctx.cfg.torrents()?.iter().any(|v| v.hash == t.hash),
                "cleanup_unverified",
            )?;
            step.confirm(&json!({"preserveFiles":true}), |_| Ok(()))?;
            Ok(json!({"preserveFiles":true}))
        });
    }
    let db = &ctx.db;
    db.transaction(true,||{
  let stamp=now();
  match kind{
   "pauseSort"|"resumeSort"=>db.change("UPDATE shows SET enabled=?,revision=revision+1,updated_at=? WHERE show_id=? AND revision=?",sql![kind=="resumeSort",&stamp,&s.id,s.revision])?,
   "archive"|"unarchive"=>db.change("UPDATE shows SET enabled=?,lifecycle=?,archived_at=?,archive_reason=?,updated_at=?,revision=revision+1 WHERE show_id=? AND revision=?",sql![kind=="unarchive",if kind=="archive"{"archived"}else{"active"},(kind=="archive").then_some(&stamp),(kind=="archive").then_some(id),&stamp,&s.id,s.revision])?,
   _=>return Err(Fault("unknown_action"))
  }db.bump()?;Ok(json!({"showId":s.id}))
 })
}
