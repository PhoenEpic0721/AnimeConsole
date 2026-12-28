#![forbid(unsafe_code)]
use anime_domain as d;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const FEED: &str = "https://feeds.example.invalid/series";

fn request(titles: &[&str]) -> Value {
    let items: Vec<_> = titles
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"title":s,"guid":format!("g{i}")}))
        .collect();
    json!({"intent":{"showId":"a","folder":"Stars","romajiTitle":"Stars","feedUrl":FEED,
        "season":1,"enabled":true,"downloadRoot":"X:/Demo"}, "existingRules":[], "ownedEpisodes":[],
        "snapshotFeedUrl":FEED,"snapshotAgeSeconds":30,"snapshotComplete":true,"snapshotFresh":true,
        "snapshotStatus":if items.is_empty(){"empty"}else{"current"}, "items":items})
}
fn one() -> Value {
    request(&["Stars [01].mkv"])
}
fn compile(r: &Value) -> d::Result<Value> {
    let request: d::SubscriptionRequest = serde_json::from_value(r.clone()).unwrap();
    Ok(json!(d::compile_subscription(&request)?))
}
fn batch(inputs: &[&Value]) -> d::Result<Value> {
    let req = serde_json::from_value(json!({"requests":inputs})).unwrap();
    Ok(json!(d::compile_subscription_batch(&req)?)["results"].take())
}
fn result(r: &Value) -> Value {
    let out = compile(r).unwrap();
    assert_eq!(out["canExecute"], false);
    out
}
fn preview(r: &Value) -> Value {
    result(r)["preview"].take()
}
fn blocked(p: &Value, code: &str) {
    assert_eq!(p["ruleChecksPass"], false);
    assert_eq!(p["enableChecksPass"], false);
    assert!(
        p["writeBlockers"]
            .as_array()
            .unwrap()
            .contains(&json!(code)),
        "{}",
        p["writeBlockers"]
    );
}

#[test]
fn example_deduplicates_variants_and_accounts_for_ownership() {
    let mut r: Value =
        serde_json::from_str(include_str!("../../../examples/subscription.json")).unwrap();
    let p = preview(&r);
    for (key, expected) in [
        ("totalSamples", 6),
        ("matchedCount", 3),
        ("matchedUniqueEpisodeCount", 2),
        ("excludedCount", 2),
        ("unrecognizedCount", 1),
        ("qbFilterPassedCount", 5),
        ("qbVsIntentGapCount", 2),
        ("duplicateVariantCount", 1),
        ("newEpisodeCount", 1),
        ("alreadyOwnedEpisodeCount", 1),
    ] {
        assert_eq!(p[key], expected, "{key}");
    }
    assert_eq!(
        p["episodeWinners"][0]["winnerItemTitle"],
        r["items"][1]["title"]
    );
    assert_eq!(p["episodeWinners"][1]["episode"], 6);
    blocked(&p, "qb_filter_intent_mismatch:2");
    r["ownedEpisodes"] = Value::Null;
    let p = preview(&r);
    assert!(p["newEpisodeCount"].is_null() && p["alreadyOwnedEpisodeCount"].is_null());
}

#[test]
fn terms_and_space_delimited_alternatives_are_distinct() {
    let mut r = request(&[
        "HOSHI no Minato [01].mkv",
        "Hoshi [02].mkv",
        "星港 [03].mkv",
        "预告 星港 [04].mkv",
    ]);
    r["intent"]["includeTerms"] = json!(["星港", "Hoshi no Minato", "星港"]);
    r["intent"]["extraExclude"] = json!(["预告"]);
    let v = result(&r);
    assert_eq!(
        v["compiled"]["disabledRuleDef"]["mustContain"],
        "星港|Hoshi no Minato"
    );
    assert_eq!(v["preview"]["matchedCount"], 2);
    r["intent"]["includeTerms"] = json!(["Hoshi no Minato"]);
    assert_eq!(compile(&r).unwrap_err().0, "ambiguous_positive_phrase");
    r["intent"]["mustContain"] = json!("星港 Hoshi");
    assert_eq!(compile(&r).unwrap_err().0, "conflicting_positive_terms");
    r["intent"]["includeTerms"] = json!([]);
    assert_eq!(preview(&r)["matchedCount"], 3);
}

#[test]
fn episode_filters_apply_before_number_conversion() {
    let mut r = request(&["A [01].mkv", "A [02].mkv", "A [03].mkv", "A [04].mkv"]);
    for (filter, n) in [("1", 1), ("1-3", 3), ("2-", 3), ("1-2;3", 3), ("1 - 3", 3)] {
        r["intent"]["episodeFilter"] = json!(filter);
        let p = preview(&r);
        assert_eq!(p["matchedCount"], n, "{filter}");
        assert_eq!(p["enableChecksPass"], true);
    }
    for filter in ["1-3;unsupported", "3-1", "1;;2", "1-bad", "1;", "-2"] {
        r["intent"]["episodeFilter"] = json!(filter);
        blocked(&preview(&r), "episode_filter_not_safely_modeled");
    }
    let mut r = request(&["A [54].mkv"]);
    r["intent"]["cumulativeStart"] = json!(49);
    r["intent"]["episodeFilter"] = json!("6");
    let p = preview(&r);
    assert_eq!(p["matchedCount"], 0);
    assert_eq!(p["enableBlockers"], json!(["zero_matched_samples"]));
    r["intent"]["episodeFilter"] = json!("54");
    assert_eq!(preview(&r)["rows"][0]["resolvedEpisode"], 6);
}

#[test]
fn explicit_zero_season_is_distinct_from_missing_and_cross_season() {
    let mut r = request(&["A S00E02.mkv", "A S01E02.mkv"]);
    r["intent"]["season"] = json!(0);
    let p = preview(&r);
    assert_eq!(p["episodeWinners"][0]["season"], 0);
    assert_eq!(p["excludedCount"], 1);
    r["intent"]["season"] = Value::Null;
    let p = preview(&r);
    assert_eq!(p["unrecognizedCount"], 2);
    blocked(&p, "season_unspecified");
    r["intent"]["season"] = json!(1);
    for ctx in [
        json!({"allowCrossSeason":true}),
        json!({"season":0}),
        json!({"romajiTitle":"Other"}),
        json!({"cumulativeMap":{"0":6}}),
    ] {
        r["intent"]["context"] = ctx;
        assert_eq!(compile(&r).unwrap_err().0, "conflicting_context");
    }
}

#[test]
fn zero_is_not_promoted_by_offset_and_mapping_has_explicit_precedence() {
    let mut r = request(&[
        "A [00].mkv",
        "A [05(53)].mkv",
        "A [54].mkv",
        "A Season 1 Part 2 - 15.mkv",
        "A [100].mkv",
    ]);
    r["intent"]["context"] = json!({"episodeOffset":1,"partStartEpisode":13,"cumulativeStart":49,"cumulativeMap":{"5":33,"100":8}});
    let p = preview(&r);
    let rows = p["rows"].as_array().unwrap();
    for (raw, basis, ep) in [
        (5, "dual", 6),
        (54, "cumulative_start", 7),
        (15, "part_start", 4),
        (100, "cumulative_map", 9),
    ] {
        let row = rows.iter().find(|v| v["rawEpisode"] == raw).unwrap();
        assert_eq!(row["basis"], basis);
        assert_eq!(row["resolvedEpisode"], ep);
    }
    assert_eq!(p["matchedCount"], 4);
    assert_eq!(p["unrecognizedCount"], 1);
}

#[test]
fn strict_subtitle_default_and_missing_spec_are_not_guessed() {
    let mut r = request(&[
        "A [01][1080p][CHS].mkv",
        "A [02][720p][CHS].mkv",
        "A [03][AI1080p][CHS].mkv",
        "A [04][1080p].mkv",
        "A [05][CHS].mkv",
        "A [06][1080p][CHT].mkv",
    ]);
    r["intent"]["subPref"] = json!("jianti_neiqian");
    r["intent"]["spec"] = json!({"resolution":"1080","container":"mkv"});
    let p = preview(&r);
    assert_eq!(p["matchedCount"], 1);
    assert_eq!(p["excludedCount"], 3);
    assert_eq!(p["unrecognizedCount"], 2);
    r["intent"]["strictSubtitle"] = json!(false);
    let p = preview(&r);
    assert_eq!(p["unrecognizedCount"], 1);
    assert_eq!(p["matchedCount"], 2);
}

#[test]
fn non_episodes_never_become_winners() {
    let r = request(&[
        "A [01].ass",
        "A SP02.mkv",
        "A OVA03.mp4",
        "A [01-12Fin].mkv",
        "A [12.5].mkv",
        "A S01E12.5.mkv",
        "A S01E03E04.mkv",
        "A [03] [04].mkv",
    ]);
    let p = preview(&r);
    assert_eq!(p["matchedCount"], 0);
    assert_eq!(p["episodeWinners"], json!([]));
    assert_eq!(p["unrecognizedCount"], 2);
    assert_eq!(p["excludedCount"], 6);
}

#[test]
fn gap_limit_only_affects_display() {
    let mut r = one();
    r["items"] = json!(
        (1..=61)
            .map(|n| json!({"title":format!("Stars S02E{n:02}.mkv")}))
            .collect::<Vec<_>>()
    );
    let p = preview(&r);
    assert_eq!(p["qbVsIntentGapCount"], 61);
    assert_eq!(p["qbVsIntentGaps"].as_array().unwrap().len(), 50);
    assert_eq!(p["qbVsIntentGapsTruncated"], true);
    assert_eq!(p["rows"].as_array().unwrap().len(), 61);
    blocked(&p, "qb_filter_intent_mismatch:61");
}

#[test]
fn empty_is_distinct_from_unavailable_or_misbound_snapshot() {
    let empty = preview(&request(&[]));
    assert_eq!(empty["snapshotKnown"], true);
    assert_eq!(empty["totalSamples"], 0);
    assert_eq!(empty["canSaveDraft"], true);
    blocked(&empty, "no_samples_available_can_save_draft_only");
    for (k, v) in [
        ("snapshotFresh", json!(false)),
        ("snapshotFresh", Value::Null),
        ("snapshotComplete", json!(false)),
        ("snapshotStatus", json!("failed")),
        ("snapshotStatus", json!("empty")),
        ("snapshotAgeSeconds", json!(601)),
        ("snapshotAgeSeconds", Value::Null),
        ("snapshotFeedUrl", json!("https://other.invalid/f")),
        ("snapshotFeedUrl", Value::Null),
        ("items", Value::Null),
        ("items", json!([])),
        (
            "items",
            json!([{"title":"X [01]","feedUrl":"https://other.invalid/f"}]),
        ),
        ("items", json!([{}])),
    ] {
        let mut r = one();
        r[k] = v;
        let out = result(&r);
        let p = &out["preview"];
        assert_eq!(out["status"], "unknown", "{k}");
        assert_eq!(p["canSaveDraft"], false);
        blocked(p, "snapshot_not_fresh_or_incomplete");
        for field in [
            "totalSamples",
            "matchedCount",
            "qbFilterPassedCount",
            "rows",
            "episodeWinners",
            "newEpisodeCount",
            "qbVsIntentGaps",
        ] {
            assert_eq!(p.get(field), Some(&Value::Null), "{k} {field}");
        }
        assert!(out["compiled"]["snapshotSamplesHash"].is_null());
    }
    let mut r = request(&["A [01].mkv", " "]);
    r["snapshotAgeSeconds"] = json!(600);
    let p = preview(&r);
    assert_eq!(p["missingTitleCount"], 1);
    assert_eq!(p["matchedCount"], 1);
    blocked(&p, "sample_title_missing_cannot_prove_rule_safety");
}

#[test]
fn normalized_dates_and_item_keys_are_independent_of_input_order() {
    let mut r = request(&[
        "Stars [01].mkv",
        "Stars [01].mkv",
        "Stars [02].mkv",
        "Stars [03].mkv",
    ]);
    r["items"][0]["publishedAt"] = json!("2026-12-25T08:00:00+08:00");
    r["items"][1]["publishedAt"] = json!("Fri, 25 Dec 2026 00:00:00 +0000");
    r["items"][2]["publishedAt"] = json!("bad date");
    r["items"][3]["guid"] = Value::Null;
    r["ownedEpisodes"] = json!([3, 1]);
    let expected = result(&r);
    assert_eq!(
        expected["preview"]["rows"][0]["publishedAt"],
        "2026-12-25T00:00:00Z"
    );
    assert_eq!(expected["preview"]["rows"][3]["publishedAtKnown"], false);
    let items = r["items"].as_array_mut().unwrap();
    items.extend_from_within(..);
    items.reverse();
    r["ownedEpisodes"] = json!([1, 3, 1]);
    assert_eq!(result(&r), expected);
}

#[test]
fn conflicting_guids_and_item_ids_are_rejected() {
    let mut r = one();
    for items in [
        json!([{"title":"A","guid":"g"},{"title":"B","guid":"g"}]),
        json!([{"title":"A","itemId":"i"},{"title":"A","itemId":"i","sizeBytes":5}]),
        json!([{"title":"A","guid":"g","itemId":"one"},{"title":"A","guid":"g","itemId":"two"}]),
        json!([{"title":"A","guid":"g","showId":"a"},{"title":"A","guid":"g","showId":"b"}]),
    ] {
        r["items"] = items;
        assert_eq!(compile(&r).unwrap_err().0, "conflicting_source_identity");
    }
}

#[test]
fn source_binding_checks_feed_and_item_identity() {
    let mut r = one();
    r["intent"]["sourceId"] = json!("src");
    for id in [Value::Null, json!("other"), json!("src")] {
        r["items"][0]["sourceId"] = id.clone();
        let p = preview(&r);
        assert_eq!(p["matchedCount"], i32::from(id == "src"));
        if id != "src" {
            blocked(&p, "unrecognized_samples_present:1");
        }
    }
    r["intent"]["mikanBangumiId"] = json!(17);
    r["intent"]["subgroupId"] = json!(4);
    for query in [
        "",
        "?bangumiId=17",
        "?bangumiId=17&subgroupid=2",
        "?bangumiId=18&subgroupid=4",
        "?bangumiId=17&bangumiId=17&subgroupid=4",
    ] {
        r["intent"]["feedUrl"] = json!(format!("{FEED}{query}"));
        assert_eq!(compile(&r).unwrap_err().0, "feed_identity_mismatch");
    }
    r["intent"]["feedUrl"] = json!("");
    r["snapshotFeedUrl"] = json!("https://mikanani.me/RSS/Bangumi?bangumiId=17&subgroupid=4");
    let out = result(&r);
    assert_eq!(
        out["compiled"]["sourceBinding"]["feedUrl"],
        r["snapshotFeedUrl"]
    );
    assert_eq!(out["preview"]["matchedCount"], 1);
    assert!(out["compiled"]["enabledRuleDef"].get("sourceId").is_none());
}

#[test]
fn invalid_urls_and_paths_never_reach_a_template() {
    let mut r = one();
    for url in [
        "file:///fake",
        "https://user:secret@example.invalid/",
        "https://bad.invalid:65536/",
        "https://bad.invalid:0/",
        "https://bad.invalid:abc/",
        "http://bad.invalid:/",
        "https://bad.invalid/x#fragment",
        "https://bad.invalid/x?token=secret",
        "http://[wrong]/feed",
        "https://bad..invalid/x",
    ] {
        r["intent"]["feedUrl"] = json!(url);
        assert!(compile(&r).is_err(), "{url}");
    }
    r["intent"]["feedUrl"] = json!(FEED);
    for path in [
        "X:/Demo2/Stars",
        "X:/Demo/../Stars",
        "X:/Demo/CON.mkv",
        "X:/Demo",
        "X:/Demo/Stars.",
        "X:Stars",
        "//other/Stars",
    ] {
        r["intent"]["savePath"] = json!(path);
        assert!(compile(&r).is_err(), "{path}");
    }
}

fn pair() -> (Value, Value) {
    let mut a = request(&["Stars [01].mkv", "Sea [02].mkv"]);
    a["items"][0]["showId"] = json!("a");
    a["items"][1]["showId"] = json!("b");
    let mut b = a.clone();
    b["intent"]["folder"] = json!("Sea");
    b["intent"]["showId"] = json!("b");
    b["intent"]["romajiTitle"] = json!("Sea");
    (a, b)
}

#[test]
fn shared_feeds_require_identity_and_evaluate_filter_gaps_across_shows() {
    let (mut a, mut b) = pair();
    let outputs = batch(&[&b, &a]).unwrap();
    assert_eq!(outputs, batch(&[&a, &b]).unwrap());
    for (idx, v) in outputs.as_array().unwrap().iter().enumerate() {
        assert_eq!(v["canExecute"], false);
        let p = &v["preview"];
        assert_eq!(p["sharedFeed"], true);
        assert_eq!(p["foreignSourceCount"], 1);
        assert_eq!(p["matchedCount"], 1);
        assert_eq!(p["episodeWinners"][0]["episode"], idx + 1);
        blocked(p, "qb_filter_intent_mismatch:1");
    }
    a["intent"]["mustContain"] = json!("Stars");
    b["intent"]["mustContain"] = json!("Sea");
    for v in batch(&[&a, &b]).unwrap().as_array().unwrap() {
        assert_eq!(v["preview"]["enableChecksPass"], true);
    }
    for r in [&mut a, &mut b] {
        for item in r["items"].as_array_mut().unwrap() {
            item["showId"] = Value::Null;
        }
    }
    for v in batch(&[&a, &b]).unwrap().as_array().unwrap() {
        assert_eq!(v["preview"]["matchedCount"], 0);
        blocked(&v["preview"], "unrecognized_samples_present:2");
    }
    a["existingRules"] =
        json!([{"showId":"b","ruleName":"Sea","ruleDef":{"affectedFeeds":[FEED]}}]);
    assert_eq!(preview(&a)["matchedCount"], 0);
}

#[test]
fn equivalent_feed_bindings_cannot_bypass_shared_feed_checks() {
    let a = one();
    let mut b = one();
    let alt = "https://FEEDS.example.invalid:443/series";
    b["intent"]["showId"] = json!("b");
    b["intent"]["folder"] = json!("Sea");
    b["intent"]["feedUrl"] = json!(alt);
    b["snapshotFeedUrl"] = Value::Null;
    b["items"][0]["feedUrl"] = json!(alt);
    let out = batch(&[&a, &b]).unwrap();
    assert_eq!(
        out[0]["compiled"]["snapshotHash"],
        out[1]["compiled"]["snapshotHash"]
    );
    for v in out.as_array().unwrap() {
        let p = &v["preview"];
        assert_eq!(p["sharedFeed"], true);
        assert_eq!(p["matchedCount"], 0);
        assert_eq!(p["rows"][0]["reasonCode"], "shared_feed_show_unknown");
    }
    b["items"][0]["feedUrl"] = json!("https://feeds.example.invalid/SERIES");
    assert_eq!(result(&b)["status"], "unknown");
}

#[test]
fn other_batch_members_can_block_a_contradictory_inventory_or_history() {
    let (mut a, mut b) = pair();
    a["intent"]["mustContain"] = json!("Stars");
    a["idempotencyKey"] = json!("operation");
    a["priorOperations"] = json!([]);
    assert_eq!(preview(&a)["enableChecksPass"], true);
    b["existingRules"] = json!([{"showId":"other","ruleName":"STARS","ruleDef":{}}]);
    b["priorOperations"] =
        json!([{"idempotencyKey":"operation","requestHash":"old","status":"failed"}]);
    let out = batch(&[&b, &a]).unwrap();
    blocked(&out[0]["preview"], "inconsistent_rule_inventory");
    blocked(&out[0]["preview"], "inconsistent_operation_history");
    assert_eq!(out[0]["idempotency"]["state"], "needs_verification");
    assert_eq!(out[0]["idempotency"]["replaySafe"], false);
}

#[test]
fn conflicting_batches_do_not_silently_merge() {
    let (mut a, mut b) = pair();
    assert_eq!(
        batch(&[&a, &a]).unwrap_err().0,
        "duplicate_subscription_identity"
    );
    b["intent"]["folder"] = json!("STARS");
    b["items"][0]["title"] = json!("Sea [05].mkv");
    for v in batch(&[&a, &b]).unwrap().as_array().unwrap() {
        blocked(&v["preview"], "inconsistent_feed_snapshots");
        blocked(&v["preview"], "batch_rule_name_collision");
    }
    a["idempotencyKey"] = json!("operation");
    b["idempotencyKey"] = json!("operation");
    assert_eq!(
        batch(&[&a, &b]).unwrap_err().0,
        "duplicate_batch_idempotency_key"
    );
}

fn existing(r: &Value) -> Value {
    json!({"showId":"a","ruleName":"Stars","ruleDef":result(r)["compiled"]["enabledRuleDef"]})
}

#[test]
fn unknown_inventory_and_same_name_never_allow_takeover() {
    let mut r = one();
    let rule = existing(&r);
    r["existingRules"] = Value::Null;
    blocked(&preview(&r), "existing_rules_unknown");
    r["existingRules"] = json!([rule]);
    assert_eq!(result(&r)["status"], "unchanged");
    blocked(&preview(&r), "same_name_rule_already_exists");
    r["existingRules"][0]["ruleDef"]["torrentParams"]["category"] = json!("secret-category");
    r["existingRules"][0]["ruleDef"]["private"] = json!("do-not-copy");
    r["existingRules"][0]["ruleDef"]["enabled"] = json!(false);
    let out = result(&r);
    assert_eq!(out["existing"]["state"], "changed");
    assert_eq!(
        out["existing"]["changedFields"],
        json!(["enabled", "torrentParams.category", "<extra>"])
    );
    assert!(
        !out.to_string().contains("do-not-copy") && !out.to_string().contains("secret-category")
    );
    r["existingRules"][0]["ruleName"] = json!("stars");
    blocked(&preview(&r), "rule_name_collision");
    r["existingRules"] = json!([rule, rule]);
    assert_eq!(compile(&r).unwrap_err().0, "ambiguous_rule_inventory");
}

#[test]
fn successful_history_needs_matching_evidence_to_return_a_previous_result() {
    let mut r = one();
    let rule = existing(&r);
    r["idempotencyKey"] = json!("operation");
    blocked(&preview(&r), "operation_history_unknown");
    r["priorOperations"] = json!([]);
    let first = result(&r);
    assert_eq!(first["idempotency"]["state"], "new");
    let op = json!({"idempotencyKey":"operation","requestHash":first["idempotency"]["currentRequestHash"],"status":"succeeded"});
    r["priorOperations"] = json!([op]);
    for inventory in [
        Value::Null,
        json!([]),
        json!([{"showId":"other","ruleName":"Stars","ruleDef":{}}]),
        json!([{"showId":"a","ruleName":"Stars","ruleDef":{}}]),
    ] {
        r["existingRules"] = inventory;
        let v = result(&r);
        assert_eq!(v["idempotency"]["replaySafe"], false);
        assert_eq!(v["status"], "blocked");
    }
    r["existingRules"] = json!([rule]);
    let v = result(&r);
    assert_eq!(v["idempotency"]["replaySafe"], true);
    assert_eq!(v["status"], "replay");
    blocked(&v["preview"], "return_previous_result_only");
    r["priorOperations"][0]["status"] = json!("failed");
    blocked(&preview(&r), "previous_operation_not_replay_safe");
    r["priorOperations"] = json!([op, op]);
    assert_eq!(compile(&r).unwrap_err().0, "ambiguous_operation_history");
}

#[test]
fn changed_payload_cannot_reuse_history() {
    let mut r = one();
    r["idempotencyKey"] = json!("key");
    let h = result(&r)["idempotency"]["currentRequestHash"].clone();
    r["priorOperations"] = json!([{"idempotencyKey":"key","requestHash":h,"status":"completed"}]);
    for (field, value) in [
        ("/intent/enabled", json!(false)),
        ("/items/0/title", json!("Stars [02].mkv")),
        ("/intent/showId", json!("b")),
        ("/intent/season", json!(2)),
        ("/ownedEpisodes", json!([1])),
        ("/snapshotFresh", json!(false)),
    ] {
        let mut changed = r.clone();
        *changed.pointer_mut(field).unwrap() = value;
        blocked(
            &preview(&changed),
            "idempotency_key_reused_with_different_payload",
        );
    }
    for (k, v) in [
        ("context", json!({"episodeOffset":1})),
        ("spec", json!({"resolution":"1080"})),
        ("contextRevision", json!("v2")),
    ] {
        let mut changed = r.clone();
        changed["intent"][k] = v;
        blocked(
            &preview(&changed),
            "idempotency_key_reused_with_different_payload",
        );
    }
}

#[test]
fn limits_apply_before_deduplication_and_across_shows() {
    let mut r = one();
    let item = r["items"][0].clone();
    r["items"] = json!(vec![&item; 512]);
    assert_eq!(preview(&r)["matchedCount"], 1);
    assert_eq!(
        batch(&[&r, &one()]).unwrap_err().0,
        "subscription_batch_size"
    );
    r["items"] = json!(vec![&item; 513]);
    assert_eq!(compile(&r).unwrap_err().0, "subscription_batch_size");
    let mut r = one();
    r["items"][0]["title"] = json!("a".repeat(4096));
    assert!(compile(&r).is_ok());
    r["items"][0]["title"] = json!("番".repeat(1366));
    assert_eq!(compile(&r).unwrap_err().0, "name_too_long");
}

#[test]
fn jsonl_rejects_write_attempts_and_recovers_without_echoing_secrets() {
    let mut bad = one();
    bad["requestedWrite"] = json!(true);
    let mut url = one();
    url["intent"]["feedUrl"] = json!("https://example.invalid/f?token=fake-private");
    let requests = [
        json!({"subscription":bad}),
        json!({"execute":{}}),
        json!({"subscription":one(),"extra":true}),
        json!({"subscription":url}),
        json!({"subscription":one()}),
        json!({"subscriptions":{"requests":[one()]}}),
    ];
    let mut p = Command::new(env!("CARGO_BIN_EXE_anime-preview"))
        .arg("--jsonl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = p.stdin.take().unwrap();
    for req in requests {
        writeln!(input, "{req}").unwrap();
    }
    drop(input);
    let output = p.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let raw = String::from_utf8(output.stdout).unwrap();
    assert!(!raw.contains("fake-private"));
    let rows: Vec<Value> = raw
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|v| v["previewOnly"] == true));
    assert!(rows[..4].iter().all(|v| v["ok"] == false));
    assert_eq!(rows[4]["data"]["canExecute"], false);
    assert_eq!(rows[4]["data"], rows[5]["data"]["results"][0]);
}
