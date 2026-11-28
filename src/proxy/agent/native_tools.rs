use {
    super::{file_tools::validate_path, tool::Tool},
    serde_json::{Value, json},
    std::{
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    },
    tokio_util::sync::CancellationToken,
};

const DEFAULT_LIST_DEPTH: usize = 2;
const DEFAULT_SEARCH_LIMIT: usize = 50;
const DEFAULT_COMMAND_TIMEOUT_SECS: u64 = 30;
const COMMAND_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Recursively list entries under the workspace root, bounded by depth.
///
/// - `rel_path` goes through `validate_path` (rejects absolute and traversal).
/// - A max depth of 0 lists only the immediate children of the starting dir.
/// - Symlinks are reported as leaves (not recursed into) to avoid cycles.
fn list_dir_entries(
    workspace_root: &Path,
    rel_path: &str,
    max_depth: usize,
) -> Result<Vec<Value>, String> {
    let mut results = Vec::new();
    collect_dir_entries(workspace_root, rel_path, max_depth, 0, &mut results)?;
    results.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(results)
}

fn collect_dir_entries(
    workspace_root: &Path,
    rel_path: &str,
    max_depth: usize,
    depth: usize,
    out: &mut Vec<Value>,
) -> Result<(), String> {
    let dir = validate_path(workspace_root, rel_path)?;
    let rd =
        std::fs::read_dir(&dir).map_err(|e| format!("failed to read dir '{}': {}", rel_path, e))?;

    let mut child_dirs = Vec::new();
    for entry in rd {
        let entry =
            entry.map_err(|e| format!("failed to read dir entry in '{}': {}", rel_path, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let abs_path = entry.path();
        let rel = abs_path
            .strip_prefix(workspace_root)
            .map_err(|_| format!("entry escapes workspace root: {}", name))?
            .to_path_buf();

        let meta = std::fs::symlink_metadata(&abs_path)
            .map_err(|e| format!("failed to stat '{}': {}", name, e))?;
        let is_dir = meta.is_dir() && !meta.file_type().is_symlink();

        out.push(json!({
            "name": name,
            "path": rel.to_string_lossy(),
            "type": if is_dir { "dir" } else { "file" },
        }));

        if is_dir && depth < max_depth {
            child_dirs.push(rel.to_string_lossy().into_owned());
        }
    }

    for child in child_dirs {
        collect_dir_entries(workspace_root, &child, max_depth, depth + 1, out)?;
    }
    Ok(())
}

/// Tool: list files/directories in the workspace (bounded depth).
pub struct ListDirTool {
    workspace_root: PathBuf,
}

impl ListDirTool {
    pub fn new(workspace_root: PathBuf) -> Self { Self { workspace_root } }
}

impl Tool for ListDirTool {
    fn name(&self) -> &str { "list_dir" }

    fn description(&self) -> &str {
        "List files and directories relative to the workspace root, up to a depth."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Relative directory path to list (default: workspace root)."
                },
                "depth": {
                    "type": "integer",
                    "description": "Max recursion depth (default 2).",
                    "minimum": 0
                }
            },
            "required": []
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let rel_path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let max_depth = args
            .get("depth")
            .and_then(|v| v.as_u64())
            .map(|d| d as usize)
            .unwrap_or(DEFAULT_LIST_DEPTH);

        let entries = list_dir_entries(&self.workspace_root, rel_path, max_depth)?;
        Ok(serde_json::to_string(&entries).unwrap_or_default())
    }
}

/// Tool: grep-style content search anchored to the workspace root.
pub struct SearchTool {
    workspace_root: PathBuf,
}

impl SearchTool {
    pub fn new(workspace_root: PathBuf) -> Self { Self { workspace_root } }
}

impl Tool for SearchTool {
    fn name(&self) -> &str { "search" }

    fn description(&self) -> &str {
        "Search file contents in the workspace for a pattern (regex). Results are capped."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Regular expression to search for."
                },
                "path": {
                    "type": "string",
                    "description":
                        "Optional relative path to search under (default: workspace root)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of matches to return (default 50).",
                    "minimum": 1
                }
            },
            "required": ["pattern"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'pattern' argument".to_string())?;
        let regex =
            regex::Regex::new(pattern).map_err(|e| format!("invalid regex pattern: {e}"))?;

        let rel_path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|l| l as usize)
            .unwrap_or(DEFAULT_SEARCH_LIMIT);

        let root = validate_path(&self.workspace_root, rel_path)?;
        let mut results = Vec::new();
        search_recursive(&root, &regex, limit, &mut results)?;
        Ok(serde_json::to_string(&results).unwrap_or_default())
    }
}

fn search_recursive(
    dir: &Path,
    regex: &regex::Regex,
    limit: usize,
    out: &mut Vec<Value>,
) -> Result<(), String> {
    if out.len() >= limit {
        return Ok(());
    }
    let rd = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read dir '{}': {}", dir.display(), e))?;

    for entry in rd {
        if out.len() >= limit {
            break;
        }
        let entry = entry.map_err(|e| format!("failed to read dir entry: {e}"))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("failed to stat '{}': {}", path.display(), e))?;

        if meta.is_dir() && !meta.file_type().is_symlink() {
            search_recursive(&path, regex, limit, out)?;
        } else if meta.is_file() {
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue; // skip unreadable/binary files
            };
            for (line_idx, line) in content.lines().enumerate() {
                if regex.is_match(line) {
                    out.push(json!({
                        "path": path.to_string_lossy(),
                        "line": line_idx + 1,
                        "text": line,
                    }));
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Tool: run a command in the workspace with a timeout.
///
/// The command is executed with the workspace root as its current directory.
/// `timeout_secs` bounds how long the command may run (default 30s).
pub struct RunCommandTool {
    workspace_root:       PathBuf,
    /// Optional allowed command prefixes; `None` means unrestricted.
    allowed_run_commands: Option<Vec<String>>,
    /// Default timeout when the request omits `timeout_secs`.
    default_timeout_secs: u64,
}

impl RunCommandTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self::with_config(workspace_root, None, DEFAULT_COMMAND_TIMEOUT_SECS)
    }

    pub fn with_allowlist(
        workspace_root: PathBuf,
        allowed_run_commands: Option<Vec<String>>,
    ) -> Self {
        Self::with_config(
            workspace_root,
            allowed_run_commands,
            DEFAULT_COMMAND_TIMEOUT_SECS,
        )
    }

    pub fn with_config(
        workspace_root: PathBuf,
        allowed_run_commands: Option<Vec<String>>,
        default_timeout_secs: u64,
    ) -> Self {
        Self {
            workspace_root,
            allowed_run_commands,
            default_timeout_secs,
        }
    }
}

impl Tool for RunCommandTool {
    fn name(&self) -> &str { "run_command" }

    fn description(&self) -> &str {
        "Run a shell command with the workspace root as the working directory. Output is captured."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "Shell command to run."
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "Timeout in seconds (default 30).",
                    "minimum": 1
                }
            },
            "required": ["command"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> { self.run_command(args, &None) }

    fn execute_cancellable(
        &self,
        args: &Value,
        cancel: &Option<CancellationToken>,
    ) -> Result<String, String> {
        self.run_command(args, cancel)
    }
}

impl RunCommandTool {
    fn run_command(
        &self,
        args: &Value,
        cancel: &Option<CancellationToken>,
    ) -> Result<String, String> {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'command' argument".to_string())?;
        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(self.default_timeout_secs);

        if let Some(allowed) = &self.allowed_run_commands {
            let first = command.split_whitespace().next().unwrap_or("");
            if !allowed.iter().any(|prefix| prefix == first) {
                return Err(format!(
                    "command '{}' not allowed by allowed_run_commands allowlist",
                    first
                ));
            }
        }

        run_command_with_timeout(command, &self.workspace_root, timeout_secs, cancel)
    }
}

fn run_command_with_timeout(
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
    cancel: &Option<CancellationToken>,
) -> Result<String, String> {
    let mut process = Command::new("sh");
    process
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }

    let child = process
        .spawn()
        .map_err(|e| format!("failed to run command: {e}"))?;
    let output = wait_for_command(child, timeout_secs, cancel)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let status = output.status.code().unwrap_or(-1);
    let mut text = format!("exit code: {status}\n");
    if !stdout.is_empty() {
        text.push_str(&format!("stdout:\n{stdout}"));
    }
    if !stderr.is_empty() {
        text.push_str(&format!("stderr:\n{stderr}"));
    }
    Ok(text)
}

fn wait_for_command(
    mut child: Child,
    timeout_secs: u64,
    cancel: &Option<CancellationToken>,
) -> Result<std::process::Output, String> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            kill_command(&mut child);
            return Err("command cancelled".to_string());
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("failed waiting for command: {e}"))?
        {
            let output = child
                .wait_with_output()
                .map_err(|e| format!("failed collecting command output: {e}"))?;
            debug_assert_eq!(output.status, status);
            return Ok(output);
        }
        if Instant::now() >= deadline {
            kill_command(&mut child);
            return Err(format!("command timed out after {timeout_secs}s"));
        }
        thread::sleep(COMMAND_POLL_INTERVAL);
    }
}

fn kill_command(child: &mut Child) {
    #[cfg(target_os = "linux")]
    let descendants = collect_descendants(child.id());
    #[cfg(unix)]
    {
        let process_group = -(child.id() as libc::pid_t);
        // The process group was created with the child, so killing it also
        // stops shell descendants that would otherwise outlive the timeout.
        unsafe {
            libc::kill(process_group, libc::SIGKILL);
        }
    }
    // Kill detached descendants after (not before) the group so their parent
    // chain is still intact when we enumerate them.
    #[cfg(target_os = "linux")]
    for pid in descendants {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Collect every PID whose ancestry chain includes `root`, regardless of its
/// process group or session. Must be called while the chain is intact:
/// once the parent dies, surviving children are reparented to init and no
/// longer appear as its descendants.
#[cfg(target_os = "linux")]
fn collect_descendants(root: u32) -> Vec<u32> {
    let mut parent_of: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            // `stat` is "pid (comm) state ppid ..."; comm may contain spaces
            // and parentheses, so parse from after the last ')'.
            let Some(rest) = stat.rfind(')').map(|i| &stat[i + 1..]) else {
                continue;
            };
            let mut fields = rest.split_whitespace();
            let _state = fields.next();
            let Some(ppid) = fields.next().and_then(|f| f.parse::<u32>().ok()) else {
                continue;
            };
            parent_of.insert(pid, ppid);
        }
    }

    // Breadth-first walk from the command's own PID.
    let mut descendants = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        let children: Vec<u32> = parent_of
            .iter()
            .filter_map(|(&child, &parent)| (parent == pid).then_some(child))
            .collect();
        for child in children {
            descendants.push(child);
            stack.push(child);
        }
    }
    descendants
}

/// Tool: read messages from a communication board (workspace or global).
pub struct ReadBoardTool {
    board_store: crate::persist::BoardStore,
}

impl ReadBoardTool {
    pub fn new(board_store: crate::persist::BoardStore) -> Self { Self { board_store } }
}

impl Tool for ReadBoardTool {
    fn name(&self) -> &str { "read_board" }

    fn description(&self) -> &str {
        "Read messages from a communication board (workspace or global)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scope": {
                    "type": "string",
                    "description": "Board scope: 'workspace' or 'global'.",
                    "enum": ["workspace", "global"]
                },
                "since_id": {
                    "type": "integer",
                    "description": "Return messages with id greater than this. Optional.",
                    "minimum": 0
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of messages to return (default: 50).",
                    "minimum": 1
                }
            },
            "required": ["scope"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'scope' argument".to_string())?;
        let since_id = args.get("since_id").and_then(|v| v.as_u64());
        let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;

        let messages = if scope == "workspace" {
            self.board_store
                .read_workspace_messages()
                .map_err(|e| e.to_string())?
        } else {
            self.board_store
                .read_global_messages()
                .map_err(|e| e.to_string())?
        };

        let messages = if let Some(since) = since_id {
            messages
                .into_iter()
                .filter(|m| m.id > since)
                .collect::<Vec<_>>()
        } else {
            messages
        };

        let limited: Vec<_> = messages.into_iter().rev().take(limit).collect();
        Ok(serde_json::to_string(&limited).unwrap_or_default())
    }
}

/// Tool: post a message to a communication board (workspace or global).
pub struct PostBoardTool {
    board_store: crate::persist::BoardStore,
}

impl PostBoardTool {
    pub fn new(board_store: crate::persist::BoardStore) -> Self { Self { board_store } }
}

impl Tool for PostBoardTool {
    fn name(&self) -> &str { "post_board" }

    fn description(&self) -> &str {
        "Post a message to a communication board (workspace or global)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scope": {
                    "type": "string",
                    "description": "Board scope: 'workspace' or 'global'.",
                    "enum": ["workspace", "global"]
                },
                "text": {
                    "type": "string",
                    "description": "Message text to post."
                },
                "sender": {
                    "type": "string",
                    "description": "Sender name/identifier (default: 'agent')."
                },
                "target_agent": {
                    "type": "string",
                    "description": "Optional target agent name for directed messages."
                }
            },
            "required": ["scope", "text"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'scope' argument".to_string())?;
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'text' argument".to_string())?;
        let sender = args
            .get("sender")
            .and_then(|v| v.as_str())
            .unwrap_or("agent");
        let target_agent = args
            .get("target_agent")
            .and_then(|v| v.as_str())
            .map(String::from);

        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        let msg = crate::persist::BoardMessage {
            id,
            sender: sender.to_string(),
            timestamp,
            text: text.to_string(),
            target_agent,
        };

        if scope == "workspace" {
            self.board_store
                .append_workspace_message(msg)
                .map_err(|e| e.to_string())?;
        } else {
            self.board_store
                .append_global_message(msg)
                .map_err(|e| e.to_string())?;
        }

        Ok(format!("posted message {id} to {scope} board"))
    }
}

/// Tool: claim a file for exclusive (advisory) editing by an agent (Phase 78).
pub struct ClaimFileTool {
    claim_store: super::claims::ClaimStore,
}

impl ClaimFileTool {
    pub fn new(claim_store: super::claims::ClaimStore) -> Self { Self { claim_store } }
}

impl Tool for ClaimFileTool {
    fn name(&self) -> &str { "claim_file" }

    fn description(&self) -> &str {
        "Claim a workspace file before editing it, preventing other agents from editing it \
         concurrently (advisory lock)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Workspace-relative path of the file to claim."
                },
                "agent_id": {
                    "type": "string",
                    "description": "Your agent identity."
                }
            },
            "required": ["path", "agent_id"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'path' argument".to_string())?;
        let agent_id = args
            .get("agent_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'agent_id' argument".to_string())?;
        validate_path(self.claim_store.workspace_root(), path)?;
        match self.claim_store.claim(path, agent_id)? {
            true => Ok(format!("claimed '{path}' for {agent_id}")),
            false => {
                Err(format!(
                    "'{}' is already claimed by {}",
                    path,
                    self.claim_store.holder(path).unwrap_or_default()
                ))
            },
        }
    }
}

/// Tool: release a previously claimed file (Phase 78).
pub struct ReleaseFileTool {
    claim_store: super::claims::ClaimStore,
}

impl ReleaseFileTool {
    pub fn new(claim_store: super::claims::ClaimStore) -> Self { Self { claim_store } }
}

impl Tool for ReleaseFileTool {
    fn name(&self) -> &str { "release_file" }

    fn description(&self) -> &str {
        "Release a file claim, allowing other agents to edit the file again (advisory lock)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Workspace-relative path of the file to release."
                },
                "agent_id": {
                    "type": "string",
                    "description": "Your agent identity."
                }
            },
            "required": ["path", "agent_id"]
        })
    }

    fn execute(&self, args: &Value) -> Result<String, String> {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'path' argument".to_string())?;
        let agent_id = args
            .get("agent_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing 'agent_id' argument".to_string())?;
        validate_path(self.claim_store.workspace_root(), path)?;
        match self.claim_store.release(path, agent_id)? {
            true => Ok(format!("released '{path}' from {agent_id}")),
            false => Ok(format!("no claim on '{path}' to release")),
        }
    }
}

/// Tool: list all current file claims (audit) (Phase 78).
pub struct ListClaimsTool {
    claim_store: super::claims::ClaimStore,
}

impl ListClaimsTool {
    pub fn new(claim_store: super::claims::ClaimStore) -> Self { Self { claim_store } }
}

impl Tool for ListClaimsTool {
    fn name(&self) -> &str { "list_claims" }

    fn description(&self) -> &str {
        "List all currently claimed files, their owners, and claim times."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {}
        })
    }

    fn execute(&self, _args: &Value) -> Result<String, String> {
        let claims = self.claim_store.list();
        Ok(serde_json::to_string_pretty(&claims).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use {super::*, tempfile::TempDir};

    fn write_file(root: &Path, rel: &str, content: &str) {
        let full = root.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }

    #[test]
    fn list_dir_bounded_depth() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "a");
        write_file(tmp.path(), "dir/b.txt", "b");
        write_file(tmp.path(), "dir/sub/c.txt", "c");

        let tool = ListDirTool::new(tmp.path().to_path_buf());
        let res = tool.execute(&json!({"depth": 1})).unwrap();
        let entries: Vec<Value> = serde_json::from_str(&res).unwrap();
        assert!(entries.iter().any(|e| e["path"] == "a.txt"));
        assert!(entries.iter().any(|e| e["path"] == "dir/b.txt"));
        // depth 1 should not reach dir/sub/c.txt
        assert!(!entries.iter().any(|e| e["path"] == "dir/sub/c.txt"));
    }

    #[test]
    fn list_dir_rejects_traversal() {
        let tmp = TempDir::new().unwrap();
        let tool = ListDirTool::new(tmp.path().to_path_buf());
        assert!(tool.execute(&json!({"path": ".."})).is_err());
        assert!(tool.execute(&json!({"path": "/etc"})).is_err());
    }

    #[test]
    fn search_finds_matches_and_caps() {
        let tmp = TempDir::new().unwrap();
        write_file(tmp.path(), "a.txt", "hello world\nfoo bar");
        write_file(tmp.path(), "b.txt", "hello again");

        let tool = SearchTool::new(tmp.path().to_path_buf());
        let res = tool.execute(&json!({"pattern": "hello"})).unwrap();
        let matches: Vec<Value> = serde_json::from_str(&res).unwrap();
        assert_eq!(matches.len(), 2);

        // cap at 1
        let res = tool
            .execute(&json!({"pattern": "hello", "limit": 1}))
            .unwrap();
        let matches: Vec<Value> = serde_json::from_str(&res).unwrap();
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn search_invalid_regex_rejected() {
        let tmp = TempDir::new().unwrap();
        let tool = SearchTool::new(tmp.path().to_path_buf());
        assert!(tool.execute(&json!({"pattern": "(["})).is_err());
    }

    #[test]
    fn run_command_runs_and_captures() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::new(tmp.path().to_path_buf());
        let res = tool.execute(&json!({"command": "printf 'ok'"})).unwrap();
        assert!(res.contains("exit code: 0"));
        assert!(res.contains("stdout:\nok"));
    }

    #[test]
    fn run_command_times_out() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::new(tmp.path().to_path_buf());
        let res = tool.execute(&json!({"command": "sleep 5", "timeout_secs": 1}));
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("timed out"));
    }

    #[test]
    fn run_command_uses_config_default_timeout() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::with_config(tmp.path().to_path_buf(), None, 1);
        // No explicit timeout; the configured default (1s) should fire.
        let res = tool.execute(&json!({"command": "sleep 5"}));
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("timed out"));
    }

    #[test]
    fn run_command_explicit_timeout_overrides_default() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::with_config(tmp.path().to_path_buf(), None, 1);
        let res = tool.execute(&json!({"command": "printf 'ok'", "timeout_secs": 10}));
        assert!(res.is_ok());
        assert!(res.unwrap().contains("stdout:\nok"));
    }

    #[test]
    fn timed_out_command_does_not_continue_running() {
        let tmp = TempDir::new().unwrap();
        let marker = tmp.path().join("after-timeout");
        let command = format!("sleep 2; printf done > '{}'", marker.display());
        let tool = RunCommandTool::new(tmp.path().to_path_buf());

        assert!(
            tool.execute(&json!({"command": command, "timeout_secs": 1}))
                .unwrap_err()
                .contains("timed out")
        );
        std::thread::sleep(Duration::from_millis(1200));

        assert!(
            !marker.exists(),
            "timed-out command continued after returning"
        );
    }

    #[test]
    fn run_command_allowlist_permits_matching_prefix() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::with_allowlist(
            tmp.path().to_path_buf(),
            Some(vec!["printf".to_string()]),
        );
        let res = tool.execute(&json!({"command": "printf 'ok'"})).unwrap();
        assert!(res.contains("stdout:\nok"));
    }

    #[test]
    fn run_command_allowlist_rejects_other_commands() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::with_allowlist(
            tmp.path().to_path_buf(),
            Some(vec!["cargo".to_string()]),
        );
        let err = tool
            .execute(&json!({"command": "printf 'nope'"}))
            .unwrap_err();
        assert!(err.contains("not allowed"), "{err}");
    }

    #[test]
    fn run_command_empty_allowlist_denies_everything() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::with_allowlist(tmp.path().to_path_buf(), Some(vec![]));
        let err = tool
            .execute(&json!({"command": "printf 'hi'"}))
            .unwrap_err();
        assert!(err.contains("not allowed"), "{err}");
    }

    #[test]
    fn run_command_allowlist_matches_only_first_token() {
        let tmp = TempDir::new().unwrap();
        let tool =
            RunCommandTool::with_allowlist(tmp.path().to_path_buf(), Some(vec!["git".to_string()]));
        // `git` is allowed; the trailing command is not checked.
        let res = tool.execute(&json!({"command": "git --version"})).unwrap();
        assert!(res.contains("exit code: 0"));
    }

    #[test]
    fn cancel_terminates_blocking_command_promptly() {
        let tmp = TempDir::new().unwrap();
        let tool = RunCommandTool::new(tmp.path().to_path_buf());
        let cancel = CancellationToken::new();
        let thread_cancel = cancel.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            thread_cancel.cancel();
        });
        let start = Instant::now();
        let res = tool.execute_cancellable(&json!({"command": "sleep 30"}), &Some(cancel));
        let elapsed = start.elapsed();
        canceller.join().unwrap();
        assert_eq!(res, Err("command cancelled".to_string()));
        assert!(
            elapsed < Duration::from_secs(10),
            "cancel should kill the command promptly, took {elapsed:?}"
        );
    }

    #[test]
    fn detached_grandchild_is_stopped_by_timeout() {
        // A command that places a descendant in its own session (e.g. some
        // pagers/daemonizers call setsid()) must still be stopped when the
        // timeout fires: the process-group kill alone misses those children,
        // leaving them running after the tool reported "timed out".
        let tmp = TempDir::new().unwrap();
        let marker = tmp.path().join("detached-after-timeout");
        let command = format!(
            "setsid sh -c 'sleep 2; printf done > \"{}\"'",
            marker.display()
        );
        let tool = RunCommandTool::new(tmp.path().to_path_buf());
        let res = tool.execute(&json!({"command": command, "timeout_secs": 1}));
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("timed out"));

        // The detached grandchild would write the marker ~2s after start;
        // wait past that so an escaped process is detected.
        std::thread::sleep(Duration::from_millis(2500));
        assert!(
            !marker.exists(),
            "detached grandchild continued running after timeout"
        );
    }

    #[test]
    fn board_tools_post_and_read() {
        let tmp = TempDir::new().unwrap();
        let store = crate::persist::BoardStore {
            workspace_root: tmp.path().to_path_buf(),
            global_path:    tmp.path().join("global.json"),
        };
        let post_tool = PostBoardTool::new(store.clone());
        let read_tool = ReadBoardTool::new(store);

        let res = post_tool
            .execute(&json!({"scope": "workspace", "text": "hello workspace"}))
            .unwrap();
        assert!(res.contains("posted message"));

        let res = read_tool.execute(&json!({"scope": "workspace"})).unwrap();
        let msgs: Vec<crate::persist::BoardMessage> = serde_json::from_str(&res).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "hello workspace");
        assert_eq!(msgs[0].sender, "agent");
    }

    #[test]
    fn claim_file_tools_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let store = crate::proxy::agent::claims::ClaimStore::new(tmp.path().to_path_buf());
        let claim_tool = ClaimFileTool::new(store.clone());
        let release_tool = ReleaseFileTool::new(store.clone());
        let list_tool = ListClaimsTool::new(store);

        let res = claim_tool
            .execute(&json!({"path": "src/main.rs", "agent_id": "agent-a"}))
            .unwrap();
        assert!(res.contains("claimed"));

        let claims: Vec<crate::proxy::agent::claims::Claim> =
            serde_json::from_str(&list_tool.execute(&json!({})).unwrap()).unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].path, "src/main.rs");
        assert_eq!(claims[0].agent_id, "agent-a");

        let res = release_tool
            .execute(&json!({"path": "src/main.rs", "agent_id": "agent-a"}))
            .unwrap();
        assert!(res.contains("released"));

        let claims: Vec<crate::proxy::agent::claims::Claim> =
            serde_json::from_str(&list_tool.execute(&json!({})).unwrap()).unwrap();
        assert!(claims.is_empty());
    }

    #[test]
    fn claim_file_conflict_is_reported() {
        let tmp = TempDir::new().unwrap();
        let store = crate::proxy::agent::claims::ClaimStore::new(tmp.path().to_path_buf());
        let claim_tool = ClaimFileTool::new(store.clone());

        claim_tool
            .execute(&json!({"path": "a.txt", "agent_id": "agent-a"}))
            .unwrap();
        let err = claim_tool
            .execute(&json!({"path": "a.txt", "agent_id": "agent-b"}))
            .unwrap_err();
        assert!(err.contains("already claimed"), "{err}");
    }

    #[test]
    fn claim_file_rejects_unsafe_paths() {
        let tmp = TempDir::new().unwrap();
        let store = crate::proxy::agent::claims::ClaimStore::new(tmp.path().to_path_buf());
        let claim_tool = ClaimFileTool::new(store);
        assert!(
            claim_tool
                .execute(&json!({"path": "../escape", "agent_id": "a"}))
                .is_err()
        );
        assert!(
            claim_tool
                .execute(&json!({"path": "/etc/passwd", "agent_id": "a"}))
                .is_err()
        );
    }

    #[test]
    fn release_file_denied_when_not_owner() {
        let tmp = TempDir::new().unwrap();
        let store = crate::proxy::agent::claims::ClaimStore::new(tmp.path().to_path_buf());
        let claim_tool = ClaimFileTool::new(store.clone());
        let release_tool = ReleaseFileTool::new(store);

        claim_tool
            .execute(&json!({"path": "a.txt", "agent_id": "agent-a"}))
            .unwrap();
        let err = release_tool
            .execute(&json!({"path": "a.txt", "agent_id": "agent-b"}))
            .unwrap_err();
        assert!(err.contains("claimed by another"), "{err}");
    }
}
