use super::*;
fn fixture() -> (Ticket, Lab) {
    let t = prepare().unwrap();
    let l = Lab::at(&t.slot, false).unwrap();
    (t, l)
}
fn run(ticket: &Ticket, action: Action) -> Result<Outcome> {
    execute(ticket, action, true, Stop::Never)
}
#[test]
fn all_interruption_points_resume_without_clobber_or_new_aliases() {
    for stop in [Stop::AfterIntent, Stop::AfterVideo, Stop::AfterNfo] {
        let (t, l) = fixture();
        let source = inspect(&l.root.join(DOWNLOAD), BODY).unwrap();
        let hist = inspect(&l.root.join(ORIGINAL), BODY).unwrap();
        assert_ne!(source.0, hist.0);
        for a in SEQUENCE {
            assert_eq!(execute(&t, a, true, stop), Err(Error::Interrupted));
            assert_eq!(run(&t, a), Ok(Outcome::Committed));
            assert_eq!(run(&t, a), Ok(Outcome::Replayed));
            assert_eq!(
                inspect(&l.path(a.locations().1, VIDEO), BODY).unwrap(),
                (source.0, 2)
            );
            assert_eq!(inspect(&l.root.join(ORIGINAL), BODY).unwrap(), hist);
        }
        assert_eq!(run(&t, Action::Publish), Ok(Outcome::Replayed));
        assert!(!l.path("library", VIDEO).exists());
    }
}
#[test]
fn wrong_order_scope_time_and_confirmation_have_no_side_effects() {
    let (t, l) = fixture();
    assert_eq!(
        execute(&t, Action::Publish, false, Stop::Never),
        Err(Error::NotApproved)
    );
    for time in [0, u64::MAX] {
        assert_eq!(
            execute_at(&t, Action::Publish, true, Stop::Never, time),
            Err(Error::Expired)
        );
    }
    let mut bad = t.clone();
    bad.digest = prepare().unwrap().digest;
    assert_eq!(run(&bad, Action::Publish), Err(Error::Conflict));
    bad.slot = "..".repeat(24);
    assert_eq!(run(&bad, Action::Publish), Err(Error::Conflict));
    assert_eq!(run(&t, Action::Restore), Err(Error::Conflict));
    assert!(!l.root.join("step-0.json").exists());
    assert!(!l.path("library", VIDEO).exists());
}
#[test]
fn same_bytes_substituted_source_and_extra_alias_are_refused() {
    let (t, l) = fixture();
    let src = l.root.join(DOWNLOAD);
    fs::rename(&src, l.root.join("retained.sample")).unwrap();
    create(&src, BODY).unwrap();
    assert_eq!(run(&t, Action::Publish), Err(Error::Conflict));
    assert!(!l.root.join("step-0.json").exists());
    let (t, l) = fixture();
    fs::hard_link(l.root.join(DOWNLOAD), l.root.join("alias.sample")).unwrap();
    assert_eq!(run(&t, Action::Publish), Err(Error::Conflict));
}
#[test]
fn occupied_source_and_second_executor_do_not_advance() {
    let (t, l) = fixture();
    for name in [DOWNLOAD, "single.lock"] {
        let _held = File::options()
            .read(true)
            .share_mode(0)
            .open(l.root.join(name))
            .unwrap();
        assert!(run(&t, Action::Publish).is_err());
        assert!(!l.root.join("step-0.json").exists());
    }
    assert_eq!(run(&t, Action::Publish), Ok(Outcome::Committed));
}
#[test]
fn conflicting_nfo_and_independent_video_never_overwritten() {
    for (name, body) in [(INFO, NFO), (VIDEO, BODY)] {
        let (t, l) = fixture();
        let path = l.path("library", name);
        create(&path, body).unwrap();
        let before = inspect(&path, body).unwrap();
        assert_eq!(run(&t, Action::Publish), Err(Error::Conflict));
        assert_eq!(inspect(&path, body).unwrap(), before);
        assert!(!l.root.join("step-0.json").exists());
    }
}
#[test]
fn lost_record_or_partial_journal_does_not_trigger_repair() {
    let (t, l) = fixture();
    create(&l.root.join("step-0.json"), b"[").unwrap();
    assert_eq!(run(&t, Action::Publish), Err(Error::Conflict));
    let (t, l) = fixture();
    run(&t, Action::Publish).unwrap();
    fs::rename(l.root.join("step-0.json"), l.root.join("retained.json")).unwrap();
    assert_eq!(run(&t, Action::Retire), Err(Error::Conflict));
    assert!(l.path("library", VIDEO).exists());
}
#[test]
fn pending_recovery_cannot_move_an_unrelated_file() {
    let (t, l) = fixture();
    assert_eq!(
        execute(&t, Action::Publish, true, Stop::AfterVideo),
        Err(Error::Interrupted)
    );
    create(&l.path("library", INFO), b"external").unwrap();
    assert_eq!(run(&t, Action::Publish), Err(Error::Conflict));
    assert_eq!(l.read("library/Clouds S01E01.nfo").unwrap(), b"external");
    assert!(!l.root.join("step-1.json").exists());
}
