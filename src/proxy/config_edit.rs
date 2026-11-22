//! Surgical edits to the raw config text that preserve JSONC comments,
//! whitespace, and trailing commas (the hand-written config format).
//!
//! The UI uses this to upsert just the top-level `skill_overrides` key,
//! leaving every other line byte-for-byte untouched.

use {
    crate::config::SkillOverride,
    std::collections::{BTreeMap, HashMap},
};

/// Result of locating the top-level `skill_overrides` value.
enum Locate {
    /// The key exists; byte range of the value (after the colon), exclusive
    /// end at the closing brace / terminating comma.
    Found { start: usize, end: usize },
    /// The key is absent; byte position just before the root closing `}`
    /// where a new key can be inserted.
    Missing { insert_at: usize },
}

/// Insert or replace the top-level `skill_overrides` key in `text`.
/// The value is serialized as compact JSON; everything else is preserved.
pub fn upsert_skill_overrides(
    text: &str,
    overrides: &HashMap<String, SkillOverride>,
) -> Result<String, String> {
    let locate = locate_skill_overrides(text)?;
    let key = "\"skill_overrides\"";
    // Serialize through a BTreeMap so override blocks are written in a
    // deterministic (name-sorted) order regardless of HashMap iteration (M6).
    let sorted: BTreeMap<&String, &SkillOverride> = overrides.iter().collect();
    let value = serde_json::to_string_pretty(&sorted)
        .map_err(|e| format!("serialize skill_overrides: {e}"))?;

    match locate {
        Locate::Found { start, end } => {
            // Replace the value span with the new object.
            let mut out = String::with_capacity(text.len() + 64);
            out.push_str(&text[..start]);
            out.push_str(&value);
            out.push_str(&text[end..]);
            Ok(out)
        },
        Locate::Missing { insert_at } => {
            let mut out = String::with_capacity(text.len() + value.len() + 32);
            out.push_str(&text[..insert_at]);
            // Comma handling: if the last non-whitespace char before the root
            // closing brace isn't a comma or opening brace, add one.
            let before = &text[..insert_at];
            let trimmed = before.trim_end();
            let need_comma = !trimmed.ends_with(',') && !trimmed.ends_with('{');
            if need_comma {
                out.push(',');
            }
            out.push('\n');
            out.push_str("  ");
            out.push_str(key);
            out.push_str(": ");
            out.push_str(&value);
            out.push('\n');
            out.push_str(&text[insert_at..]);
            Ok(out)
        },
    }
}

/// Find the top-level `skill_overrides` key in a JSONC document.
/// A single forward pass tracks brace depth and skips strings and comments so
/// the key is only matched at the root object level.
fn locate_skill_overrides(text: &str) -> Result<Locate, String> {
    let bytes = text.as_bytes();
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut i = 0usize;
    // Track where the root object's closing `}` is, for fallback insertion.
    let mut root_close: Option<usize> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        // Not in string/comment.
        match b {
            b'"' => {
                // At root depth, check for our key before entering string
                // mode (the whole literal would otherwise be skipped).
                if depth == 1
                    && text[i..].starts_with("\"skill_overrides\"")
                    && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                {
                    let after_key = i + "\"skill_overrides\"".len();
                    let mut j = after_key;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b':' {
                        // Scan the value: if it opens with a bracket,
                        // track nesting; otherwise a primitive ends at a
                        // top-level comma or closing brace.
                        let mut k = j + 1;
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k >= bytes.len() {
                            return Err("unterminated skill_overrides value".to_string());
                        }
                        let val_start = k;
                        if bytes[k] == b'{' || bytes[k] == b'[' {
                            let open = bytes[k];
                            let close = if open == b'{' { b'}' } else { b']' };
                            let mut nested = 1i32;
                            let mut vi = k + 1;
                            let mut v_in_string = false;
                            let mut v_escaped = false;
                            let mut v_line_cmt = false;
                            let mut v_block_cmt = false;
                            while vi < bytes.len() && nested > 0 {
                                let vb = bytes[vi];
                                if v_line_cmt {
                                    if vb == b'\n' {
                                        v_line_cmt = false;
                                    }
                                    vi += 1;
                                    continue;
                                }
                                if v_block_cmt {
                                    if vb == b'*' && vi + 1 < bytes.len() && bytes[vi + 1] == b'/' {
                                        v_block_cmt = false;
                                        vi += 2;
                                    } else {
                                        vi += 1;
                                    }
                                    continue;
                                }
                                if v_in_string {
                                    if v_escaped {
                                        v_escaped = false;
                                    } else if vb == b'\\' {
                                        v_escaped = true;
                                    } else if vb == b'"' {
                                        v_in_string = false;
                                    }
                                    vi += 1;
                                    continue;
                                }
                                match vb {
                                    b'"' => {
                                        v_in_string = true;
                                        vi += 1;
                                    },
                                    b'/' if vi + 1 < bytes.len() && bytes[vi + 1] == b'/' => {
                                        v_line_cmt = true;
                                        vi += 2;
                                    },
                                    b'/' if vi + 1 < bytes.len() && bytes[vi + 1] == b'*' => {
                                        v_block_cmt = true;
                                        vi += 2;
                                    },
                                    _ if vb == open => {
                                        nested += 1;
                                        vi += 1;
                                    },
                                    _ if vb == close => {
                                        nested -= 1;
                                        vi += 1;
                                    },
                                    _ => {
                                        vi += 1;
                                    },
                                }
                            }
                            if nested != 0 {
                                return Err("unbalanced skill_overrides value".to_string());
                            }
                            return Ok(Locate::Found {
                                start: val_start,
                                end:   vi,
                            });
                        }
                        // Primitive value: end at a top-level comma or
                        // closing brace outside strings.
                        let mut vi = k;
                        let mut v_in_string = false;
                        let mut v_escaped = false;
                        while vi < bytes.len() {
                            let vb = bytes[vi];
                            if v_in_string {
                                if v_escaped {
                                    v_escaped = false;
                                } else if vb == b'\\' {
                                    v_escaped = true;
                                } else if vb == b'"' {
                                    v_in_string = false;
                                }
                            } else {
                                match vb {
                                    b'"' => {
                                        v_in_string = true;
                                    },
                                    b',' | b'}' => {
                                        return Ok(Locate::Found {
                                            start: val_start,
                                            end:   vi,
                                        });
                                    },
                                    _ => {},
                                }
                            }
                            vi += 1;
                        }
                        return Err("unterminated skill_overrides value".to_string());
                    }
                }
                in_string = true;
                i += 1;
            },
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                in_line_comment = true;
                i += 2;
            },
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                in_block_comment = true;
                i += 2;
            },
            b'{' => {
                depth += 1;
                i += 1;
            },
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    root_close = Some(i);
                }
                i += 1;
            },
            _ => {
                i += 1;
            },
        }
    }

    if let Some(close) = root_close {
        Ok(Locate::Missing { insert_at: close })
    } else {
        Err("config has no root object".to_string())
    }
}

#[cfg(test)]
mod tests {
    use {super::*, std::collections::HashMap};

    fn overrides() -> HashMap<String, SkillOverride> {
        let mut map = HashMap::new();
        map.insert(
            "a".to_string(),
            SkillOverride {
                model:       Some("any".to_string()),
                temperature: Some(0.2),
                max_tokens:  Some(100),
            },
        );
        map
    }

    #[test]
    fn inserts_key_when_absent() {
        let text = "{\n  // user comment\n  \"models\": [],\n}\n";
        let out = upsert_skill_overrides(text, &overrides()).unwrap();
        assert!(out.contains("\"skill_overrides\": {"));
        assert!(out.contains("\"model\": \"any\""));
        assert!(out.contains("// user comment"), "comment preserved");
        assert!(out.contains("\"models\": []"));
        // Must still parse as JSONC after edit.
        let parsed: serde_json::Value = laxjson::from_str(&out).expect("parses");
        assert!(parsed.get("skill_overrides").is_some());
    }

    #[test]
    fn replaces_existing_value_span() {
        let text =
            "{\n  \"skill_overrides\": { \"a\": { \"model\": \"old\" } },\n  \"models\": [],\n}\n";
        let out = upsert_skill_overrides(text, &overrides()).unwrap();
        assert!(!out.contains("\"old\""));
        assert!(out.contains("\"model\": \"any\""));
        assert!(out.contains("\"models\": []"), "models untouched");
        let parsed: serde_json::Value = laxjson::from_str(&out).expect("parses");
        assert_eq!(
            parsed["skill_overrides"]["a"]["temperature"],
            serde_json::json!(0.2)
        );
    }

    #[test]
    fn handles_multiline_object_value() {
        let text = "{\n  \"skill_overrides\": {\n    \"a\": { \"model\": \"old\" }\n  },\n  \
                    \"models\": []\n}\n";
        let out = upsert_skill_overrides(text, &overrides()).unwrap();
        assert!(!out.contains("\"old\""));
        let parsed: serde_json::Value = laxjson::from_str(&out).expect("parses");
        assert_eq!(
            parsed["skill_overrides"]["a"]["max_tokens"],
            serde_json::json!(100)
        );
    }

    #[test]
    fn ignores_key_inside_comment_and_string() {
        // A comment and a string both mention the key; must not match either.
        let text = "{\n  // \"skill_overrides\": {\"model\":\"x\"}\n  \"note\": \
                    \"skill_overrides\",\n  \"models\": []\n}\n";
        let out = upsert_skill_overrides(text, &overrides()).unwrap();
        let parsed: serde_json::Value = laxjson::from_str(&out).expect("parses");
        // The real key was inserted; the comment/string references remain.
        assert!(parsed.get("skill_overrides").is_some());
        assert_eq!(parsed["note"], serde_json::json!("skill_overrides"));
    }

    #[test]
    fn empty_override_map_produces_empty_object() {
        let text = "{\n  \"models\": []\n}\n";
        let out = upsert_skill_overrides(text, &HashMap::new()).unwrap();
        let parsed: serde_json::Value = laxjson::from_str(&out).expect("parses");
        assert_eq!(parsed["skill_overrides"], serde_json::json!({}));
    }
}
