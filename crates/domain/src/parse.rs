use crate::{
    Error, MAX_NAME_BYTES, Result, SIDECARS, Spec, Subtitle, VIDEO, container, spec, subtitle,
};
use fancy_regex::Captures;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Episode,
    OpEd,
    Ova,
    Sp,
    Promo,
    Other,
}
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NumberKind {
    #[default]
    None,
    Sxxeyy,
    Dual,
    Bracket,
    EpisodeWord,
    Dash,
    Decimal,
}
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Revision {
    #[default]
    None,
    ExplicitV,
    Repack,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Parsed {
    pub ok: bool,
    pub group: Option<String>,
    pub title: String,
    pub episode: Option<u32>,
    pub fractional: Option<String>,
    pub season: Option<u32>,
    pub part: Option<u32>,
    pub version: u32,
    pub revision_source: Revision,
    pub repack: bool,
    pub total_episode: Option<u32>,
    pub number_kind: NumberKind,
    pub kind: Kind,
    pub is_range: bool,
    pub range_start: Option<u32>,
    pub range_end: Option<u32>,
    pub is_batch: bool,
    pub is_special: bool,
    pub is_sidecar: bool,
    pub is_video: bool,
    pub extension: String,
    pub subtitle: Subtitle,
    pub spec: Spec,
}
impl Default for Parsed {
    fn default() -> Self {
        Self {
            ok: false,
            group: None,
            title: String::new(),
            episode: None,
            fractional: None,
            season: None,
            part: None,
            version: 0,
            revision_source: Revision::None,
            repack: false,
            total_episode: None,
            number_kind: NumberKind::None,
            kind: Kind::Episode,
            is_range: false,
            range_start: None,
            range_end: None,
            is_batch: false,
            is_special: false,
            is_sidecar: false,
            is_video: false,
            extension: String::new(),
            subtitle: subtitle(""),
            spec: Spec::default(),
        }
    }
}
fn chinese(s: &str) -> Option<u32> {
    fn digit(c: char) -> Option<u32> {
        match c {
            '零' | '〇' => Some(0),
            '两' => Some(2),
            _ => "〇一二三四五六七八九"
                .chars()
                .position(|d| d == c)
                .map(|n| n as u32),
        }
    }
    if let Ok(n) = s.parse() {
        return Some(n);
    }
    if let Some((a, b)) = s.split_once('十') {
        if b.contains('十') {
            return None;
        }
        let one = |part: &str| {
            if part.chars().count() == 1 {
                part.chars().next().and_then(digit)
            } else {
                None
            }
        };
        return Some(one(a).unwrap_or(1) * 10 + one(b).unwrap_or(0));
    }
    s.chars().try_fold(0, |n, c| Some(n * 10 + digit(c)?))
}
fn num(m: &Captures<'_>, i: usize) -> Result<u32> {
    m.get(i)
        .and_then(|s| s.as_str().parse().ok())
        .ok_or(Error("invalid_number"))
}
fn revision(m: &Captures<'_>, i: usize) -> Result<u32> {
    if m.get(i).is_some() { num(m, i) } else { Ok(0) }
}
fn season_part(s: &str) -> Result<(Option<u32>, Option<u32>)> {
    let mut part = None;
    for pat in [
        rx!(r"(?:^|[^0-9A-Za-z])(?:PART|COUR)\s*(\d{1,2})(?:$|[^0-9A-Za-z])"),
        rx!(r"(?:^|[^0-9A-Za-z])(\d{1,2})(?:ST|ND|RD|TH)\s+COUR\b"),
        rx!(r"第\s*([0-9]{1,2}|[零〇一二三四五六七八九十两]{1,4})\s*(?:部分|半|クール)"),
        rx!(r"第\s*(\d{1,2})\s*クール"),
    ] {
        if let Some(m) = pat.captures(s)? {
            part = chinese(&m[1]);
            break;
        }
    }
    if part.is_none() {
        if s.contains("后半") {
            part = Some(2)
        } else if s.contains("前半") {
            part = Some(1)
        }
    }
    for pat in [
        rx!(r"(?:^|[^A-Za-z0-9])(\d{1,2})(?:ST|ND|RD|TH)\s+SEASON\b"),
        rx!(r"(?:^|[^A-Za-z0-9])SEASON\s*(\d{1,2})(?:$|[^0-9A-Za-z])"),
        rx!(r"(?:^|[^A-Za-z0-9])S(\d{1,2})(?:$|[^0-9A-Za-z])"),
        rx!(r"第\s*([0-9]{1,2}|[零〇一二三四五六七八九十两]{1,4})\s*季"),
        rx!(r"第\s*([0-9]{1,2})\s*期(?:$|[^a-zA-Z0-9])"),
        rx!(r"(?:^|[^0-9A-Za-z])([0-9]{1,2})期(?:$|[^a-zA-Z0-9])"),
    ] {
        if let Some(m) = pat.captures(s)? {
            return Ok((chinese(&m[1]), part));
        }
    }
    Ok((None, part))
}
// Split text only. A path-looking string must never cause a stat or file open.
fn basename(raw: &str) -> Result<Option<&str>> {
    if raw.len() > MAX_NAME_BYTES {
        return Err(Error("name_too_long"));
    }
    let s = raw.trim();
    if s.is_empty()
        || s.contains('\0')
        || rx!(r"^(?:https?://|magnet:|file://|[a-z]:[\\/]|\\\\|//)").is_match(s)?
    {
        return Ok(None);
    }
    let mut segments = s.rsplit(['/', '\\']);
    let base = segments.next().unwrap_or_default();
    if segments.any(|p| matches!(p, "." | "..")) {
        return Ok(None);
    }
    Ok(Some(base))
}
fn split_ext(s: &str) -> (&str, &str) {
    match s.rfind('.') {
        Some(i) if !s[..i].trim_matches('.').is_empty() => s.split_at(i),
        _ => (s, ""),
    }
}
fn group(s: &str) -> Result<(Option<String>, usize)> {
    Ok(match rx!(r"^\s*[\[【]([^\]】]+)[\]】]").captures(s)? {
        Some(m) => (Some(m[1].trim().into()), m.get(0).unwrap().end()),
        None => (None, 0),
    })
}
fn title(s: &str) -> Result<String> {
    let mut i = 0;
    let mut out = String::new();
    for item in rx!(r"[\[【]([^\]】]*)[\]】]").find_iter(s) {
        let m = item?;
        out.push_str(&s[i..m.start()]);
        out.push(' ');
        i = m.end();
    }
    out.push_str(&s[i..]);
    Ok(out
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches([' ', '-', '_'])
        .into())
}

pub fn parse(raw: &str) -> Result<Parsed> {
    parse_with_group(raw, None)
}
pub(crate) fn parse_with_group(raw: &str, override_group: Option<&str>) -> Result<Parsed> {
    let mut p = Parsed::default();
    let Some(base) = basename(raw)? else {
        return Ok(p);
    };
    let (outer, ext) = split_ext(base);
    let ext = ext.to_lowercase();
    let video = VIDEO.contains(&ext.as_str());
    let container = container(base)?;
    if SIDECARS.contains(&ext.as_str()) {
        p.group = group(base)?.0;
        p.subtitle = subtitle(base);
        p.spec = spec(base, container)?;
        p.is_sidecar = true;
        p.extension = ext;
        return Ok(p);
    }
    if !video
        && !ext.is_empty()
        && !base.ends_with([']', '】'])
        && !rx!(r"^\d{1,3}\.5$")
            .is_match(base.split_whitespace().next_back().unwrap_or_default())?
    {
        p.group = group(base)?.0;
        p.extension = ext;
        return Ok(p);
    }
    let stem = if video {
        let (inner, extra) = split_ext(outer);
        if VIDEO.contains(&extra.to_lowercase().as_str()) {
            inner
        } else {
            outer
        }
    } else {
        base
    };
    let normalized: String = stem.nfkc().collect();
    let s = &normalized[..];
    let (label, end) = group(s)?;
    p.group = override_group.map(String::from).or(label);
    if !video
        && container.is_none()
        && rx!(r"(?:^|[^A-Za-z0-9])NFO(?:$|[^A-Za-z0-9])").is_match(s)?
    {
        p.is_sidecar = true;
        return Ok(p);
    }
    p.is_video = true;
    p.extension = if video {
        ext
    } else {
        container
            .as_ref()
            .map(|v| format!(".{v}"))
            .unwrap_or_default()
    };
    p.subtitle = subtitle(s);
    p.spec = spec(s, container)?;
    p.title = title(&s[end..])?;
    if p.title.is_empty() {
        p.title = title(s)?;
    }
    (p.season, p.part) = season_part(s)?;
    let mut tokens = Vec::new();
    for m in rx!(r"[\[【]([^\]】]*)[\]】]").captures_iter(s) {
        tokens.push(m?.get(1).unwrap().as_str().trim())
    }
    let after = if p.group.is_some() && tokens.len() > 1 {
        &tokens[1..]
    } else {
        &tokens[..]
    };
    p.group = p.group.filter(|x| !x.is_empty());
    for token in after {
        if let Some(m) =
            rx!(r"^(?:EP?\s*)?(\d{1,4})\s*(?:-|~|～|至)\s*(\d{1,4})(?:\s*[-~]?\s*(?:FIN|完|end))?$")
                .captures(token)?
        {
            let (a, b) = (num(&m, 1)?, num(&m, 2)?);
            if a < b {
                p.range_start = Some(a);
                p.range_end = Some(b);
                break;
            }
        }
    }
    if p.range_start.is_none() {
        if let Some(m) =
            rx!(r"(?:^|[^0-9])(\d{1,4})\s*(?:-|~|～|至)\s*(\d{1,4})\s*(?:话|話|集)(?![0-9])")
                .captures(s)?
        {
            let (a, b) = (num(&m, 1)?, num(&m, 2)?);
            if a < b {
                p.range_start = Some(a);
                p.range_end = Some(b);
            }
        }
    }
    p.is_range = p.range_start.is_some();
    let upper = s.to_uppercase();
    p.is_batch = p.is_range
        || [
            "合集",
            "全集",
            "全卷",
            "全收录",
            "收录全集",
            "BD-BOX",
            "BDBOX",
            "BD BOX",
            "COMPLETE SERIES",
            "BATCH",
        ]
        .iter()
        .any(|k| upper.contains(k));
    numbers(&mut p, s, &tokens, after)?;
    // A bare leading episode bracket can look like a release group. Retain
    // it for ambiguity checks when there is no intervening title.
    let adjacent = end > 0 && s[end..].trim_start().starts_with(['[', '【']);
    reject_partial_number(&mut p, s, if adjacent { &tokens } else { after })?;
    classify(&mut p, s)?;
    p.ok = p
        .episode
        .is_some_and(|n| n > 0 || p.is_batch || p.is_special);
    Ok(p)
}

fn numbers(p: &mut Parsed, s: &str, tokens: &[&str], after: &[&str]) -> Result<()> {
    // Dual numbers keep their local component even if a cumulative offset is configured.
    if let Some(m) =
        rx!(r"(?:^|[^A-Za-z0-9])S(\d{1,2})E(\d{1,4})(?:v(\d{1,3}))?(?![0-9])").captures(s)?
    {
        p.season = Some(num(&m, 1)?);
        p.episode = Some(num(&m, 2)?);
        p.version = revision(&m, 3)?;
        p.number_kind = NumberKind::Sxxeyy;
    } else {
        for token in tokens {
            if let Some(m) = rx!(r"^(\d{1,4})\s*(?:v(\d{1,3}))?\s*\((\d{1,4})\)(?:v(\d{1,3}))?$")
                .captures(token)?
            {
                p.episode = Some(num(&m, 1)?);
                p.total_episode = Some(num(&m, 3)?);
                p.version = revision(&m, if m.get(2).is_some() { 2 } else { 4 })?;
                p.number_kind = NumberKind::Dual;
                break;
            }
        }
    }
    if p.episode.is_none() {
        for token in after {
            if let Some(m) = rx!(r"^(?:EP?\s*)?(\d{1,4})(?:v(\d{1,3}))?$").captures(token)? {
                let value = num(&m, 1)?;
                if (1900..=2099).contains(&value) && m.get(2).is_none() {
                    continue;
                }
                p.episode = Some(value);
                p.version = revision(&m, 2)?;
                p.number_kind = NumberKind::Bracket;
                break;
            }
        }
    }
    if p.episode.is_none() {
        for (kind, re) in [
            (
                NumberKind::EpisodeWord,
                rx!(r"第\s*(\d{1,4})\s*[话話集](?![0-9])(?:\s*v(\d{1,3}))?"),
            ),
            (
                NumberKind::Dash,
                rx!(r"\s[-–—]\s*(\d{1,4})(?:v(\d{1,3}))?(?![0-9A-Za-z]|\.[0-9])"),
            ),
            (
                NumberKind::EpisodeWord,
                rx!(
                    r"(?:^|[^A-Za-z0-9])(?:EPISODE|EP)\s*(\d{1,4})(?:v(\d{1,3}))?(?![0-9A-Za-z]|\.[0-9])"
                ),
            ),
        ] {
            if let Some(m) = re.captures(s)? {
                p.episode = Some(num(&m, 1)?);
                p.version = revision(&m, 2)?;
                p.number_kind = kind;
                break;
            }
        }
    }
    if !p.is_range {
        if let Some(m) = rx!(r"(?:^|[^A-Za-z0-9.])(\d{1,3}\.5)(?![0-9.])").captures(s)? {
            let value = &m[1];
            let mut dash = false;
            for token in rx!(r"\s[-–—]\s*(\d{1,3}\.5)(?![0-9.])").captures_iter(s) {
                if &token?[1] == value {
                    dash = true;
                    break;
                }
            }
            if p.episode.is_none() || p.episode == value.trim_end_matches(".5").parse().ok() || dash
            {
                p.episode = None;
                p.fractional = Some(value.into());
                p.number_kind = NumberKind::Decimal;
            }
        }
    }
    if p.version == 0 && p.fractional.is_none() {
        if let Some(m) = rx!(r"\sv(\d{1,3})(?:$|[^0-9A-Za-z])").captures(s)? {
            p.version = num(&m, 1)?;
        }
    }
    p.repack = rx!(r"(?:^|[^A-Za-z0-9])REPACK(?:ED)?(?:$|[^A-Za-z0-9])").is_match(s)?;
    p.revision_source = if p.version > 0
        || rx!(r"(?:^|[^A-Za-z0-9])v\d{1,3}(?:$|[^0-9A-Za-z])|\d{1,4}v\d{1,3}").is_match(s)?
    {
        Revision::ExplicitV
    } else if p.repack {
        Revision::Repack
    } else {
        Revision::None
    };
    Ok(())
}
// An SxxEyy match can be only the prefix of a decimal or a multi-episode
// release. P5 accepts that prefix. Discard it before grouping or coverage.
fn reject_partial_number(p: &mut Parsed, s: &str, after: &[&str]) -> Result<()> {
    if p.is_batch {
        return Ok(());
    }
    if let Some(m) = rx!(
        r"(?:^|[^a-z0-9])(?:S\d{1,2}E|EP(?:ISODE)?\s*)(\d{1,4}\.\d{1,3})(?:v\d{1,3})?(?:$|[^a-z0-9])"
    )
    .captures(s)?
    {
        p.episode = None;
        p.fractional = Some(m[1].into());
        p.number_kind = NumberKind::Decimal;
        return Ok(());
    }
    // A revision on the last episode must not conceal the rest of a range.
    // Keep the right boundary so that e.g. " - 1080p" remains a spec.
    if let Some(m) = rx!(
        r"(?:^|[^a-z0-9])(?:S\d{1,2}E|EP(?:ISODE)?\s*)(\d{1,4})(?:v\d{1,3})?(?:\s*[-–—~至+&_]\s*(?:S\d{1,2}E|EP(?:ISODE)?\s*|E)?|E)(\d{1,4})(?:v\d{1,3})?(?![a-z0-9])"
    ).captures(s)? {
        p.range_start = Some(num(&m, 1)?);
        p.range_end = Some(num(&m, 2)?);
        p.is_range = true;
        p.is_batch = true;
    }
    if p.number_kind == NumberKind::Sxxeyy {
        // Consume the boundary on the left only, so a single separator can
        // also delimit the next occurrence in the same input.
        for matched in rx!(r"(?:^|[^a-z0-9])S(\d{1,2})E(\d{1,4})(?![0-9])").captures_iter(s) {
            let m = matched?;
            if Some(num(&m, 1)?) != p.season || Some(num(&m, 2)?) != p.episode {
                p.is_batch = true;
                break;
            }
        }
    }
    if let Some(ep) = p.episode {
        for m in rx!(r"(?:^|[^a-z0-9])EP(?:ISODE)?\s*(\d{1,4})(?:v\d{1,3})?(?![a-z0-9]|\.\d)|第\s*(\d{1,4})\s*[话話集]").captures_iter(s) {
            let m = m?;
            if num(&m, if m.get(1).is_some() {1} else {2})? != ep {
                p.is_batch = true;
                break;
            }
        }
        for token in after {
            if let Some(m) =
                rx!(r"^(\d{1,4})\s*(?:v\d{1,3})?\s*\((\d{1,4})\)(?:v\d{1,3})?$").captures(token)?
            {
                let total = num(&m, 2)?;
                if num(&m, 1)? != ep || p.total_episode.is_some_and(|n| n != total) {
                    p.is_batch = true;
                    break;
                }
            }
            if rx!(r"^(?:EP?\s*)?\d{1,4}\.5(?:v\d{1,3})?$").is_match(token)? {
                p.is_batch = true;
                break;
            }
            if let Some(m) = rx!(r"^(?:EP?\s*)?(\d{1,4})(?:v(\d{1,3}))?$").captures(token)? {
                let n = num(&m, 1)?;
                if (1900..=2099).contains(&n) && m.get(2).is_none() {
                    continue;
                }
                if n != ep {
                    p.is_batch = true;
                    break;
                }
            }
        }
    }
    if p.is_batch {
        p.episode = None;
        p.number_kind = NumberKind::None;
    }
    Ok(())
}

fn classify(p: &mut Parsed, s: &str) -> Result<()> {
    for (kind, re) in [
        (
            Kind::OpEd,
            rx!(r"(?:^|[^A-Za-z0-9])(NCOP\d*|NCED\d*|NCOPED|OPED)(?:$|[^A-Za-z0-9])"),
        ),
        (
            Kind::Ova,
            rx!(r"(?:^|[^A-Za-z0-9])(OVA|OAD)(\d{1,3})?(?:$|[^A-Za-z0-9])"),
        ),
        (
            Kind::Sp,
            rx!(r"(?:^|[^A-Za-z0-9])(SP|SPECIAL)(\d{1,3})?(?:$|[^A-Za-z0-9])"),
        ),
        (
            Kind::Promo,
            rx!(r"(?:^|[^A-Za-z0-9])(PV\d*|CM\d*|MENU\d*|TRAILER)(?:$|[^A-Za-z0-9])"),
        ),
    ] {
        if let Some(m) = re.captures(s)? {
            p.kind = kind;
            p.is_special = true;
            if !p.is_batch && p.fractional.is_none() && matches!(kind, Kind::Sp | Kind::Ova) {
                p.episode = if m.get(2).is_some() {
                    Some(num(&m, 2)?)
                } else {
                    None
                };
                if kind == Kind::Sp && p.episode.is_none() {
                    if let Some(extra) = rx!(
                        r"(?:^|[^A-Za-z0-9])(?:SP|SPECIAL)\s*[-_]?\s*(\d{1,3})(?:$|[^0-9A-Za-z])"
                    )
                    .captures(s)?
                    {
                        p.episode = Some(num(&extra, 1)?)
                    }
                }
            }
            break;
        }
    }
    if p.is_range || (p.is_batch && !p.is_special) || (!p.is_batch && p.fractional.is_some()) {
        p.kind = Kind::Other;
    }
    Ok(())
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Context {
    pub season: Option<u32>,
    pub episode_offset: i32,
    pub cumulative_start: Option<u32>,
    pub cumulative_map: BTreeMap<u32, i32>,
    pub allow_cross_season: bool,
    pub part_start_episode: Option<u32>,
    pub romaji_title: String,
}
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Resolved {
    pub season: u32,
    pub number: Option<i64>,
    pub basis: &'static str,
    pub applied_offset: i32,
    pub ok: bool,
    pub season_mismatch: bool,
}

pub fn resolve(p: &Parsed, ctx: &Context, hint: Option<u32>, confirmed: Option<i32>) -> Resolved {
    let mismatch =
        matches!((ctx.season,p.season),(Some(a),Some(b)) if a!=b && !ctx.allow_cross_season);
    let season = if mismatch {
        ctx.season
    } else {
        p.season.or(ctx.season)
    }
    .or(hint)
    .unwrap_or(1);
    let (basis, value, offset) = if mismatch {
        ("unresolved", None, 0)
    } else if let Some(value) = confirmed {
        ("season_episode_override", Some(i64::from(value)), 0)
    } else if let Some(raw) = p.episode {
        let (basis, local) = if p.number_kind == NumberKind::Dual {
            ("dual", i64::from(raw))
        } else if let Some(&mapped) = ctx.cumulative_map.get(&raw) {
            ("cumulative_map", i64::from(mapped))
        } else if let Some(start) = ctx
            .part_start_episode
            .filter(|n| *n > 0 && raw >= *n && p.part.unwrap_or_default() > 1)
        {
            ("part_start", i64::from(raw - start) + 1)
        } else if let Some(start) = ctx.cumulative_start.filter(|n| *n > 0 && raw >= *n) {
            ("cumulative_start", i64::from(raw - start) + 1)
        } else {
            ("season_local", i64::from(raw))
        };
        (
            basis,
            Some(local + i64::from(ctx.episode_offset)),
            ctx.episode_offset,
        )
    } else {
        ("unresolved", None, 0)
    };
    Resolved {
        season,
        number: value,
        basis,
        applied_offset: offset,
        ok: value.is_some_and(|n| n > 0),
        season_mismatch: mismatch,
    }
}
