use super::*;

pub(super) fn validate_chat_request(body: &Value, strict: bool) -> Result<(), String> {
    let obj = body
        .as_object()
        .ok_or("request body must be a JSON object")?;

    if let Some(model) = obj.get("model") {
        match model {
            Value::String(s) if !s.is_empty() => {},
            _ => return Err("'model' must be a non-empty string".into()),
        }
    }

    match obj.get("messages") {
        None => return Err("missing required field 'messages'".into()),
        Some(Value::Array(messages)) if !messages.is_empty() => {
            for (i, msg) in messages.iter().enumerate() {
                let m = msg
                    .as_object()
                    .ok_or_else(|| format!("messages[{i}] must be an object"))?;
                let role = m
                    .get("role")
                    .and_then(|r| r.as_str())
                    .ok_or_else(|| format!("messages[{i}].role must be a string"))?;
                const ROLES: &[&str] = &["system", "user", "assistant", "tool", "developer"];
                if !ROLES.contains(&role) {
                    return Err(format!("messages[{i}].role '{role}' is not allowed"));
                }
                if let Some(content) = m.get("content") {
                    match content {
                        Value::Null | Value::String(_) => {},
                        Value::Array(parts) => {
                            for (j, part) in parts.iter().enumerate() {
                                if !part.is_object() {
                                    return Err(format!(
                                        "messages[{i}].content[{j}] must be an object"
                                    ));
                                }
                            }
                        },
                        _ => {
                            return Err(format!(
                                "messages[{i}].content must be a string, array, or null"
                            ));
                        },
                    }
                }
            }
        },
        Some(_) => return Err("'messages' must be a non-empty array".into()),
    }

    if !strict {
        return Ok(());
    }

    if let Some(stream) = obj.get("stream")
        && !stream.is_boolean()
    {
        return Err("'stream' must be a boolean".into());
    }

    if let Some(tools) = obj.get("tools") {
        let arr = tools.as_array().ok_or("'tools' must be an array")?;
        for (i, tool) in arr.iter().enumerate() {
            let t = tool
                .as_object()
                .ok_or_else(|| format!("tools[{i}] must be an object"))?;
            if t.get("type").and_then(|v| v.as_str()) != Some("function") {
                return Err(format!("tools[{i}].type must be \"function\""));
            }
            let f = t
                .get("function")
                .and_then(|v| v.as_object())
                .ok_or_else(|| format!("tools[{i}].function must be an object"))?;
            match f.get("name") {
                Some(Value::String(name)) if !name.is_empty() => {},
                _ => {
                    return Err(format!(
                        "tools[{i}].function.name must be a non-empty string"
                    ));
                },
            }
        }
    }

    if let Some(choice) = obj.get("tool_choice") {
        match choice {
            Value::String(s) if matches!(s.as_str(), "auto" | "none" | "required") => {},
            Value::Object(c) => {
                let name = c
                    .get("function")
                    .and_then(|v| v.as_object())
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str());
                if name.is_none_or(|n| n.is_empty()) {
                    return Err("'tool_choice' function must have a non-empty name".into());
                }
            },
            _ => {
                return Err(
                    "'tool_choice' must be \"auto\", \"none\", \"required\", or an object".into(),
                );
            },
        }
    }

    for field in ["max_tokens", "max_completion_tokens", "n", "seed"] {
        if let Some(v) = obj.get(field)
            && !v.is_number()
        {
            return Err(format!("'{field}' must be a number"));
        }
    }
    for field in [
        "temperature",
        "top_p",
        "presence_penalty",
        "frequency_penalty",
    ] {
        if let Some(v) = obj.get(field)
            && !v.is_number()
        {
            return Err(format!("'{field}' must be a number"));
        }
    }

    if let Some(stop) = obj.get("stop") {
        match stop {
            Value::String(_) => {},
            Value::Array(arr) if arr.iter().all(Value::is_string) => {},
            _ => return Err("'stop' must be a string or an array of strings".into()),
        }
    }

    if let Some(rf) = obj.get("response_format")
        && !rf.is_object()
    {
        return Err("'response_format' must be an object".into());
    }
    if let Some(so) = obj.get("stream_options")
        && !so.is_object()
    {
        return Err("'stream_options' must be an object".into());
    }

    Ok(())
}
