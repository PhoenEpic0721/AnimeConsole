use super::*;
use crate::sqlite::Connection;
use std::fs;

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "ac02-catalog-{}-{:?}.db",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::File::create_new(&p).unwrap();
        let this = Self(p);
        let db = Connection::open(&this.0, true).unwrap();
        for sql in [
            "PRAGMA user_version=2",
            "PRAGMA application_id=0x41434f31",
            "CREATE TABLE runs AS SELECT 'scheduled' trigger_kind,0 is_dry_run,'terminal' ended_at,?1 build_id",
            "CREATE TABLE shows AS SELECT 'show' show_id,'Star Port' folder,42 bangumi_id,1 season,1 enabled,'active' lifecycle,2 revision",
            r"CREATE TABLE placements AS SELECT 'show' show_id,1 season,9 number,'main' kind,'src' current_source_id,'C:\Library\Star Port\E09.mkv' target_path,'00AC1F00' volume_serial,'00AC1F00:fea9' file_id,'linked' link_state,'indexed' index_state,'pending' nfo_state,0 conflict,CAST(NULL AS TEXT) nfo_managed_hash,3 revision",
            "CREATE TABLE episodes AS SELECT show_id,season,number,kind,'known' status FROM placements",
            "CREATE TABLE releases AS SELECT show_id,season,number,kind,'src' source_id,'0123456789abcdef0123456789abcdef01234567' torrent_hash,'batch/E09.mkv' relative_path,volume_serial,file_id,512 size_bytes,3 revision,'qb' source_kind,'parsed' parse_status,'completed' availability FROM placements",
            "CREATE TABLE episode_sources AS SELECT show_id,season,number,kind,'src' source_id,'winner' relation FROM placements",
            "CREATE TABLE metadata AS SELECT show_id,season,number,kind,'episode' target_type FROM placements WHERE 0",
        ] {
            if sql.contains("?1") {
                db.exec(sql, &[Text(BUILD.into())]).unwrap();
            } else {
                db.exec(sql, &[]).unwrap();
            }
        }
        this
    }

    fn update(&self, sql: &str) {
        Connection::open(&self.0, true)
            .unwrap()
            .exec(sql, &[])
            .unwrap();
    }

    fn read(&self) -> Result<Option<Claim>> {
        read_at(
            &self.0,
            Key {
                subject: 42,
                season: 1,
                episode: 9,
            },
        )
    }
}

#[test]
fn reads_only_the_current_linked_winner() {
    let f = Fixture::new();
    let claim = f.read().unwrap().unwrap();
    assert_eq!(claim.revisions, [2, 3, 3]);
    assert_eq!(
        claim.media,
        FileIdentity {
            volume: 0x00ac1f00,
            index: 0xfea9,
            bytes: 512
        }
    );
    assert_eq!(claim.relative, "batch/E09.mkv");
    assert_eq!(claim.target, Path::new(r"C:\Library\Star Port\E09.mkv"));
}

#[test]
fn ambiguous_or_noneligible_rows_do_not_authorize_a_claim() {
    for sql in [
        "INSERT INTO shows SELECT * FROM shows",
        "INSERT INTO episode_sources SELECT * FROM episode_sources",
        "UPDATE episode_sources SET source_id='other'",
        "UPDATE releases SET availability='downloading'",
        "UPDATE releases SET number=10",
        "UPDATE releases SET file_id='00AC1F00:9999'",
        "UPDATE releases SET parse_status='unparsed'",
        "UPDATE episodes SET status='conflict'",
        "UPDATE placements SET conflict=1",
        "UPDATE placements SET nfo_managed_hash='has_owner'",
        "UPDATE placements SET index_state='pending'",
        "INSERT INTO metadata SELECT show_id,season,number,kind,'episode' FROM placements",
    ] {
        let f = Fixture::new();
        f.update(sql);
        assert!(f.read().unwrap().is_none(), "{sql}");
    }
}

#[test]
fn rejects_foreign_schema_and_noncanonical_identities() {
    let f = Fixture::new();
    f.update("UPDATE releases SET relative_path='../E09.mkv'");
    assert!(matches!(f.read(), Err(Error::Corrupt)));
    f.update("PRAGMA application_id=0");
    assert!(matches!(f.read(), Err(Error::Schema)));
    for (serial, id) in [
        ("1234567A", "1234567a:abc"),
        ("1234567A", "1234567A:ABC"),
        ("1234567A", "1234567A:000aa"),
        ("00000000", "00000000:abc"),
    ] {
        assert!(file_identity(serial, id, 123).is_err());
    }
}
