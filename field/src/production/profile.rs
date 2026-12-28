//! Only the installed, pinned generation may acquire a writer. Probe mode has
//! no write path. The manifest and both configs stay pinned across each call.
use super::*;
use crate::ownership::Lease;
const LEGACY: &str = r"E:\AnimeConsole-AC01\data";
const VAULT: &str = r"E:\AnimeConsole-AC02\recovery";
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Binding {
    schema: u32,
    generation: String,
    mode: String,
    release: String,
    config_sha256: String,
    legacy_sha256: String,
    service_sha256: String,
    desktop_sha256: String,
}

pub(super) struct Session {
    pub db: Db,
    pub cfg: Config,
    pub data: PathBuf,
    pub vault: PathBuf,
    pub active: bool,
    pub release: String,
    pub write: bool,
    _locks: Vec<Lease>,
    _pins: Vec<File>,
}
fn authorized(b: &Binding, old: &Json, live: &Json) -> R<()> {
    require(
        b.schema == 1
            && matches!(b.mode.as_str(), "probe" | "active")
            && valid_hex(&b.generation, 32)
            && normal(&b.release)
            && b.release.starts_with("ac02-"),
        "binding",
    )?;
    require(
        live["readOnly"] == false
            && live["offline"] == false
            && live["fillMissingMetadataOnly"] == true
            && live["scheduleMode"] == "windows_task",
        "policy",
    )?;
    if b.mode == "active" {
        require(
            old["readOnly"] == true && old["offline"] == true && old["globalReadOnly"] == true,
            "legacy_active",
        )?;
    }
    for k in [
        "libraryRoot",
        "downloadsRoot",
        "credentials",
        "qbUrl",
        "jellyfinUrl",
        "jellyfinUserId",
        "jellyfinLibraryIds",
    ] {
        require(!live[k].is_null() && old[k] == live[k], "binding_drift")?;
    }
    Ok(())
}
impl Session {
    #[cfg(test)]
    pub fn fixture(cfg: Config, data: PathBuf, vault: PathBuf) -> R<Self> {
        let db = Db::open(&data.join("state.db"), true)?;
        Ok(Self {
            db,
            cfg,
            data,
            vault,
            active: true,
            release: "ac02-fixture".into(),
            write: true,
            _locks: vec![],
            _pins: vec![],
        })
    }
    pub fn open(write: bool) -> R<Self> {
        let home = crate::home()?;
        let mut guards = pins(&home)?;
        let (manifest, raw) = private_bytes(&home.join("production.json"))?;
        guards.push(manifest);
        let b: Binding = serde_json::from_slice(&raw)?;
        require(
            valid_hex(&b.generation, 32) && normal(&b.release),
            "binding",
        )?;
        let active = b.mode == "active";
        require(!write || active, "read_only")?;
        let data = home.join("production").join(&b.generation).join("data");
        let legacy = Path::new(LEGACY);
        guards.extend(pins(&data)?);
        guards.extend(pins(legacy)?);
        let (new_file, raw) = private_bytes(&data.join("config.json"))?;
        let (old_file, old) = private_bytes(&legacy.join("config.json"))?;
        guards.extend([new_file, old_file]);
        require(
            hash(&raw) == b.config_sha256 && hash(&old) == b.legacy_sha256,
            "binding_drift",
        )?;
        authorized(
            &b,
            &serde_json::from_slice(&old)?,
            &serde_json::from_slice(&raw)?,
        )?;
        let cfg = crate::site_read::read_config(&data).map_err(|_| Fault("config"))?;
        let vault = Path::new(VAULT).join(&b.generation);
        let mut locks = Vec::new();
        if write {
            let exe = std::env::current_exe()?;
            let dir = home.join("versions").join(&b.release);
            guards.extend(pins(&dir)?);
            let expected = if exe == dir.join("anime-service.exe") {
                &b.service_sha256
            } else if exe == dir.join("anime-console.exe") {
                &b.desktop_sha256
            } else {
                return Err(Fault("wrong_installation"));
            };
            require(file_hash(&exe)? == *expected, "binary_drift")?;
            for p in [&cfg.downloads_root, &cfg.library_root, &vault] {
                guards.extend(pins(p)?);
            }
            let media = [cfg.downloads_root.as_path(), cfg.library_root.as_path()];
            require(
                !media[0].starts_with(media[1])
                    && !media[1].starts_with(media[0])
                    && media
                        .iter()
                        .all(|p| !vault.starts_with(p) && !p.starts_with(&vault)),
                "overlap",
            )?;
            // P5's scheduler and media mutexes are session-local. The two exclusive
            // byte locks below are enforced by NTFS, also across Windows sessions.
            locks.push(Lease::try_take(legacy, &media, Some(legacy), true)?.ok_or(Fault("busy"))?);
            locks.push(Lease::try_take(&data, &[], Some(&data), true)?.ok_or(Fault("busy"))?);
        }
        let db = Db::open(&data.join("state.db"), write)?;
        require(
            db.one("SELECT generation FROM ac02_profile WHERE id=1", &[])?
                .s(0)?
                == b.generation,
            "generation",
        )?;
        Ok(Self {
            db,
            cfg,
            data,
            vault,
            active,
            release: b.release,
            write,
            _locks: locks,
            _pins: guards,
        })
    }
    pub fn external(&self) -> R<()> {
        require(self.active && self.write && !self.db.paused()?, "paused")
    }
}
