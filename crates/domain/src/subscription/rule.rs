use super::*;
use crate::{Filters, Intent, Track, exclusions};
use http::Uri;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct SubscriptionIntent {
    pub show_id: String,
    pub rule_name: String,
    pub folder: String,
    pub feed_url: String,
    pub source_id: Option<String>,
    pub feed_label: String,
    pub bangumi_id: Option<u64>,
    pub mikan_bangumi_id: Option<u64>,
    pub subgroup_id: Option<u64>,
    pub year: Option<u16>,
    pub group: Option<String>,
    pub context_revision: Option<String>,
    pub romaji_title: String,
    pub season: Option<u32>,
    pub episode_offset: Option<i32>,
    pub cumulative_start: Option<u32>,
    pub part_start_episode: Option<u32>,
    pub context: Context,
    pub must_contain: String,
    pub include_terms: Vec<String>,
    pub episode_filter: String,
    #[serde(alias = "subPref")]
    pub subtitle_pref: Option<Track>,
    pub strict_subtitle: Option<bool>,
    pub spec: Intent,
    pub forbid_ai_upscale: Option<bool>,
    pub extra_exclude: Vec<String>,
    pub save_path: String,
    pub download_root: Option<String>,
    pub category: String,
    pub enabled: bool,
}

pub(super) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.trim() == s
        && !s.contains('|')
        && !s.chars().any(char::is_control)
}

fn valid_host(host: &str) -> bool {
    if let Some(addr) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return addr.parse::<std::net::Ipv6Addr>().is_ok();
    }
    host.len() <= 253
        && host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

// Parse text only. No DNS lookup or HTTP client.
pub(super) fn normalize_feed(value: &str) -> Result<String> {
    let uri = value
        .parse::<Uri>()
        .map_err(|_| Error("subscription_feed_url_invalid"))?;
    let host = uri.host().ok_or(Error("subscription_feed_url_invalid"))?;
    let authority = uri
        .authority()
        .ok_or(Error("subscription_feed_url_invalid"))?
        .as_str();
    let port = authority
        .strip_prefix(host)
        .ok_or(Error("subscription_feed_url_invalid"))?;
    if value.len() > MAX_NAME_BYTES
        || value.contains(['#', '\\'])
        || !matches!(uri.scheme_str(), Some("https" | "http"))
        || !valid_host(host)
        || authority.contains('@')
        || (!port.is_empty()
            && (!matches!(uri.port_u16(), Some(1..))
                || !port
                    .strip_prefix(':')
                    .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))))
    {
        return Err(Error("subscription_feed_url_invalid"));
    }
    // Rule templates include the URL as text. Only accept public numeric query IDs
    // in this preview, so private feed parameters never appear in either template.
    if let Some(query) = uri.query() {
        let mut seen = BTreeSet::new();
        for field in query.split('&') {
            let (key, value) = field
                .split_once('=')
                .ok_or(Error("feed_query_unsupported"))?;
            let key = key.to_ascii_lowercase();
            let id = number(value).ok_or(Error("feed_query_unsupported"))?;
            if !matches!(key.as_str(), "bangumiid" | "subgroupid" | "id") {
                return Err(Error("feed_query_unsupported"));
            }
            if !seen.insert(key) || id == 0 {
                return Err(Error("feed_identity_mismatch"));
            }
        }
    }
    let scheme = uri
        .scheme_str()
        .ok_or(Error("subscription_feed_url_invalid"))?;
    let port = match (scheme, uri.port_u16()) {
        ("https", Some(443)) | ("http", Some(80)) | (_, None) => String::new(),
        (_, Some(n)) => format!(":{n}"),
    };
    let host = host.to_ascii_lowercase();
    let mut normalized = format!("{scheme}://{host}{port}{}", uri.path());
    if let Some(query) = uri.query() {
        normalized.push('?');
        normalized.push_str(query);
    }
    Ok(normalized)
}

pub(super) fn segment(s: &str) -> bool {
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !s.is_empty()
        && s.trim() == s
        && !s.ends_with('.')
        && s.encode_utf16().count() <= 255
        && !s.chars().any(char::is_control)
        && !s.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !(matches!(stem.get(..3), Some("COM" | "LPT"))
            && matches!(
                stem.get(3..),
                Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            ))
}

fn windows_path(s: &str, root: bool) -> Result<String> {
    let path = s.replace('/', "\\");
    if path.len() > MAX_NAME_BYTES
        || !path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || path.get(1..3) != Some(":\\")
    {
        return Err(Error("save_path_invalid"));
    }
    let p = path.trim_end_matches('\\');
    if (p.len() == 2 && !root) || p.get(3..).is_some_and(|s| !s.split('\\').all(segment)) {
        return Err(Error("save_path_invalid"));
    }
    Ok(p.to_owned())
}

fn merge<T: Copy + Eq>(a: Option<T>, b: Option<T>) -> Result<Option<T>> {
    if a.is_some() && b.is_some() && a != b {
        return Err(Error("conflicting_context"));
    }
    Ok(a.or(b))
}

impl SubscriptionIntent {
    pub(super) fn normalize(&mut self) -> Result<()> {
        if self.rule_name.is_empty() {
            self.rule_name.clone_from(&self.folder);
        }
        if self.folder.is_empty() {
            self.folder.clone_from(&self.rule_name);
        }
        if !valid_id(&self.show_id)
            || self.source_id.as_deref().is_some_and(|s| !valid_id(s))
            || !segment(&self.rule_name)
            || !segment(&self.folder)
        {
            return Err(Error("invalid_rule_identity"));
        }
        self.bind_feed()?;
        let root = self
            .download_root
            .as_deref()
            .map(|s| windows_path(s, true))
            .transpose()?;
        if !self.save_path.is_empty() {
            self.save_path = windows_path(&self.save_path, false)?;
            if let Some(dir) = &root {
                if !self
                    .save_path
                    .to_lowercase()
                    .starts_with(&format!("{}\\", dir.to_lowercase()))
                {
                    return Err(Error("save_path_escape"));
                }
            }
        } else if let Some(dir) = &root {
            self.save_path = format!("{dir}\\{}", self.folder);
        }
        self.download_root = root;
        let ctx = &mut self.context;
        if ctx.allow_cross_season
            || ctx.cumulative_map.len() > MAX_BATCH
            || ctx.cumulative_map.iter().any(|(&a, &b)| a == 0 || b <= 0)
            || (!self.romaji_title.is_empty()
                && !ctx.romaji_title.is_empty()
                && self.romaji_title != ctx.romaji_title)
        {
            return Err(Error("conflicting_context"));
        }
        if !self.romaji_title.is_empty() {
            ctx.romaji_title.clone_from(&self.romaji_title);
        }
        ctx.season = merge(self.season, ctx.season)?;
        self.season = ctx.season;
        ctx.episode_offset = merge(
            self.episode_offset,
            (ctx.episode_offset != 0).then_some(ctx.episode_offset),
        )?
        .unwrap_or_default();
        ctx.cumulative_start = merge(self.cumulative_start, ctx.cumulative_start)?;
        ctx.part_start_episode = merge(self.part_start_episode, ctx.part_start_episode)?;
        if ctx.cumulative_start == Some(0)
            || ctx.part_start_episode == Some(0)
            || ctx.episode_offset.unsigned_abs() > 10000
        {
            return Err(Error("invalid_episode_context"));
        }
        self.strict_subtitle
            .get_or_insert(self.subtitle_pref.is_some());
        if self.forbid_ai_upscale == Some(false) && self.spec.forbid_ai_upscale {
            return Err(Error("conflicting_spec"));
        }
        self.spec.forbid_ai_upscale |= self.forbid_ai_upscale.unwrap_or(false);
        if !self.include_terms.is_empty() {
            if self.include_terms.len() > 128 || !self.must_contain.is_empty() {
                return Err(Error("conflicting_positive_terms"));
            }
            let mut terms = Vec::new();
            for s in &self.include_terms {
                let t = s.trim();
                if t.is_empty()
                    || t.len() > 256
                    || t.contains('|')
                    || t.chars().any(char::is_control)
                {
                    return Err(Error("invalid_term"));
                }
                if !terms.contains(&t) {
                    terms.push(t);
                }
            }
            // P5 splits a single space-separated string without a pipe as alternatives.
            if terms.len() == 1 && terms[0].contains(' ') {
                return Err(Error("ambiguous_positive_phrase"));
            }
            self.must_contain = terms.join("|");
        }
        if [
            &self.must_contain,
            &self.episode_filter,
            &self.category,
            &self.feed_label,
            &ctx.romaji_title,
        ]
        .iter()
        .any(|s| s.len() > MAX_NAME_BYTES || s.chars().any(char::is_control))
        {
            return Err(Error("invalid_rule_text"));
        }
        Ok(())
    }
    fn bind_feed(&mut self) -> Result<()> {
        if [self.bangumi_id, self.mikan_bangumi_id, self.subgroup_id].contains(&Some(0))
            || self.year.is_some_and(|y| !(1900..=2200).contains(&y))
        {
            return Err(Error("invalid_external_identity"));
        }
        if self.feed_url.is_empty() {
            let id = self.mikan_bangumi_id.ok_or(Error("feed_url_missing"))?;
            self.feed_url = format!("https://mikanani.me/RSS/Bangumi?bangumiId={id}");
            if let Some(group) = self.subgroup_id {
                self.feed_url.push_str(&format!("&subgroupid={group}"));
            }
        }
        self.feed_url = normalize_feed(&self.feed_url)?;
        let query = self.feed_url.split_once('?').map_or("", |(_, q)| q);
        for (key, expected) in [
            ("bangumiId", self.mikan_bangumi_id),
            ("subgroupid", self.subgroup_id),
        ] {
            let actual = query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .and_then(|(_, v)| number(v))
                .map(u64::from);
            if expected.is_some() && expected != actual {
                return Err(Error("feed_identity_mismatch"));
            }
        }
        Ok(())
    }
}

// Explicit qB fields only. Local binding and history stay outside the template.
pub(super) struct Rule {
    pub template: Value,
    pub positive: Vec<String>,
    pub negative: Vec<String>,
    ranges: Vec<(u32, u32)>,
    has_filter: bool,
    pub supported: bool,
}
fn number(s: &str) -> Option<u32> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}
fn range(part: &str) -> Option<(u32, u32)> {
    if let Some((a, b)) = part.trim().split_once('-') {
        let lo = number(a.trim())?;
        let hi = if b.trim().is_empty() {
            u32::MAX
        } else {
            number(b.trim())?
        };
        Some((lo, hi))
    } else {
        let ep = number(part.trim())?;
        Some((ep, ep))
    }
}
impl Rule {
    pub fn build(i: &SubscriptionIntent) -> Result<Self> {
        let filters = exclusions(&Filters {
            subtitle_pref: i.subtitle_pref,
            spec: i.spec.clone(),
            extra: i.extra_exclude.clone(),
        })?;
        let positive: Vec<_> = if i.must_contain.contains(' ') && !i.must_contain.contains('|') {
            i.must_contain
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        } else {
            i.must_contain
                .split('|')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        if positive.len() > 128
            || (!i.must_contain.is_empty() && positive.iter().all(|s| s.trim().is_empty()))
        {
            return Err(Error("invalid_term"));
        }
        let template = json!({
            "addPaused":false,"affectedFeeds":[i.feed_url],"assignedCategory":i.category,"enabled":false,
            "episodeFilter":i.episode_filter,"ignoreDays":0,"lastMatch":"","mustContain":i.must_contain,
            "mustNotContain":filters.must_not_contain,"previouslyMatchedEpisodes":[],"priority":0,
            "savePath":i.save_path,"smartFilter":false,"torrentContentLayout":null,
            "torrentParams":{"save_path":i.save_path.replace('\\',"/"),"category":i.category,"tags":[]},"useRegex":false
        });
        let has_filter = !i.episode_filter.trim().is_empty();
        let mut supported = true;
        let mut ranges = Vec::new();
        if has_filter {
            for part in i.episode_filter.split(';') {
                match range(part) {
                    Some((lo, hi)) if hi >= lo => ranges.push((lo, hi)),
                    _ => supported = false,
                }
            }
        }
        Ok(Self {
            template,
            positive,
            negative: filters.exclude,
            has_filter,
            ranges,
            supported,
        })
    }
    pub fn estimate(&self, title: &str, raw: Option<u32>) -> Vec<String> {
        let lower = title.to_lowercase();
        let contains = |s: &String| lower.contains(&s.to_lowercase());
        let mut reasons = Vec::new();
        if !self.positive.is_empty() && !self.positive.iter().any(contains) {
            reasons.push("must_contain_miss".into());
        }
        for t in self.negative.iter().filter(|s| contains(s)) {
            reasons.push(format!("must_not_contain_hit:{t}"));
        }
        if self.has_filter {
            match raw {
                None => reasons.push("episode_filter_no_episode".into()),
                Some(ep) if !self.ranges.iter().any(|&(a, b)| (a..=b).contains(&ep)) => {
                    reasons.push("episode_filter_miss".into())
                }
                _ => {}
            }
        }
        reasons
    }
}
