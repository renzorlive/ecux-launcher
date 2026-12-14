//! XML attribute values exactly as a conforming parser (Python's ElementTree / expat) reports them.
//!
//! quick-xml's `decode_and_unescape_value` only resolves references. XML 1.0 also normalises an attribute value
//! (§2.11 line ends, §3.3.3 attribute-value normalisation): CR LF and lone CR become LF, then every literal tab, CR
//! and LF becomes a space. Character references such as `&#9;` are kept as written. Without this, a community cheat
//! sheet with tabs inside `description="..."` put raw tabs into `names_cheats.tsv`, which split the row and dropped
//! the `[source]` tag (0000023F, 0000067B, 00000A3F from `ekfxisid.xml`).

use std::borrow::Cow;

use quick_xml::encoding::Decoder;
use quick_xml::events::attributes::Attribute;

/// Normalise the literal whitespace of a raw (still escaped) attribute value.
pub fn normalize_raw(raw: &str) -> Cow<'_, str> {
    if !raw.contains(['\t', '\r', '\n']) {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(
        raw.replace("\r\n", "\n")
            .chars()
            .map(|c| if matches!(c, '\t' | '\r' | '\n') { ' ' } else { c })
            .collect(),
    )
}

/// Decode, normalise and unescape an attribute value (drop-in for `decode_and_unescape_value`).
pub fn value(attr: &Attribute<'_>, decoder: Decoder) -> Result<Cow<'static, str>, String> {
    let raw = decoder.decode(&attr.value).map_err(|e| e.to_string())?;
    let norm = normalize_raw(&raw);
    quick_xml::escape::unescape(&norm)
        .map(|v| Cow::Owned(v.into_owned()))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::events::Event;
    use quick_xml::Reader;

    fn first_attr(xml: &str) -> String {
        let mut r = Reader::from_str(xml);
        loop {
            match r.read_event().unwrap() {
                Event::Start(e) | Event::Empty(e) => {
                    let a = e.attributes().flatten().next().unwrap();
                    return value(&a, r.decoder()).unwrap().into_owned();
                }
                Event::Eof => panic!("no element"),
                _ => {}
            }
        }
    }

    #[test]
    fn literal_whitespace_becomes_spaces_like_expat() {
        assert_eq!(first_attr("<a d=\"x\t\ty\"/>"), "x  y");
        assert_eq!(first_attr("<a d=\"x\r\ny\"/>"), "x y");
        assert_eq!(first_attr("<a d=\"x\ry\ny\"/>"), "x y y");
        // character references are not normalised
        assert_eq!(first_attr("<a d=\"x&#9;y&#10;z\"/>"), "x\ty\nz");
        assert_eq!(first_attr("<a d=\"a &amp; b &lt; c\"/>"), "a & b < c");
    }
}
