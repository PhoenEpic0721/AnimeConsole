#![forbid(unsafe_code)]
use anime_domain as d;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn sample() -> Value {
    serde_json::from_str(include_str!("../../../examples/plans.json")).unwrap()
}
fn batch(req: &Value) -> d::Result<Value> {
    let req = serde_json::from_value(req.clone()).unwrap();
    Ok(json!(d::plan_batch(&req)?))
}
fn plan(req: &Value) -> d::Result<Value> {
    let req = serde_json::from_value(req.clone()).unwrap();
    Ok(json!(d::plan(&req)?))
}
fn one() -> Value {
    let mut req = sample()["requests"][0].take();
    req["candidates"].as_array_mut().unwrap().truncate(1);
    req
}
fn subscription() -> Value {
    serde_json::from_str(include_str!("../../../examples/subscription.json")).unwrap()
}
fn compile(req: &Value) -> d::Result<Value> {
    let req = serde_json::from_value(req.clone()).unwrap();
    Ok(json!(d::compile_subscription(&req)?))
}

#[test]
fn same_name_and_episode_remain_scoped_to_the_show() {
    let mut req = sample();
    let output = batch(&req).unwrap();
    assert_eq!(output["canExecute"], false);
    assert_eq!(output["sharedTargetNames"], json!(["clouds s01e01.mkv"]));
    let shows = &output["results"];
    assert_eq!(shows[0]["showId"], "north");
    assert_eq!(shows[0]["episodes"][0]["action"], "replace");
    assert_eq!(shows[1]["showId"], "south");
    assert_eq!(shows[1]["episodes"][0]["action"], "keep_current");
    assert_eq!(shows[1]["episodes"][0]["candidateKey"], "s-old");
    assert_eq!(shows[1]["nfo"]["episodes"][0]["state"], "unknown");
    let candidates = req["requests"][0]["candidates"].as_array_mut().unwrap();
    candidates.extend_from_within(..);
    candidates.reverse();
    req["requests"].as_array_mut().unwrap().reverse();
    assert_eq!(batch(&req).unwrap(), output);
}

#[test]
fn contradictory_show_bindings_are_rejected_before_returning_results() {
    let mut req = sample();
    for field in ["current", "candidates"] {
        let mut bad = req.clone();
        bad["requests"][1][field][0]["showId"] = json!("north");
        assert_eq!(batch(&bad).unwrap_err().0, "plan_show_mismatch");
    }
    req["requests"][1]["showId"] = json!("north");
    assert_eq!(batch(&req).unwrap_err().0, "duplicate_plan_show");
    req["requests"][1]["showId"] = json!("north|1|1");
    assert_eq!(batch(&req).unwrap_err().0, "invalid_batch");
    assert_eq!(
        batch(&json!({"requests":[]})).unwrap_err().0,
        "invalid_batch"
    );
}

#[test]
fn source_and_file_claims_are_global_across_plans() {
    for (key, value, code) in [
        ("fileId", "demo-n", "conflicting_file_owner"),
        ("sourceId", "n", "conflicting_source_owner"),
    ] {
        let mut req = sample();
        req["requests"][1]["candidates"][0][key] = json!(value);
        assert_eq!(batch(&req).unwrap_err().0, code);
        req["requests"].as_array_mut().unwrap().reverse();
        assert_eq!(batch(&req).unwrap_err().0, code);
    }
    let mut req = sample();
    req["requests"][1]["current"][0]["fileId"] = json!("demo-p");
    assert_eq!(batch(&req).unwrap_err().0, "conflicting_file_owner");
}

#[test]
fn limits_count_unsorted_duplicates_before_any_deduplication() {
    for field in ["candidates", "current", "nfoObservations"] {
        let mut req = sample();
        let row = req["requests"][0][field][0].clone();
        req["requests"][0][field] = json!(vec![&row; 512]);
        req["requests"][1][field] = json!([row]);
        assert_eq!(batch(&req).unwrap_err().0, "invalid_batch");
        req["requests"][0][field] = json!(vec![&row; 513]);
        assert_eq!(plan(&req["requests"][0]).unwrap_err().0, "invalid_batch");
    }
}

#[test]
fn aliases_have_no_winner_and_cannot_steal_a_different_slot() {
    let mut req = sample()["requests"][0].take();
    let v = plan(&req).unwrap();
    let ep = &v["episodes"][1];
    assert_eq!(ep["action"], "pending");
    assert_eq!(ep["reasonCode"], "ambiguous_file_aliases");
    assert!(ep["candidateKey"].is_null() && ep["targetName"].is_null());
    assert_eq!(ep["rankedEligibleKeys"], json!([]));
    assert_eq!(ep["previousWinners"].as_array().unwrap().len(), 2);
    for name in ["Clouds [04].mkv", "Clouds S02E03.mkv", "Clouds [03].nfo"] {
        req["candidates"][2]["name"] = json!(name);
        assert_eq!(plan(&req).unwrap_err().0, "conflicting_file_owner");
    }
}

#[test]
fn shelf_can_bind_two_aliases_even_when_one_lacks_a_file_id() {
    let mut req = sample()["requests"][0].take();
    req["current"] =
        json!([{"season":1,"number":3,"stableKey":"q|Clouds S01E03.mkv","fileId":"demo-p"}]);
    req["candidates"][2]["fileId"] = Value::Null;
    let out = plan(&req).unwrap();
    let ep = &out["episodes"][1];
    assert_eq!(ep["reasonCode"], "ambiguous_file_aliases");
    assert!(ep["candidateKey"].is_null() && ep["targetName"].is_null());
    req["candidates"].as_array_mut().unwrap().reverse();
    assert_eq!(plan(&req).unwrap(), out);
}

#[test]
fn renamed_current_is_kept_but_same_key_changed_identity_is_rejected() {
    let mut req = one();
    req["current"][0]["fileId"] = json!("demo-n");
    req["current"][0]["targetName"] = json!("Keep.mkv");
    let output = plan(&req).unwrap();
    assert_eq!(output["episodes"][0]["reasonCode"], "already_current");
    assert_eq!(output["episodes"][0]["targetName"], "Keep.mkv");
    req["current"][0]["stableKey"] = output["episodes"][0]["candidateKey"].clone();
    req["current"][0]["fileId"] = json!("different");
    assert_eq!(plan(&req).unwrap_err().0, "changed_source_file");
}

#[test]
fn an_alias_cannot_lower_the_known_current_revision() {
    let mut req = one();
    req["current"][0]["version"] = json!(3);
    req["current"][0]["fileId"] = json!("old");
    req["candidates"]
        .as_array_mut()
        .unwrap()
        .push(json!({"sourceId":"alias","fileId":"old","name":"Clouds [01v1].mkv"}));
    let ep = &plan(&req).unwrap()["episodes"][0];
    assert_eq!(ep["action"], "keep_current");
    assert_eq!(ep["reasonCode"], "keep_current_metadata_conflict");
}

#[test]
fn nfo_requires_show_slot_and_winning_source_without_affecting_video() {
    let mut req = one();
    let known = plan(&req).unwrap();
    let expected = &known["episodes"];
    assert_eq!(
        known["nfo"]["episodes"][0]["warnings"],
        json!(["episode_nfo_conflict"])
    );
    for (key, value) in [
        ("showId", json!("south")),
        ("season", json!(2)),
        ("number", json!(3)),
        ("stableKey", json!("n-old")),
    ] {
        let mut bad = req.clone();
        bad["nfoObservations"][0][key] = value;
        let out = plan(&bad).unwrap();
        assert_eq!(&out["episodes"], expected);
        assert_eq!(out["nfo"]["unboundCount"], 1);
        assert_eq!(out["nfo"]["episodes"][0]["state"], "unknown");
        assert!(out["nfo"]["episodes"][0]["observation"].is_null());
    }
    req["candidates"] = json!([]);
    let out = plan(&req).unwrap();
    assert_eq!(out["episodes"], json!([]));
    assert_eq!(out["nfo"]["unboundCount"], 1);
}

#[test]
fn missing_partial_and_contradictory_nfo_are_distinct() {
    let mut req = one();
    let mut row = req["nfoObservations"][0].clone();
    row["episodeNfoConflict"] = json!(false);
    for (flag, state) in [
        (json!(true), "present"),
        (json!(false), "missing"),
        (Value::Null, "unknown"),
    ] {
        row["episodeNfoExists"] = flag;
        req["nfoObservations"] = json!([row, row]);
        let out = plan(&req).unwrap();
        assert_eq!(out["nfo"]["episodes"][0]["state"], state);
        assert_eq!(out["episodes"][0]["action"], "replace");
    }
    req["nfoObservations"][0]["episodeNfoExists"] = json!(true);
    req["nfoObservations"][1]["episodeNfoExists"] = json!(false);
    let out = plan(&req).unwrap();
    assert_eq!(
        out["nfo"]["episodes"][0]["warnings"],
        json!(["contradictory_observations"])
    );
    assert_eq!(out["episodes"][0]["action"], "replace");
    req["nfoObservations"].as_array_mut().unwrap().reverse();
    assert_eq!(out, plan(&req).unwrap());
}

#[test]
fn conflicting_numbers_do_not_leak_into_planning_coverage_or_subscriptions() {
    for name in [
        "S01E03-E04v2",
        "S01E03E04v2",
        "S01E03v2+04v3",
        "EP03-04",
        "EP03+EP04",
        "[05(53)] [06]",
        "S01E05 [06(54)]",
        "[03] EP04",
        "第03話 第04話",
        "[03] [04.5]",
        "S01E12.25",
    ] {
        let title = format!("Title {name}.mkv");
        let mut req = one();
        req["candidates"][0]["name"] = json!(title);
        let out = plan(&req).unwrap();
        assert_eq!(out["episodes"], json!([]), "{name}");
        assert_eq!(out["unassigned"][0]["action"], "pending");
        let mut sub = subscription();
        sub["intent"] = json!({"season":1,"showId":"a","folder":"Title","romajiTitle":"Title","feedUrl":sub["snapshotFeedUrl"]});
        sub["items"] = json!([{"title":title}]);
        let p = &compile(&sub).unwrap()["preview"];
        assert_eq!(p["matchedCount"], 0, "{name}");
        assert_eq!(p["coverage"]["allEpisodes"], json!([]), "{name}");
    }
    for name in [
        "S01E03 - 1080p",
        "S01E03.2160p",
        "EP03 [5.1]",
        "S01E03 [03(51)]",
        "第03話 [03]",
        "ＥＰ０３ [２０２６]",
    ] {
        let p = d::parse(&format!("Show {name}.mkv")).unwrap();
        assert_eq!(p.episode, Some(3), "{name}");
        assert!(!p.is_batch, "{name}");
    }
}

#[test]
fn snapshot_coverage_counts_releases_not_owned_or_matched_episodes() {
    let mut sub = subscription();
    sub["snapshotWindowLimit"] = json!(6);
    let result = compile(&sub).unwrap();
    let p = &result["preview"];
    let cov = &p["coverage"];
    assert_eq!(cov["allEpisodes"], json!([5, 54, 55, 56]));
    assert_eq!(p["seasonEpisodes"], json!([5, 6, 7, 8]));
    assert_eq!(cov["possiblyTruncated"], true);
    assert_eq!(p["matchedUniqueEpisodeCount"], 2);
    assert_eq!(p["newEpisodeCount"], 1);
    assert!(
        cov["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["missingFromExpected"].is_null())
    );
    sub["snapshotWindowLimit"] = json!(7);
    let changed = compile(&sub).unwrap();
    assert_eq!(changed["preview"]["coverage"]["possiblyTruncated"], false);
    assert_ne!(
        changed["compiled"]["snapshotHash"],
        result["compiled"]["snapshotHash"]
    );
    for n in [0, 513] {
        sub["snapshotWindowLimit"] = json!(n);
        assert_eq!(compile(&sub).unwrap_err().0, "invalid_snapshot_window");
    }
}

#[test]
fn unknown_snapshot_coverage_never_means_empty() {
    for (key, val) in [
        ("snapshotStatus", json!("failed")),
        ("snapshotFresh", json!(false)),
        ("snapshotComplete", json!(false)),
        ("snapshotAgeSeconds", json!(601)),
        ("snapshotFeedUrl", json!("https://wrong.invalid")),
        ("items", json!([{}])),
    ] {
        let mut sub = subscription();
        sub[key] = val;
        let out = compile(&sub).unwrap();
        assert_eq!(out["status"], "unknown");
        assert_eq!(out["preview"].get("coverage"), Some(&Value::Null));
        assert_eq!(out["preview"].get("seasonEpisodes"), Some(&Value::Null));
    }
    let mut sub = subscription();
    sub["items"] = json!([]);
    sub["snapshotStatus"] = json!("empty");
    assert_eq!(
        compile(&sub).unwrap()["preview"]["coverage"]["allEpisodes"],
        json!([])
    );
    sub["snapshotStatus"] = json!("current");
    sub["items"] = json!([{}, {"title":"星港 [01]"}]);
    assert!(compile(&sub).unwrap()["preview"]["coverage"].is_null());
}

#[test]
fn ownership_and_raw_window_size_precede_coverage_deduplication() {
    let mut sub = subscription();
    let row = json!({"guid":"one","title":"Stars [03]","showId":"demo-01"});
    sub["items"] = json!([row,row,{"title":"Other [05]","showId":"other"}]);
    sub["snapshotWindowLimit"] = json!(3);
    let a = compile(&sub).unwrap();
    assert_eq!(a["preview"]["coverage"]["allEpisodes"], json!([3]));
    assert_eq!(a["preview"]["coverage"]["possiblyTruncated"], true);
    sub["items"][1] = json!({"title":"Unknown [08]"});
    assert!(compile(&sub).unwrap()["preview"]["coverage"].is_null());
    sub["items"] = json!([row]);
    sub["intent"]["sourceId"] = json!("bound");
    assert!(compile(&sub).unwrap()["preview"]["coverage"].is_null());
}

#[test]
fn winners_can_be_replayed_across_upgrade_reorder_and_source_disappearance() {
    let mut req = one();
    let v2 = req["candidates"][0].clone();
    let v1 = json!({"sourceId":"old","name":"Clouds [01v1].mkv"});
    req["current"] = json!([]);
    let mut version = 1;
    for (items, reason) in [
        (json!([v1]), "create_best"),
        (json!([v1, v2]), "upgrade_revision"),
        (json!([v2, v1, v2]), "already_current"),
        (json!([v1]), "keep_current_higher_version"),
    ] {
        req["candidates"] = items;
        let output = plan(&req).unwrap();
        let ep = &output["episodes"][0];
        assert_eq!(ep["reasonCode"], reason);
        if reason == "upgrade_revision" {
            version = 2;
        }
        if version == 2 {
            assert_eq!(ep["previousWinners"], json!(["old|Clouds [01v1].mkv"]));
        }
        req["current"] = json!([{"season":ep["season"],"number":ep["number"],"stableKey":ep["candidateKey"],"version":version,"targetName":ep["targetName"]}]);
    }
}

#[test]
fn jsonl_keeps_failed_batches_isolated_and_never_accepts_writes() {
    let ok = sample();
    let mut bad = sample();
    bad["requests"][1]["candidates"][0]["fileId"] = json!("demo-n");
    let mut invalid = sample();
    invalid["requests"][0]["nfoObservations"][0]["write"] = json!(true);
    let mut p = Command::new(env!("CARGO_BIN_EXE_anime-preview"))
        .arg("--jsonl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = p.stdin.take().unwrap();
    for req in [bad, invalid, ok] {
        writeln!(input, "{}", json!({"plans":req})).unwrap();
    }
    drop(input);
    let output = p.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let rows = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r["previewOnly"] == true));
    assert!(rows[..2].iter().all(|r| r.get("data").is_none()));
    assert_eq!(rows[0]["error"], "conflicting_file_owner");
    assert_eq!(rows[1]["error"], "invalid_request");
    assert_eq!(rows[2]["data"]["canExecute"], false);
}
