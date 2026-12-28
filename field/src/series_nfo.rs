use quick_xml::{Reader, events::Event};

/// Ownership must be expressed by a direct child of the single tvshow element.
/// Reject DTDs, entity references, nested identifiers and conflicting IDs.
pub(super) fn matches(bytes: &[u8], subject: u64) -> bool {
    checked(bytes, subject).is_some()
}

fn checked(bytes: &[u8], subject: u64) -> Option<()> {
    if subject == 0 || bytes.contains(&0) {
        return None;
    }
    let mut reader = Reader::from_str(std::str::from_utf8(bytes).ok()?);
    reader.config_mut().check_comments = true;
    reader.config_mut().expand_empty_elements = true;
    let mut depth = 0_u8;
    let mut root = false;
    let mut declaration = false;
    let mut found = false;
    let mut id_text = None::<String>;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => {
                let name = e.name();
                let name = name.as_ref();
                if id_text.is_some() || depth == 32 {
                    return None;
                }
                let mut provider = false;
                for attr in e.attributes() {
                    let attr = attr.ok()?;
                    if attr.key.as_ref() == "type" {
                        provider = attr.value.trim().eq_ignore_ascii_case("bangumi");
                    }
                    // An XML namespace would change the meaning of unqualified tags.
                    if attr.key.as_ref() == "xmlns" || attr.key.as_ref().starts_with("xmlns:") {
                        return None;
                    }
                }
                if depth == 0 {
                    if root || name != "tvshow" {
                        return None;
                    }
                    root = true;
                } else if depth == 1 && (name == "bangumiid" || (name == "uniqueid" && provider)) {
                    id_text = Some(String::new());
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.checked_sub(1)?;
                if let Some(value) = id_text.take() {
                    if depth != 1 || value.trim() != subject.to_string() {
                        return None;
                    }
                    found = true;
                }
            }
            Event::Text(value) => {
                let value = value.as_ref();
                if let Some(text) = &mut id_text {
                    text.push_str(value);
                } else if depth == 0 && !value.trim().is_empty() {
                    return None;
                }
            }
            Event::Decl(e) if !root && !declaration => {
                if e.version().ok()?.as_ref() != "1.0"
                    || e.encoding().is_some_and(|v| {
                        !v.is_ok_and(|encoding| encoding.eq_ignore_ascii_case("utf-8"))
                    })
                {
                    return None;
                }
                declaration = true;
            }
            Event::Comment(_) if id_text.is_none() => (),
            Event::GeneralRef(e) if depth > 0 && id_text.is_none() => {
                // Standard XML escapes elsewhere in the metadata are harmless.
                if !matches!(e.as_ref(), "amp" | "lt" | "gt" | "apos" | "quot")
                    && e.resolve_char_ref().ok()?.is_none()
                {
                    return None;
                }
            }
            Event::CData(_) if depth > 0 && id_text.is_none() => (),
            Event::Eof if root && depth == 0 && found => return Some(()),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn only_unambiguous_direct_bangumi_id_proves_ownership() {
        for valid in [
            "<tvshow><uniqueid type='Bangumi'>123</uniqueid></tvshow>",
            "<?xml version='1.0'?><tvshow><title>Sea &amp; Sky</title><bangumiid> 123 </bangumiid></tvshow>",
            "<tvshow><other/><uniqueid type='bangumi'>123</uniqueid><bangumiid>123</bangumiid></tvshow>",
        ] {
            assert!(matches(valid.as_bytes(), 123), "{valid}");
        }
        for invalid in [
            "<tvshow><uniqueid type='Bangumi'>123</uniqueid><bangumiid>124</bangumiid></tvshow>",
            "<tvshow><wrapper><bangumiid>123</bangumiid></wrapper></tvshow>",
            "<tvshow xmlns='other'><bangumiid>123</bangumiid></tvshow>",
            "<tvshow><bangumiid>12<!-- hidden -->3</bangumiid></tvshow>",
            "<!DOCTYPE tvshow><tvshow><bangumiid>123</bangumiid></tvshow>",
            "<tvshow><bangumiid>&#49;23</bangumiid></tvshow>",
            "<tvshow><bangumiid>123</bangumiid></tvshow><tvshow/>",
            "<tvshow><bangumiid>123</tvshow>",
        ] {
            assert!(!matches(invalid.as_bytes(), 123), "{invalid}");
        }
    }
}
