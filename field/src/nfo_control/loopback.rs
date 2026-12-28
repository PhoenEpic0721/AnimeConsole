//! One owned IPv4 loopback listener per exchange. The fake server uses the
//! actual HTTP request line and fixed synthetic responses, never a service URL.
use super::{
    fixture::{ITEM, Lab},
    single,
};
use crate::{
    ntfs::{absent, create, require},
    winhttp,
};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

fn served_state(lab: &Lab) -> io::Result<Vec<u8>> {
    let override_path = lab.root.join("override.json");
    if !absent(&override_path)? {
        return single(&override_path);
    }
    let mut filled = lab.mode == "matching";
    let mut mixed = false;
    let mut restoring = false;
    for (name, effect) in [("fill", true), ("restore", false)] {
        if absent(&lab.root.join(format!("{name}.http")))? {
            continue;
        }
        let delay = match lab.mode.as_str() {
            "lost" => 2,
            "queued" => 1,
            _ => 0,
        };
        let mut ready = true;
        for i in 0..delay {
            let seen = lab.root.join(format!("{name}.poll{i}"));
            if absent(&seen)? {
                create(&seen, b"queued")?;
                ready = false;
                break;
            }
        }
        if ready {
            filled = effect;
            restoring = !effect;
            mixed = match lab.mode.as_str() {
                "partial" | "partial-interrupt" => {
                    let first = lab.root.join(format!("{name}.partial"));
                    if absent(&first)? {
                        create(&first, b"one mixed response")?;
                        true
                    } else {
                        false
                    }
                }
                "fill-stuck" => effect,
                "restore-stuck" => !effect,
                _ => false,
            };
            if restoring && lab.mode == "restore-ignored" {
                filled = true;
            }
        }
    }
    let mut item = json!({"Id":ITEM, "Type":"Episode", "Path":lab.video(),
        "ParentIndexNumber":1,"IndexNumber":9,"LockData":false,"LockedFields":[],
        "Name":"Episode 9","ProviderIds":{"Other":"kept"},"Overview":"Original description",
        "PremiereDate":"2026-12-25T00:00:00.000Z"});
    if lab.site_shape() {
        // Synthetic equivalent of site-read4. The time is exactly 576000 s
        // after the expected UTC midnight. No production values are imported.
        item.as_object_mut().unwrap().remove("Overview");
        item["ProviderIds"]["Bangumi"] = json!("456");
        item["PremiereDate"] = json!("2027-01-02T00:00:00+08:00");
    }
    if filled {
        item["Name"] = json!("云与海 & 星光");
    }
    // In a mixed response only the title has completed this direction.
    if filled != mixed {
        item["ProviderIds"]["Bangumi"] = json!("456");
        item["Overview"] = json!("第九话");
        item["PremiereDate"] = json!("2026-12-26T00:00:00.000Z");
    }
    if filled && lab.mode == "provider-drift" {
        item["ProviderIds"].as_object_mut().unwrap().remove("Other");
    }
    if restoring && lab.mode == "restore-drift" {
        item["ProviderIds"]["Other"] = json!("changed elsewhere");
    }
    if restoring && lab.mode == "restore-null" {
        item["Overview"] = json!(null);
    }
    if restoring && lab.mode == "restore-unreadable" {
        item.as_object_mut().unwrap().remove("LockedFields");
    }
    Ok(serde_json::to_vec(
        &json!({"StartIndex":0,"TotalRecordCount":1,"Items":[item]}),
    )?)
}

fn accept(socket: &TcpListener) -> io::Result<TcpStream> {
    let start = Instant::now();
    loop {
        match socket.accept() {
            Ok((s, peer)) if peer.ip() == Ipv4Addr::LOCALHOST => return Ok(s),
            Ok(_) => return Err(io::Error::other("unexpected caller")),
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                thread::sleep(Duration::from_millis(1))
            }
            Err(e) => return Err(e),
        }
    }
}

fn serve(lab: &Lab, socket: &TcpListener, post: bool) -> io::Result<()> {
    let mut stream = accept(socket)?;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    while !bytes.windows(4).any(|s| s == b"\r\n\r\n") {
        let n = stream.read(&mut chunk)?;
        require(n > 0 && bytes.len() + n <= 8192, "invalid HTTP request")?;
        bytes.extend_from_slice(&chunk[..n]);
    }
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let line = text.lines().next().unwrap_or_default();
    require(
        text.ends_with("\r\n\r\n")
            && !text.to_ascii_lowercase().contains("authorization:")
            && !text.to_ascii_lowercase().contains("cookie:"),
        "unexpected lab credentials or request body",
    )?;
    if !post {
        let expected = format!(
            "GET /Items?UserId={}&ParentId={}&Ids={ITEM}&Recursive=true&IncludeItemTypes=Episode&Fields=Path,ProviderIds,Overview,Settings&StartIndex=0&Limit=2&EnableTotalRecordCount=true HTTP/1.1",
            "1".repeat(32),
            "2".repeat(32)
        );
        require(line == expected, "unexpected lab read scope")?;
        let audit = lab.root.join("get.http");
        if absent(&audit)? {
            create(&audit, line.as_bytes())?;
        }
        let body = served_state(lab)?;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        return stream.write_all(&body);
    }
    let expected = format!(
        "POST /Items/{ITEM}/Refresh?metadataRefreshMode=Default&imageRefreshMode=None&replaceAllMetadata=false&replaceAllImages=false&regenerateTrickplay=false HTTP/1.1"
    );
    require(line == expected, "unexpected lab refresh scope")?;
    let sidecar = lab.video().with_extension("nfo");
    let direction = if absent(&sidecar)? {
        require(
            !absent(&lab.root.join("fill.http"))?,
            "withdrawal without first refresh",
        )?;
        "restore"
    } else {
        let xml = String::from_utf8(single(&sidecar)?).map_err(io::Error::other)?;
        require(
            [
                "<title>云与海 &amp; 星光</title>",
                "<season>1</season>",
                "<episode>9</episode>",
                "<uniqueid type=\"Bangumi\" default=\"true\">456</uniqueid>",
                "<aired>2026-12-26</aired>",
                "<plot>第九话</plot>",
            ]
            .iter()
            .all(|s| xml.contains(s)),
            "fixture NFO did not match episode",
        )?;
        "fill"
    };
    let record = lab.root.join(format!("{direction}.http"));
    if !absent(&record)? {
        create(&lab.root.join("duplicate.http"), line.as_bytes())?;
        return Err(io::Error::other("duplicate POST"));
    }
    // The request has now taken effect. Do not depend on a client acknowledgement.
    create(&record, line.as_bytes())?;
    match lab.mode.as_str() {
        "lost" => Ok(()), // Close without any HTTP response.
        "interrupt" | "partial-interrupt" => {
            println!("AC02_ACCEPTED_{direction}");
            io::stdout().flush()?;
            io::stdin().read_line(&mut String::new())?;
            Err(io::Error::other(
                "expected the lab verifier to terminate the child",
            ))
        }
        _ => stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"),
    }
}

pub(super) fn exchange(lab: &Lab, path: &str, post: bool) -> io::Result<Vec<u8>> {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let port = socket.local_addr()?.port();
    thread::scope(|threads| {
        let server = threads.spawn(|| serve(lab, &socket, post));
        let result = if post {
            winhttp::fixture_post(&socket, path).map(|()| Vec::new())
        } else {
            winhttp::get("127.0.0.1", port, false, path, None, 256 * 1024)
        };
        server
            .join()
            .map_err(|_| io::Error::other("fixture server stopped"))??;
        if socket.accept().is_ok() {
            create(
                &lab.root.join("duplicate.http"),
                b"unexpected second connection",
            )?;
            return Err(io::Error::other("unexpected extra HTTP request"));
        }
        result.map_err(io::Error::other)
    })
}
