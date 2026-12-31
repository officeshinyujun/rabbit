//! YAML frontmatter handling for `SKILL.md` files.

use serde_yaml_ng::Value;

/// A file split into its optional frontmatter text and the body after it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Split<'a> {
    /// Raw YAML between the two `---` delimiter lines, if present.
    pub yaml: Option<&'a str>,
    /// Everything after the closing delimiter line (or the whole text when absent).
    pub body: &'a str,
}

/// Splits `text` at its frontmatter block.
///
/// A leading UTF-8 BOM is ignored. A file that opens with `---` but never closes
/// the block is an error, because the body boundary is then unknowable.
pub(crate) fn split(text: &str) -> Result<Split<'_>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let first_end = match text.find('\n') {
        Some(i) => i + 1,
        None => text.len(),
    };
    if trim_eol(&text[..first_end]) != "---" {
        return Ok(Split { yaml: None, body: text });
    }
    let yaml_start = first_end;
    let mut offset = first_end;
    for line in text[yaml_start..].split_inclusive('\n') {
        if trim_eol(line) == "---" {
            return Ok(Split {
                yaml: Some(&text[yaml_start..offset]),
                body: &text[offset + line.len()..],
            });
        }
        offset += line.len();
    }
    Err("frontmatter is not closed by a `---` line".to_owned())
}

fn trim_eol(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

/// The frontmatter fields rabbit reads. Unknown keys are ignored.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Front {
    pub name: Option<String>,
    pub description: Option<String>,
    pub manual_only: bool,
}

/// Parses frontmatter YAML into the fields rabbit uses.
pub(crate) fn parse_front(yaml: &str) -> Result<Front, String> {
    let value: Value =
        serde_yaml_ng::from_str(yaml).map_err(|e| format!("frontmatter YAML error: {e}"))?;
    if value.is_null() {
        return Ok(Front::default());
    }
    let map = value
        .as_mapping()
        .ok_or_else(|| "frontmatter is not a mapping".to_owned())?;
    let string_field = |key: &str| -> Result<Option<String>, String> {
        match map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("`{key}` must be a string")),
        }
    };
    let manual_only = match map.get("disable-model-invocation") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    };
    Ok(Front {
        name: string_field("name")?,
        description: string_field("description")?,
        manual_only,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_frontmatter_and_keeps_body_verbatim() {
        let text = "---\nname: x\n---\n# Title\n\nbody\n";
        let s = split(text).unwrap();
        assert_eq!(s.yaml, Some("name: x\n"));
        assert_eq!(s.body, "# Title\n\nbody\n");
    }

    #[test]
    fn no_frontmatter_returns_whole_text() {
        let s = split("# just body\n").unwrap();
        assert_eq!(s.yaml, None);
        assert_eq!(s.body, "# just body\n");
    }

    #[test]
    fn handles_crlf_and_bom() {
        let text = "\u{feff}---\r\nname: x\r\n---\r\nbody";
        let s = split(text).unwrap();
        assert_eq!(s.yaml, Some("name: x\r\n"));
        assert_eq!(s.body, "body");
    }

    #[test]
    fn unclosed_frontmatter_is_error() {
        assert!(split("---\nname: x\nbody\n").is_err());
    }

    #[test]
    fn empty_frontmatter_block_is_ok() {
        let s = split("---\n---\nbody").unwrap();
        assert_eq!(s.yaml, Some(""));
        assert_eq!(s.body, "body");
        assert_eq!(parse_front("").unwrap(), Front::default());
    }

    #[test]
    fn parses_fields_and_manual_flag() {
        let f = parse_front(
            "name: tweak\ndescription: \"a: b\"\ndisable-model-invocation: true\nextra: 1\n",
        )
        .unwrap();
        assert_eq!(f.name.as_deref(), Some("tweak"));
        assert_eq!(f.description.as_deref(), Some("a: b"));
        assert!(f.manual_only);
    }

    #[test]
    fn non_string_description_is_error() {
        assert!(parse_front("description: [1, 2]\n").is_err());
    }
}
