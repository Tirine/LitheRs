//! Minimal MCP (Model Context Protocol) stdio client.
//!
//! Speak JSON-RPC 2.0 over the server process's stdin/stdout, one JSON
//! document per line. This is the protocol-level core used by the
//! `McpTool` adapter; it is intentionally small and crate-free.

use {
    super::tool::Tool,
    serde_json::{Value, json},
    std::{
        io::{BufRead, BufReader, Write},
        process::{Child, ChildStdin, ChildStdout, Command, Stdio},
        sync::{Arc, Mutex},
    },
};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const REQUEST_TIMEOUT_MS: u64 = 10_000;

/// A single MCP tool descriptor as returned by `tools/list`.
#[derive(Debug, Clone)]
pub struct McpToolSpec {
    pub name:        String,
    pub description: String,
    pub schema:      Value,
}

struct McpSession {
    _child:  Child,
    stdin:   ChildStdin,
    stdout:  BufReader<ChildStdout>,
    next_id: u64,
}

/// Connection to one MCP server process. Requests are serialized through an
/// internal mutex: each tool call writes one request then reads one response.
#[derive(Clone)]
pub struct McpClient {
    inner: Arc<Mutex<McpSession>>,
}

impl McpClient {
    /// Spawn `command` and perform the MCP handshake (`initialize` +
    /// `notifications/initialized`), then fetch the tool list.
    pub fn connect(command: &str, args: &[String]) -> Result<(Self, Vec<McpToolSpec>), String> {
        let mut child = Command::new(command)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("failed to spawn MCP server '{}': {}", command, e))?;

        let stdin = child.stdin.take().ok_or("MCP server stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("MCP server stdout unavailable")?;

        let mut session = McpSession {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        };

        // 1. initialize
        let init_result = session.request(
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "lithe-proxy", "version": env!("CARGO_PKG_VERSION")},
            }),
        )?;
        // The server echoes the negotiated protocol version; keep whatever
        // stone came back (we don't require a specific one for the
        // spike).
        let _negotiated = init_result.get("protocolVersion").cloned();

        // 2. initialized notification (no id => no response)
        session.notify("notifications/initialized", json!({}))?;

        // 3. tools/list
        let list = session.request("tools/list", json!({}))?;
        let tools = list
            .get("tools")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|t| {
                McpToolSpec {
                    name:        t
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    description: t
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    schema:      t
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or(json!({"type": "object"})),
                }
            })
            .filter(|t| !t.name.is_empty())
            .collect();

        Ok((
            Self {
                inner: Arc::new(Mutex::new(session)),
            },
            tools,
        ))
    }

    /// Call an MCP tool and return the concatenated text content.
    pub fn call_tool(&self, name: &str, arguments: &Value) -> Result<String, String> {
        let mut session = self
            .inner
            .lock()
            .map_err(|_| "MCP session lock poisoned".to_string())?;
        let result =
            session.request("tools/call", json!({"name": name, "arguments": arguments}))?;

        let content = result
            .get("content")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();
        let mut text = String::new();
        for part in content {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text.push_str(t);
            }
        }
        if result
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Err(if text.is_empty() {
                format!("MCP tool '{name}' failed")
            } else {
                text
            });
        }
        Ok(text)
    }
}

impl McpSession {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn write_message(&mut self, msg: &Value) -> Result<(), String> {
        let line = serde_json::to_string(msg).map_err(|e| format!("JSON encode: {e}"))?;
        writeln!(self.stdin, "{line}").map_err(|e| format!("write to MCP server: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("flush to MCP server: {e}"))?;
        Ok(())
    }

    fn read_message(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        self.stdout
            .read_line(&mut line)
            .map_err(|e| format!("read from MCP server: {e}"))?;
        if line.is_empty() {
            return Err("MCP server closed stdout".to_string());
        }
        serde_json::from_str(line.trim()).map_err(|e| format!("JSON decode from MCP: {e}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id();
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;

        // Surrender the lock so the read can time out without blocking the
        // whole session forever. The read itself is blocking; for the spike we
        // trust the server plus the child's own timeout. (See note above.)
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(REQUEST_TIMEOUT_MS);
        loop {
            let msg = self.read_message()?;
            if msg.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = msg.get("error") {
                    let message = err
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown error")
                        .to_string();
                    return Err(format!("MCP error: {message}"));
                }
                return msg
                    .get("result")
                    .cloned()
                    .ok_or_else(|| "MCP response missing result".to_string());
            }
            // Not our response (out-of-order notification, etc.): drop
            // silently.
            if std::time::Instant::now() > deadline {
                return Err("MCP request timed out".to_string());
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
    }
}

impl Drop for McpSession {
    fn drop(&mut self) {
        // Closing stdin tells the server to exit; the child is reaped when the
        // `Child` handle (held in `_child`) is dropped.
        let _ = self.stdin.flush();
    }
}

/// Adapter: expose an MCP tool as an agent `Tool`.
pub struct McpTool {
    client: McpClient,
    spec:   McpToolSpec,
}

impl McpTool {
    pub fn new(client: McpClient, spec: McpToolSpec) -> Self { Self { client, spec } }
}

impl Tool for McpTool {
    fn name(&self) -> &str { &self.spec.name }

    fn description(&self) -> &str { &self.spec.description }

    fn parameters_schema(&self) -> Value { self.spec.schema.clone() }

    fn execute(&self, args: &Value) -> Result<String, String> {
        self.client.call_tool(&self.spec.name, args)
    }
}
