//! This module cannot be linked into release builds. All files are new in the
//! caller's temporary directory. No Windows credentials or network are used.
use super::*;
use std::{cell::RefCell, io};
const ITEM: &str = "11111111111111111111111111111111";
const SERIES: &str = "22222222222222222222222222222222";
const HASH: &str = "1111111111111111111111111111111111111111";
const NAME: &str = "[Group] Harbor - 09 [1080p][CHS].mkv";
const ID: &str = "show-a";
#[derive(Default)]
struct Mock {
    torrents: Json,
    pieces: Json,
    jelly: Json,
    rules: Json,
    feeds: Json,
    posts: Vec<String>,
    drift: bool,
    lose: bool,
    unavailable: bool,
    ignore: bool,
}
thread_local! {static SERVER:RefCell<Mock>=RefCell::default();}
fn server<T>(f: impl FnOnce(&mut Mock) -> T) -> T {
    SERVER.with_borrow_mut(f)
}
pub(crate) fn get<T: serde::de::DeserializeOwned>(qb: bool, path: &str) -> io::Result<T> {
    server(|s| {
        if s.unavailable {
            return Err(io::Error::other("offline"));
        }
        let doc = if !qb {
            assert!(path.starts_with("/Items?"));
            json!({"Items":s.jelly,"TotalRecordCount":s.jelly.as_array().unwrap().len(),"StartIndex":0})
        } else if let Some(id) = path.strip_prefix("/api/v2/torrents/info?hashes=") {
            json!(
                s.torrents
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|t| t["hash"] == id)
                    .collect::<Vec<_>>()
            )
        } else if path == "/api/v2/torrents/info" {
            s.torrents.clone()
        } else if let Some(id) = path.strip_prefix("/api/v2/torrents/files?hash=") {
            if s.pieces.is_array() {
                s.pieces.clone()
            } else {
                s.pieces[id].clone()
            }
        } else if path == "/api/v2/rss/rules" {
            s.rules.clone()
        } else if path == "/api/v2/rss/items" {
            s.feeds.clone()
        } else {
            panic!("unexpected test GET")
        };
        Ok(serde_json::from_value(doc)?)
    })
}
fn action(c: &Session, kind: &str, args: Json) -> R<Json> {
    let p = actions::request(c, "plan", &json!({"type":kind,"input":args}))?;
    let confirm = json!({"id":p["id"],"digest":p["digest"],"confirm":true});
    let result = actions::request(c, "confirm", &confirm)?;
    assert_eq!(actions::request(c, "confirm", &confirm)?, result);
    assert_eq!(result["state"], "succeeded", "{result}");
    Ok(result["result"].clone())
}
#[test]
fn interrupted_visibility_restores_only_its_own_alias() {
    let c = context();
    let file = shelf(&c);
    let s = c.library().unwrap().remove(0);
    let p = &s.episodes[&9];
    let stash = manage::hidden_path(&c, &s, p);
    let op =
        c.db.plan("hide", &json!({"id":ID}), &json!({}), true)
            .unwrap();
    let step = journal::Step::start(
        &c,
        op["id"].as_str().unwrap(),
        "hide",
        &format!("show/{ID}"),
        &json!({"show":ID,"items":[p],"hide":true}),
    )
    .unwrap();
    step.dispatch().unwrap();
    publish::relocate(&file, &stash, p.identity, 2).unwrap();
    c.db.interrupt().unwrap();
    let view = review::inspect(&c, &step.id).unwrap();
    assert_eq!(view["episodes"], json!([9]));
    assert_eq!(view["accept"], false);
    assert_eq!(view["restore"], true);
    action(&c, "reviewRestore", json!({"step":step.id})).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"film");
    assert!(!stash.exists());
    assert_eq!(runner::health(&c).unwrap()["review"], 0);
}
#[test]
fn restore_show_keeps_individual_hidden() {
    let c = context();
    let target = shelf(&c);
    let item = json!({"id":ID,"number":9});
    let all = json!({"id":ID});
    action(&c, "hide", item.clone()).unwrap();
    assert!(!target.exists());
    action(&c, "hide", all.clone()).unwrap();
    assert!(manage::proposal(&c, "restore", &item).is_err());
    action(&c, "restore", all).unwrap();
    assert!(!target.exists());
    action(&c, "restore", item).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"film");
}
#[test]
fn registration_and_archive() {
    let c = context();
    let mut input = json!({"title":"星港","romaji":"Minato","subject":456,"season":1});
    let id = action(&c, "register", input.clone()).unwrap();
    input["id"] = id["showId"].clone();
    input["note"] = json!("周三");
    action(&c, "edit", input.clone()).unwrap();
    let show = json!({"id":id["showId"]});
    for k in ["pauseSort", "resumeSort", "archive", "unarchive"] {
        action(&c, k, show.clone()).unwrap();
    }
    assert!(
        c.library()
            .unwrap()
            .iter()
            .any(|s| s.note == "周三" && s.enabled)
    );
    for title in ["..", "x\\y", "CON", "a:b", "x/y", ".", "abc."] {
        input["title"] = json!(title);
        input.as_object_mut().unwrap().remove("id");
        assert!(manage::proposal(&c, "register", &input).is_err());
    }
}
#[test]
fn show_capacity_cannot_be_exceeded_by_registration() {
    let c = context();
    c.db.exec(
        "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i+1 FROM n WHERE i<?1)
         INSERT INTO shows (show_id,folder,source_order,created_at,updated_at)
         SELECT printf('fixture-%04d',i),printf('Fixture %04d',i),i,?2,?2 FROM n",
        sql![library::MAX_SHOWS - 1, now()],
    )
    .unwrap();
    let first = json!({"title":"Capacity","romaji":"Capacity","subject":456,"season":1});
    let id = action(&c, "register", first.clone()).unwrap()["showId"].clone();
    assert_eq!(c.library().unwrap().len(), library::MAX_SHOWS as usize);

    let extra = json!({"title":"Overflow","romaji":"Overflow","subject":457,"season":1});
    assert_eq!(
        manage::proposal(&c, "register", &extra),
        Err(Fault("too_many"))
    );
    // The transaction's guard also protects against bypassing the proposal.
    assert_eq!(
        manage::apply(&c, "unused", "register", &extra, &json!({})),
        Err(Fault("too_many"))
    );

    let mut edit = first;
    edit["id"] = id;
    edit["note"] = json!("just a note");
    action(&c, "edit", edit).unwrap();
    assert_eq!(c.library().unwrap().len(), library::MAX_SHOWS as usize);
}

#[test]
fn catalog_pages_keep_order_and_validate_the_last_placement() {
    let c = context();
    c.db.transaction(true, || {
        c.db.exec(
            "WITH RECURSIVE n(i) AS (SELECT 520 UNION ALL SELECT i-1 FROM n WHERE i>1)
             INSERT INTO show_aliases (show_id,alias,created_at)
             SELECT ?1,printf('Alias %04d',i),?2 FROM n",
            sql![ID, now()],
        )?;
        c.db.exec(
            "WITH RECURSIVE n(i) AS (SELECT 520 UNION ALL SELECT i-1 FROM n WHERE i>1)
             INSERT INTO episodes (show_id,season,number,episode_key,updated_at)
             SELECT ?1,1,i,printf('Episode %04d',i),?2 FROM n",
            sql![ID, now()],
        )?;
        c.db.exec(
            "INSERT INTO releases (source_id,source_kind,relative_path,volume_serial,file_id,show_id,
                                    season,number,size_bytes,created_at,updated_at)
             SELECT episode_key,'local_archive',episode_key,'12345678',printf('12345678:%x',number),
                    show_id,season,number,4,updated_at,updated_at FROM episodes ORDER BY number",
            &[],
        )?;
        c.db.exec(
            "INSERT INTO episode_sources (episode_source_id,show_id,season,number,source_id,relation,
                                           first_seen_at,last_seen_at)
             SELECT source_id,show_id,season,number,source_id,'winner',created_at,updated_at FROM releases",
            &[],
        )?;
        let show_dir = c.cfg.library_root.join("Harbor");
        c.db.exec(
            "INSERT INTO placements (show_id,season,number,current_source_id,target_path,volume_serial,
                                      file_id,link_state,created_at,updated_at)
             SELECT show_id,season,number,source_id,?1 || char(92) || source_id || '.mkv',volume_serial,
                    file_id,'linked',created_at,updated_at FROM releases ORDER BY number",
            sql![show_dir.to_str().unwrap()],
        )?;
        Ok(())
    }).unwrap();
    let show = c.library().unwrap().remove(0);
    assert_eq!(show.aliases.len(), 520);
    assert_eq!(show.aliases[0], "Alias 0001");
    assert_eq!(show.aliases[519], "Alias 0520");
    assert_eq!(show.episodes.len(), 520);
    assert_eq!(show.episodes[&520].source, "Episode 0520");
    assert!(show.episodes[&520].local);

    c.db.change("UPDATE placements SET conflict=1 WHERE number=520", &[])
        .unwrap();
    assert_eq!(c.library().unwrap_err(), Fault("ownership"));
    c.db.change("DELETE FROM releases WHERE number=520", &[])
        .unwrap();
    assert_eq!(c.library().unwrap_err(), Fault("catalog_incomplete"));
}

#[test]
fn retained_subscription_history_does_not_consume_current_slots() {
    let c = context();
    let intent =
        json!({"id":ID,"rule":"Harbor","mikan":42,"group":44,"groupName":"Group","enabled":false});
    c.db.exec(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<10002)
         INSERT INTO subscriptions (subscription_id,show_id,source_key,enabled,status,created_at,updated_at)
         SELECT printf('old-%04d',i),?1,printf('old-%04d',i),0,'discarded',?2,?2 FROM n",
        sql![ID, now()],
    ).unwrap();
    let result = action(&c, "draft", intent.clone()).unwrap();
    let id = result["ruleId"].as_str().unwrap();
    let overview = views::read(&c, "overview", &json!({})).unwrap();
    assert_eq!(overview["rules"].as_array().unwrap().len(), 1);
    assert_eq!(overview["rules"][0]["id"], id);
    assert_eq!(
        c.db.count("SELECT count(*) FROM subscriptions", &[])
            .unwrap(),
        10_003
    );

    c.db.exec(
        "UPDATE subscriptions SET status='draft' WHERE subscription_id BETWEEN 'old-0001' AND 'old-9999'
         AND length(subscription_id)=8",
        &[],
    ).unwrap();
    assert_eq!(
        c.db.count(
            "SELECT count(*) FROM subscriptions WHERE status='draft'",
            &[]
        )
        .unwrap(),
        10_000
    );
    assert_eq!(
        rules::proposal(&c, "draft", &intent),
        Err(Fault("too_many"))
    );
    assert_eq!(
        rules::apply(&c, "unused", "draft", &intent, &json!({})),
        Err(Fault("too_many"))
    );
    assert_eq!(rules::coverage(&c, &intent), Err(Fault("too_many")));
    let mut draft = rules::draft(&c, id).unwrap();
    draft["groupName"] = json!("Group");
    action(&c, "draft", draft.clone()).unwrap();
    action(&c, "subscribe", draft).unwrap();
    assert_eq!(rules::overview(&c.db).unwrap().len(), 10_000);
}
#[test]
fn immutable_backup() {
    let c = context();
    let outcome = action(&c, "backup", json!({})).unwrap();
    assert_eq!(outcome["verified"], true);
    assert!(outcome["size"].as_u64().unwrap() > 0);
    let command =
        c.db.one("SELECT id FROM ac02_commands WHERE kind='backup'", &[])
            .unwrap()
            .string(0)
            .unwrap();
    let dir = c.data.parent().unwrap().join("backups").join(&command);
    assert_eq!(
        actions::verify_backup(&c, &command).unwrap()["sameRevision"],
        true
    );
    assert_eq!(file_hash(&dir.join("state.db")).unwrap(), outcome["sha256"]);
    assert_eq!(
        fs::read(dir.join("config.json")).unwrap(),
        fs::read(c.data.join("config.json")).unwrap()
    );
    assert_eq!(
        serde_json::from_slice::<Json>(&fs::read(dir.join("verified.json")).unwrap()).unwrap(),
        outcome
    );
    assert!(actions::backup(&c, &command).is_err());
    action(&c, "pause", json!({})).unwrap();
    assert_eq!(
        actions::verify_backup(&c, &command).unwrap()["sameRevision"],
        false
    );
    assert_eq!(file_hash(&dir.join("state.db")).unwrap(), outcome["sha256"]);
    fs::write(dir.join("config.json"), b"unrelated").unwrap();
    assert_eq!(
        actions::verify_backup(&c, &command),
        Err(Fault("backup_check"))
    );
}
#[test]
fn never_withdraw_a_replacement_even_with_the_same_content() {
    let c = context();
    let path = shelf(&c).with_extension("nfo");
    server(|s| s.ignore = true);
    assert_eq!(runner::scheduled(&c).unwrap()["ok"], false);
    let id =
        c.db.one(
            "SELECT id FROM ac02_steps WHERE kind='fill' AND state='review'",
            &[],
        )
        .unwrap()
        .string(0)
        .unwrap();
    assert_eq!(review::inspect(&c, &id).unwrap()["restore"], true);
    let bytes = fs::read(&path).unwrap();
    fs::rename(&path, path.with_extension("original")).unwrap();
    ntfs::create(&path, &bytes).unwrap();
    assert_eq!(review::inspect(&c, &id), Err(Fault("nfo_identity_changed")));
    assert_eq!(fs::read(&path).unwrap(), bytes);
}
#[test]
fn expired_dispatch_sends_nothing() {
    let c = context();
    let db = &c.db;
    let op = db.plan("scheduled", &json!({}), &json!({}), true).unwrap();
    let cmd = op["id"].as_str().unwrap();
    let step = journal::Step::start(&c, cmd, "fill", "episode/demo/4", &json!({})).unwrap();
    db.exec("UPDATE ac02_commands SET expires=0 WHERE id=?", sql![cmd])
        .unwrap();
    assert!(step.guard(|| step.dispatch()).is_err());
    assert!(!db.uncertain("episode/demo/4").unwrap());
    assert!(server(|s| s.posts.is_empty()));
}
#[test]
fn withdrawn_fill_preserves_media_and_history() {
    let c = context();
    let path = shelf(&c);
    server(|s| s.ignore = true);
    assert_eq!(runner::scheduled(&c).unwrap()["ok"], false);
    let id = |kind: &str| {
        c.db.one(
            "SELECT id FROM ac02_steps WHERE kind=? AND state='review'",
            sql![kind],
        )
        .unwrap()
        .string(0)
        .unwrap()
    };
    let fill = id("fill");
    let refresh = id("refresh_episode");
    action(&c, "reviewRestore", json!({"step":fill})).unwrap();
    action(&c, "reviewAccept", json!({"step":refresh})).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"film");
    assert!(!path.with_extension("nfo").exists());
    assert_eq!(server(|s| s.posts.len()), 1);
    assert_eq!(runner::health(&c).unwrap()["review"], 0);
}
#[test]
fn interrupted_fill_later_converges() {
    let c = context();
    shelf(&c);
    server(|s| s.drift = true);
    let _ = runner::scheduled(&c).unwrap();
    let ids =
        c.db.rows(
            "SELECT id FROM ac02_steps WHERE state='review' ORDER BY rowid",
            &[],
        )
        .unwrap();
    assert_eq!(ids.len(), 2);
    for id in &ids {
        assert_eq!(
            review::inspect(&c, id.s(0).unwrap()).unwrap()["accept"],
            false
        );
    }
    server(|s| s.jelly[0]["ProviderIds"]["Other"] = json!("keep"));
    for id in &ids {
        action(&c, "reviewAccept", json!({"step":id.s(0).unwrap()})).unwrap();
    }
    assert_eq!(server(|s| s.posts.len()), 1);
    assert!(runner::scheduled(&c).unwrap()["ok"] == true);
    assert!(runner::health(&c).unwrap()["ok"] == true);
}
#[test]
fn interrupted_rule_recovers_local_state_without_resending() {
    let c = context();
    let args =
        json!({"id":ID,"rule":"Harbor","mikan":42,"group":44,"groupName":"Group","enabled":false});
    let r = action(&c, "subscribe", args.clone()).unwrap();
    let step =
        c.db.one(
            "SELECT id,command_id FROM ac02_steps WHERE kind='rule'",
            &[],
        )
        .unwrap();
    let rule = r["ruleId"].as_str().unwrap();
    // Reproduce a crash after the server accepted a disabled rule and before
    // the local SQLite transaction committed.
    c.db.change(
        "DELETE FROM subscriptions WHERE subscription_id=?",
        sql![rule],
    )
    .unwrap();
    c.db.change(
        "UPDATE ac02_steps SET state='review' WHERE id=?",
        sql![step.s(0).unwrap()],
    )
    .unwrap();
    c.db.change(
        "UPDATE ac02_commands SET state='review' WHERE id=?",
        sql![step.s(1).unwrap()],
    )
    .unwrap();
    let before = server(|s| s.posts.len());
    action(&c, "reviewAccept", json!({"step":step.s(0).unwrap()})).unwrap();
    assert_eq!(server(|s| s.posts.len()), before);
    let target = json!({"id":ID,"ruleId":rule});
    let mut changed = rules::proposal(&c, "resumeRule", &target).unwrap();
    changed["definition"] = json!("drift");
    assert_eq!(
        rules::apply(&c, "", "resumeRule", &target, &changed),
        Err(Fault("rule_changed"))
    );
    assert_eq!(server(|s| s.posts.len()), before);
    action(&c, "resumeRule", target.clone()).unwrap();
    action(&c, "unsubscribe", target).unwrap();
    action(&c, "subscribe", args).unwrap();
}
#[test]
fn draft_enable_pause_resume_remove() {
    let c = context();
    let i = json!({"id":ID,"rule":"Harbor & friends","mikan":42,"group":44,"groupName":"Group","enabled":true});
    let draft = action(&c, "draft", i.clone()).unwrap();
    let edit = rules::draft(&c, draft["ruleId"].as_str().unwrap()).unwrap();
    assert!(server(|s| s.posts.is_empty()));
    let status = rules::coverage(&c, &edit).unwrap();
    assert_eq!(status["blocked"], false, "{:?}", status["enableBlockers"]);
    server(|s| s.lose = true);
    let id = action(&c, "subscribe", edit).unwrap();
    let args = json!({"id":ID,"ruleId":id["ruleId"]});
    for k in ["pauseRule", "resumeRule", "unsubscribe"] {
        action(&c, k, args.clone()).unwrap();
    }
    assert_eq!(server(|s| s.posts.len()), 6);
    assert!(server(
        |s| s.rules.as_object().unwrap().is_empty() && !s.feeds.as_object().unwrap().is_empty()
    ));
}
#[test]
fn redundant_bangumi_paths_reject_wrong_or_duplicate_selection() {
    let item = json!({"id":7,"sort":9,"type":0,"name":"潮水"});
    let doc = json!({"id":123,"type":2,"eps":[item]});
    let read = |d: &Json| scan::from_aggregate(d, 123, 9, 7);
    assert!(matches!(
        read(&doc),
        Ok(crate::metadata::Episode::Available(_))
    ));
    for (key, bad) in [("id", 1), ("sort", 8), ("type", 3), ("subject_id", 3)] {
        let mut invalid = doc.clone();
        invalid["eps"][0][key] = json!(bad);
        assert!(read(&invalid).is_err());
    }
    let mut duplicate = doc.clone();
    duplicate["eps"] = json!([item,{"id":10,"sort":9,"type":0}]);
    assert!(read(&duplicate).is_err());
    let mut wrong = doc;
    wrong["id"] = json!(7);
    assert!(read(&wrong).is_err());
}
#[test]
fn bound_episode_requires_all_identities() {
    let good = json!({"id":7,"subject_id":123,"type":0,"ep":9,"sort":9,"name_cn":"潮水"});
    let read =
        |data: &Json| crate::metadata::bound_episode(&serde_json::to_vec(data).unwrap(), 123, 9, 7);
    assert!(matches!(
        read(&good),
        Ok(crate::metadata::Episode::Available(_))
    ));
    for (key, value) in [
        ("id", 8.),
        ("subject_id", 7.),
        ("type", 1.),
        ("ep", 9.5),
        ("ep", 10.),
    ] {
        let mut bad = good.clone();
        bad[key] = json!(value);
        assert!(read(&bad).is_err());
    }
    let mut blank = good.clone();
    blank["name_cn"] = json!(" ");
    assert_eq!(
        read(&blank).unwrap(),
        crate::metadata::Episode::MissingTitle
    );
}
#[test]
fn parse_rss_rejects_partial() {
    let sample =
        b"<rss><channel><item><title>A &amp; B</title><guid>g</guid></item></channel></rss>";
    assert_eq!(discovery::parse_rss(sample).unwrap()[0].title, "A & B");
    for xml in [
        &sample[..sample.len() - 6],
        b"<html></html>",
        b"<!DOCTYPE rss><rss><channel/></rss>",
        b"<rss><channel><item/></channel></rss>",
    ] {
        assert!(discovery::parse_rss(xml).is_err());
    }
}
#[test]
fn lost_reply_no_reconfirmation_after_revision_change() {
    let c = context();
    let p = actions::request(&c, "plan", &json!({"type":"pauseSort","input":{"id":ID}})).unwrap();
    action(&c, "pause", json!({})).unwrap();
    let a = json!({"id":p["id"],"digest":p["digest"],"confirm":true});
    assert_eq!(actions::request(&c, "confirm", &a), Err(Fault("stale")));
    let mut t = c.db.ticket(p["id"].as_str().unwrap()).unwrap();
    t.expires = 0;
    assert_eq!(
        c.db.claim(p["id"].as_str().unwrap(), &t, &t.proposal),
        Err(Fault("expired"))
    );
}
pub(crate) fn post(path: &str, payload: Vec<u8>) -> io::Result<()> {
    fn decode(s: &str) -> String {
        let mut it = s.bytes();
        let mut bytes = vec![];
        while let Some(b) = it.next() {
            if b == b'%' {
                let x = it.next().unwrap();
                let y = it.next().unwrap();
                bytes.push(u8::from_str_radix(std::str::from_utf8(&[x, y]).unwrap(), 16).unwrap());
            } else {
                bytes.push(b);
            }
        }
        String::from_utf8(bytes).unwrap()
    }
    server(|s| {
        s.posts.push(path.into());
        let body = String::from_utf8(payload).unwrap();
        let args = body
            .split('&')
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap();
                (k, decode(v))
            })
            .collect::<BTreeMap<_, _>>();
        match path {
            "rss/setRule" => {
                s.rules[&args["ruleName"]] = serde_json::from_str(&args["ruleDef"]).unwrap();
            }
            "rss/removeRule" => {
                s.rules.as_object_mut().unwrap().remove(&args["ruleName"]);
            }
            "rss/addFeed" => {
                s.feeds["test"] = json!({"url":args["url"]});
            }
            "torrents/delete" => {
                assert_eq!(args["deleteFiles"], "false");
                s.torrents = json!([]);
            }
            _ => panic!("unexpected post"),
        }
        if s.lose {
            Err(io::Error::other("lost"))
        } else {
            Ok(())
        }
    })
}
pub(crate) fn notify_media(path: &Path) -> io::Result<()> {
    server(|s| {
        s.posts.push("discover".into());
        if !s.ignore {
            s.jelly = json!([{"Id":ITEM,"SeriesId":SERIES,"Type":"Episode","Path":path,"ParentIndexNumber":1,"IndexNumber":9,"Name":"潮水","Overview":"原始简介","ProviderIds":{"Bangumi":"7"},"LockData":false,"LockedFields":[]}]);
        }
        if s.lose {
            Err(io::Error::other("lost"))
        } else {
            Ok(())
        }
    })
}
#[test]
fn delayed_index_requires_the_expected_provider_and_never_resends() {
    let c = context();
    runner::scheduled(&c).unwrap();
    server(|s| s.ignore = true);
    let first = runner::scheduled(&c).unwrap();
    assert_eq!(first["review"], 1, "{first}");
    let target = c.library().unwrap()[0].episodes[&9].target.clone();
    let late = json!({"Id":ITEM,"SeriesId":SERIES,"Type":"Episode","Path":target,"ParentIndexNumber":1,"IndexNumber":9,"Name":"潮水","Overview":"原始简介","ProviderIds":{"Bangumi":"99"},"LockData":false,"LockedFields":[]});
    server(|s| s.jelly = json!([late]));
    let wrong = runner::scheduled(&c).unwrap();
    assert_eq!(wrong["ok"], false, "{wrong}");
    server(|s| s.jelly[0]["ProviderIds"]["Bangumi"] = json!("7"));
    let good = runner::scheduled(&c).unwrap();
    assert_eq!(good["ok"], true, "{good}");
    assert_eq!(runner::health(&c).unwrap()["ok"], true);
    assert_eq!(server(|s| s.posts.clone()), ["discover"]);
}
fn second_torrent(c: &Session, revision: &str) {
    let next = "2222222222222222222222222222222222222222";
    let src = c.cfg.downloads_root.join("Harbor");
    ntfs::create(&src.join(revision), b"newer").unwrap();
    server(|s| {
        let mut updated = s.torrents[0].clone();
        updated["hash"] = json!(next);
        updated["name"] = json!(revision);
        s.torrents.as_array_mut().unwrap().push(updated);
        s.pieces = json!({(HASH):s.pieces,(next):[{"name":revision,"index":0,"size":5,"priority":1,"progress":1.0}]});
    });
}
#[test]
fn invalidated_show_leaves_no_phantom_actions_in_preview() {
    let c = context();
    shelf(&c);
    second_torrent(&c, "[Group] Harbor - 10 [1080p][CHS].mkv");
    let preview = || scan::scan(&c, None).unwrap().summary(true);
    assert_eq!(preview()["counts"]["link"], 1);
    // The link is planned before the scan reaches the broken existing episode.
    server(|s| s.jelly[0]["IndexNumber"] = json!(10));
    let rejected = preview();
    assert_eq!(
        rejected["issues"][0]["code"], "index_mismatch",
        "{rejected}"
    );
    assert_eq!(rejected["actions"], 0);
    assert_eq!(rejected["changes"], json!([]));
    assert!(rejected["counts"]["link"].is_null());
    assert!(server(|s| s.posts.is_empty()));
}
#[test]
fn newer_release_keeps_old_alias_and_manual_sidecar() {
    let c = context();
    let old = shelf(&c);
    let side = old.with_extension("nfo");
    ntfs::create(&side, b"manual").unwrap();
    let src = c.cfg.downloads_root.join("Harbor");
    second_torrent(&c, "[Group] Harbor - 09v2 [1080p][CHS].mkv");
    let result = runner::scheduled(&c).unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["counts"]["upgrade"], 1, "{result}");
    assert_eq!(fs::read(&side).unwrap(), b"manual");
    assert_eq!(fs::read(&old).unwrap(), b"newer");
    assert_eq!(fs::read(src.join(NAME)).unwrap(), b"film");
    let step =
        c.db.one(
            "SELECT id FROM ac02_steps WHERE kind='upgrade' AND state='verified'",
            &[],
        )
        .unwrap();
    let recovery = c.vault.join(step.s(0).unwrap()).join("previous.link");
    assert_eq!(fs::read(recovery).unwrap(), b"film");
    assert_eq!(
        c.db.count(
            "SELECT count(*) FROM episode_sources WHERE relation='seeding_old'",
            &[]
        )
        .unwrap(),
        1
    );
    assert_eq!(runner::scheduled(&c).unwrap()["counts"]["index"], 1);
    assert_eq!(runner::scheduled(&c).unwrap()["changed"], 0);
}
#[test]
fn new_series_binds_first_index_after_lost_ack() {
    let c = context();
    let report = runner::scheduled(&c).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(runner::health(&c).unwrap()["indexPending"], 1);
    server(|m| m.lose = true);
    let report = runner::scheduled(&c).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(runner::health(&c).unwrap()["ok"], true);
    assert_eq!(runner::scheduled(&c).unwrap()["changed"], 0);
    assert_eq!(server(|m| m.posts.clone()), ["discover"]);
}
pub(crate) fn refresh(episode: bool) -> io::Result<()> {
    server(|s| {
        s.posts
            .push(if episode { "episode" } else { "series" }.into());
        if episode && !s.ignore {
            s.jelly[0]["Name"] = json!("潮水");
            s.jelly[0]["Overview"] = json!("原始简介");
        }
        if s.drift {
            s.jelly[0]["ProviderIds"]["Other"] = json!("changed");
        }
        if s.lose {
            Err(io::Error::other("response lost"))
        } else {
            Ok(())
        }
    })
}
pub(super) fn episodes() -> Result<BTreeMap<u32, crate::metadata::Episode>, &'static str> {
    use crate::metadata::{Episode, Title};
    Ok(BTreeMap::from([
        (
            9,
            Episode::Available(Title {
                id: 7,
                title: "潮水".into(),
                description: "原始简介".into(),
                airdate: "2026-12-25".into(),
            }),
        ),
        (11, Episode::MissingTitle),
    ]))
}
// Drop the connection and pinned NTFS handles before cleaning the test's
// private directory. Only a directory created by this invocation is eligible.
struct Fixture {
    session: Session,
    _root: TestRoot,
}
impl std::ops::Deref for Fixture {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}
struct TestRoot(PathBuf);
impl Drop for TestRoot {
    fn drop(&mut self) {
        let Ok(base) = std::env::temp_dir().canonicalize() else {
            return;
        };
        if self.0.parent() == Some(base.as_path())
            && self.0.canonicalize().is_ok_and(|p| p == self.0)
            && let Err(e) = fs::remove_dir_all(&self.0)
        {
            eprintln!("fixture cleanup failed at {}: {e}", self.0.display());
        }
    }
}
fn context() -> Fixture {
    let label = format!(
        "ac02-site-{}-{}",
        std::process::id(),
        time().timestamp_nanos_opt().unwrap()
    );
    let root = std::env::temp_dir().join(&label);
    fs::create_dir(&root).unwrap();
    let cleanup = TestRoot(std::env::temp_dir().canonicalize().unwrap().join(label));
    let data = root.join("data");
    let vault = root.join("recovery");
    let media = root.join("Library");
    let downloads = root.join("Downloads");
    for d in [&data, &vault, &media, &downloads] {
        fs::create_dir(d).unwrap();
    }
    let raw = json!({"schemaVersion":1,"offline":true,"libraryRoot":media,"downloadsRoot":downloads,"qbUrl":"http://127.0.0.1:1","jellyfinUrl":"http://127.0.0.1:1","jellyfinUserId":ITEM,"jellyfinLibraryIds":[SERIES],"credentials":{"qb":{"account":"test","backend":"fixture","target":"none"},"jellyfin":{"account":"test","backend":"fixture","target":"none"}}});
    ntfs::create(
        &data.join("config.json"),
        &serde_json::to_vec(&raw).unwrap(),
    )
    .unwrap();
    let config = serde_json::from_value(raw).unwrap();
    let path = data.join("state.db");
    File::create_new(&path).unwrap();
    let db = Connection::open(&path, true).unwrap();
    for source in [
        "PRAGMA application_id=0x41434f31; PRAGMA user_version=2;",
        include_str!("p5.sql"),
        include_str!("../schema.sql"),
    ] {
        for statement in source.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            db.exec(statement, &[]).unwrap();
        }
    }
    db.exec(
        "INSERT INTO ac02_profile(id,generation,created_at) VALUES(1,'fixture',?)",
        sql![now()],
    )
    .unwrap();
    db.exec("INSERT INTO shows(show_id,folder,romaji_title,season,bangumi_id,created_at,updated_at) VALUES(?1,'Harbor','Harbor',1,123,?2,?2)",sql![ID,now()]).unwrap();
    drop(db);
    let source = downloads.join("Harbor");
    fs::create_dir(&source).unwrap();
    ntfs::create(&source.join(NAME), b"film").unwrap();
    let item =
        json!({"hash":HASH,"progress":1.0,"save_path":source,"state":"stalledUP","name":NAME});
    server(|s| {
        *s = Mock {
            torrents: json!([item]),
            pieces: json!([{"name":NAME,"index":0,"size":4,"priority":1,"progress":1.0}]),
            rules: json!({}),
            feeds: json!({}),
            jelly: json!([]),
            ..Default::default()
        }
    });
    Fixture {
        session: Session::fixture(config, data, vault).unwrap(),
        _root: cleanup,
    }
}
fn shelf(c: &Session) -> PathBuf {
    let a = runner::scheduled(c).unwrap();
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["changed"], 1, "{a}");
    let show = c.library().unwrap().remove(0);
    let p = &show.episodes[&9];
    let target = p.target.clone();
    let name = target.file_stem().unwrap().to_str().unwrap();
    server(
        |s| s.jelly = json!([{"Id":ITEM,"SeriesId":SERIES,"Type":"Episode","Path":target,"ParentIndexNumber":1,"IndexNumber":9,"Name":name,"PremiereDate":"2026-12-31T16:00:00Z","ProviderIds":{"Bangumi":"7","Other":"keep"},"LockData":false,"LockedFields":[]} ]),
    );
    target
}
#[test]
fn link_fill_lost_reply_and_no_replay() {
    let c = context();
    let file = shelf(&c);
    server(|s| s.lose = true);
    let a = runner::scheduled(&c).unwrap();
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["changed"], 2);
    let body = fs::read_to_string(file.with_extension("nfo")).unwrap();
    assert!(body.contains("潮水") && !body.contains("<aired>"));
    let a = runner::scheduled(&c).unwrap();
    assert_eq!(a["changed"], 0, "{a}");
    assert_eq!(server(|s| s.posts.clone()), ["episode"]);
    assert_eq!(runner::health(&c).unwrap()["ok"], true);
    assert_eq!(
        inspect::audit(&c).unwrap()["inventory"]["managed_verified"],
        1
    );
    let evidence = maintenance::evidence(&c).unwrap();
    assert_eq!(evidence["verified"], true, "{evidence}");
    assert_eq!(evidence["items"][0]["sourcesPreserved"], true);
    assert!(!evidence.to_string().contains("Harbor"));
}
#[test]
fn existing_file_is_never_replaced() {
    let c = context();
    let f = shelf(&c);
    let side = f.with_extension("nfo");
    ntfs::create(&side, b"manual").unwrap();
    runner::scheduled(&c).unwrap();
    assert_eq!(fs::read(&side).unwrap(), b"manual");
    assert!(server(|s| s.posts.is_empty()));
}
#[test]
fn provider_drift_blocks_automatic_retry() {
    let c = context();
    shelf(&c);
    server(|s| s.drift = true);
    for _ in 0..2 {
        let a = runner::scheduled(&c).unwrap();
        assert_eq!(a["ok"], false, "{a}");
    }
    assert_eq!(server(|s| s.posts.len()), 1);
    assert_eq!(runner::health(&c).unwrap()["review"], 2);
}
#[test]
fn missing_api_not_empty() {
    let c = context();
    server(|s| s.unavailable = true);
    let r = runner::scheduled(&c).unwrap();
    assert_eq!(r["code"], "qb_unavailable");
    let health = runner::health(&c).unwrap();
    assert_eq!(health["ok"], false);
    assert_eq!(health["latest"]["counts"], json!({}));
    assert_eq!(health["latest"]["code"], "qb_unavailable");
}
#[test]
fn scheduled_start_failure_leaves_no_orphan_command() {
    let c = context();
    server(|s| s.pieces[0]["priority"] = json!(0));
    runner::scheduled(&c).unwrap();
    c.db.exec(
        "CREATE UNIQUE INDEX fixture_single_run ON runs(trigger_kind)",
        &[],
    )
    .unwrap();
    assert!(runner::scheduled(&c).is_err());
    assert_eq!(
        c.db.count("SELECT count(*) FROM ac02_commands", &[])
            .unwrap(),
        1
    );
    assert_eq!(c.db.count("SELECT count(*) FROM runs", &[]).unwrap(), 1);
    assert!(server(|s| s.posts.is_empty()));
}
#[test]
fn scheduled_finish_failure_cannot_publish_success_to_watchdog() {
    let c = context();
    server(|s| s.pieces[0]["priority"] = json!(0));
    let first = runner::scheduled(&c).unwrap();
    assert_eq!(first["ok"], true);
    c.db.exec("CREATE UNIQUE INDEX fixture_single_success ON ac02_commands(state) WHERE state='succeeded'", &[]).unwrap();
    c.db.exec("INSERT INTO ac02_alerts(key,kind,detail,first_seen,updated) VALUES('test','offline','{}',?1,?1)", sql![now()]).unwrap();
    assert!(runner::scheduled(&c).is_err());
    let h = runner::health(&c).unwrap();
    assert_eq!(h["latest"]["state"], "running");
    assert_eq!(h["latest"]["stage"], "read");
    assert_eq!(h["latest"]["ended"], "");
    assert_eq!(h["lastSuccess"], first["finished"]);
    assert_eq!(h["alerts"], 1);
    assert_eq!(h["ok"], false);
    c.db.exec("DROP INDEX fixture_single_success", &[]).unwrap();
    assert_eq!(runner::scheduled(&c).unwrap()["ok"], true);
    assert_eq!(
        c.db.count(
            "SELECT count(*) FROM runs WHERE stage='interrupted' AND status='failed'",
            &[]
        )
        .unwrap(),
        1
    );
    assert_eq!(
        c.db.count(
            "SELECT count(*) FROM ac02_commands WHERE state='failed'",
            &[]
        )
        .unwrap(),
        1
    );
    assert_eq!(runner::health(&c).unwrap()["ok"], true);
    assert!(server(|s| s.posts.is_empty()));
}
#[test]
fn watchdog_distinguishes_elapsed_time_from_heartbeat() {
    let c = context();
    server(|s| s.pieces[0]["priority"] = json!(0));
    let first = runner::scheduled(&c).unwrap();
    let second = runner::scheduled(&c).unwrap();
    let id = second["id"].as_str().unwrap();
    let start = "2026-12-28T06:57:52.722597+00:00";
    let end = "2026-12-28T06:59:27.969782+00:00";
    c.db.change(
        "UPDATE runs SET started_at=?,ended_at=? WHERE run_id=?",
        sql![start, end, id],
    )
    .unwrap();
    let h = runner::health(&c).unwrap();
    assert_eq!(h["latest"]["durationMs"], 95247);
    assert_eq!(h["latest"]["stage"], "complete");
    assert_eq!(h["latest"]["started"], start);
    c.db.change("UPDATE runs SET is_dry_run=1 WHERE run_id=?", sql![id])
        .unwrap();
    assert_eq!(
        runner::health(&c).unwrap()["latest"]["ended"],
        first["finished"]
    );
    c.db.change(
        "UPDATE runs SET is_dry_run=0,trigger_kind='manual' WHERE run_id=?",
        sql![id],
    )
    .unwrap();
    assert_eq!(
        runner::health(&c).unwrap()["latest"]["ended"],
        first["finished"]
    );
    c.db.change(
        "UPDATE runs SET trigger_kind='scheduled',build_id='previous' WHERE run_id=?",
        sql![id],
    )
    .unwrap();
    assert_eq!(
        runner::health(&c).unwrap()["latest"]["ended"],
        first["finished"]
    );
    let stale = (time() - chrono::TimeDelta::seconds(310)).to_rfc3339();
    c.db.change("UPDATE runs SET build_id=?1,status='running',stage='read',started_at=?2,heartbeat_at=?2,ended_at=NULL WHERE run_id=?3", sql![BUILD_ID, stale, id]).unwrap();
    let h = runner::health(&c).unwrap();
    assert_eq!(h["latest"]["state"], "running");
    assert!(h["latest"]["durationMs"].as_u64().unwrap() >= 309_000);
    assert_eq!(h["fresh"], false);
    assert_eq!(h["ok"], false);
    assert_eq!(h["lastSuccess"], first["finished"]);
}
#[test]
fn paused_rejects_external() {
    let c = context();
    c.db.exec("UPDATE ac02_profile SET paused=1", &[]).unwrap();
    assert_eq!(c.external(), Err(Fault("paused")));
    assert_eq!(runner::scheduled(&c).unwrap()["executed"], false);
}
#[test]
fn unselected_file_never_linked() {
    let c = context();
    server(|s| s.pieces[0]["priority"] = json!(0));
    let r = runner::scheduled(&c).unwrap();
    assert_eq!(r["changed"], 0);
    assert!(c.library().unwrap()[0].episodes.is_empty());
}
#[test]
fn interrupted_after_dispatch_durable() {
    let c = context();
    let db = &c.db;
    let t = db.plan("sync", &json!({}), &json!({}), true).unwrap();
    let id = t["id"].as_str().unwrap();
    let step = journal::Step::start(&c, id, "fill", "episode/a/9", &json!({})).unwrap();
    step.dispatch().unwrap();
    assert!(step.dispatch().is_err());
    db.interrupt().unwrap();
    assert_eq!(db.status(id).unwrap()["state"], "review");
    assert!(db.uncertain("episode/a/9").unwrap());
}
#[test]
fn preview_is_not_authority() {
    let c = context();
    let db = &c.db;
    let t = db.plan("sync", &json!({}), &json!({}), false).unwrap();
    let id = t["id"].as_str().unwrap();
    let ticket = db.ticket(id).unwrap();
    assert!(journal::Step::start(&c, id, "fill", "e", &json!({})).is_err());
    assert_eq!(db.claim(id, &ticket, &json!([1])), Err(Fault("stale")));
    db.claim(id, &ticket, &json!({})).unwrap();
    assert!(db.claim(id, &ticket, &json!({})).is_err());
}
