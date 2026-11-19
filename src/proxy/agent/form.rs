//! JSON Schema → form model (egui-free).
//!
//! Converts a JSON Schema object into a form description that a UI layer can
//! render, and builds an arguments JSON object from the collected values.

use serde_json::Value;

/// A single form field derived from a JSON Schema property.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Text,
    Number,
    Boolean,
    Enum(Vec<String>),
    Object,
    Array,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub name:        String,
    pub label:       String,
    pub kind:        FieldKind,
    pub required:    bool,
    pub description: String,
    /// Default value, if any, expressed as JSON.
    pub default:     Option<Value>,
}

/// A form derived from a JSON Schema object.
#[derive(Debug, Clone, PartialEq)]
pub struct FormModel {
    pub fields: Vec<FormField>,
}

impl FormModel {
    /// Build a form from a JSON Schema object.
    pub fn from_schema(schema: &Value) -> Result<Self, String> {
        let properties = schema
            .get("properties")
            .and_then(|p| p.as_object())
            .ok_or_else(|| "schema has no 'properties' object".to_string())?;

        let required = schema
            .get("required")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let mut fields = Vec::new();
        for (name, prop) in properties {
            let kind = prop_kind(prop)?;
            let description = prop
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_string();
            let default = prop.get("default").cloned();
            fields.push(FormField {
                name: name.clone(),
                label: name.clone(),
                kind,
                required: required.contains(name),
                description,
                default,
            });
        }
        // Deterministic order: alphabetical by name.
        fields.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { fields })
    }

    /// Convert collected form values into an arguments JSON object, filling in
    /// defaults for missing optional fields. Missing required fields produce an
    /// error.
    pub fn to_arguments(&self, values: &[(String, Value)]) -> Result<Value, String> {
        let mut map = serde_json::Map::new();
        let collected: std::collections::HashMap<&str, &Value> =
            values.iter().map(|(k, v)| (k.as_str(), v)).collect();

        for field in &self.fields {
            if let Some(v) = collected.get(field.name.as_str()) {
                map.insert(field.name.clone(), (**v).clone());
            } else if let Some(d) = &field.default {
                map.insert(field.name.clone(), d.clone());
            } else if field.required {
                return Err(format!("missing required argument '{}'", field.name));
            }
        }
        Ok(Value::Object(map))
    }
}

fn prop_kind(prop: &Value) -> Result<FieldKind, String> {
    match prop.get("type").and_then(|t| t.as_str()) {
        Some("string") => {
            if let Some(items) = prop.get("enum").and_then(|e| e.as_array()) {
                let mut opts = Vec::new();
                for item in items {
                    if let Some(s) = item.as_str() {
                        opts.push(s.to_string());
                    }
                }
                Ok(FieldKind::Enum(opts))
            } else {
                Ok(FieldKind::Text)
            }
        },
        Some("integer") | Some("number") => Ok(FieldKind::Number),
        Some("boolean") => Ok(FieldKind::Boolean),
        Some("object") => Ok(FieldKind::Object),
        Some("array") => Ok(FieldKind::Array),
        _ => {
            Err(format!(
                "unsupported schema type: {}",
                prop.get("type")
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "<none>".into())
            ))
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_form_from_schema() {
        let schema = json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "Text to echo"},
                "count": {"type": "integer", "default": 3},
                "flag": {"type": "boolean"},
                "mode": {"type": "string", "enum": ["fast", "slow"]}
            },
            "required": ["text"]
        });
        let form = FormModel::from_schema(&schema).expect("form");
        assert_eq!(form.fields.len(), 4);
        let text = form.fields.iter().find(|f| f.name == "text").unwrap();
        assert!(text.required);
        assert_eq!(text.kind, FieldKind::Text);
        let mode = form.fields.iter().find(|f| f.name == "mode").unwrap();
        assert_eq!(
            mode.kind,
            FieldKind::Enum(vec!["fast".into(), "slow".into()])
        );
    }

    #[test]
    fn to_arguments_fills_defaults_and_enforces_required() {
        let schema = json!({
            "type": "object",
            "properties": {
                "text": {"type": "string"},
                "count": {"type": "integer", "default": 3}
            },
            "required": ["text"]
        });
        let form = FormModel::from_schema(&schema).unwrap();

        // Missing required -> error
        assert!(form.to_arguments(&[]).is_err());

        // Default fills in count
        let args = form.to_arguments(&[("text".into(), json!("hi"))]).unwrap();
        assert_eq!(args["text"], "hi");
        assert_eq!(args["count"], 3);
    }

    #[test]
    fn rejects_unsupported_schema() {
        let schema = json!({"type": "object", "properties": {"x": {"type": "null"}}});
        assert!(FormModel::from_schema(&schema).is_err());
    }
}
