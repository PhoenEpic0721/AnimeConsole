//! Bounded Windows-native requests with no proxies, redirects or implicit authentication.
#![allow(unsafe_code)]
use std::{
    ffi::c_void,
    ptr::null,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, &'static str> {
        if raw.is_null() {
            Err("unable to open WinHTTP handle")
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one non-null WinHTTP handle.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(crate) fn bangumi_episodes(subject: u64, offset: usize) -> Result<Vec<u8>, &'static str> {
    get(
        "api.bgm.tv",
        443,
        true,
        &format!("/v0/episodes?subject_id={subject}&type=0&limit=100&offset={offset}"),
        None,
        2 * 1024 * 1024,
    )
}

pub(super) fn get(
    host: &str,
    port: u16,
    tls: bool,
    path: &str,
    auth: Option<&str>,
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    exchange(host, port, tls, path, auth, limit, Verb::Get)
}

enum Verb {
    Get,
    #[cfg(feature = "production")]
    Post {
        payload: Vec<u8>,
        status: u32,
    },
    #[cfg(feature = "nfo-lab")]
    FixturePost,
}

#[cfg(feature = "production")]
pub(super) fn post(
    origin: (&str, u16, bool),
    path: &str,
    headers: &str,
    payload: Vec<u8>,
    status: u32,
) -> Result<Vec<u8>, &'static str> {
    if payload.len() > 256 * 1024 || path.contains(['\r', '\n', '\0']) {
        return Err("invalid request");
    }
    exchange(
        origin.0,
        origin.1,
        origin.2,
        path,
        Some(headers),
        1024 * 1024,
        Verb::Post { payload, status },
    )
}

/// A lab POST can only reach a listener held by this process. It never uses
/// the service configuration or credentials of the desktop application.
#[cfg(feature = "nfo-lab")]
pub(super) fn fixture_post(
    listener: &std::net::TcpListener,
    path: &str,
) -> Result<(), &'static str> {
    let addr = listener
        .local_addr()
        .map_err(|_| "lab listener unavailable")?;
    if addr.ip() != std::net::Ipv4Addr::LOCALHOST {
        return Err("expected owned loopback listener");
    }
    exchange(
        "127.0.0.1",
        addr.port(),
        false,
        path,
        None,
        0,
        Verb::FixturePost,
    )
    .map(drop)
}

fn exchange(
    host: &str,
    port: u16,
    tls: bool,
    path: &str,
    auth: Option<&str>,
    limit: usize,
    verb: Verb,
) -> Result<Vec<u8>, &'static str> {
    let agent = wide("AnimeConsole/0.2.0 (Windows; local anime library manager)");
    // Large public episode lists may need more than 10s for the first byte.
    // Local services and all mutations keep the shorter timeout.
    let public_episodes = host == "api.bgm.tv" && path.starts_with("/v0/episodes");
    let host = wide(host);
    let path = wide(path);
    let (method, expected, payload): (_, _, Vec<u8>) = match verb {
        Verb::Get => (wide("GET"), 200, vec![]),
        #[cfg(feature = "production")]
        Verb::Post { payload, status } => (wide("POST"), status, payload),
        #[cfg(feature = "nfo-lab")]
        Verb::FixturePost => (wide("POST"), 204, vec![]),
    };
    let mut headers = wide(&format!(
        "Accept: application/json\r\n{}",
        auth.unwrap_or_default()
    ));
    let disabled =
        WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
    let deadline = Instant::now() + Duration::from_secs(30);

    // SAFETY: synchronous WinHTTP with live, null-terminated UTF-16 strings, bounded
    // output buffers, and unique handles dropped in reverse ownership order.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(
            session.0,
            5_000,
            5_000,
            5_000,
            if public_episodes { 20_000 } else { 5_000 },
        ) == 0
        {
            return Err("unable to configure WinHTTP timeouts");
        }
        let connection = Handle::new(WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            method.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            if tls { WINHTTP_FLAG_SECURE } else { 0 },
        ))?;
        if WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&raw const disabled).cast(),
            4,
        ) == 0
        {
            return Err("unable to restrict WinHTTP request");
        }
        let sent = WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            (headers.len() - 1) as u32,
            if payload.is_empty() {
                null()
            } else {
                payload.as_ptr().cast()
            },
            payload.len() as u32,
            payload.len() as u32,
            0,
        );
        headers.fill(0);
        if sent == 0 || WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return Err("HTTP request failed");
        }
        let mut status = 0u32;
        let mut size = 4u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &mut size,
            null_mut(),
        ) == 0
            || status != expected
        {
            return Err("unexpected service response status");
        }
        let mut body = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let mut length = 0u32;
            if Instant::now() >= deadline
                || WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut length,
                ) == 0
            {
                return Err("unable to read service response");
            }
            if length == 0 {
                return Ok(body);
            }
            if body.len() + length as usize > limit {
                return Err("service response exceeds size limit");
            }
            body.extend_from_slice(&chunk[..length as usize]);
        }
    }
}
