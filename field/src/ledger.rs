//! Local-only, append-only observation records. No media names or raw IDs.
//! This measures catalog coverage, not action parity or authority to switch.
use super::*;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Sample {
    schema: u32,
    at: u64,
    latest: u64,
    successful: bool,
    pending: usize,
    conflicts: usize,
    unresolved: usize,
    planned_matches: usize,
    preserved: usize,
    decisions_pending: usize,
    untested: usize,
    has_actions: bool,
    rows: BTreeMap<String, String>,
    previous: String,
}
#[derive(Serialize, Debug, Default)]
pub struct Progress {
    pub samples: usize,
    pub continuous_seconds: u64,
    pub gaps: usize,
    pub changes: usize,
    pub additions: usize,
    pub missing: usize,
    pub last: u64,
    pub healthy_seconds: u64,
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
impl Sample {
    fn from(c: &Catalog, now: u64, previous: String) -> Result<Self> {
        let mut rows = BTreeMap::new();
        for s in &c.shows {
            for e in &s.episodes {
                let key = digest(format!("{}:{}:{}", s.id, s.season, e.number).as_bytes());
                if rows.insert(key, e.source.clone()).is_some() {
                    return Err(Error::Corrupt);
                }
            }
        }
        if rows.len() != c.placements {
            return Err(Error::Corrupt);
        }
        let latest = &c.runs[0];
        Ok(Self {
            schema: 1,
            at: now,
            latest: latest.at.try_into().map_err(|_| Error::InvalidInput)?,
            successful: latest.ok,
            pending: c.pending,
            conflicts: c.conflicts,
            unresolved: c.unresolved,
            planned_matches: c.comparison.matched,
            preserved: c.comparison.local_preserved,
            decisions_pending: c.comparison.different + c.comparison.unknown,
            untested: c.comparison.untested,
            has_actions: c.comparison.nonempty_actions,
            rows,
            previous,
        })
    }
    fn validate(&self, previous: &str) -> Result<()> {
        if self.schema != 1
            || self.at == 0
            || self.latest == 0
            || self.latest > self.at
            || self.previous != previous
            || self.rows.is_empty()
            || self.rows.len() > 50000
            || self.rows.iter().any(|(k, v)| !hex(k) || !hex(v))
            || [self.pending, self.conflicts, self.unresolved]
                .iter()
                .any(|v| *v > self.rows.len())
        {
            return Err(Error::Corrupt);
        }
        Ok(())
    }
    fn healthy(&self) -> bool {
        self.successful
            && self.at - self.latest <= 300
            && self.pending + self.conflicts + self.unresolved == 0
            && !self.has_actions
            && self.decisions_pending == 0
            && self.planned_matches.checked_add(self.preserved) == Some(self.rows.len())
    }
}
#[derive(Default)]
struct State {
    tip: String,
    prior: Option<Sample>,
    summary: Progress,
}
impl State {
    fn push(&mut self, data: &[u8]) -> Result<()> {
        let s: Sample = serde_json::from_slice(data).map_err(|_| Error::Corrupt)?;
        s.validate(&self.tip)?;
        let p = &mut self.summary;
        if let Some(old) = &self.prior {
            if s.at <= old.at || s.latest < old.latest {
                return Err(Error::Stale);
            }
            let gap = s.at - old.at;
            if gap > 300 || s.at - s.latest > 300 || old.at - old.latest > 300 {
                p.gaps += 1;
                p.continuous_seconds = 0;
                p.healthy_seconds = 0;
            } else {
                p.continuous_seconds += gap;
                if old.healthy() && s.healthy() {
                    p.healthy_seconds += gap
                } else {
                    p.healthy_seconds = 0
                }
            }
            for (k, v) in &s.rows {
                match old.rows.get(k) {
                    Some(prev) if prev != v => p.changes += 1,
                    None => p.additions += 1,
                    _ => {}
                }
            }
            p.missing += old.rows.keys().filter(|k| !s.rows.contains_key(*k)).count();
        }
        p.last = s.at;
        p.samples += 1;
        self.tip = digest(data);
        self.prior = Some(s);
        Ok(())
    }
}
pub struct Observer {
    state: State,
    dir: PathBuf,
    _guard: fs::File,
}
impl Observer {
    pub fn open() -> Result<Self> {
        Self::at(home()?.join("observations"))
    }
    pub(crate) fn at(dir: PathBuf) -> Result<Self> {
        if !dir.try_exists()? {
            fs::create_dir(&dir)?
        }
        check_path(&dir, true)?;
        let lock = dir.join("observer.lock");
        let guard = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(0x0020_0000)
            .open(&lock)?;
        if guard.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(Error::InvalidPath);
        }
        let mut state = State::default();
        let mut n = 0;
        for entry in fs::read_dir(&dir)? {
            let p = entry?.path();
            if p == lock {
                continue;
            }
            check_path(&p, false)?;
            if p.extension() != Some("json".as_ref()) || fs::metadata(&p)?.len() > 8 * 1024 * 1024 {
                return Err(Error::Corrupt);
            }
            n += 1;
        }
        for i in 0..n {
            state.push(&fs::read(dir.join(format!("{i:08}.json")))?)?;
        }
        Ok(Self {
            state,
            dir,
            _guard: guard,
        })
    }
    pub fn record(&mut self, c: &Catalog) -> Result<&Progress> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Stale)?
            .as_secs();
        let state = &mut self.state;
        if now < state.summary.last {
            return Err(Error::Stale);
        }
        if now - state.summary.last < 60 {
            return Ok(&state.summary);
        }
        let s = Sample::from(c, now, state.tip.clone())?;
        s.validate(&state.tip)?;
        if state.prior.as_ref().is_some_and(|p| s.latest < p.latest) {
            return Err(Error::Stale);
        }
        let data = serde_json::to_vec(&s).map_err(|_| Error::Corrupt)?;
        let path = self.dir.join(format!("{:08}.json", state.summary.samples));
        let mut f = fs::File::create_new(&path)?;
        f.write_all(&data)?;
        f.sync_all()?;
        drop(f);
        if fs::read(&path)? != data {
            return Err(Error::Corrupt);
        }
        state.push(&data)?;
        Ok(&state.summary)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn append(state: &mut State, t: u64, success: bool, id: &str) -> Result<()> {
        let s = Sample {
            schema: 1,
            at: t,
            latest: t,
            successful: success,
            pending: 0,
            conflicts: 0,
            unresolved: 0,
            planned_matches: 1,
            preserved: 0,
            decisions_pending: 0,
            untested: 0,
            has_actions: false,
            rows: BTreeMap::from([(digest(b"ep"), digest(id.as_bytes()))]),
            previous: state.tip.clone(),
        };
        state.push(&serde_json::to_vec(&s).unwrap())
    }
    #[test]
    fn gaps_failures_and_identity_changes_are_separate() {
        let mut s = State::default();
        append(&mut s, 100, true, "a").unwrap();
        append(&mut s, 200, true, "a").unwrap();
        assert_eq!(s.summary.healthy_seconds, 100);
        append(&mut s, 300, false, "b").unwrap();
        assert_eq!(s.summary.changes, 1);
        assert_eq!(s.summary.healthy_seconds, 0);
        assert_eq!(s.summary.continuous_seconds, 200);
        append(&mut s, 601, true, "b").unwrap();
        assert_eq!(s.summary.gaps, 1);
        assert_eq!(s.summary.continuous_seconds, 0);
        assert_eq!(append(&mut s, 600, true, "b"), Err(Error::Stale));
    }
    #[test]
    fn corrupt_chain_rejected() {
        let mut s = State::default();
        append(&mut s, 100, true, "a").unwrap();
        let data = serde_json::to_vec(s.prior.as_ref().unwrap()).unwrap();
        assert_eq!(s.push(&data), Err(Error::Corrupt));
        assert_eq!(s.summary.samples, 1);
    }
}
