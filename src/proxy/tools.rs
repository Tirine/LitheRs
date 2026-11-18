use super::*;

pub(super) fn has_tool_calls(body: &Value) -> bool {
    if body
        .get("tools")
        .and_then(|t| t.as_array())
        .is_some_and(|tools| !tools.is_empty())
    {
        return true;
    }
    body.get("messages")
        .and_then(|m| m.as_array())
        .is_some_and(|msgs| {
            msgs.iter().any(|msg| {
                msg.get("tool_calls").is_some()
                    || msg
                        .get("content")
                        .and_then(|c| c.as_array())
                        .is_some_and(|parts| {
                            parts.iter().any(|p| {
                                p.get("type").and_then(|t| t.as_str()) == Some("function_call")
                            })
                        })
                    || msg.get("role").and_then(|r| r.as_str()) == Some("tool")
            })
        })
}

/// Key under which a thought signature is stored for a function name. Uses a
/// distinct namespace so a client-rewritten call id can still be resolved via
/// the function name of the echoed call.
fn signature_key_for_function(name: &str) -> String { format!("fn:{name}") }

/// Whether an echoed function call already carries an acceptable
/// `thought_signature`. Only signatures the relay itself captured (stored by
/// id or by function name) are trusted: inline signatures supplied by the
/// client were minted by some other tool or model and Gemini rejects them,
/// so they are never treated as usable.
fn call_has_usable_signature(call: &Value, signatures: &HashMap<String, String>) -> bool {
    if let Some(id) = call.get("id").and_then(|i| i.as_str())
        && signatures.contains_key(id)
    {
        return true;
    }
    if let Some(name) = call
        .get("function")
        .and_then(|f| f.get("name"))
        .and_then(|n| n.as_str())
        && signatures.contains_key(&signature_key_for_function(name))
    {
        return true;
    }
    false
}

/// Iterate all function-call objects in a message: the legacy `tool_calls`
/// array plus any `content` array parts typed `function_call`.
fn message_call_objects<'a>(msg: &'a Value) -> Box<dyn Iterator<Item = &'a Value> + 'a> {
    let tc = msg
        .get("tool_calls")
        .and_then(|c| c.as_array())
        .map(|a| a.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    let cp = msg
        .get("content")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter(|p| p.get("type").and_then(|t| t.as_str()) == Some("function_call"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Box::new(tc.into_iter().chain(cp))
}

/// Whether any echoed function call lacks a `thought_signature` that the relay
/// could supply. When true and no fallback signature is configured, tool
/// requests must be steered away from Gemini.
pub(super) fn missing_echo_signatures(body: &Value, signatures: &HashMap<String, String>) -> bool {
    let Some(messages) = body.get("messages").and_then(|m| m.as_array()) else {
        return false;
    };
    for msg in messages {
        for call in message_call_objects(msg) {
            if !call_has_usable_signature(call, signatures) {
                return true;
            }
        }
    }
    false
}

/// Re-inject Gemini `thought_signature`s into echoed function calls. Stored
/// signatures (matched by call id, then by function name) are preferred; when
/// no stored signature exists, `fallback` (e.g. Google's documented
/// skip-validation value) is injected so Gemini does not reject the call with
/// a 400. Returns `(stored_count, fallback_count)`.
pub(super) fn inject_thought_signatures(
    body: &mut Value,
    signatures: &HashMap<String, String>,
    fallback: Option<&str>,
) -> (usize, usize) {
    let Some(messages) = body.get_mut("messages").and_then(|m| m.as_array_mut()) else {
        return (0, 0);
    };
    let mut stored_patched = 0;
    let mut fallback_patched = 0;
    for msg in messages {
        // Patch call objects found in `tool_calls` or `content` array parts.
        let mut idx = 0usize;
        while idx
            < msg
                .get("tool_calls")
                .and_then(|c| c.as_array())
                .map_or(0, |a| a.len())
        {
            match patch_call_signature(&mut msg["tool_calls"][idx], signatures, fallback) {
                Src::Stored(_) => stored_patched += 1,
                Src::Fallback(_) => fallback_patched += 1,
                Src::None => {},
            }
            idx += 1;
        }
        if let Some(content) = msg.get_mut("content").and_then(|c| c.as_array_mut()) {
            for part in content.iter_mut() {
                if part.get("type").and_then(|t| t.as_str()) != Some("function_call") {
                    continue;
                }
                match patch_call_signature(part, signatures, fallback) {
                    Src::Stored(_) => stored_patched += 1,
                    Src::Fallback(_) => fallback_patched += 1,
                    Src::None => {},
                }
            }
        }
    }
    (stored_patched, fallback_patched)
}

enum Src {
    Stored(String),
    Fallback(String),
    None,
}

/// Write a thought signature onto a single call object.
fn patch_call_signature(
    call: &mut Value,
    signatures: &HashMap<String, String>,
    fallback: Option<&str>,
) -> Src {
    let stored = call
        .get("id")
        .and_then(|i| i.as_str())
        .and_then(|id| signatures.get(id))
        .or_else(|| {
            call.get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .and_then(|name| signatures.get(&signature_key_for_function(name)))
        });
    let src = if let Some(sig) = stored {
        Src::Stored(sig.clone())
    } else if let Some(fb) = fallback {
        Src::Fallback(fb.to_string())
    } else {
        return Src::None;
    };
    let sig = match &src {
        Src::Stored(s) | Src::Fallback(s) => s.clone(),
        Src::None => unreachable!(),
    };
    // Gemini's OpenAI-compatible wrapper reads the signature from the
    // function-call part. Its own responses nest it under
    // `extra_content.google.thought_signature`; write it there and at the
    // tool-call item and `function` levels to cover whichever mapping the
    // gateway uses.
    call["thought_signature"] = Value::String(sig.clone());
    if let Some(function) = call.get_mut("function") {
        function["thought_signature"] = Value::String(sig.clone());
    }
    if let Some(obj) = call.as_object_mut() {
        let ec = obj.entry("extra_content".to_string()).or_insert(json!({}));
        if let Some(ec_obj) = ec.as_object_mut() {
            let google = ec_obj.entry("google".to_string()).or_insert(json!({}));
            google["thought_signature"] = Value::String(sig);
        }
    }
    src
}

/// Store a captured signature under both its tool-call id and its function
/// name, so echoed calls with a client-rewritten id can still be repaired.
pub(super) fn store_signature(
    map: &mut HashMap<String, String>,
    id: Option<&str>,
    name: Option<&str>,
    sig: &str,
) {
    if let Some(id) = id {
        map.insert(id.to_string(), sig.to_string());
    }
    if let Some(name) = name {
        map.insert(signature_key_for_function(name), sig.to_string());
    }
}

/// Store Gemini `thought_signature`s from a completed non-streaming response.
pub(super) fn capture_thought_signatures(payload: &Value, state: &Arc<AppState>) {
    let mut found: Vec<(Option<String>, Option<String>, String)> = Vec::new();
    if let Some(choices) = payload.get("choices").and_then(|c| c.as_array()) {
        for choice in choices {
            let Some(msg) = choice.get("message") else {
                continue;
            };
            let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_array()) else {
                continue;
            };
            let msg_sig = msg
                .get("extra_content")
                .and_then(|e| e.get("google"))
                .and_then(|g| g.get("thought_signature"))
                .and_then(|s| s.as_str());
            for call in calls {
                let id = call.get("id").and_then(|i| i.as_str()).map(str::to_string);
                let name = call
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .map(str::to_string);
                let sig = call
                    .get("function")
                    .and_then(|f| f.get("thought_signature"))
                    .and_then(|s| s.as_str())
                    .or(msg_sig);
                if let Some(sig) = sig {
                    found.push((id, name, sig.to_string()));
                }
            }
        }
    }
    if found.is_empty() {
        return;
    }
    tracing::debug!(captured = found.len(), "captured thought signatures");
    let mut cache = state.signatures.lock().unwrap();
    for (id, name, sig) in found {
        store_signature(&mut cache, id.as_deref(), name.as_deref(), &sig);
    }
}

/// Extract a JSON string value starting at `start` (which must be immediately
/// before the opening quote).
fn extract_string_value(text: &str, start: usize) -> Option<String> {
    let q = text[start..].find('"')?;
    let s = start + q + 1;
    let qe = text[s..].find('"')?;
    Some(text[s..s + qe].to_string())
}

/// Collect every `"id": "..."` value in `s`.
fn extract_ids(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while let Some(r) = s[p..].find("\"id\":") {
        let ip = p + r + "\"id\":".len();
        match s[ip..].find('"') {
            Some(q) => {
                let is = ip + q + 1;
                match s[is..].find('"') {
                    Some(qe) => {
                        out.push(s[is..is + qe].to_string());
                        p = is + qe;
                    },
                    None => break,
                }
            },
            None => break,
        }
    }
    out
}

/// Best-effort scan of the SSE tail for `{id, name, thought_signature}`
/// triples. Gemini puts the tool-call `id` in the same delta object as the
/// signature (sometimes before, sometimes after), so candidate ids are
/// collected in a window around each signature, preferring `call_*`
/// tool-call ids. Function names are read from the same window.
pub(super) fn parse_thought_signatures_from_sse(
    text: &str,
) -> Vec<(String, Option<String>, String)> {
    const MARKER: &str = "\"thought_signature\"";
    const WINDOW: usize = 800;
    let mut out: Vec<(String, Option<String>, String)> = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(MARKER) {
        let abs = from + rel;
        let Some(sig) = extract_string_value(text, abs + MARKER.len()) else {
            break;
        };

        let lo = abs.saturating_sub(WINDOW);
        let hi = (abs + WINDOW).min(text.len());
        let mut ids = extract_ids(&text[abs..hi]);
        let mut pre_ids = extract_ids(&text[lo..abs]);
        pre_ids.reverse();
        ids.extend(pre_ids);

        // Find the first function name in the same window.
        let name = extract_function_name(&text[lo..hi]);

        let mut seen = std::collections::HashSet::new();
        let mut paired = 0usize;
        for id in ids {
            if id.starts_with("call_") || paired == 0 {
                if seen.insert(id.clone()) {
                    out.push((id, name.clone(), sig.clone()));
                    paired += 1;
                }
                if paired >= 8 {
                    break;
                }
            }
        }
        from = abs + MARKER.len();
    }
    out
}

/// Extract a `"name": "..."` value that belongs to a tool `function` object
/// in a snippet (used to recover the function name of a tool call from an SSE
/// window). The name is only accepted when it follows a `"function"` key, so
/// unrelated `"name"` fields (model ids, etc.) are not misread.
fn extract_function_name(s: &str) -> Option<String> {
    let fn_needle = "\"function\"";
    let name_needle = "\"name\":";
    let mut from = 0usize;
    while let Some(rel) = s[from..].find(fn_needle) {
        let fn_end = from + rel + fn_needle.len();
        let tail = &s[fn_end..];
        let Some(nrel) = tail.find(name_needle) else {
            return None;
        };
        let p = nrel + name_needle.len();
        let Some(q) = tail[p..].find('"') else {
            return None;
        };
        let is = p + q + 1;
        let Some(qe) = tail[is..].find('"') else {
            return None;
        };
        let name = &tail[is..is + qe];
        if !name.is_empty() {
            return Some(name.to_string());
        }
        from = fn_end + 1;
    }
    None
}
