use super::*;
fn fixture() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local")
        .join(format!(
            "field-test-{}-{:?}.db",
            std::process::id(),
            std::thread::current().id()
        ));
    fs::File::create_new(&path).unwrap();
    let d = Connection::open(&path, true).unwrap();
    for sql in [
        "PRAGMA user_version=2",
        "CREATE TABLE shows AS SELECT 'opaque' show_id,'星港' folder,2 season,0 episode_offset,49 cumulative_start,1 enabled,'active' lifecycle,'Star Port' romaji_title,1 source_order",
        "CREATE TABLE subscriptions AS SELECT 'opaque' show_id,1 enabled,'test' subgroup,'enabled' status,1 subscription_id",
        "CREATE TABLE placements AS SELECT 'opaque' show_id,2 season,5 number,'main' kind,'hidden-source' current_source_id,'file-01' file_id,'vol' volume_serial,'linked' link_state,0 conflict,'indexed' index_state,'pending' nfo_state",
        "CREATE TABLE releases AS SELECT show_id,season,number,kind,current_source_id source_id,file_id,volume_serial,'private/星港 S02E05.mkv' relative_path,'qb' source_kind,'seeding' availability FROM placements",
        "CREATE TABLE episodes AS SELECT * FROM placements",
        "CREATE TABLE episode_sources AS SELECT *,current_source_id source_id,'winner' relation FROM placements",
        "CREATE TABLE metadata(show_id,season,number,kind,target_type,state)",
        "CREATE TABLE runs AS SELECT '0.1.0+p0222e03f4aa6b55' build_id,'failed' status,'2026-12-26T03:00:00+00:00' ended_at,'metadata_ambiguous' error_category,0 is_dry_run,'scheduled' trigger_kind",
        "CREATE TABLE operations(status,ended_at,created_at,operation_id,plan_id)",
        "INSERT INTO operations VALUES ('partial',NULL,'2026-12-26T03:00:00+00:00','op','plan')",
        "ALTER TABLE runs ADD COLUMN counts_json TEXT DEFAULT '{\"operationId\":\"op\"}'",
        "CREATE TABLE plans(plan_id,plan_kind,impact_json)",
        "INSERT INTO plans VALUES ('plan','sync','{\"decisions\":[{\"season\":2,\"number\":5,\"kind\":\"main\",\"showId\":\"opaque\",\"action\":\"keep_current\",\"sourceId\":\"hidden-source\",\"previousSourceId\":\"hidden-source\",\"candidates\":[{\"sourceId\":\"hidden-source\"}]}],\"actions\":[]}')",
        "ALTER TABLE shows ADD COLUMN spec_json TEXT DEFAULT '{}'",
    ] {
        d.exec(sql, &[]).unwrap()
    }
    path
}
fn change(p: &Path, sql: &str) {
    Connection::open(p, true).unwrap().exec(sql, &[]).unwrap()
}
#[test]
fn projection_is_read_only_and_redacted() {
    let p = fixture();
    let before = fs::read(&p).unwrap();
    let c = project(&p).unwrap();
    assert_eq!(c.recent_partial, 1);
    assert_eq!(c.comparison.matched, 1);
    assert_eq!(
        (
            c.shows.len(),
            c.subscriptions,
            c.placements,
            c.conflicts,
            c.unresolved,
            c.pending,
            c.failures
        ),
        (1, 1, 1, 0, 0, 1, 1)
    );
    assert_eq!(before, fs::read(&p).unwrap());
    let json = serde_json::to_string(&c).unwrap();
    for k in ["hidden-source", "private/", "opaque", "file-01", ".mkv"] {
        assert!(!json.contains(k))
    }
    let dir = p.with_extension("records");
    let mut log = ledger::Observer::at(dir.clone()).unwrap();
    assert!(ledger::Observer::at(dir.clone()).is_err());
    assert_eq!(log.record(&c).unwrap().samples, 1);
    drop(log);
    let mut log = ledger::Observer::at(dir.clone()).unwrap();
    assert_eq!(log.record(&c).unwrap().samples, 1);
    drop(log);
    fs::write(dir.join("00000000.json"), b"{}").unwrap();
    assert!(ledger::Observer::at(dir).is_err());
}
#[test]
fn changed_source_and_filename_are_independent() {
    let p = fixture();
    change(&p, "UPDATE releases SET relative_path='星港 S02E06.mkv'");
    let c = project(&p).unwrap();
    assert_eq!((c.unresolved, c.conflicts), (1, 0));
    change(&p, "UPDATE releases SET file_id='new'");
    assert_eq!(project(&p).unwrap().conflicts, 1);
    change(
        &p,
        "INSERT INTO metadata VALUES ('opaque',2,5,'main','episode','clean')",
    );
    assert_eq!(project(&p).unwrap().pending, 0);
}
#[test]
fn foreign_and_missing_data_never_become_empty() {
    let p = fixture();
    change(&p, "UPDATE runs SET build_id='foreign'");
    assert!(matches!(project(&p), Err(Error::Foreign)));
    change(&p, "PRAGMA user_version=3");
    assert!(matches!(project(&p), Err(Error::Schema)));
    let q = p.with_extension("missing");
    assert!(project(&q).is_err());
    assert!(!q.exists())
}
#[test]
fn divergent_candidates_and_invalid_targets_are_not_matches() {
    let p = fixture();
    change(&p, "UPDATE shows SET romaji_title=''");
    assert_eq!(project(&p).unwrap().comparison.different, 1);
    change(&p, "UPDATE shows SET romaji_title='Star Port'");
    change(
        &p,
        "UPDATE plans SET impact_json=replace(impact_json,'hidden-source','alternative')",
    );
    assert_eq!(project(&p).unwrap().comparison.different, 1);
    change(&p, "UPDATE plans SET impact_json='{}'");
    assert!(project(&p).is_err());
}
#[test]
fn unmodeled_preferences_and_missing_references_are_unknown() {
    let p = fixture();
    change(&p, r#"UPDATE shows SET spec_json='{"codec":"h265"}'"#);
    assert_eq!(project(&p).unwrap().comparison.unknown, 1);
    change(&p, "UPDATE shows SET spec_json='{}'");
    change(
        &p,
        r#"UPDATE plans SET impact_json='{"decisions":[],"actions":[]}'"#,
    );
    assert_eq!(project(&p).unwrap().comparison.unknown, 1);
}
#[test]
fn duplicate_winner_is_conflict_and_orphan_is_rejected() {
    let p = fixture();
    change(
        &p,
        "INSERT INTO episode_sources SELECT * FROM episode_sources",
    );
    assert_eq!(project(&p).unwrap().conflicts, 1);
    change(&p, "UPDATE subscriptions SET show_id='elsewhere'");
    assert!(matches!(project(&p), Err(Error::Foreign)));
}
