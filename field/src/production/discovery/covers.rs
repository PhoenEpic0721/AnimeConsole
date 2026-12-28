//! Catalog artwork is independent of registered library posters. Only validated
//! asset names cross IPC. Hosts, image sizes and query parameters are fixed here.
use super::*;
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

const IMAGE_LIMIT: usize = 512 * 1024;
const MAX_ACTIVE: usize = 6;
const HISTORY: usize = 128;

fn mikan(src: &str) -> Option<String> {
    // Ignore all upstream resize parameters, even on the details page.
    let path = src.split('?').next()?;
    // Some historical seasons use a numeric folder such as 101 instead of
    // YYYYMM, and the hexadecimal filename is not always eight digits.
    let asset = rx!(r"^/images/Bangumi/([0-9]{1,6}/[0-9a-fA-F]{1,32})\.jpg$").captures(path)?;
    Some(format!("m:{}", &asset[1]))
}

pub(super) fn card(body: &str) -> Option<String> {
    let spans = rx!(r#"(?is)<span\b[^>]*\sdata-src="([^"<>]{1,256})""#);
    spans.captures_iter(body).find_map(|m| mikan(&m[1]))
}

pub(super) fn detail(html: &str) -> Option<String> {
    let poster =
        rx!(r#"(?is)<div\b[^>]*\sclass="[^"<>]*\bbangumi-poster\b[^"<>]*"[^>]*>"#).find(html)?;
    let src = rx!(r#"url\(\s*['"]?([^'"<>\s)]{1,256})['"]?\s*\)"#).captures(poster.as_str())?;
    mikan(&src[1])
}

pub(super) fn bangumi(item: &Json, id: u32) -> Option<String> {
    // Legacy search returns http links. v0 uses https and optional /r/ sizes.
    // Keep only the file whose embedded subject number matches this result.
    let asset = rx!(
        r"^https?://lain\.bgm\.tv/(?:r/[0-9]{2,4}/)?pic/cover/[lcmgs]/([a-f0-9]{2}/[a-f0-9]{2}/([1-9][0-9]{0,8})(?:_[A-Za-z0-9]{1,32})?)\.jpg$"
    );
    ["large", "common", "medium", "small", "grid"]
        .into_iter()
        .find_map(|size| {
            let m = asset.captures(item["images"][size].as_str()?)?;
            (m[2].parse::<u32>().ok()? == id).then(|| format!("b:{}", &m[1]))
        })
}

// Retain only keys from recent bound reads, never image bytes, credentials or
// sessions. A failed source must not prevent artwork on the surviving results.
static ISSUED: Mutex<VecDeque<BTreeSet<String>>> = Mutex::new(VecDeque::new());

pub(super) fn remember(result: &Json) {
    let entries = ["items", "mikan", "bangumi"]
        .into_iter()
        .filter_map(|field| result[field].as_array())
        .flatten();
    let keys: BTreeSet<_> = std::iter::once(result)
        .chain(entries)
        .filter_map(|entry| entry["cover"].as_str().map(str::to_owned))
        .collect();
    if !keys.is_empty()
        && let Ok(mut pages) = ISSUED.lock()
    {
        if pages.len() >= HISTORY {
            pages.pop_front();
        }
        pages.push_back(keys);
    }
}

fn request_path(key: &str) -> R<(&'static str, String)> {
    require(
        key.len() <= 64
            && ISSUED
                .lock()
                .is_ok_and(|pages| pages.iter().rev().any(|p| p.contains(key))),
        "poster_origin",
    )?;
    match key.split_once(':') {
        Some(("m", name)) => Ok((
            MIKAN,
            format!("/images/Bangumi/{name}.jpg?width=400&height=560&format=webp"),
        )),
        Some(("b", name)) => Ok(("lain.bgm.tv", format!("/r/400/pic/cover/l/{name}.jpg"))),
        _ => Err(Fault("poster_origin")),
    }
}

fn image_type(bytes: &[u8]) -> R<&'static str> {
    require(bytes.len() <= IMAGE_LIMIT, "poster_format")?;
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.trim_ascii_end().ends_with(&[0xff, 0xd9]) {
        return Ok("jpeg");
    }
    if bytes.len() >= 20
        && bytes.starts_with(b"RIFF")
        && &bytes[8..12] == b"WEBP"
        && matches!(&bytes[12..16], b"VP8 " | b"VP8L" | b"VP8X")
        && bytes[4..8] == ((bytes.len() - 8) as u32).to_le_bytes()
    {
        return Ok("webp");
    }
    Err(Fault("poster_format"))
}

// Bound concurrent WinHTTP requests even across overlapping page loads. Never
// hold the key registry lock during network I/O or image serialization.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Relaxed);
    }
}

pub(super) fn fetch(input: &Json) -> R<Json> {
    let key = input["cover"].as_str().ok_or(Fault("poster_origin"))?;
    let (host, path) = request_path(key)?;
    ACTIVE
        .try_update(Relaxed, Relaxed, |active| {
            (active < MAX_ACTIVE).then_some(active + 1)
        })
        .map_err(|_| Fault("busy"))?;
    let _slot = Slot;
    let bytes = public(host, &path, IMAGE_LIMIT).map_err(|_| Fault("poster_unavailable"))?;
    let kind = image_type(&bytes)?;
    let image = format!("data:image/{kind};base64,{}", STANDARD.encode(bytes));
    Ok(json!({"image":image}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const THUMB: &str = "/images/Bangumi/202701/ddf09c92.jpg?width=400&height=400&format=webp";
    const KEY: &str = "m:202701/ddf09c92";

    #[test]
    fn calendar_search_upcoming_and_details_share_an_asset() {
        for name in ["101/22c66741", "202104/297456d", "202201/2abef1241"] {
            assert_eq!(
                mikan(&format!("/images/Bangumi/{name}.jpg")),
                Some(format!("m:{name}"))
            );
        }
        let span = format!(r#"<span class="b-lazy" data-src="{THUMB}"></span>"#);
        let search = format!(
            r#"<ul class="an-ul"><li><a href="/Home/Bangumi/4134">{span}<div class="an-text" title="Title">T</div></a></li></ul>"#
        );
        let found = parse_mikan_search(&search, "Title").unwrap();
        assert_eq!(found.shows[0]["cover"], KEY);
        let page = format!(
            r#"<div id="data-row-2"><li><span data-src="{THUMB}" data-bangumiid="4134" class="greyout"></span><div class="date-text" title="Title">T</div></li></div>"#
        );
        let (rows, partial) = parse_calendar(&page).unwrap();
        assert!(!partial);
        assert_eq!(rows[0]["cover"], KEY);
        assert_eq!(rows[0]["linkable"], false);
        let html = format!(
            r#"<div class="bangumi-poster" style="background-image: url('{THUMB}');"></div>"#
        );
        assert_eq!(detail(&html).as_deref(), Some(KEY));
        remember(&json!({"items":rows}));
        let (host, path) = request_path(KEY).unwrap();
        assert_eq!(host, MIKAN);
        assert_eq!(
            path,
            "/images/Bangumi/202701/ddf09c92.jpg?width=400&height=560&format=webp"
        );
    }

    #[test]
    fn bangumi_links_use_matching_subject_and_fixed_https_size() {
        let original = "http://lain.bgm.tv/pic/cover/l/99/54/84501_erR4F.jpg";
        let cover = "b:99/54/84501_erR4F";
        let data = json!({"list":[
            {"id":84501,"name":"T","images":{"large":original}},
            {"id":84502,"name":"Other","images":{"large":original}},
            {"id":84503,"name":"No image"},
        ]});
        let items = parse_bangumi_search(&data).unwrap();
        assert_eq!(items[0]["cover"], cover);
        assert!(items[1..].iter().all(|row| row["cover"].is_null()));
        let modern = json!({"images":{"common":"https://lain.bgm.tv/r/400/pic/cover/l/99/54/84501_erR4F.jpg"}});
        assert_eq!(bangumi(&modern, 84501).as_deref(), Some(cover));
        let report = search_report(Err(Fault("mikan_unavailable")), Ok(items)).unwrap();
        remember(&report);
        let (host, path) = request_path(cover).unwrap();
        assert_eq!(host, "lain.bgm.tv");
        assert_eq!(path, "/r/400/pic/cover/l/99/54/84501_erR4F.jpg");
    }

    #[test]
    fn unrecognized_sources_leave_usable_entries_and_do_not_issue_keys() {
        for src in [
            "",
            "//other.invalid/image.jpg",
            "/images/Bangumi/202701/../bad.jpg",
            "/images/Bangumi/202701/ddf09c92.jpg.svg",
        ] {
            let html = format!(
                r#"<li><span data-src="{src}"></span><a href="/Home/Bangumi/4134">Title</a></li>"#
            );
            let (rows, partial) = cards(&html, 2);
            assert!(!partial);
            assert_eq!(rows[0]["title"], "Title");
            assert!(rows[0]["cover"].is_null());
        }
        let wrong_origin = json!({"images":{"large":"https://lain.bgm.tv.invalid/pic/cover/l/99/54/84501_erR4F.jpg"}});
        assert_eq!(bangumi(&wrong_origin, 84501), None);
        for key in [
            "m:197001/00000000",
            "m:../x",
            "b:99/54/84501_erR4F?x=1",
            "https://example.invalid",
        ] {
            assert_eq!(fetch(&json!({"cover":key})).unwrap_err().0, "poster_origin");
        }
    }

    #[test]
    fn reject_non_images_truncated_or_excessive_bodies() {
        assert_eq!(image_type(b"\xff\xd8\xffimage\xff\xd9").unwrap(), "jpeg");
        assert_eq!(
            image_type(b"RIFF\x0c\0\0\0WEBPVP8 \0\0\0\0").unwrap(),
            "webp"
        );
        for bytes in [
            b"<html>error</html>".as_slice(),
            b"\xff\xd8\xff",
            b"RIFF\xf0\0\0\0WEBPVP8 \0\0\0\0",
        ] {
            assert!(image_type(bytes).is_err());
        }
        let mut large = vec![0xff; IMAGE_LIMIT + 1];
        large[1] = 0xd8;
        large[IMAGE_LIMIT] = 0xd9;
        assert!(image_type(&large).is_err());
    }

    #[test]
    #[ignore = "contacts public catalog servers without local profile or credentials"]
    fn public_artwork() {
        let season = lookup("calendar", &json!({"year":2026,"quarter":4})).unwrap();
        let search = lookup("search", &json!({"q":"夏目"})).unwrap();
        for (source, entries) in [
            ("calendar", &season["items"]),
            ("mikan", &search["mikan"]),
            ("bangumi", &search["bangumi"]),
        ] {
            let rows = entries.as_array().unwrap();
            let keys: Vec<_> = rows.iter().filter_map(|it| it["cover"].as_str()).collect();
            println!(
                "{source}: {} of {} catalog entries with cover keys",
                keys.len(),
                rows.len()
            );
            assert!(!keys.is_empty());
            if source != "bangumi" {
                assert_eq!(keys.len(), rows.len());
            }
            let response = request("cover", &json!({"cover":keys[0]}), true).unwrap();
            let image = response["image"].as_str().unwrap();
            assert!(image.starts_with("data:image/"));
            println!(
                "{source}: {} chars ({})",
                image.len(),
                image.split(',').next().unwrap()
            );
        }
    }
}
