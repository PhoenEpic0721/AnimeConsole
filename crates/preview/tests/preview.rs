#![forbid(unsafe_code)]
use anime_domain as d;
use d::{Action, Context, Kind, NumberKind, PlanRequest, parse, plan, resolve};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn request(names: &[&str]) -> PlanRequest {
    serde_json::from_value(json!({"showId":"one","context":{"romajiTitle":"Clouds"},
       "candidates": names.iter().enumerate().map(|(i,name)|json!({"name":name,"sourceId":i.to_string()})).collect::<Vec<_>>()})).unwrap()
}
fn cli(input: &[u8]) -> (i32, Vec<Value>) {
    let mut process = Command::new(env!("CARGO_BIN_EXE_anime-preview"))
        .arg("--jsonl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    process.stdin.take().unwrap().write_all(input).unwrap();
    let result = process.wait_with_output().unwrap();
    let rows = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    (result.status.code().unwrap(), rows)
}
#[test]
fn double_numbers_ignore_cumulative_mapping() {
    let p = parse("【测试】星河【０５（５３）ｖ２】【简日内嵌】.mkv").unwrap();
    assert_eq!(
        (p.episode, p.total_episode, p.version, p.number_kind),
        (Some(5), Some(53), 2, NumberKind::Dual)
    );
    let mut ctx = Context {
        season: Some(0),
        episode_offset: 1,
        cumulative_start: Some(3),
        ..Default::default()
    };
    ctx.cumulative_map.insert(5, 20);
    let resolved = resolve(&p, &ctx, Some(1), None);
    assert_eq!(
        (resolved.season, resolved.number, resolved.basis),
        (0, Some(6), "dual")
    );
    assert_eq!(resolve(&p, &ctx, None, Some(8)).number, Some(8));
}
#[test]
fn part_and_explicit_map_take_precedence() {
    let p = parse("Title Season 3 Part 2 - 15.mkv").unwrap();
    let mut ctx = Context {
        part_start_episode: Some(13),
        cumulative_start: Some(10),
        ..Default::default()
    };
    assert_eq!(resolve(&p, &ctx, None, None).number, Some(3));
    ctx.cumulative_map.insert(15, 11);
    assert_eq!(resolve(&p, &ctx, None, None).number, Some(11));
}
#[test]
fn ambiguous_number_never_generates_a_target() {
    for name in [
        "A S01E12.5.mkv",
        "A EP12.5.mkv",
        "A - 12.5.mkv",
        "A S01E03-E05.mkv",
        "A S01E03-05.mkv",
        "A S01E03E04.mkv",
        "A S01E03 S02E03.mkv",
        "A [03] [04].mkv",
        "A [01-12Fin].mkv",
        "A [00].mkv",
    ] {
        let mut req = request(&[name]);
        req.context.episode_offset = 1;
        let batch = plan(&req).unwrap();
        assert!(batch.episodes.is_empty(), "{name}");
        assert_eq!(batch.unassigned[0].action, Action::Pending);
    }
}
#[test]
fn resolution_suffix_is_not_an_episode_range() {
    for name in [
        "A S01E03.1080p.mkv",
        "A S01E03 - 720P.mkv",
        "A S01E03 - 4K.mkv",
        "A S01E03 [2026].mkv",
    ] {
        let batch = plan(&request(&[name])).unwrap();
        assert_eq!(batch.episodes[0].number, 3, "{name}");
    }
}
#[test]
fn different_season_is_blocked_unless_explicit() {
    let mut req = request(&["A S00E105.mp4"]);
    req.context.season = Some(2);
    assert_eq!(
        plan(&req).unwrap().unassigned[0].reason_code,
        "season_mismatch"
    );
    req.context.allow_cross_season = true;
    assert_eq!(
        plan(&req).unwrap().episodes[0].target_name.as_deref(),
        Some("Clouds S00E105.mp4")
    );
}
#[test]
fn sidecars_specials_and_paths_are_not_sources() {
    let batch = plan(&request(&[
        "A S01E01.nfo",
        "A [02].ass",
        "A [03].jpg",
        "A SP02.mkv",
        "A - 05.avi.exe",
        "../Show [05].mkv",
        r"Z:\fake\A [03].mkv",
        "https://example.invalid/Title [01].mp4",
        "A S01E04.!qB",
    ]))
    .unwrap();
    assert!(batch.episodes.is_empty());
    assert_eq!(batch.unassigned.len(), 9);
    assert!(batch.unassigned.iter().all(|r| r.action == Action::Skip));
    assert_eq!(parse("A OVA03.mkv").unwrap().kind, Kind::Ova);
}
#[test]
fn deterministic_ranking_ignores_duplicates_and_scan_order() {
    let mut req = request(&[
        "A [02v1].mkv",
        "A [02v2] [1080p].mp4",
        "A [02v2] [AI2160p].mp4",
        "B [03].mkv",
    ]);
    let a = plan(&req).unwrap();
    assert!(
        a.episodes[0]
            .candidate_key
            .as_ref()
            .unwrap()
            .starts_with("1|")
    );
    let first = req.candidates.remove(0);
    req.candidates.reverse();
    req.candidates.push(first);
    req.candidates.push(d::Candidate::sample(
        "1".into(),
        "A [02v2] [1080p].mp4".into(),
    ));
    assert_eq!(
        serde_json::to_value(a).unwrap(),
        serde_json::to_value(plan(&req).unwrap()).unwrap()
    );
}
#[test]
fn duplicate_identity_with_incompatible_metadata_rejects_entire_request() {
    let mut req = request(&["A [03].mkv", "A [03].mkv", "A [04].mkv"]);
    req.candidates[1].source_id = "0".into();
    req.candidates[1].complete = false;
    assert_eq!(plan(&req).unwrap_err().0, "conflicting_source");
}
#[test]
fn current_shelf_is_not_downgraded_or_guessed() {
    let mut req = request(&["A [05v2].mkv"]);
    for (version, repack, code) in [
        (None, false, "keep_current_metadata_unknown"),
        (Some(3), false, "keep_current_higher_version"),
        (Some(2), true, "keep_current_repack_tie"),
        (Some(2), false, "keep_current_not_better"),
    ] {
        req.current=serde_json::from_value(json!([{"season":1,"number":5,"stableKey":"old","version":version,"repack":repack,"targetName":"Shelf S01E05.mkv"}])).unwrap();
        let result = plan(&req).unwrap();
        let ep = &result.episodes[0];
        assert_eq!((ep.action, ep.reason_code), (Action::KeepCurrent, code));
        assert_eq!(ep.target_name.as_deref(), Some("Shelf S01E05.mkv"));
    }
}
#[test]
fn replay_chosen_version_is_idempotent() {
    let mut req = request(&["Title [03v2].mkv", "Title [03v1].mp4"]);
    let result = plan(&req).unwrap();
    let winner = &result.episodes[0];
    req.current=serde_json::from_value(json!([{"season":1,"number":3,"stableKey":winner.candidate_key,"targetName":winner.target_name}])).unwrap();
    assert_eq!(
        plan(&req).unwrap().episodes[0].reason_code,
        "already_current"
    );
}
#[test]
fn incomplete_and_unselected_files_cannot_win() {
    let mut req = request(&["A [07v1].mp4", "A [07v2].mp4", "A [07v3].mp4"]);
    req.candidates[1].progress = Some(0.999);
    req.candidates[2].selected = false;
    let result = plan(&req).unwrap();
    let ep = &result.episodes[0];
    assert_eq!(ep.excluded.len(), 2);
    assert_eq!(ep.candidate_key.as_deref(), Some("0|A [07v1].mp4"));
}
#[test]
fn hard_spec_checks_reject_upscales() {
    let mut req = request(&["Show [01] [AI2160P].mkv"]);
    req.spec.resolution = Some("2160".into());
    assert_eq!(
        plan(&req).unwrap().episodes[0].excluded[0].reason_code,
        "spec_mismatch"
    );
}
#[test]
fn coverage_cannot_guess_beyond_visible_boundaries() {
    let mut req = d::CoverageRequest {
        titles: [
            "Show [04].mp4",
            "Show [04v2].mp4",
            "Show [06].mp4",
            "Show S01E12.5.mkv",
            "Show [07].nfo",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        season: None,
        possibly_truncated: true,
        expected_episodes: Some(7),
    };
    let report = d::coverage(&req).unwrap();
    assert_eq!(report.all_inner_gaps, [5]);
    assert_eq!(report.all_episodes, [4, 6]);
    assert_eq!(report.groups[0].versions[&4], 2);
    assert_eq!(report.groups[0].missing_from_expected, None);
    req.possibly_truncated = false;
    assert_eq!(
        d::coverage(&req).unwrap().groups[0]
            .missing_from_expected
            .as_deref(),
        Some([1, 2, 3, 5, 7].as_slice())
    );
}
#[test]
fn filters_deduplicate_and_reject_delimiters() {
    let mut f = d::Filters {
        extra: vec![" 繁日 ".into(), "繁日".into()],
        ..Default::default()
    };
    assert_eq!(d::exclusions(&f).unwrap().must_not_contain, "繁日");
    f.extra.push("A|B".into());
    assert!(d::exclusions(&f).is_err());
}
#[test]
fn cli_rejects_mutation_and_bad_requests_then_recovers() {
    let inputs=br#"{"execute":{}}
{"parse":{"name":"X","write":true}}
{"plan":{"showId":"test","context":{},"candidates":[{"sourceId":"x","name":"X [03].mkv","force":true}]}}
{"plan":{"showId":"test","context":{},"candidates":[],"current":[{"season":1,"number":1,"stableKey":"a"},{"season":1,"number":1,"stableKey":"b"}]}}
missing
{"parse":{"name":"S01E05.mkv"}}
"#;
    let (exit, rows) = cli(inputs);
    assert_eq!(exit, 2);
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|r| r["previewOnly"] == true));
    assert!(rows[..5].iter().all(|r| r["ok"] == false));
    assert_eq!(rows[5]["data"]["parsed"]["episode"], 5);
}
#[test]
fn oversize_record_does_not_swallow_next_input() {
    let mut data = vec![b'A'; 1024 * 1024 + 3];
    data.extend_from_slice(b"\n{\"filters\":{}}\n");
    let (exit, rows) = cli(&data);
    assert_eq!(exit, 2);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["error"], "line_too_long");
    assert_eq!(rows[1]["ok"], true);
}
#[test]
fn name_and_batch_limits_are_enforced() {
    assert_eq!(parse(&"a".repeat(4097)).unwrap_err().0, "name_too_long");
    assert!(plan(&request(&vec!["T [01].mkv"; 513])).is_err());
}
