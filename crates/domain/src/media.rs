use crate::{Error, Result};
use serde::{Deserialize, Serialize};

pub const VIDEO: &[&str] = &[
    ".mp4", ".mkv", ".avi", ".ts", ".m4v", ".webm", ".mov", ".rmvb", ".flv",
];
pub const SIDECARS: &[&str] = &[
    ".nfo", ".srt", ".ass", ".ssa", ".vtt", ".sub", ".sup", ".idx", ".jpg", ".jpeg", ".png",
    ".webp", ".gif", ".bmp", ".tiff", ".txt", ".md", ".pdf", ".json", ".xml", ".csv", ".log",
    ".torrent", ".url", ".lnk", ".part", ".!qb", ".aria2", ".mp3", ".flac", ".wav", ".aac", ".ogg",
    ".m4a", ".opus",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    JiantiNeiqian,
    Jianri,
    JiantiNeifeng,
    Fanri,
    FantiNeiqian,
}
use Track::*;
const DEFAULT_TRACKS: [Track; 5] = [JiantiNeiqian, Jianri, JiantiNeifeng, Fanri, FantiNeiqian];
impl Track {
    fn details(self) -> (&'static str, i32) {
        match self {
            JiantiNeiqian => ("简体内嵌", 50),
            Jianri => ("简日双语", 40),
            JiantiNeifeng => ("简繁内封", 30),
            Fanri => ("繁日双语", 20),
            FantiNeiqian => ("繁体内嵌", 10),
        }
    }
    fn excludes(self) -> &'static [&'static str] {
        match self {
            JiantiNeiqian => &["简繁", "SC_TC", "简日", "JPSC", "繁日", "繁体", "CHT"],
            Jianri => &[
                "简繁",
                "SC_TC",
                "简体内嵌",
                "简体",
                "CHS",
                "繁日",
                "繁体",
                "CHT",
            ],
            JiantiNeifeng => &[
                "简体内嵌",
                "简体",
                "CHS",
                "简日双语",
                "简日内嵌",
                "JPSC",
                "繁日双语",
                "繁日内嵌",
                "繁体内嵌",
                "CHT",
            ],
            Fanri => &[
                "简繁",
                "SC_TC",
                "简日",
                "JPSC",
                "简体内嵌",
                "简体",
                "CHS",
                "繁体内嵌",
            ],
            FantiNeiqian => &[
                "简繁",
                "SC_TC",
                "简日",
                "JPSC",
                "繁日",
                "简体",
                "CHS",
                "简体内嵌",
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Subtitle {
    pub key: Option<Track>,
    pub label: &'static str,
    pub score: i32,
    pub recognized: bool,
    pub is_bilingual: bool,
    pub mux: &'static str,
}
fn token(text: &str, word: &str) -> bool {
    if !word.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return text.contains(word);
    }
    text.match_indices(word).any(|(i, _)| {
        let bytes = text.as_bytes();
        (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && !bytes
                .get(i + word.len())
                .is_some_and(u8::is_ascii_alphanumeric)
    })
}
pub fn subtitle(text: &str) -> Subtitle {
    const RULES: &[(Track, &[&str])] = &[
        (JiantiNeifeng, &["简繁", "SC_TC", "CHS&CHT", "CHS_CHT"]),
        (
            Jianri,
            &["简日", "JPSC", "JPS", "CHS&JPN", "CHS_JPN", "简中&日"],
        ),
        (JiantiNeiqian, &["简体", "简中", "CHS"]),
        (Fanri, &["繁日", "JPTC", "CHT&JPN", "CHT_JPN", "繁中&日"]),
        (FantiNeiqian, &["繁体", "繁中", "CHT", "BIG5"]),
    ];
    let upper = text.to_uppercase();
    let key = RULES
        .iter()
        .find(|(_, w)| w.iter().any(|t| token(&upper, t)))
        .map(|r| r.0);
    let (label, score) = key.map(Track::details).unwrap_or(("未识别", 0));
    let mux = if upper.contains("EXTERNAL") || text.contains("外挂") || text.contains("外置") {
        "external"
    } else if text.contains("内封") {
        "softmux"
    } else if text.contains("内嵌") {
        "hardmux"
    } else {
        "unknown"
    };
    Subtitle {
        key,
        label,
        score,
        recognized: key.is_some(),
        is_bilingual: matches!(key, Some(Jianri | Fanri)) || text.contains("双语"),
        mux,
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Preferences {
    pub subtitle_order: Vec<Track>,
    pub subtitle_pref: Option<Track>,
    pub strict_subtitle: bool,
    pub containers: Vec<String>,
}
impl Preferences {
    pub(crate) fn score(&self, key: Option<Track>) -> i32 {
        let Some(track) = key else { return -100 };
        let order = if self.subtitle_order.is_empty() {
            &DEFAULT_TRACKS[..]
        } else {
            &self.subtitle_order
        };
        let index = order.iter().position(|&t| t == track);
        match self.subtitle_pref {
            Some(p) if p == track => 1000,
            Some(_) => -100 + (order.len() - index.unwrap_or(order.len())) as i32,
            None => track.details().1 + index.map_or(-500, |i| 500 - i as i32 * 50),
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Spec {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub bitdepth: Option<String>,
    pub container: Option<String>,
    pub audio: Option<String>,
    pub ai_upscale: bool,
    pub declared_resolution: Option<String>,
}

pub(crate) fn container(text: &str) -> Result<Option<String>> {
    if let Some(m) =
        rx!(r"\.(mkv|mp4|m4v|avi|webm|ts|mov|rmvb|flv)(?:\.(mkv|mp4))?(?=$|[\s\[\]【】])")
            .captures(text)?
    {
        return Ok(Some(
            m.get(2)
                .unwrap_or_else(|| m.get(1).unwrap())
                .as_str()
                .to_ascii_lowercase(),
        ));
    }
    for m in rx!(r"[\[【]([^\]】]+)[\]】]").captures_iter(text) {
        if let Some(first) = m?[1].split_whitespace().next() {
            let tag = first.to_ascii_lowercase();
            if matches!(tag.as_str(), "mkv" | "mp4") {
                return Ok(Some(tag));
            }
        }
    }
    Ok(None)
}

pub(crate) fn spec(s: &str, container: Option<String>) -> Result<Spec> {
    let ai_upscale = rx!(
        r"(?:^|[^A-Z0-9])AI\s*[-_ ]?\s*(?:2160|1440|1080|720)\s*P?(?:$|[^A-Z0-9])|AI[-_ ]?UPSCAL\w*"
    )
    .is_match(s)?;
    let mut resolution = None;
    'res: for (resolution_tag, pattern) in [
        (
            "2160",
            rx!(r"(?:2160\s*P|4K|UHD|3840\s*[X×]\s*2160)(?:$|[^A-Z0-9])"),
        ),
        (
            "1440",
            rx!(r"(?:1440\s*P|2K|2560\s*[X×]\s*1440)(?:$|[^A-Z0-9])"),
        ),
        (
            "1080",
            rx!(r"(?:1080\s*P|1920\s*[X×]\s*1080)(?:$|[^A-Z0-9])"),
        ),
        ("720", rx!(r"(?:720\s*P|1280\s*[X×]\s*720)(?:$|[^A-Z0-9])")),
    ] {
        for m in pattern.find_iter(s) {
            let before = &s[..m?.start()];
            if before.to_ascii_uppercase().ends_with("AI")
                || !before
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                resolution = Some(resolution_tag.to_owned());
                break 'res;
            }
        }
    }
    let first = |rules: &[(&str, &fancy_regex::Regex)]| -> Result<Option<String>> {
        for &(label, re) in rules {
            if re.is_match(s)? {
                return Ok(Some(label.into()));
            }
        }
        Ok(None)
    };
    let source = first(&[
        (
            "BD",
            rx!(r"(?:^|[^A-Z0-9])(?:BDRIP|BDMV|BLU-?RAY|BD-?BOX|BD)(?:$|[^A-Z0-9])"),
        ),
        ("WEB-DL", rx!(r"(?:^|[^A-Z0-9])WEB[-_ ]?DL(?:$|[^A-Z0-9])")),
        ("WEBRip", rx!(r"(?:^|[^A-Z0-9])WEB[-_ ]?RIP(?:$|[^A-Z0-9])")),
        (
            "TV",
            rx!(r"(?:^|[^A-Z0-9])(?:TVRIP|HDTV|TV)(?:$|[^A-Z0-9])"),
        ),
    ])?;
    let codec = first(&[
        (
            "HEVC",
            rx!(r"(?:^|[^A-Z0-9])(?:HEVC|H[._ -]?265|X265)(?:$|[^A-Z0-9])"),
        ),
        (
            "AVC",
            rx!(r"(?:^|[^A-Z0-9])(?:AVC|H[._ -]?264|X264)(?:$|[^A-Z0-9])"),
        ),
    ])?;
    let bitdepth = first(&[
        (
            "10",
            rx!(r"(?:^|[^A-Z0-9])10\s*[-_ ]?\s*BIT(?:$|[^A-Z0-9])"),
        ),
        ("8", rx!(r"(?:^|[^A-Z0-9])8\s*[-_ ]?\s*BIT(?:$|[^A-Z0-9])")),
    ])?;
    let audio = rx!(r"(?:^|[^A-Z0-9])(AAC(?:\s*2\.0)?|FLAC|DTS(?:-HD)?|AC3|E-?AC3)(?:$|[^A-Z0-9])")
        .captures(s)?
        .map(|m| m[1].split_whitespace().collect::<String>().to_uppercase());
    Ok(Spec {
        declared_resolution: resolution.clone(),
        resolution,
        source,
        codec,
        bitdepth,
        audio,
        container,
        ai_upscale,
    })
}

type Vocabulary = &'static [(&'static str, &'static [&'static str])];
const DIMENSIONS: [Vocabulary; 4] = [
    &[
        ("2160", &["2160p", "4K"]),
        ("1440", &["1440p"]),
        ("1080", &["1080p"]),
        ("720", &["720p"]),
    ],
    &[
        ("BD", &["BDRip", "BluRay", "BDMV"]),
        ("WEB-DL", &["WEB-DL", "WEBDL"]),
        ("WEBRip", &["WEBRip"]),
        ("TV", &["TVRip", "HDTV"]),
    ],
    &[
        ("HEVC", &["HEVC", "x265", "H.265"]),
        ("AVC", &["AVC", "x264", "H.264"]),
    ],
    &[("10", &["10bit"]), ("8", &["8bit"])],
];
impl Spec {
    fn dimensions(&self) -> [Option<&str>; 4] {
        [
            self.resolution.as_deref(),
            self.source.as_deref(),
            self.codec.as_deref(),
            self.bitdepth.as_deref(),
        ]
    }
    pub(crate) fn rank(&self) -> [usize; 4] {
        let dims = self.dimensions();
        let mut out = std::array::from_fn(|i| {
            DIMENSIONS[i]
                .iter()
                .position(|(v, _)| Some(*v) == dims[i])
                .unwrap_or(DIMENSIONS[i].len())
        });
        if self.ai_upscale {
            out[0] += 100;
        }
        out
    }
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Intent {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub bitdepth: Option<String>,
    pub container: Option<String>,
    pub forbid_ai_upscale: bool,
}
impl Intent {
    fn dimensions(&self) -> [Option<&str>; 4] {
        [
            self.resolution.as_deref(),
            self.source.as_deref(),
            self.codec.as_deref(),
            self.bitdepth.as_deref(),
        ]
    }
    pub(crate) fn validate(&self) -> Result<()> {
        for (value, terms) in self.dimensions().into_iter().zip(DIMENSIONS) {
            if value.is_some_and(|v| !terms.iter().any(|x| x.0 == v)) {
                return Err(Error("unsupported_spec"));
            }
        }
        if self
            .container
            .as_ref()
            .is_some_and(|c| !VIDEO.contains(&format!(".{c}").as_str()))
        {
            return Err(Error("unsupported_container"));
        }
        Ok(())
    }
    pub fn accepts(&self, s: &Spec) -> bool {
        !(s.ai_upscale && (self.forbid_ai_upscale || self.resolution.is_some()))
            && (self.container.is_none() || self.container == s.container)
            && self
                .dimensions()
                .into_iter()
                .zip(s.dimensions())
                .all(|(want, got)| want.is_none() || want == got)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Filters {
    pub subtitle_pref: Option<Track>,
    pub spec: Intent,
    pub extra: Vec<String>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exclusions {
    pub exclude: Vec<String>,
    pub must_not_contain: String,
}
pub fn exclusions(f: &Filters) -> Result<Exclusions> {
    f.spec.validate()?;
    if f.extra.len() > 128 {
        return Err(Error("too_many_terms"));
    }
    let mut terms = Vec::new();
    let mut add = |s: &str| {
        let value = s.trim().to_owned();
        if !value.is_empty() && !terms.contains(&value) {
            terms.push(value)
        }
    };
    if let Some(t) = f.subtitle_pref {
        for word in t.excludes() {
            add(word)
        }
    }
    for (wanted, options) in f.spec.dimensions().into_iter().zip(DIMENSIONS) {
        if let Some(value) = wanted {
            for &(other, words) in options {
                if other != value {
                    for word in words {
                        add(word)
                    }
                }
            }
        }
    }
    if let Some(c) = &f.spec.container {
        for t in ["mkv", "mp4"] {
            if t != c {
                add(&format!("[{}]", t.to_ascii_uppercase()))
            }
        }
    }
    for word in &f.extra {
        if word.len() > 256 || word.contains('|') || word.chars().any(char::is_control) {
            return Err(Error("invalid_term"));
        }
        add(word);
    }
    Ok(Exclusions {
        must_not_contain: terms.join("|"),
        exclude: terms,
    })
}
