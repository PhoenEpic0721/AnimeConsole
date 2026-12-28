//! Internal verification only. No path parameters or externally supplied writes.
#![forbid(unsafe_code)]
use anime_storage::{Backup, Episode, Error, Outcome, SCHEMA_VERSION, Store, engine_version};
use serde_json::{Value, json};

fn sample(revision: u32) -> Episode {
    Episode {
        show_id: "north".into(),
        season: 1,
        number: 1,
        stable_key: format!("g|云间 [01v{revision}].mkv"),
        revision: Some(revision),
    }
}

fn migrate(id: &str) -> Result<Value, Error> {
    assert_eq!(Store::open(id).unwrap_err(), Error::Version(1));
    let store = Store::migrate_copy(id)?;
    let before = store.read()?;
    assert_eq!(
        store.record("observe-2", 0, &sample(2))?,
        Outcome::Applied(1)
    );
    let saved = store.read()?;
    let backup = store.backup()?;
    assert_eq!(
        store.record("observe-3", 1, &sample(3))?,
        Outcome::Applied(2)
    );
    assert_eq!(
        store.record("observe-2", 0, &sample(2))?,
        Outcome::Replayed(1)
    );
    assert_eq!(
        store.record("observe-2", 0, &sample(3)),
        Err(Error::KeyReused)
    );
    assert_eq!(store.record("stale", 1, &sample(2)), Err(Error::Stale));
    let current = Store::open(store.id())?.read()?;
    Ok(json!({
        "store":store.id(), "backup":backup.id,"backupSha256":backup.sha256,
        "migrated":before.digest(), "saved":saved.digest(), "current":current.digest(),
        "schemaVersion":SCHEMA_VERSION, "engineVersion":engine_version(),
    }))
}

fn restore(id: &str, hash: &str) -> Result<Value, Error> {
    let backup = Backup {
        id: id.into(),
        sha256: hash.into(),
    };
    let restored = Store::restore(&backup)?;
    assert_eq!(
        restored.record("observe-2", 0, &sample(2))?,
        Outcome::Replayed(1)
    );
    let read = Store::open(restored.id())?.read()?;
    Ok(json!({"restored":restored.id(),"digest":read.digest()}))
}

fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [op, id] if op == "migrate" => migrate(id)?,
        [op, id, hash] if op == "restore" => restore(id, hash)?,
        _ => return Err(Error::InvalidInput),
    };
    println!("{result}");
    Ok(())
}
