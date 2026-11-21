//! Static OpenAPI 3.1 description of the proxy's HTTP surface.
//!
//! The document lives in `docs/openapi.json` and is served verbatim at
//! `/openapi.json`. It describes the OpenAI-compatible chat surface plus the
//! proxy's health, model list, and admin endpoints.

use super::*;

const OPENAPI_JSON: &str = include_str!("../../docs/openapi.json");

pub async fn openapi_json() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        OPENAPI_JSON,
    )
}

#[cfg(test)]
mod tests {
    use {super::OPENAPI_JSON, serde_json::Value};

    #[test]
    fn embedded_spec_is_valid_and_covers_endpoints() {
        let v: Value = serde_json::from_str(OPENAPI_JSON).expect("openapi.json must parse");
        assert_eq!(v["openapi"], "3.1.0");
        let paths = v["paths"].as_object().expect("paths object");
        for p in [
            "/healthz",
            "/openapi.json",
            "/v1/models",
            "/v1/chat/completions",
            "/v1/admin/",
            "/v1/admin/status",
            "/v1/admin/signatures",
        ] {
            assert!(paths.contains_key(p), "missing path {p}");
        }
        // The chat request schema must expose every field the proxy validates,
        // guarding against drift between validation (validate.rs) and the spec.
        let props = v["components"]["schemas"]["ChatRequest"]["properties"]
            .as_object()
            .expect("ChatRequest schema properties");
        for field in [
            "model",
            "messages",
            "stream",
            "temperature",
            "top_p",
            "n",
            "seed",
            "max_tokens",
            "max_completion_tokens",
            "stop",
            "presence_penalty",
            "frequency_penalty",
            "tools",
            "tool_choice",
            "response_format",
            "stream_options",
        ] {
            assert!(
                props.contains_key(field),
                "ChatRequest schema missing {field}"
            );
        }
    }
}
