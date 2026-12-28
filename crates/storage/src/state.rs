//! Only an observed shelf and its local write receipts, never download commands.
use crate::sqlite::{Connection, Value, Value::*};
use crate::{Error, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};

const APP_ID: i64 = 0x4143_3032; // AC02
pub const SCHEMA_VERSION: i64 = 2;
const EPISODES: &str = "CREATE TABLE episodes(\
show_id TEXT NOT NULL, season INTEGER NOT NULL CHECK(season>=0), \
number INTEGER NOT NULL CHECK(number>0), stable_key TEXT NOT NULL, \
revision INTEGER CHECK(revision>0), PRIMARY KEY(show_id,season,number)) STRICT";
const HEAD: &str = "CREATE TABLE head(\
singleton INTEGER PRIMARY KEY CHECK(singleton=1), \
generation INTEGER NOT NULL CHECK(generation>=0), digest TEXT NOT NULL) STRICT";
const OPERATIONS: &str = "CREATE TABLE operations(\
op_key TEXT PRIMARY KEY, request_hash TEXT NOT NULL, \
generation INTEGER NOT NULL UNIQUE CHECK(generation>0)) STRICT";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Episode {
    pub show_id: String,
    pub season: u32,
    pub number: u32,
    pub stable_key: String,
    pub revision: Option<u32>,
}

fn valid_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
}

impl Episode {
    fn valid(&self) -> bool {
        valid_text(&self.show_id, 256)
            && self.number != 0
            && self.revision != Some(0)
            && self
                .stable_key
                .split_once('|')
                .is_some_and(|(source, name)| {
                    valid_text(source, 256) && valid_text(name, 4096) && !name.contains('|')
                })
    }

    fn values(&self) -> [Value; 5] {
        [
            Text(self.show_id.clone()),
            Int(self.season.into()),
            Int(self.number.into()),
            Text(self.stable_key.clone()),
            self.revision.map_or(Null, |v| Int(v.into())),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Operation {
    pub key: String,
    pub request_hash: String,
    pub generation: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct State {
    pub generation: u32,
    pub episodes: Vec<Episode>,
    pub operations: Vec<Operation>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Applied(u32),
    Replayed(u32),
}

fn digest(data: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(data).expect("plain shelf fields always serialize");
    format!("{:x}", Sha256::digest(bytes))
}

impl State {
    pub fn digest(&self) -> String {
        digest(self)
    }
}

fn natural(value: i64) -> Result<u32> {
    value.try_into().map_err(|_| Error::Corrupt)
}

fn check_schema(db: &Connection, expected: i64) -> Result<()> {
    if db.scalar("PRAGMA application_id")? != Int(APP_ID) {
        return Err(Error::Foreign);
    }
    match db.scalar("PRAGMA user_version")? {
        Int(v) if v != expected => return Err(Error::Version(v)),
        Int(_) => {}
        _ => return Err(Error::Schema),
    }
    // The v1 fixture is our own schema. Never infer a version from table names.
    let mut schema = vec![vec![Text(EPISODES.into())]];
    if expected == SCHEMA_VERSION {
        schema.push(vec![Text(HEAD.into())]);
        schema.push(vec![Text(OPERATIONS.into())]);
    }
    if db.rows(
        "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name",
        &[],
    )? != schema
    {
        return Err(Error::Schema);
    }
    if db.scalar("PRAGMA integrity_check")? != Text("ok".into()) {
        return Err(Error::Corrupt);
    }
    Ok(())
}

fn episodes(db: &Connection) -> Result<Vec<Episode>> {
    let rows = db.rows(
        "SELECT show_id,season,number,stable_key,revision FROM episodes \
         ORDER BY show_id,season,number",
        &[],
    )?;
    rows.into_iter()
        .map(|row| {
            let [Text(show), Int(season), Int(number), Text(key), rev] = row.as_slice() else {
                return Err(Error::Corrupt);
            };
            let episode = Episode {
                show_id: show.clone(),
                season: natural(*season)?,
                number: natural(*number)?,
                stable_key: key.clone(),
                revision: match rev {
                    Int(n) => Some(natural(*n)?),
                    Null => None,
                    _ => return Err(Error::Corrupt),
                },
            };
            if !episode.valid() {
                return Err(Error::Corrupt);
            }
            Ok(episode)
        })
        .collect()
}

pub(crate) fn legacy(db: &Connection) -> Result<State> {
    check_schema(db, 1)?;
    Ok(State {
        episodes: episodes(db)?,
        ..State::default()
    })
}

pub(crate) fn load(db: &Connection) -> Result<State> {
    check_schema(db, SCHEMA_VERSION)?;
    let head = db.rows("SELECT generation,digest FROM head WHERE singleton=1", &[])?;
    let [row] = head.as_slice() else {
        return Err(Error::Corrupt);
    };
    let [Int(generation), Text(expected)] = row.as_slice() else {
        return Err(Error::Corrupt);
    };
    let mut state = State {
        generation: natural(*generation)?,
        episodes: episodes(db)?,
        operations: vec![],
    };
    for row in db.rows(
        "SELECT op_key,request_hash,generation FROM operations ORDER BY generation",
        &[],
    )? {
        let [Text(key), Text(hash), Int(seq)] = row.as_slice() else {
            return Err(Error::Corrupt);
        };
        if !valid_text(key, 256)
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            || *seq != state.operations.len() as i64 + 1
        {
            return Err(Error::Corrupt);
        }
        state.operations.push(Operation {
            key: key.clone(),
            request_hash: hash.clone(),
            generation: natural(*seq)?,
        });
    }
    if state.operations.len() != state.generation as usize || state.digest() != *expected {
        return Err(Error::Corrupt);
    }
    Ok(state)
}

pub(crate) fn create_v1(db: &Connection) -> Result<()> {
    db.exec(&format!("PRAGMA application_id={APP_ID}"), &[])?;
    db.exec(EPISODES, &[])?;
    db.exec("PRAGMA user_version=1", &[])
}

// Only called on a newly created database or a private copy. DDL and version
// marker commit together. Versions outside the exact v1 contract are rejected.
pub(crate) fn upgrade(db: &Connection) -> Result<()> {
    let before = legacy(db)?;
    db.exec(HEAD, &[])?;
    db.exec(OPERATIONS, &[])?;
    db.exec("INSERT INTO head VALUES(1,0,?)", &[Text(before.digest())])?;
    db.exec(&format!("PRAGMA user_version={SCHEMA_VERSION}"), &[])?;
    if load(db)? != before {
        return Err(Error::Corrupt);
    }
    Ok(())
}

pub(crate) fn record(
    db: &Connection,
    key: &str,
    expected: u32,
    episode: &Episode,
) -> Result<Outcome> {
    if !valid_text(key, 256) || !episode.valid() {
        return Err(Error::InvalidInput);
    }
    let mut state = load(db)?;
    let request_hash = digest(&("ac02-shelf-v2", expected, episode));
    if let Some(op) = state.operations.iter().find(|op| op.key == key) {
        return if op.request_hash == request_hash {
            Ok(Outcome::Replayed(op.generation))
        } else {
            Err(Error::KeyReused)
        };
    }
    if expected != state.generation {
        return Err(Error::Stale);
    }
    let generation = expected.checked_add(1).ok_or(Error::Overflow)?;
    db.exec(
        "INSERT INTO episodes VALUES(?,?,?,?,?) ON CONFLICT(show_id,season,number) \
             DO UPDATE SET stable_key=excluded.stable_key,revision=excluded.revision",
        &episode.values(),
    )?;
    db.exec(
        "INSERT INTO operations VALUES(?,?,?)",
        &[
            Text(key.into()),
            Text(request_hash.clone()),
            Int(generation.into()),
        ],
    )?;
    state.operations.push(Operation {
        key: key.into(),
        request_hash,
        generation,
    });
    // Compute the intended shelf independently of the upsert and compare
    // it with the complete DB before the transaction is allowed to commit.
    let key = (&episode.show_id, episode.season, episode.number);
    match state
        .episodes
        .binary_search_by(|e| (&e.show_id, e.season, e.number).cmp(&key))
    {
        Ok(index) => state.episodes[index] = episode.clone(),
        Err(index) => state.episodes.insert(index, episode.clone()),
    }
    state.generation = generation;
    db.exec(
        "UPDATE head SET generation=?,digest=? WHERE singleton=1 AND generation=?",
        &[
            Int(generation.into()),
            Text(state.digest()),
            Int(expected.into()),
        ],
    )?;
    if load(db)? != state {
        return Err(Error::Corrupt);
    }
    Ok(Outcome::Applied(generation))
}
