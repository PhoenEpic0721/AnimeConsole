use super::*;
use serde_json::{Value, json};
use std::fs;

#[test]
fn controlled_roundtrip() {
    let lab = Lab::new("normal").unwrap();
    let mut action = Action::prepare(&lab, now).unwrap();
    assert!(action.execute("apply").is_err());
    assert_eq!(action.execute("approve").unwrap(), "approved");
    assert_eq!(action.execute("apply").unwrap(), "confirmed");
    assert!(action.execute("withdraw").is_err());
    assert_eq!(
        action.execute("approve-withdraw").unwrap(),
        "withdrawal_approved"
    );
    assert_eq!(action.execute("withdraw").unwrap(), "restored");
    assert!(action.execute("apply").is_err());
    assert_eq!(action.execute("withdraw").unwrap(), "restored");
    assert!(absent(&lab.root.join("duplicate.http")).unwrap());
}

struct Response(Vec<u8>);

/// Turn a real lab read into an edit just before transport dispatch, after
/// the writer has sealed the attempt. The following retry may only read.
struct LateEdit {
    lab: Lab,
    reads_after_attempt: std::cell::Cell<usize>,
}

impl Source for LateEdit {
    fn select(&self) -> io::Result<Selection> {
        self.lab.select()
    }
}

impl Http for LateEdit {
    fn get(&self, path: &str) -> io::Result<Vec<u8>> {
        let bytes = self.lab.get(path)?;
        if self.lab.video().with_extension("nfo").exists() {
            let n = self.reads_after_attempt.get();
            self.reads_after_attempt.set(n + 1);
            if n == 1 {
                let mut data: Value = serde_json::from_slice(&bytes)?;
                data["Items"][0]["Name"] = json!("edited during refresh");
                return Ok(serde_json::to_vec(&data)?);
            }
        }
        Ok(bytes)
    }
    fn post_once(&self, path: &str) -> io::Result<()> {
        self.lab.post_once(path)
    }
}

#[test]
fn last_moment_edit_prevents_send_and_reopen_cannot_repeat_attempt() {
    let source = LateEdit {
        lab: Lab::new("normal").unwrap(),
        reads_after_attempt: Default::default(),
    };
    let mut action = Action::prepare(&source, now).unwrap();
    action.execute("approve").unwrap();
    assert_eq!(action.execute("apply").unwrap(), "refresh_unknown");
    assert!(action.record("refresh-attempt").is_file());
    let mut retry = Action::reopen(&source, action.id(), now).unwrap();
    assert_eq!(retry.execute("apply").unwrap(), "refresh_unknown");
    assert!(absent(&source.lab.root.join("fill.http")).unwrap());
    assert!(retry.execute("approve-withdraw").is_err());
    assert!(source.lab.video().with_extension("nfo").is_file());
}

#[test]
fn manual_sidecar_edit_survives_authorized_retraction() {
    let lab = Lab::new("normal").unwrap();
    let mut action = Action::prepare(&lab, now).unwrap();
    action.execute("approve").unwrap();
    action.execute("apply").unwrap();
    action.execute("approve-withdraw").unwrap();
    let path = lab.video().with_extension("nfo");
    fs::write(&path, b"preserve manual edit").unwrap();
    assert!(action.execute("withdraw").is_err());
    assert_eq!(single(&path).unwrap(), b"preserve manual edit");
    assert!(absent(&lab.root.join("restore.http")).unwrap());
}

impl Http for Response {
    fn get(&self, _: &str) -> io::Result<Vec<u8>> {
        Ok(self.0.clone())
    }
    fn post_once(&self, _: &str) -> io::Result<()> {
        panic!("unexpected refresh")
    }
}

#[test]
fn incomplete_duplicate_foreign_or_locked_items_are_never_readback() {
    let lab = Lab::new("normal").unwrap();
    let s = lab.select().unwrap();
    let item = json!({"Id":fixture::ITEM, "Path":lab.video(), "Type":"Episode",
        "IndexNumber":9,"ParentIndexNumber":1,"LockData":false,"LockedFields":[],
        "Name":"Episode 9", "ProviderIds":{}});
    let page = json!({"Items":[item],"TotalRecordCount":1,"StartIndex":0});
    let read = |p: &Value| {
        s.target
            .read(&Response(serde_json::to_vec(p).unwrap()), &s.witness)
    };
    assert!(read(&page).is_ok());
    for bad in [
        json!({"Items":[],"TotalRecordCount":0,"StartIndex":0}),
        json!({"Items":[item,item],"TotalRecordCount":2,"StartIndex":0}),
        json!({"Items":[item],"TotalRecordCount":2,"StartIndex":0}),
        json!({"Items":[item],"TotalRecordCount":1,"StartIndex":1}),
    ] {
        assert!(read(&bad).is_err());
    }
    for (key, value) in [
        ("Id", json!("a".repeat(32))),
        ("Path", json!("elsewhere")),
        ("IndexNumber", json!(8)),
        ("IndexNumberEnd", json!(10)),
        ("ParentIndexNumber", json!(2)),
        ("Type", json!("Movie")),
        ("Name", json!(" ")),
        ("LockData", json!(true)),
        ("LockedFields", json!(["Name"])),
        ("ProviderIds", json!({"Bangumi":"456","bangumi":"456"})),
        ("PremiereDate", json!("not-a-date")),
    ] {
        let mut bad = page.clone();
        bad["Items"][0][key] = value;
        assert!(read(&bad).is_err(), "{key}");
    }
    let mut bad = page.clone();
    bad["Items"][0]["ProviderIds"] = json!({"Bangumi":"999"});
    assert!(read(&bad).unwrap().expected(&s.episode).is_err());
    assert!(
        s.target
            .read(&Response(vec![b' '; 256 * 1024 + 1]), &s.witness)
            .is_err()
    );
}

#[test]
fn edited_source_and_cross_session_approval_cannot_publish() {
    let lab = Lab::new("normal").unwrap();
    let other = Lab::new("normal").unwrap();
    let mut action = Action::prepare(&lab, now).unwrap();
    Action::prepare(&other, now).unwrap();
    assert!(Action::reopen(&other, action.id(), now).is_err());
    assert!(Lab::open(&lab.id).is_err());
    action.execute("approve").unwrap();
    let qb = lab.root.join("qb.json");
    let mut data: Value = serde_json::from_slice(&single(&qb).unwrap()).unwrap();
    data[1][0]["priority"] = json!(0);
    fs::write(qb, serde_json::to_vec(&data).unwrap()).unwrap();
    assert!(action.execute("apply").is_err());
    assert!(Action::reopen(&lab, action.id(), now).is_err());
    assert!(absent(&lab.video().with_extension("nfo")).unwrap());
    assert!(absent(&lab.root.join("fill.http")).unwrap());
}

#[test]
fn preflight_drift_blocks_fill_and_approved_withdrawal() {
    for withdraw in [false, true] {
        let lab = Lab::new("normal").unwrap();
        let mut a = Action::prepare(&lab, now).unwrap();
        a.execute("approve").unwrap();
        if withdraw {
            a.execute("apply").unwrap();
            a.execute("approve-withdraw").unwrap();
        }
        create(
            &lab.root.join("override.json"),
            br#"{"Items":[],"StartIndex":0,"TotalRecordCount":0}"#,
        )
        .unwrap();
        assert!(
            a.execute(if withdraw { "withdraw" } else { "apply" })
                .is_err()
        );
        assert_eq!(lab.video().with_extension("nfo").is_file(), withdraw);
        assert!(
            absent(&lab.root.join(if withdraw {
                "restore.http"
            } else {
                "fill.http"
            }))
            .unwrap()
        );
    }
}

#[test]
fn third_party_metadata_is_neither_pending_nor_restored() {
    let lab = Lab::new("normal").unwrap();
    let mut a = Action::prepare(&lab, now).unwrap();
    a.execute("approve").unwrap();
    a.execute("apply").unwrap();
    let altered = json!({"StartIndex":0,"TotalRecordCount":1,"Items":[{
        "Id":fixture::ITEM,"Path":lab.video(),"Type":"Episode","ParentIndexNumber":1,
        "IndexNumber":9,"Name":"云与海 & 星光","Overview":"manual edit",
        "ProviderIds":{"Bangumi":"456","Other":"kept"},"PremiereDate":"2026-12-26T00:00:00Z",
        "LockData":false,"LockedFields":[]}]});
    create(
        &lab.root.join("override.json"),
        &serde_json::to_vec(&altered).unwrap(),
    )
    .unwrap();
    assert_eq!(a.execute("apply").unwrap(), "review_required");
    let note = serde_json::to_value(&a.evidence).unwrap();
    assert_eq!(note["reason"], "unexpected_value");
    assert_eq!(note["difference"]["unexpected"], json!(["Overview"]));
    assert!(a.execute("approve-withdraw").is_err());
    assert!(absent(&lab.root.join("restore.http")).unwrap());
}

#[test]
fn expired_grant_does_not_move_file_and_renewal_requires_approval() {
    let lab = Lab::new("normal").unwrap();
    let mut a = Action::prepare(&lab, || 1000).unwrap();
    a.execute("approve").unwrap();
    a.execute("apply").unwrap();
    a.execute("approve-withdraw").unwrap();
    assert!(a.execute("approve-withdraw").is_err());
    let mut reopened = Action::reopen(&lab, a.id(), || 1000 + LIFETIME).unwrap();
    assert!(reopened.execute("withdraw").is_err());
    assert!(lab.video().with_extension("nfo").is_file());
    assert!(absent(&lab.root.join("restore.http")).unwrap());
    reopened.execute("approve-withdraw").unwrap();
    assert_eq!(reopened.execute("withdraw").unwrap(), "restored");
}

#[test]
fn tampered_snapshot_digest_prevents_compensation() {
    let lab = Lab::new("normal").unwrap();
    let mut a = Action::prepare(&lab, now).unwrap();
    a.execute("approve").unwrap();
    a.execute("apply").unwrap();
    a.execute("approve-withdraw").unwrap();
    fs::write(
        a.record("baseline.json"),
        serde_json::to_vec(&(a.id(), "a".repeat(64))).unwrap(),
    )
    .unwrap();
    assert!(a.execute("withdraw").is_err());
    assert!(lab.video().with_extension("nfo").is_file());
    assert!(absent(&lab.root.join("restore.http")).unwrap());
}

#[test]
fn site_shape_and_all_eight_field_combinations() {
    let lab = Lab::new("site").unwrap();
    let action = Action::prepare(&lab, now).unwrap();
    let before = serde_json::to_value(&action.before).unwrap();
    let after = serde_json::to_value(&action.expected).unwrap();
    assert!(!before.as_object().unwrap().contains_key("Overview"));
    assert_eq!(
        before["ProviderIds"],
        json!({"other":"kept","bangumi":"456"})
    );
    assert_eq!(before["ProviderIds"], after["ProviderIds"]);
    let date = |v: &Value| {
        chrono::DateTime::parse_from_rfc3339(v["PremiereDate"].as_str().unwrap()).unwrap()
    };
    assert_eq!((date(&before) - date(&after)).num_seconds(), 576_000);
    for mask in 0..8 {
        let mut v = before.clone();
        let mut original = Vec::new();
        let mut updated = Vec::new();
        for (i, field) in ["Name", "Overview", "PremiereDate"].into_iter().enumerate() {
            if mask & (1 << i) != 0 {
                v[field] = after[field].clone();
                updated.push(field);
            } else {
                original.push(field);
            }
        }
        let current: Fields = serde_json::from_value(v).unwrap();
        let diff = current.difference(&action.before, &action.expected);
        assert_eq!(diff.partial(), (1..7).contains(&mask));
        assert_eq!(
            serde_json::to_value(diff).unwrap(),
            json!({"atBaseline":original,"atExpected":updated,"unexpected":[]})
        );
        assert_eq!(current == action.before, mask == 0);
        assert_eq!(current == action.expected, mask == 7);
    }
}

#[test]
fn added_missing_or_changed_provider_and_empty_overview_are_drift() {
    let lab = Lab::new("site").unwrap();
    let a = Action::prepare(&lab, now).unwrap();
    let mut item = serde_json::to_value(&a.expected).unwrap();
    for (providers, field) in [
        (json!({"Bangumi":"456"}), "ProviderIds.Other"),
        (
            json!({"Bangumi":"456","Other":"changed"}),
            "ProviderIds.Other",
        ),
        (
            json!({"Bangumi":"456","Other":"kept","Extra":"added"}),
            "ProviderIds.Other",
        ),
        (json!({"Other":"kept"}), "ProviderIds.Bangumi"),
        (
            json!({"Other":"kept","Bangumi":"999"}),
            "ProviderIds.Bangumi",
        ),
    ] {
        item["ProviderIds"] = providers;
        let current: Fields = serde_json::from_value(item.clone()).unwrap();
        let d = current.difference(&a.before, &a.expected);
        assert!(d.drifted() && !d.partial());
        assert_eq!(
            serde_json::to_value(d).unwrap()["unexpected"],
            json!([field])
        );
    }
    let mut empty = serde_json::to_value(&a.before).unwrap();
    empty["Overview"] = json!("");
    let current: Fields = serde_json::from_value(empty).unwrap();
    assert!(current.difference(&a.before, &a.expected).drifted());
}

#[test]
fn full_provider_set_cannot_grow_beyond_the_read_limit() {
    let lab = Lab::new("normal").unwrap();
    let a = Action::prepare(&lab, now).unwrap();
    let mut v = serde_json::to_value(a.before).unwrap();
    v["ProviderIds"] = Value::Object((0..64).map(|i| (format!("p{i}"), json!("value"))).collect());
    let f: Fields = serde_json::from_value(v).unwrap();
    assert!(f.expected(&lab.select().unwrap().episode).is_err());
}

#[test]
fn optional_text_keeps_absence_null_and_empty_distinct_across_reopen() {
    let input = json!({"Name":"original", "ProviderIds":{"other":"kept"}});
    let parse = |v: Value| {
        let fields: Fields = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&fields).unwrap(), v);
        fields
    };
    let missing = parse(input.clone());
    for key in ["Overview", "PremiereDate"] {
        let mut v = input.clone();
        v[key] = json!(null);
        let explicit_null = parse(v.clone());
        v[key] = json!("");
        let empty = parse(v);
        assert_ne!(missing, explicit_null);
        assert_ne!(explicit_null, empty);
        assert_ne!(missing, empty);
    }
}

#[test]
fn partial_readback_converges_in_both_directions_without_resending() {
    let lab = Lab::new("partial").unwrap();
    let mut a = Action::prepare(&lab, || 1000).unwrap();
    a.execute("approve").unwrap();
    assert_eq!(a.execute("apply").unwrap(), "partial_readback");
    assert!(absent(&a.record("confirmed")).unwrap());
    assert!(a.execute("approve-withdraw").is_err());
    let mut a = Action::reopen(&lab, a.id(), || 1000 + LIFETIME).unwrap();
    assert_eq!(a.execute("apply").unwrap(), "confirmed");
    a.execute("approve-withdraw").unwrap();
    assert_eq!(a.execute("withdraw").unwrap(), "partial_restoration");
    assert!(absent(&a.record("restored")).unwrap());
    let mut a = Action::reopen(&lab, a.id(), || 1001 + LIFETIME).unwrap();
    assert_eq!(a.execute("withdraw").unwrap(), "restored");
    assert!(absent(&lab.root.join("duplicate.http")).unwrap());
    assert_eq!(a.current().unwrap(), a.before);
}

#[test]
fn review_survives_reopen_and_preserves_original_evidence() {
    for (mode, command, reason) in [
        ("fill-stuck", "apply", "readback_limit"),
        ("restore-stuck", "withdraw", "readback_limit"),
        ("restore-ignored", "withdraw", "readback_limit"),
        ("provider-drift", "apply", "unexpected_value"),
        ("restore-drift", "withdraw", "unexpected_value"),
        ("restore-null", "withdraw", "unexpected_value"),
        ("restore-unreadable", "withdraw", "readback_limit"),
    ] {
        let lab = Lab::new(mode).unwrap();
        let mut a = Action::prepare(&lab, now).unwrap();
        a.execute("approve").unwrap();
        let restoring = command == "withdraw";
        if restoring {
            assert_eq!(a.execute("apply").unwrap(), "confirmed");
            a.execute("approve-withdraw").unwrap();
        }
        let count = if reason == "readback_limit" { 3 } else { 1 };
        for i in 1..=count {
            let mut b = Action::reopen(&lab, a.id(), now).unwrap();
            let status = b.execute(command).unwrap();
            assert_eq!(status == "review_required", i == count);
            assert_ne!(status, "restored");
            assert_ne!(status, "confirmed");
        }
        let note = single(&a.record("review.json")).unwrap();
        let value: Value = serde_json::from_slice(&note).unwrap();
        assert_eq!(value["reason"], reason);
        assert_eq!(value["check"], count);
        assert_eq!(a.plan.read_baseline().unwrap(), digest(&a.before).unwrap());
        assert_eq!(a.record("confirmed").exists(), restoring);
        assert!(!a.record("restored").exists());
        assert_eq!(lab.video().with_extension("nfo").exists(), !restoring);
        assert_eq!(
            a.plan
                .scope
                .journal
                .join(a.id())
                .join("retracted.nfo")
                .exists(),
            restoring
        );
        let mut b = Action::reopen(&lab, a.id(), now).unwrap();
        assert_eq!(b.execute(command).unwrap(), "review_required");
        for blocked in [
            "approve",
            "approve-withdraw",
            if restoring { "apply" } else { "withdraw" },
        ] {
            assert!(b.execute(blocked).is_err());
        }
        assert_eq!(single(&a.record("review.json")).unwrap(), note);
        assert!(!lab.root.join("duplicate.http").exists());
    }
}

#[test]
fn unrequested_partial_update_stops_before_first_refresh() {
    let lab = Lab::new("site").unwrap();
    let mut a = Action::prepare(&lab, now).unwrap();
    a.execute("approve").unwrap();
    // Simulate a restart after the local publish, before the first HTTP attempt.
    let writer =
        crate::nfo_write::Writer::acquire(a.plan.scope.clone(), a.plan.witness.clone()).unwrap();
    create(
        &a.record("baseline.json"),
        &serde_json::to_vec(&(a.id(), digest(&a.before).unwrap())).unwrap(),
    )
    .unwrap();
    writer.prepare(&lab.select().unwrap().episode).unwrap();
    writer.publish().unwrap();
    drop(writer);
    let body = json!({"Items":[{"Id":fixture::ITEM,"Path":lab.video(),"Type":"Episode",
        "ParentIndexNumber":1,"IndexNumber":9,"LockData":false,"LockedFields":[],
        "Name":"云与海 & 星光","ProviderIds":{"Other":"kept","Bangumi":"456"},
        "PremiereDate":"2027-01-01T16:00:00Z"}],"StartIndex":0,"TotalRecordCount":1});
    create(
        &lab.root.join("override.json"),
        &serde_json::to_vec(&body).unwrap(),
    )
    .unwrap();
    assert_eq!(a.execute("apply").unwrap(), "review_required");
    let note = serde_json::to_value(&a.evidence).unwrap();
    assert_eq!(note["reason"], "unattributed_change");
    assert_eq!(note["check"], 0);
    assert!(!a.record("refresh-attempt").exists());
    assert!(!lab.root.join("fill.http").exists());
    assert!(a.execute("approve-withdraw").is_err());
}

#[test]
fn corrupt_or_foreign_review_cannot_resume_commands() {
    let lab = Lab::new("provider-drift").unwrap();
    let mut a = Action::prepare(&lab, now).unwrap();
    a.execute("approve").unwrap();
    assert_eq!(a.execute("apply").unwrap(), "review_required");
    let path = a.record("review.json");
    let mut note: Value = serde_json::from_slice(&single(&path).unwrap()).unwrap();
    note["operation"] = json!("0".repeat(64));
    for body in [serde_json::to_vec(&note).unwrap(), b"{".to_vec()] {
        fs::write(&path, body).unwrap();
        let mut reopened = Action::reopen(&lab, a.id(), now).unwrap();
        for command in ["apply", "approve-withdraw", "withdraw"] {
            assert!(reopened.execute(command).is_err());
        }
    }
    assert!(lab.video().with_extension("nfo").exists());
    assert!(!a.record("confirmed").exists());
    assert!(!lab.root.join("duplicate.http").exists());
}
