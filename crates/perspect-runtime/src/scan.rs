//! A scanner for the fleet's JSON shapes — deliberately NOT a JSON parser.
//!
//! The family rule is no third-party dependencies, and the shapes we read are
//! declared and flat: `box-state/v1` snapshots and any JSON-lines stream that
//! carries numbers at a known key path. So this module does exactly three
//! things — find `"key":`, then take either a number token or the balanced
//! `{...}` that follows — which is the same tradeoff `perspect-lab`'s
//! `parse_box_state` made in 0.2 ("not a general JSON parser — a scanner for
//! exactly this schema, honest about it").
//!
//! Known, accepted limits `[design]`:
//! * keys are located by substring search, so a key name that also appears
//!   *inside a string value* earlier in the document can mislead a lookup.
//!   Fleet producers do not quote these key names in their values.
//! * string values are returned verbatim; `\"`-style escapes are not
//!   interpreted (fleet keys and rail names contain no escapes).
//! * only numbers and objects are addressable. Arrays are skipped over.

/// Skip ASCII whitespace forward from `i`.
fn ws(text: &str, mut i: usize) -> usize {
    let b = text.as_bytes();
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// A number literal at or after `i`: `(value, index just past it)`.
///
/// Accepts the JSON number grammar's characters (`-`, digits, `.`, `e`/`E`,
/// `+`) and lets `f64::from_str` decide validity, so `1e6`, `-475` and
/// `1798684059.642` all work.
pub fn number(text: &str, i: usize) -> Option<(f64, usize)> {
    let b = text.as_bytes();
    let mut j = ws(text, i);
    let start = j;
    while j < b.len() && (b[j].is_ascii_digit() || matches!(b[j], b'-' | b'+' | b'.' | b'e' | b'E'))
    {
        j += 1;
    }
    if j == start {
        return None;
    }
    Some((text[start..j].parse().ok()?, j))
}

/// A string literal at `i` (which must point at the opening quote):
/// `(content, index just past the closing quote)`.
pub fn string(text: &str, i: usize) -> Option<(&str, usize)> {
    let b = text.as_bytes();
    if b.get(i) != Some(&b'"') {
        return None;
    }
    let end = text[i + 1..].find('"')? + i + 1;
    Some((&text[i + 1..end], end + 1))
}

/// The `"key"` member header: index just past its `:` (None when the key is
/// absent or is not followed by a colon).
fn member_at(text: &str, key: &str) -> Option<usize> {
    let pat = format!("\"{key}\"");
    let mut from = 0usize;
    loop {
        let at = text[from..].find(&pat)? + from;
        let after = at + pat.len();
        let colon = ws(text, after);
        if text.as_bytes().get(colon) == Some(&b':') {
            return Some(ws(text, colon + 1));
        }
        from = after;
    }
}

/// The contents of the object at `"key": { ... }`, braces excluded.
pub fn object_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut i = member_at(text, key)?;
    if text.as_bytes().get(i) != Some(&b'{') {
        return None;
    }
    let open = i;
    let mut depth = 0usize;
    let mut in_str = false;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let c = bytes[i];
        if in_str {
            if c == b'"' {
                in_str = false;
            }
        } else {
            match c {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&text[open + 1..i]);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// The string at `"key": "..."`, verbatim (fleet producers emit no escapes).
pub fn string_after_key<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let i = member_at(text, key)?;
    string(text, ws(text, i)).map(|(s, _)| s)
}

/// The number at `"key": n`.
pub fn member_number(text: &str, key: &str) -> Option<f64> {
    number(text, member_at(text, key)?).map(|(v, _)| v)
}

/// Follow a `>`-separated key path into a document and read the number there:
/// `rails_uw>VDD_GPU`, `thermals_mC>tj-thermal(thermal_zone0)>temp`.
///
/// `>` rather than `.` because the fleet's own keys contain dots
/// (`freqs_khz` has a member `8188050000.vic`), and escaping would cost more
/// than picking a separator that never appears in a box-state key.
pub fn path_number(text: &str, path: &str) -> Option<f64> {
    let segs: Vec<&str> = path.split('>').filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return None;
    }
    let mut cur = text.to_string();
    for (k, seg) in segs.iter().enumerate() {
        if k + 1 == segs.len() {
            return member_number(&cur, seg);
        }
        cur = object_after(&cur, seg)?.to_string();
    }
    None
}

/// The `>`-separated path's first segment (the container a field lives in),
/// for the tape's provenance block.
pub fn head_segment(path: &str) -> &str {
    path.split('>').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{"schema":"box-state/v1","unix_ts":1798684059.642,"load":[7.26,6.45],"rails_uw":{"VDD_GPU":13376960,"VIN_SYS_5V0":9274720},"thermals_mC":{"tj-thermal(thermal_zone0)":{"temp":48156,"trip":114500}},"freqs_khz":{"gpu-gpc-0":1575000000}}"#;

    #[test]
    fn reads_flat_and_nested_numbers() {
        assert_eq!(member_number(DOC, "unix_ts"), Some(1798684059.642));
        assert_eq!(path_number(DOC, "rails_uw>VDD_GPU"), Some(13376960.0));
        assert_eq!(
            path_number(DOC, "thermals_mC>tj-thermal(thermal_zone0)>temp"),
            Some(48156.0)
        );
        assert_eq!(path_number(DOC, "freqs_khz>gpu-gpc-0"), Some(1575000000.0));
    }

    #[test]
    fn missing_paths_are_none_not_guessed() {
        assert_eq!(path_number(DOC, "rails_uw>NOPE"), None);
        assert_eq!(path_number(DOC, "load>x"), None);
        assert_eq!(path_number(DOC, ""), None);
        // A container is not a number.
        assert_eq!(path_number(DOC, "rails_uw"), None);
    }

    #[test]
    fn object_boundary_ignores_nested_braces() {
        let inner = object_after(DOC, "thermals_mC").expect("thermals object");
        assert!(inner.starts_with("\"tj-thermal"));
        assert!(inner.ends_with("114500}"));
        assert_eq!(head_segment("rails_uw>VDD_GPU"), "rails_uw");
    }

    #[test]
    fn number_tokens_cover_the_fleet_shapes() {
        for (txt, want) in [
            ("1e6", 1_000_000.0),
            ("  -475", -475.0),
            ("1798684059.642,", 1798684059.642),
        ] {
            assert_eq!(number(txt, 0).map(|(v, _)| v), Some(want));
        }
        assert_eq!(number("abc", 0), None);
    }
}
