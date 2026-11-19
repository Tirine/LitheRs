use {
    lithe_proxy::proxy::agent::{McpClient, McpTool, McpToolSpec, Tool},
    serde_json::json,
};

fn connect_echo() -> (McpClient, Vec<McpToolSpec>) {
    let exe = std::env::var("CARGO_BIN_EXE_mcp-echo-server")
        .expect("CARGO_BIN_EXE_mcp-echo-server not set");
    McpClient::connect(&exe, &[]).expect("connect to echo server")
}

#[test]
fn connect_lists_echo_tool() {
    let (_client, tools) = connect_echo();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");
}

#[test]
fn call_echo_tool_returns_text() {
    let (client, tools) = connect_echo();
    let tool = McpTool::new(client, tools[0].clone());
    let out = tool
        .execute(&json!({"text": "hello mcp"}))
        .expect("echo call");
    assert_eq!(out, "hello mcp");
}

#[test]
fn mcp_tool_reports_error() {
    let (client, tools) = connect_echo();
    let tool = McpTool::new(client, tools[0].clone());
    let res = tool.execute(&json!({}));
    assert!(res.is_err());
}
