//! Local authenticated service requests. Only the production feature exposes
//! narrowly scoped mutations. Windows credential values never leave the adapter.
#![allow(unsafe_code)]
use crate::{ntfs, winhttp};
use serde::Deserialize;
use std::{
    io,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Security::Credentials::{
    CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
};

#[derive(Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Config {
    schema_version: u32,
    offline: bool,
    pub library_root: PathBuf,
    pub downloads_root: PathBuf,
    jellyfin_url: String,
    pub jellyfin_user_id: String,
    pub(crate) qb_url: String,
    pub jellyfin_library_ids: Vec<String>,
    credentials: References,
}

#[derive(Deserialize, Eq, PartialEq)]
struct References {
    qb: Reference,
    jellyfin: Reference,
}

#[derive(Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Reference {
    backend: String,
    target: String,
    account: String,
}

pub(super) fn read_config(data: &Path) -> io::Result<Config> {
    if !crate::nfo_write::valid_path(data) {
        return Err(io::Error::other("invalid configuration directory"));
    }
    let _dirs: Vec<_> = data
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(ntfs::pin_dir)
        .collect::<io::Result<_>>()?;
    let f = ntfs::open(&data.join("config.json"), false, 1)?;
    ntfs::require(
        ntfs::info(&f)?.1 == 1,
        "configuration file has multiple links",
    )?;
    let cfg: Config = serde_json::from_slice(&ntfs::read(&f)?)
        .map_err(|_| io::Error::other("invalid P5 configuration"))?;
    ntfs::require(
        cfg.schema_version == 1
            && !cfg.offline
            && valid_id(&cfg.jellyfin_user_id)
            && (1..=16).contains(&cfg.jellyfin_library_ids.len())
            && cfg.jellyfin_library_ids.iter().all(|id| valid_id(id))
            && cfg
                .jellyfin_library_ids
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == cfg.jellyfin_library_ids.len(),
        "unsupported P5 field configuration",
    )?;
    Ok(cfg)
}

pub(super) fn valid_id(s: &str) -> bool {
    matches!(s.len(), 32 | 36)
        && s.bytes().enumerate().all(|(i, b)| {
            if s.len() == 36 && matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn origin(url: &str) -> io::Result<(&str, u16, bool)> {
    let err = || io::Error::other("only local service origins are supported");
    let (scheme, host) = url.split_once("://").ok_or_else(err)?;
    let tls = match scheme {
        "https" => true,
        "http" => false,
        _ => return Err(err()),
    };
    let host = host.strip_suffix('/').unwrap_or(host);
    let (host, suffix) = ["127.0.0.1", "localhost", "[::1]"]
        .into_iter()
        .find_map(|h| host.strip_prefix(h).map(|s| (h, s)))
        .ok_or_else(err)?;
    let port = if suffix.is_empty() {
        if tls { 443 } else { 80 }
    } else {
        let s = suffix.strip_prefix(':').ok_or_else(err)?;
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        s.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(err)?
    };
    Ok((host, port, tls))
}

struct Credential(*mut CREDENTIALW);
impl Drop for Credential {
    fn drop(&mut self) {
        // SAFETY: one non-null pointer returned by CredReadW and owned by this guard.
        unsafe { CredFree(self.0.cast()) };
    }
}

fn secret(reference: &Reference) -> io::Result<String> {
    let valid = |s: &str| {
        (1..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'))
    };
    ntfs::require(
        reference.backend == "windows"
            && valid(&reference.account)
            && reference
                .target
                .strip_prefix("AnimeConsole/")
                .is_some_and(valid),
        "unsupported credential reference",
    )?;
    let target: Vec<_> = reference.target.encode_utf16().chain([0]).collect();
    let mut raw = std::ptr::null_mut();
    // SAFETY: the UTF-16 target is terminated and the out pointer is writable.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } == 0 || raw.is_null() {
        return Err(io::Error::other("service credential unavailable"));
    }
    let guard = Credential(raw);
    // SAFETY: CredReadW owns this record and its blob until CredFree.
    let c = unsafe { &*guard.0 };
    let n = c.CredentialBlobSize as usize;
    ntfs::require(
        !c.CredentialBlob.is_null() && (2..=1024).contains(&n) && n.is_multiple_of(2),
        "invalid service credential",
    )?;
    let raw = unsafe { std::slice::from_raw_parts(c.CredentialBlob, n) };
    let mut value = String::with_capacity(n / 2);
    for pair in raw.as_chunks::<2>().0 {
        ntfs::require(
            pair[1] == 0 && pair[0].is_ascii_graphic() && !matches!(pair[0], b'"' | b'\\' | b','),
            "invalid service credential",
        )?;
        value.push(char::from(pair[0]));
    }
    Ok(value)
}

impl Config {
    pub(super) fn get<T: serde::de::DeserializeOwned>(
        &self,
        qb: bool,
        path: &str,
    ) -> io::Result<T> {
        #[cfg(all(test, feature = "production"))]
        if self.offline {
            return crate::production::tests::get(qb, path);
        }
        let (url, reference) = if qb {
            (&self.qb_url, &self.credentials.qb)
        } else {
            (&self.jellyfin_url, &self.credentials.jellyfin)
        };
        let (host, port, tls) = origin(url)?;
        let token = secret(reference)?;
        let headers = if qb {
            format!("Authorization: Bearer {token}\r\n")
        } else {
            format!("Authorization: MediaBrowser Token=\"{token}\"\r\n")
        };
        let body = winhttp::get(host, port, tls, path, Some(&headers), 8 * 1024 * 1024)
            .map_err(io::Error::other)?;
        serde_json::from_slice(&body).map_err(|_| io::Error::other("invalid service response"))
    }

    pub fn qb_torrents<T: serde::de::DeserializeOwned>(&self, hash: &str) -> io::Result<T> {
        ntfs::require(valid_hash(hash), "invalid torrent hash")?;
        self.get(true, &format!("/api/v2/torrents/info?hashes={hash}"))
    }

    pub fn qb_files<T: serde::de::DeserializeOwned>(&self, hash: &str) -> io::Result<T> {
        ntfs::require(valid_hash(hash), "invalid torrent hash")?;
        self.get(true, &format!("/api/v2/torrents/files?hash={hash}"))
    }

    pub fn jellyfin_episodes<T: serde::de::DeserializeOwned>(
        &self,
        library: &str,
        start: usize,
    ) -> io::Result<T> {
        ntfs::require(
            self.jellyfin_library_ids.iter().any(|id| id == library) && start < 5_000,
            "invalid Jellyfin scope",
        )?;
        self.get(false, &format!("/Users/{}/Items?Recursive=true&IncludeItemTypes=Episode&Fields=Path&ParentId={library}&StartIndex={start}&Limit=100&EnableTotalRecordCount=true", self.jellyfin_user_id))
    }

    #[cfg(feature = "production")]
    pub(super) fn qb_post(&self, path: &str, payload: Vec<u8>) -> io::Result<()> {
        ntfs::require(
            matches!(
                path,
                "rss/setRule" | "rss/removeRule" | "rss/addFeed" | "torrents/delete"
            ),
            "unsupported action",
        )?;
        if path == "torrents/delete" {
            let candidate = std::str::from_utf8(&payload).unwrap_or_default();
            ntfs::require(
                candidate
                    .strip_prefix("hashes=")
                    .and_then(|v| v.strip_suffix("&deleteFiles=false"))
                    .is_some_and(valid_hash),
                "files must be retained",
            )?;
        }
        #[cfg(test)]
        if self.offline {
            return crate::production::tests::post(path, payload);
        }
        let token = secret(&self.credentials.qb)?;
        let headers = format!(
            "Authorization: Bearer {token}\r\nContent-Type: application/x-www-form-urlencoded\r\n"
        );
        let result = winhttp::post(
            origin(&self.qb_url)?,
            &format!("/api/v2/{path}"),
            &headers,
            payload,
            200,
        )
        .map_err(io::Error::other)?;
        ntfs::require(result.is_empty() || result == b"Ok.", "unexpected response")
    }

    #[cfg(feature = "production")]
    pub(super) fn notify_media(&self, path: &Path) -> io::Result<()> {
        ntfs::require(
            crate::nfo_write::valid_path(path)
                && path.parent().and_then(Path::parent) == Some(self.library_root.as_path()),
            "invalid media scope",
        )?;
        #[cfg(test)]
        if self.offline {
            return crate::production::tests::notify_media(path);
        }
        let token = secret(&self.credentials.jellyfin)?;
        let headers = format!(
            "Authorization: MediaBrowser Token=\"{token}\"\r\nContent-Type: application/json\r\n"
        );
        let payload = serde_json::to_vec(
            &serde_json::json!({"Updates":[{"Path":path,"UpdateType":"Created"}]}),
        )?;
        winhttp::post(
            origin(&self.jellyfin_url)?,
            "/Library/Media/Updated",
            &headers,
            payload,
            204,
        )
        .map(drop)
        .map_err(io::Error::other)
    }

    #[cfg(feature = "production")]
    pub(super) fn jellyfin_post(&self, item: &str, episode: bool) -> io::Result<()> {
        ntfs::require(valid_id(item), "unknown Jellyfin item")?;
        #[cfg(test)]
        if self.offline {
            return crate::production::tests::refresh(episode);
        }
        let token = secret(&self.credentials.jellyfin)?;
        let headers = format!("Authorization: MediaBrowser Token=\"{token}\"\r\n");
        let recursive = if episode { "false" } else { "true" };
        let path = format!(
            "/Items/{item}/Refresh?Recursive={recursive}&MetadataRefreshMode=Default&ImageRefreshMode=Default&ReplaceAllMetadata=false&ReplaceAllImages=false"
        );
        winhttp::post(origin(&self.jellyfin_url)?, &path, &headers, vec![], 204)
            .map(drop)
            .map_err(io::Error::other)
    }
}

fn valid_hash(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
#[test]
fn restricts_authenticated_requests_to_explicit_local_origins() {
    assert_eq!(
        origin("http://127.0.0.1:8080/").unwrap(),
        ("127.0.0.1", 8080, false)
    );
    assert_eq!(
        origin("https://localhost").unwrap(),
        ("localhost", 443, true)
    );
    for url in [
        "http://localhost.example/",
        "http://localhost:80@bad",
        "http://localhost/evil",
        "http://localhost?x",
        "http://localhost:0",
        "ftp://127.0.0.1",
        "http://192.168.1.2",
    ] {
        assert!(origin(url).is_err(), "{url}");
    }
}
