//! Shared Appendix C strings, name marking helpers, comment joining, and XML attribute quoting.
//!
//! These constants must stay byte-identical to `ocm/untrimmed.py`, `ocm/build_defdb.py`,
//! and `esys/agent.js`.

/// Suffix appended once to every function name not proven for the current CAFD version.
pub const UNVERIFIED: &str = " (?)";

/// Alias for `UNVERIFIED` used for field-position fallback matches (`ocm/untrimmed.py`).
pub const POS_MARK: &str = " (?)";

/// Comment note when a BMW untrimmed name was matched by field position only.
pub const POS_NOTE: &str =
    "BMW untrimmed name from another version of this CAFD, matched by field position only (this group's layout isn't packaged): unverified";

/// Comment note when a name was realigned from an E-Sys Plus reference CAFD.
pub const TRANSFER_NOTE: &str =
    "Name from E-Sys Plus's reference CAFD, matched to this version by field, value codes and coding rules; not BMW's own name for this version: unverified, check before coding";

/// Comment note when a BMW untrimmed layout matched, but the function has value codes unnamed there.
pub const VALUES_NOTE: &str =
    "BMW name from a version with the same layout, but this function has value codes that version doesn't name (the field may have been reused): unverified";

/// Prefix for the note shown when BMW named a field differently across versions of the same layout.
pub const VERSIONS_NOTE_PREFIX: &str =
    "BMW names this field differently in other versions with the same layout; this name is from ";

/// Prefix for the comment noting an alternative name from E-Sys Plus's reference.
pub const ESYSPLUS_NAME_NOTE_PREFIX: &str = "E-Sys Plus's reference names this field ";

/// Prefix of the rejection reason written by `vet()` when BMW's own name differs; parsed by `agent.js`.
pub const DIFFERS: &str = "BMW's own name for this field in this layout is ";

/// Separator joining multiple comment segments.
pub const COMMENT_JOINER: &str = " | ";

/// Format the version-difference note for `near` (e.g. `Some("008_010_220")` or `None`).
pub fn versions_note(near: Option<&str>) -> String {
    match near.filter(|s| !s.is_empty()) {
        Some(ver) => {
            format!("{VERSIONS_NOTE_PREFIX}{ver}, the nearest packaged version: unverified")
        }
        None => format!("{VERSIONS_NOTE_PREFIX}another version: unverified"),
    }
}

/// Format the comment noting E-Sys Plus's reference name for a field.
pub fn esysplus_name_note(name: &str) -> String {
    format!("{ESYSPLUS_NAME_NOTE_PREFIX}{name}")
}

/// Format the unverified override note for a source label (e.g. `"a names file"`).
pub fn unverified_note(source_label: &str) -> String {
    format!(
        "Name from {source_label} for any version of this CAFD, not checked for this version: unverified"
    )
}

/// Map an override `source` key to its human-readable label for [`unverified_note`].
pub fn source_label(source: &str) -> Option<&'static str> {
    match source {
        "community" => Some("a names file"),
        "contributed" => Some("a contributed definition"),
        "sheet" | "cheatsheet" => Some("a cheat sheet"),
        "legacy" => Some("a legacy names file"),
        _ => None,
    }
}

/// Append `UNVERIFIED` (`" (?)"`) to `name` once, trimming surrounding whitespace.
pub fn mark(name: &str) -> String {
    let n = name.trim();
    if n.ends_with(UNVERIFIED.trim()) {
        n.to_string()
    } else {
        format!("{n}{UNVERIFIED}")
    }
}

/// Strip a trailing `"(?)"` marker and surrounding whitespace from `name`.
pub fn unmark(name: &str) -> &str {
    let n = name.trim();
    match n.strip_suffix(UNVERIFIED.trim()) {
        Some(stripped) => stripped.trim_end(),
        None => n,
    }
}

/// Join non-empty comment segments with `" | "`.
pub fn join_comments(parts: &[Option<&str>]) -> String {
    let mut out = String::new();
    for part in parts.iter().flatten() {
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(COMMENT_JOINER);
        }
        out.push_str(part);
    }
    out
}

/// Quote and escape an XML attribute value identically to Python's `xml.sax.saxutils.quoteattr`.
pub fn xml_quoteattr(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len() + 2);
    for ch in s.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            '\t' => escaped.push_str("&#9;"),
            _ => escaped.push(ch),
        }
    }
    if escaped.contains('"') && !escaped.contains('\'') {
        format!("'{escaped}'")
    } else {
        let quoted = escaped.replace('"', "&quot;");
        format!("\"{quoted}\"")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appendix_c_constants_exact() {
        assert_eq!(UNVERIFIED, " (?)");
        assert_eq!(POS_MARK, " (?)");
        assert_eq!(
            POS_NOTE,
            "BMW untrimmed name from another version of this CAFD, matched by field position only (this group's layout isn't packaged): unverified"
        );
        assert_eq!(
            TRANSFER_NOTE,
            "Name from E-Sys Plus's reference CAFD, matched to this version by field, value codes and coding rules; not BMW's own name for this version: unverified, check before coding"
        );
        assert_eq!(
            VALUES_NOTE,
            "BMW name from a version with the same layout, but this function has value codes that version doesn't name (the field may have been reused): unverified"
        );
        assert_eq!(
            versions_note(Some("008_010_220")),
            "BMW names this field differently in other versions with the same layout; this name is from 008_010_220, the nearest packaged version: unverified"
        );
        assert_eq!(
            versions_note(None),
            "BMW names this field differently in other versions with the same layout; this name is from another version: unverified"
        );
        assert_eq!(
            versions_note(Some("")),
            "BMW names this field differently in other versions with the same layout; this name is from another version: unverified"
        );
        assert_eq!(
            esysplus_name_note("FOO_BAR"),
            "E-Sys Plus's reference names this field FOO_BAR"
        );
        assert_eq!(DIFFERS, "BMW's own name for this field in this layout is ");
        assert_eq!(
            unverified_note("a names file"),
            "Name from a names file for any version of this CAFD, not checked for this version: unverified"
        );
        assert_eq!(source_label("community"), Some("a names file"));
        assert_eq!(source_label("contributed"), Some("a contributed definition"));
        assert_eq!(source_label("sheet"), Some("a cheat sheet"));
        assert_eq!(source_label("cheatsheet"), Some("a cheat sheet"));
        assert_eq!(source_label("legacy"), Some("a legacy names file"));
        assert_eq!(source_label("local"), None);
        assert_eq!(COMMENT_JOINER, " | ");
    }

    #[test]
    fn mark_and_unmark_idempotent() {
        assert_eq!(mark("LM_VARIANTE"), "LM_VARIANTE (?)");
        assert_eq!(mark("  LM_VARIANTE  "), "LM_VARIANTE (?)");
        assert_eq!(mark("LM_VARIANTE (?)"), "LM_VARIANTE (?)");
        assert_eq!(mark("LM_VARIANTE(?)"), "LM_VARIANTE(?)");
        assert_eq!(unmark("LM_VARIANTE (?)"), "LM_VARIANTE");
        assert_eq!(unmark("  LM_VARIANTE (?)  "), "LM_VARIANTE");
        assert_eq!(unmark("LM_VARIANTE"), "LM_VARIANTE");
    }

    #[test]
    fn join_comments_skips_none_and_empty() {
        assert_eq!(join_comments(&[None, Some(""), Some("a")]), "a");
        assert_eq!(
            join_comments(&[Some("first"), None, Some(""), Some("second"), Some("third")]),
            "first | second | third"
        );
        assert_eq!(join_comments(&[None, Some("")]), "");
    }

    #[test]
    fn xml_quoteattr_matches_python_saxutils() {
        assert_eq!(xml_quoteattr("hello"), "\"hello\"");
        assert_eq!(xml_quoteattr("a & b < c > d"), "\"a &amp; b &lt; c &gt; d\"");
        assert_eq!(xml_quoteattr("line1\nline2\r\t!"), "\"line1&#10;line2&#13;&#9;!\"");
        assert_eq!(xml_quoteattr("say \"hi\""), "'say \"hi\"'");
        assert_eq!(xml_quoteattr("it's fine"), "\"it's fine\"");
        assert_eq!(
            xml_quoteattr("it's \"both\" & <more>"),
            "\"it's &quot;both&quot; &amp; &lt;more&gt;\""
        );
    }
}
