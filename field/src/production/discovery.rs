//! Public catalog adapters. All requests target fixed HTTPS hosts. Untrusted
//! markup is reduced to bounded text, IDs and validated cover keys before IPC.
use super::*;
use anime_domain::RssItem;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use quick_xml::{Reader, events::Event};
use regex::Regex;
use std::io::Read;
const MIKAN: &str = "mikanani.me";
const BGM: &str = "api.bgm.tv";
macro_rules! rx {
    ($s:literal) => {{
        static PAT: std::sync::LazyLock<Regex> =
            std::sync::LazyLock::new(|| Regex::new($s).expect("fixed expression"));
        &*PAT
    }};
}
mod covers;

pub(super) fn cover(input: &Json) -> R<Json> {
    covers::fetch(input)
}

pub(super) fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
pub(super) fn exercise(ctx: &Session) -> R<Json> {
    use chrono::Datelike;
    let t = time();
    let query = json!({"year":t.year(),"quarter":(t.month0()/3)+1});
    let calendar = calendar(&query);
    let results = search(&json!({"q":"夏目"}));
    let f=ctx.db.one("SELECT feed_ref,show_id FROM subscriptions WHERE status='enabled' AND feed_ref LIKE 'https://mikanani.me/%' ORDER BY subscription_id LIMIT 1",&[])?;
    let pair = rx!(r"(?i)[?&]bangumiid=([0-9]+)&subgroupid=([0-9]+)")
        .captures(f.s(0)?)
        .ok_or(Fault("feed"))?;
    let m = pair[1].parse::<u32>().map_err(|_| Fault("mikan"))?;
    let g = pair[2].parse::<u32>().map_err(|_| Fault("group"))?;
    let groups = groups(m);
    let sample = rss(m, g);
    let coverage = rules::coverage(
        ctx,
        &json!({"id":f.s(1)?,"mikan":m,"group":g,"rule":"AC02 coverage check"}),
    );
    let count = |r: &R<Json>, key: &str| -> Json {
        match r {
            Ok(d) => json!(d[key].as_array().map(Vec::len)),
            Err(e) => json!(e.0),
        }
    };
    let ok = calendar.is_ok()
        && results.as_ref().is_ok_and(|d| d["partial"] == false)
        && groups.as_ref().is_ok_and(|v| {
            v["groups"]
                .as_array()
                .is_some_and(|ls| ls.iter().any(|x| x["id"] == g))
        })
        && sample.as_ref().is_ok_and(|v| !v.is_empty())
        && coverage.is_ok();
    Ok(
        json!({"readOnly":true,"ok":ok,"calendar":count(&calendar,"items"),"searchMikan":count(&results,"mikan"),"searchBangumi":count(&results,"bangumi"),"groups":count(&groups,"groups"),"partial":results.as_ref().ok().map(|r|&r["partial"]),"rss":sample.map_or_else(|e|json!(e.0),|items|json!(items.len())),"coverage":coverage.map_or_else(|e|json!(e.0),|v|json!({"total":v["totalSamples"],"shared":v["sharedFeed"],"blocked":v["blocked"],"associated":v["associated"]})),"at":now()}),
    )
}
fn public(host: &str, path: &str, limit: usize) -> R<Vec<u8>> {
    require(
        matches!(host, MIKAN | BGM | "lain.bgm.tv")
            && path.starts_with('/')
            && !path.contains(['\r', '\n', '\0', '\\'])
            && path.is_ascii()
            && path.len() < 2048,
        "origin",
    )?;
    let ajax = path
        .starts_with("/Home/BangumiCoverFlowByDayOfWeek")
        .then_some("X-Requested-With: XMLHttpRequest\r\n");
    crate::winhttp::get(host, 443, true, path, ajax, limit).map_err(|_| {
        Fault(match host {
            MIKAN => "mikan_unavailable",
            BGM => "bangumi_failed",
            _ => "poster_unavailable",
        })
    })
}
fn text(bytes: Vec<u8>) -> R<String> {
    String::from_utf8(bytes).map_err(|_| Fault("encoding"))
}
fn decode(s: &str) -> String {
    quick_xml::escape::unescape(&s.replace("&nbsp;", " "))
        .map_or_else(|_| s.trim().to_owned(), |v| v.trim().to_owned())
}
fn cards(html: &str, day: u8) -> (Vec<Json>, bool) {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    let ids = rx!(r#"(?:data-bangumiid="|/Home/Bangumi/)([0-9]{1,9})""#);
    let expected = ids
        .captures_iter(html)
        .filter_map(|m| m[1].parse::<u32>().ok())
        .collect::<BTreeSet<_>>();
    let mut incomplete = false;
    for li in rx!(r"(?is)<li(?:\s[^>]*)?>(.*?)</li>").captures_iter(html) {
        if !ids.is_match(&li[1]) {
            continue;
        }
        let body = &li[1];
        let anchor = rx!(r#"(?is)<a\b([^>]*\bhref="/Home/Bangumi/[0-9]{1,9}"[^>]*)>(.*?)</a>"#)
            .captures(body);
        let id = ids
            .captures(body)
            .and_then(|c| c[1].parse::<u32>().ok())
            .unwrap_or_default();
        let tag_title = |s: &str| {
            rx!(r#"\btitle="([^"<>]{1,512})""#)
                .captures(s)
                .map(|m| decode(&m[1]))
        };
        // Search links wrap cards. Calendar links carry titles directly, and
        // grey calendar cards are informational until releases are available.
        let title = if let Some(a) = &anchor {
            let child =
                rx!(r#"(?is)<(?:div|span)\b[^>]*\bclass="[^"<>]*\ban-text\b[^"<>]*"[^>]*>"#)
                    .find(&a[2]);
            tag_title(&a[1])
                .or_else(|| child.and_then(|m| tag_title(m.as_str())))
                .or_else(|| (!a[2].contains('<') && a[2].len() <= 512).then(|| decode(&a[2])))
        } else if day < 9
            && rx!(r#"(?is)<span\b[^>]*\bclass="[^"<>]*\bgreyout\b[^"<>]*"[^>]*>"#).is_match(body)
        {
            rx!(r#"(?is)<div\b[^>]*\bclass="date-text"[^>]*>"#)
                .find_iter(body)
                .find_map(|m| tag_title(m.as_str()))
        } else {
            None
        };
        let Some(title) = title.filter(|t| !t.is_empty()) else {
            incomplete = true;
            continue;
        };
        if id == 0
            || ids
                .captures_iter(body)
                .any(|m| m[1].parse::<u32>().ok() != Some(id))
        {
            incomplete = true;
            continue;
        }
        if seen.insert(id) {
            out.push(json!({
                "mikan": id, "title": title, "day": day, "source": "mikan",
                "linkable": anchor.is_some(), "cover": covers::card(body),
            }));
        }
        if out.len() >= 160 {
            break;
        }
    }
    (out, incomplete || seen != expected)
}
const SEASONS: [&str; 4] = ["冬", "春", "夏", "秋"];

fn parse_seasons(html: &str) -> R<Vec<(u32, u32)>> {
    let mut seasons = BTreeSet::new();
    for a in rx!(r"(?is)<a\s[^>]*>").find_iter(html) {
        let tag = a.as_str();
        let Some(y) = rx!(r#"\bdata-year="([0-9]{4})""#).captures(tag) else {
            continue;
        };
        let Some(s) = rx!(r#"\bdata-season="([^"<>]{1,24})""#).captures(tag) else {
            continue;
        };
        let year = y[1]
            .parse::<u32>()
            .map_err(|_| Fault("seasons_incomplete"))?;
        let season = decode(&s[1]);
        if let Some(q) = SEASONS.iter().position(|&v| v == season)
            && (2000..=2100).contains(&year)
        {
            seasons.insert((year, q as u32 + 1));
        }
    }
    require(!seasons.is_empty(), "seasons_incomplete")?;
    Ok(seasons.into_iter().rev().collect())
}

fn seasons() -> R<Json> {
    let html = text(public(MIKAN, "/", 4 * 1024 * 1024)?)?;
    Ok(json!({"seasons":parse_seasons(&html)?.into_iter()
        .map(|(year,quarter)|json!({"year":year,"quarter":quarter})).collect::<Vec<_>>(),"at":now()}))
}

fn parse_calendar(html: &str) -> R<(Vec<Json>, bool)> {
    let rows = rx!(r#"(?is)<div\b[^>]*\bid="data-row-([0-8])"[^>]*>"#)
        .captures_iter(html)
        .map(|m| (m.get(0).unwrap(), m[1].as_bytes()[0] - b'0'))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        // Unscheduled quarters return only the calendar's SVG definitions.
        require(
            rx!(r"(?is)^\s*<svg\b[^>]*>.*</svg>\s*$").is_match(html)
                && html.contains(r#"id="clip-triangle-1""#)
                && html.contains(r#"id="row-bg-gradient""#),
            "calendar_incomplete",
        )?;
        return Ok((vec![], false));
    }
    let mut seen_days = BTreeSet::new();
    let mut partial = false;
    let mut items = vec![];
    for (i, &(row, day)) in rows.iter().enumerate() {
        require(seen_days.insert(day), "calendar_incomplete")?;
        let end = rows.get(i + 1).map_or(html.len(), |(row, _)| row.start());
        let content = &html[row.end()..end];
        let (list, incomplete) = cards(content, day);
        let empty = !content.contains("data-bangumiid")
            && !content.contains("/Home/Bangumi/")
            && content.contains("此番组下暂无作品");
        partial |= incomplete || (list.is_empty() && !empty);
        items.extend(list);
    }
    require(!items.is_empty() || !partial, "calendar_incomplete")?;
    Ok((items, partial))
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    const CARD: &str = r#"<ul class="list-inline an-ul"><li><span data-bangumiid="4134"></span>
        <a href="/Home/Bangumi/4134" class="an-text" title="&#x8309;莉花官吏传">番组</a></li></ul>"#;
    const ROW: &str = r#"<tr class="js-search-results-row" data-itemindex="3"><td>
        <a href="/Home/Episode/0123456789abcdef0123456789abcdef01234567" target="_blank"
        class="magnet-link-wrap">[字幕组] &#x9B42;环 / Spirit Circle - 01~07 &amp; extras</a></td>
        <td>6 GB</td><td>2026/12/28 09:59</td></tr>"#;

    #[test]
    fn sparse_seasons_and_mobile_duplicates() {
        let index = r#"<a data-year="2026" data-season="秋"><a data-season="&#x51AC;" data-year="2027"><a data-year="2027" data-season="冬">"#;
        assert_eq!(parse_seasons(index).unwrap(), [(2027, 1), (2026, 4)]);
        assert!(parse_seasons("<html>changed</html>").is_err());
        let (rows, partial) =
            parse_calendar(&format!(r#"<div id="data-row-2" class="row"></div>{CARD}"#)).unwrap();
        assert!(!partial);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["day"], 2);
        assert_eq!(rows[0]["title"], "茉莉花官吏传");
    }
    #[test]
    fn unscheduled_is_not_an_invalid_page() {
        assert_eq!(parse_calendar(r#"<svg><defs><clipPath id="clip-triangle-1"/><linearGradient id="row-bg-gradient"/></defs></svg>"#).unwrap(), (vec![], false));
        for raw in [
            "",
            "<html>login</html>",
            r#"<div id="data-row-0"><li>changed</li></div>"#,
        ] {
            assert!(parse_calendar(raw).is_err());
        }
    }
    #[test]
    fn damaged_cards_do_not_discard_valid_cards_or_invent_titles() {
        let bad = r#"<li><span data-bangumiid="12345" title="订阅"></span></li>"#;
        let page = format!(
            r#"<div id="data-row-1">周一</div>{CARD}{bad}<div id="data-row-2">周二</div>意外响应"#
        );
        let (items, partial) = parse_calendar(&page).unwrap();
        assert_eq!(items.len(), 1);
        assert!(partial);
        let page = CARD.replace("</ul>", &format!("{bad}</ul>"));
        let mixed = parse_mikan_search(&page, "x").unwrap();
        assert_eq!(mixed.shows.len(), 1);
        assert!(mixed.incomplete);
    }
    #[test]
    fn wrapped_search_and_unavailable_calendar_cards() {
        let wrapped = r#"<ul class="an-ul"><li><a href="/Home/Bangumi/847"><span></span><div class="an-text" title="夏目友人帐">短名</div></a></li></ul>"#;
        let search = parse_mikan_search(wrapped, "夏目").unwrap();
        assert_eq!(search.shows[0]["title"], "夏目友人帐");
        assert!(!search.incomplete);
        let grey = r#"<div id="data-row-7">剧场版</div><li><span class="b-lazy greyout" data-bangumiid="3975"></span><div class="date-text">暂无作品</div><div class="date-text" title="一部电影">短名</div></li>"#;
        let (items, partial) = parse_calendar(grey).unwrap();
        assert_eq!(items[0]["title"], "一部电影");
        assert_eq!(items[0]["linkable"], false);
        assert!(!partial);
    }
    #[test]
    fn resources_are_not_shows_or_episode_counts() {
        for card in ["", CARD] {
            let page = format!("{card}{ROW}{ROW}");
            let hit = parse_mikan_search(&page, "魂环").unwrap();
            assert_eq!(hit.shows.len(), usize::from(!card.is_empty()));
            assert_eq!(hit.count, 1);
            assert_eq!(
                hit.resources[0]["title"],
                "[字幕组] 魂环 / Spirit Circle - 01~07 & extras"
            );
            assert_eq!(hit.resources[0]["size"], "6 GB");
            assert!(hit.resources[0].get("mikan").is_none());
        }
        let bad = ROW.replace("/Home/Episode/", "https://other.invalid/");
        assert!(parse_mikan_search(&bad, "x").is_err());
        assert!(
            parse_mikan_search(&format!("{CARD}{bad}"), "x")
                .unwrap()
                .incomplete
        );
    }
    #[test]
    fn empty_requires_source_evidence() {
        let empty =
            r#"<div class="no-subscribe-bangumi hidden-sm"> "abcd" 找不到对应结果 >_< </div>"#;
        let miss = json!({"code":404,"error":"Not Found","request":"/search/subject/abcd?type=2"});
        let combined = search_report(
            parse_mikan_search(empty, "abcd"),
            parse_bangumi_search(&miss),
        )
        .unwrap();
        assert_eq!(combined["partial"], false);
        assert!(parse_mikan_search(empty, "different").is_err());
        assert!(parse_mikan_search(r#"<input name="searchstr">"#, "abcd").is_err());
        assert!(parse_bangumi_search(&json!({"code":404})).is_err());
    }
    #[test]
    fn failures_do_not_erase_the_other_source() {
        let partial = search_report(
            parse_mikan_search(ROW, "魂环"),
            Err(Fault("bangumi_failed")),
        )
        .unwrap();
        assert_eq!(partial["resourceCount"], 1);
        assert_eq!(partial["partial"], true);
        assert_eq!(partial["available"]["bangumi"], false);
        assert!(
            search_report(
                Err(Fault("mikan_unavailable")),
                Err(Fault("bangumi_failed"))
            )
            .is_err()
        );
    }
}

fn calendar(input: &Json) -> R<Json> {
    let year = positive(&input["year"])?;
    let q = positive(&input["quarter"])?;
    require((2000..=2100).contains(&year) && q <= 4, "quarter")?;
    let season = encode(SEASONS[q as usize - 1]);
    let path = format!("/Home/BangumiCoverFlowByDayOfWeek?year={year}&seasonStr={season}");
    let html = text(public(MIKAN, &path, 4 * 1024 * 1024)?)?;
    let (items, partial) = parse_calendar(&html)?;
    Ok(json!({"items":items,"partial":partial,"year":year,"quarter":q,"at":now()}))
}
#[derive(Default)]
struct MikanSearch {
    shows: Vec<Json>,
    resources: Vec<Json>,
    count: usize,
    incomplete: bool,
}

fn parse_mikan_search(html: &str, word: &str) -> R<MikanSearch> {
    let section =
        rx!(r#"(?is)<ul[^>]*class="[^"<>]*\ban-ul\b[^"<>]*"[^>]*>(.*?)</ul>"#).captures(html);
    let (shows, incomplete) = section.as_ref().map_or_else(
        || (vec![], html.contains("data-bangumiid=")),
        |m| cards(&m[1], 9),
    );
    let empty =
        rx!(r#"(?is)<div\b[^>]*class="[^"<>]*\bno-subscribe-bangumi\b[^"<>]*"[^>]*>([^<]*)"#)
            .captures_iter(html)
            .any(|m| decode(&m[1]).starts_with(&format!(r#""{word}" 找不到对应结果"#)));
    let rows =
        rx!(r#"(?is)<tr\b[^>]*class="[^"<>]*\bjs-search-results-row\b[^"<>]*"[^>]*>(.*?)</tr>"#);
    let links =
        rx!(r#"(?is)<a\b[^>]*\bhref="/Home/Episode/([0-9a-f]{40})"[^>]*>([^<]{1,4096})</a>"#);
    let cells = rx!(r"(?is)<td\b[^>]*>([^<>]{1,64})</td>");
    let mut results = MikanSearch {
        shows,
        incomplete,
        ..Default::default()
    };
    let mut seen = BTreeSet::new();
    for row in rows.captures_iter(html) {
        let Some(link) = links.captures(&row[1]) else {
            results.incomplete = true;
            continue;
        };
        let id = link[1].to_ascii_lowercase();
        let title = decode(&link[2]);
        if title.is_empty() || title.len() > 2048 {
            results.incomplete = true;
            continue;
        }
        if seen.insert(id.clone()) {
            results.count += 1;
            if results.resources.len() < 100 {
                let mut meta = cells.captures_iter(&row[1]).map(|m| decode(&m[1]));
                results.resources.push(
                    json!({"id":id,"title":title,"size":meta.next(),"published":meta.next()}),
                );
            }
        }
    }
    require(
        !results.shows.is_empty() || results.count > 0 || empty,
        "mikan_search_incomplete",
    )?;
    Ok(results)
}

fn parse_bangumi_search(data: &Json) -> R<Vec<Json>> {
    if data["code"] == 404
        && data["error"] == "Not Found"
        && data["request"]
            .as_str()
            .is_some_and(|v| v.starts_with("/search/subject/"))
    {
        return Ok(vec![]);
    }
    let mut items = Vec::new();
    for it in data["list"]
        .as_array()
        .ok_or(Fault("bangumi_search_incomplete"))?
        .iter()
        .take(25)
    {
        let id = positive(&it["id"]).map_err(|_| Fault("bangumi_search_incomplete"))?;
        let name = it["name_cn"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| it["name"].as_str())
            .ok_or(Fault("bangumi_search_incomplete"))?;
        items.push(json!({
            "subject": id, "title": name, "original": it["name"], "date": it["air_date"],
            "episodes": it["eps"], "source": "bangumi", "cover": covers::bangumi(it, id),
        }));
    }
    Ok(items)
}

fn search_report(a: R<MikanSearch>, b: R<Vec<Json>>) -> R<Json> {
    require(a.is_ok() || b.is_ok(), "search_unavailable")?;
    let mut failed = [a.as_ref().err(), b.as_ref().err()]
        .into_iter()
        .flatten()
        .map(|e| e.0)
        .collect::<Vec<_>>();
    let available = json!({"mikan":a.is_ok(),"bangumi":b.is_ok()});
    let m = a.unwrap_or_default();
    if m.incomplete {
        failed.push("mikan_search_incomplete");
    }
    Ok(
        json!({"partial":!failed.is_empty(),"failed":failed,"available":available,
        "mikan":m.shows,"resources":m.resources,"resourceCount":m.count,"bangumi":b.unwrap_or_default(),"at":now()}),
    )
}

fn search(input: &Json) -> R<Json> {
    let word = input["q"].as_str().ok_or(Fault("query"))?.trim();
    require(
        !word.is_empty()
            && word.len() <= 180
            && !word.chars().any(char::is_control)
            && !word.contains(['\\', '/'])
            && !matches!(word, "." | ".."),
        "query",
    )?;
    let q = encode(word);
    let (a, b) = std::thread::scope(|scope| {
        let m = scope.spawn(|| {
            let html = text(public(
                MIKAN,
                &format!("/Home/Search?searchstr={q}"),
                16 * 1024 * 1024,
            )?)?;
            parse_mikan_search(&html, word)
        });
        let bg = scope.spawn(|| {
            let data: Json = serde_json::from_slice(&public(
                BGM,
                &format!("/search/subject/{q}?type=2&responseGroup=large"),
                2 * 1024 * 1024,
            )?)
            .map_err(|_| Fault("bangumi_search_incomplete"))?;
            parse_bangumi_search(&data)
        });
        (
            m.join().unwrap_or(Err(Fault("mikan_unavailable"))),
            bg.join().unwrap_or(Err(Fault("bangumi_failed"))),
        )
    });
    search_report(a, b)
}
fn subject(id: u32) -> R<Json> {
    let info: Json = serde_json::from_slice(&public(
        BGM,
        &format!("/v0/subjects/{id}"),
        2 * 1024 * 1024,
    )?)?;
    require(info["id"] == id && info["type"] == 2, "subject")?;
    Ok(info)
}
pub(super) fn groups(id: u32) -> R<Json> {
    #[cfg(test)]
    if id == 42 {
        return Ok(json!({"subject":123,"mikan":id,"groups":[{"id":44,"name":"Group"}]}));
    }
    require(id > 0, "number")?;
    let html = text(public(
        MIKAN,
        &format!("/Home/Bangumi/{id}"),
        8 * 1024 * 1024,
    )?)?;
    let mut groups = BTreeMap::new();
    for m in rx!(r#"(?s)class="subgroup-name subgroup-([0-9]{1,9})"[^>]*>(.*?)</a>"#)
        .captures_iter(&html)
    {
        let n = m[1].parse::<u32>().map_err(|_| Fault("group"))?;
        let title = decode(&rx!(r"<[^>]+>").replace_all(&m[2], ""));
        require(!title.is_empty() && title.len() <= 256 && n > 0, "group")?;
        if let Some(previous) = groups.insert(n, title.clone()) {
            require(previous == title, "ambiguous_group")?;
        }
    }
    let ids = rx!(r#"https?://(?:bgm\.tv|bangumi\.tv|chii\.in)/subject/([0-9]{1,9})"#)
        .captures_iter(&html)
        .filter_map(|m| m[1].parse::<u32>().ok())
        .collect::<BTreeSet<_>>();
    require(
        !groups.is_empty() && groups.len() <= 500,
        "groups_incomplete",
    )?;
    Ok(json!({
        "mikan": id, "cover": covers::detail(&html),
        "groups": groups.iter().map(|(id,name)|json!({"id":id,"name":name})).collect::<Vec<_>>(),
        "subject": if ids.len() == 1 { ids.first().copied() } else { None },
    }))
}
pub(super) fn lookup(method: &str, input: &Json) -> R<Json> {
    let result = lookup_catalog(method, input)?;
    // Includes both cache hits and partially available search results.
    covers::remember(&result);
    Ok(result)
}
fn lookup_catalog(method: &str, input: &Json) -> R<Json> {
    use std::{
        sync::{LazyLock, Mutex},
        time::Instant,
    };
    // A bounded process-local display cache. Confirmation, rule compilation
    // and scheduled metadata lookups bypass it, including after network failure.
    type Cache = BTreeMap<String, (Instant, Json)>;
    static RECENT: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
    let mut params = input.clone();
    let refresh = params.as_object_mut().and_then(|p| p.remove("refresh")) == Some(json!(true));
    let key = hash_json(&json!([method, params]));
    let ttl = match method {
        "search" => 60,
        "groups" => 180,
        "calendar" | "subject" | "seasons" => 900,
        _ => return Err(Fault("unknown_method")),
    };
    if !refresh
        && let Ok(cache) = RECENT.lock()
        && let Some((at, value)) = cache.get(&key)
        && at.elapsed().as_secs() < ttl
    {
        let mut result = value.clone();
        result["cached"] = json!(true);
        return Ok(result);
    }
    let mut result = match method {
        "search" => search(input),
        "seasons" => seasons(),
        "calendar" => calendar(input),
        "groups" => groups(positive(&input["mikan"])?),
        "subject" => {
            let id = positive(&input["subject"])?;
            let v = subject(id)?;
            Ok(json!({
                "subject": id, "title": v["name_cn"], "original": v["name"], "date": v["date"],
                "episodes": v["eps"], "summary": v["summary"], "cover": covers::bangumi(&v, id),
            }))
        }
        _ => Err(Fault("unknown_method")),
    }?;
    result["cached"] = json!(false);
    if result["partial"] != true
        && !(method == "calendar" && result["items"].as_array().is_some_and(Vec::is_empty))
        && result.to_string().len() < 256 * 1024
        && let Ok(mut cache) = RECENT.lock()
    {
        if cache.len() >= 64
            && let Some(old) = cache
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&old);
        }
        cache.insert(key, (Instant::now(), result.clone()));
    }
    Ok(result)
}
pub(super) fn poster(ctx: &Session, id: u32) -> R<Json> {
    require(
        ctx.db
            .count("SELECT count(*) FROM shows WHERE bangumi_id=?", sql![id])?
            > 0,
        "subject",
    )?;
    let directory = ctx.data.join("posters");
    let _pin = pins(&directory)?;
    let file = directory.join(format!("bgm-{id}.jpg"));
    let data = if !ntfs::absent(&file)? {
        let mut bytes = Vec::new();
        let image = ntfs::open(&file, false, 1)?;
        require(ntfs::info(&image)?.1 == 1, "link")?;
        image.take(8_000_001).read_to_end(&mut bytes)?;
        bytes
    } else {
        let info = subject(id)?;
        let url = info["images"]["large"]
            .as_str()
            .ok_or(Fault("poster_unavailable"))?;
        let path = url
            .strip_prefix("https://lain.bgm.tv")
            .ok_or(Fault("poster_origin"))?;
        let m =
            rx!(r"^/pic/cover/l/[a-f0-9]{2}/[a-f0-9]{2}/([1-9][0-9]{0,8})(?:_[A-Za-z0-9]+)?\.jpg$")
                .captures(path)
                .ok_or(Fault("poster_origin"))?;
        require(m[1] == id.to_string(), "poster_identity")?;
        public("lain.bgm.tv", path, 8_000_000)?
    };
    require(
        data.len() <= 8_000_000
            && data.starts_with(&[255, 216, 255])
            && data.trim_ascii_end().ends_with(&[255, 217]),
        "poster_format",
    )?;
    Ok(json!({"image":format!("data:image/jpeg;base64,{}",STANDARD.encode(data))}))
}
pub(super) fn feed_path(id: u32, group: u32) -> String {
    format!("/RSS/Bangumi?bangumiId={id}&subgroupid={group}")
}
pub(super) fn rss(id: u32, group: u32) -> R<Vec<RssItem>> {
    #[cfg(test)]
    if id == 42 && group == 44 {
        return Ok(vec![RssItem {
            title: "[Group] Harbor - 09 [1080p][CHS].mkv".into(),
            ..Default::default()
        }]);
    }
    let raw = public(MIKAN, &feed_path(id, group), 4 * 1024 * 1024)?;
    parse_rss(&raw)
}
pub(super) fn parse_rss(raw: &[u8]) -> R<Vec<RssItem>> {
    let mut reader = Reader::from_reader(raw);
    reader.config_mut().expand_empty_elements = true;
    let mut tags = Vec::<Vec<u8>>::new();
    let mut items = vec![];
    let mut title = String::new();
    let mut guid = String::new();
    let mut channel = false;
    let mut root = false;
    loop {
        match reader.read_event().map_err(|_| Fault("rss_format"))? {
            Event::Start(e) => {
                let key = e.name().as_ref().as_bytes().to_vec();
                require(tags.len() < 24, "rss_format")?;
                if tags.is_empty() {
                    require(!root && key == b"rss", "rss_format")?;
                    root = true;
                }
                if tags.len() == 1 && key == b"channel" {
                    require(!channel, "rss_format")?;
                    channel = true;
                }
                if tags.len() == 2 && key == b"item" {
                    require(tags[1] == b"channel", "rss_format")?;
                    title.clear();
                    guid.clear();
                }
                tags.push(key);
            }
            Event::End(e) => {
                let last = tags.pop().ok_or(Fault("rss_format"))?;
                if last == b"item" && tags.len() == 2 {
                    require(
                        items.len() < 512 && !title.trim().is_empty() && title.len() <= 4096,
                        "rss_incomplete",
                    )?;
                    items.push(RssItem {
                        title: title.trim().into(),
                        guid: (!guid.is_empty()).then(|| hash(guid.trim())),
                        ..Default::default()
                    });
                }
                require(e.name().as_ref().as_bytes() == last, "rss_format")?;
            }
            Event::DocType(_) => return Err(Fault("rss_format")),
            Event::Eof => break,
            e if tags.len() == 4 && tags[2] == b"item" => {
                let part = match e {
                    Event::Text(t) => t.as_ref().to_owned(),
                    Event::CData(t) => t.as_ref().to_owned(),
                    Event::GeneralRef(t) => {
                        let s = format!("&{};", t.as_ref());
                        quick_xml::escape::unescape(&s)
                            .map_err(|_| Fault("rss_format"))?
                            .into_owned()
                    }
                    _ => continue,
                };
                if tags[3] == b"title" {
                    title.push_str(&part);
                } else if tags[3] == b"guid" {
                    guid.push_str(&part);
                }
            }
            _ => (),
        }
    }
    require(tags.is_empty() && channel, "rss_incomplete")?;
    Ok(items)
}
