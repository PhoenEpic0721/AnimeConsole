//! Fill-only episode metadata decisions. The caller collects facts from checked handles.
//! This module cannot open a path, schedule a write, or request a Jellyfin refresh.
use crate::metadata::{Episode, Title};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileIdentity {
    pub volume: u32,
    pub index: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sidecar {
    /// The expected name was checked under the verified library directory.
    Absent,
    Present,
    Unknown,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Facts {
    pub season: u32,
    pub episode: u32,
    pub recorded: FileIdentity,
    pub target: FileIdentity,
    pub source: FileIdentity,
    pub target_links: u32,
    pub sidecar: Sidecar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Block {
    InvalidEpisode,
    FileIdentityMismatch,
    SidecarUnknown,
    TitlePending,
    EpisodeAmbiguous,
    UnrenderableMetadata,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Decision {
    PreserveExisting,
    Pending(Block),
    Prepare { content: String, sha256: String },
}

pub fn decide(facts: &Facts, metadata: Option<&Episode>) -> Decision {
    if facts.season == 0 || facts.episode == 0 {
        return Decision::Pending(Block::InvalidEpisode);
    }
    match facts.sidecar {
        Sidecar::Present => return Decision::PreserveExisting,
        Sidecar::Unknown => return Decision::Pending(Block::SidecarUnknown),
        Sidecar::Absent => (),
    }
    if facts.recorded.index == 0
        || facts.recorded.volume == 0
        || facts.recorded.bytes == 0
        || facts.target != facts.recorded
        || facts.source != facts.recorded
        || facts.target_links < 2
    {
        return Decision::Pending(Block::FileIdentityMismatch);
    }
    match metadata {
        Some(Episode::Available(info)) => match render(facts, info) {
            Some(content) => Decision::Prepare {
                sha256: format!("{:x}", Sha256::digest(content.as_bytes())),
                content,
            },
            None => Decision::Pending(Block::UnrenderableMetadata),
        },
        Some(Episode::DuplicateNumber) => Decision::Pending(Block::EpisodeAmbiguous),
        _ => Decision::Pending(Block::TitlePending),
    }
}

fn escape(s: &str, max_bytes: usize) -> Option<String> {
    if s.len() > max_bytes {
        return None;
    }
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t'
            | '\r'
            | '\n'
            | '\u{20}'..='\u{d7ff}'
            | '\u{e000}'..='\u{fffd}'
            | '\u{10000}'..='\u{10ffff}' => out.push(c),
            _ => return None,
        }
    }
    Some(out)
}

fn render(facts: &Facts, info: &Title) -> Option<String> {
    if info.id == 0 || info.title.trim().is_empty() {
        return None;
    }
    let title = escape(info.title.trim(), 4096)?;
    let date = info.airdate.as_str();
    let aired = if NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .is_some_and(|parsed| parsed.to_string() == date)
    {
        format!("  <aired>{date}</aired>\n")
    } else {
        String::new()
    };
    let plot = if info.description.is_empty() {
        String::new()
    } else {
        format!("  <plot>{}</plot>\n", escape(&info.description, 65_536)?)
    };
    Some(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<episodedetails>\n  <title>{title}</title>\n  <season>{}</season>\n  <episode>{}</episode>\n  <uniqueid type=\"Bangumi\" default=\"true\">{}</uniqueid>\n{aired}{plot}</episodedetails>\n",
        facts.season, facts.episode, info.id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Facts, Episode) {
        let id = FileIdentity {
            volume: 1,
            index: 2,
            bytes: 3,
        };
        (
            Facts {
                season: 1,
                episode: 9,
                recorded: id,
                target: id,
                source: id,
                target_links: 2,
                sidecar: Sidecar::Absent,
            },
            Episode::Available(Title {
                id: 49,
                title: "云 & <海>".into(),
                airdate: "2026-12-26".into(),
                description: "故事 \"一\"".into(),
            }),
        )
    }

    #[test]
    fn render_escapes_xml_and_digest_covers_exact_bytes() {
        let (facts, ep) = setup();
        let Decision::Prepare { content, sha256 } = decide(&facts, Some(&ep)) else {
            panic!("expected NFO")
        };
        assert!(content.contains("<title>云 &amp; &lt;海&gt;</title>"));
        assert!(content.contains("<episode>9</episode>"));
        assert!(content.contains("<aired>2026-12-26</aired>"));
        assert!(content.contains("<plot>故事 &quot;一&quot;</plot>"));
        assert_eq!(sha256, format!("{:x}", Sha256::digest(content.as_bytes())));
    }

    #[test]
    fn cannot_prepare_unknown_sidecar_changed_identity_or_missing_metadata() {
        let (mut facts, ep) = setup();
        assert_eq!(decide(&facts, None), Decision::Pending(Block::TitlePending));
        assert_eq!(
            decide(&facts, Some(&Episode::DuplicateNumber)),
            Decision::Pending(Block::EpisodeAmbiguous)
        );
        facts.target_links = 1;
        assert_eq!(
            decide(&facts, Some(&ep)),
            Decision::Pending(Block::FileIdentityMismatch)
        );
        facts.target_links = 2;
        facts.source.index = 4;
        assert_eq!(
            decide(&facts, Some(&ep)),
            Decision::Pending(Block::FileIdentityMismatch)
        );
        facts.sidecar = Sidecar::Unknown;
        assert_eq!(
            decide(&facts, Some(&ep)),
            Decision::Pending(Block::SidecarUnknown)
        );
        facts.sidecar = Sidecar::Present;
        assert_eq!(decide(&facts, Some(&ep)), Decision::PreserveExisting);
    }

    #[test]
    fn invalid_xml_is_blocked_and_unknown_date_is_omitted() {
        let (facts, Episode::Available(mut title)) = setup() else {
            unreachable!()
        };
        title.airdate = "0000-00-00".into();
        let Decision::Prepare { content, .. } = decide(&facts, Some(&Episode::Available(title)))
        else {
            panic!("expected NFO")
        };
        assert!(!content.contains("<aired>"));
        let (_, Episode::Available(mut title)) = setup() else {
            unreachable!()
        };
        title.title.push('\0');
        assert_eq!(
            decide(&facts, Some(&Episode::Available(title))),
            Decision::Pending(Block::UnrenderableMetadata)
        );
    }
}
