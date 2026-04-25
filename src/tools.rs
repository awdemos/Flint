use anyhow::{Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::llm::{FunctionTool, Tool, ToolCall};

/// Tool execution result
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub output: String,
    pub is_error: bool,
}

/// Execute a tool call and return the result.
pub async fn execute_tool_call(working_dir: &Path, tool_call: &ToolCall) -> Result<ToolResult> {
    let id = tool_call.id.clone().unwrap_or_else(|| "call_0".to_string());
    let func = tool_call
        .function
        .as_ref()
        .context("tool call missing function")?;
    let name = func.name.clone().unwrap_or_default();
    let args_str = &func.arguments;
    let args: Value = match serde_json::from_str(args_str) {
        Ok(v) => v,
        Err(e) => {
            return Ok(ToolResult {
                tool_call_id: id,
                output: format!("Invalid JSON arguments: {e}. Args received: {args_str}"),
                is_error: true,
            });
        }
    };

    let (output, is_error) = match name.as_str() {
        "read" => read_tool(&args).await,
        "write" => write_tool(working_dir, &args).await,
        "edit" => edit_tool(working_dir, &args).await,
        "bash" => bash_tool(working_dir, &args).await,
        "grep" => grep_tool(working_dir, &args).await,
        "find" => find_tool(working_dir, &args).await,
        "ls" => ls_tool(working_dir, &args).await,
        _ => Ok((format!("Unknown tool: {name}"), true)),
    }
    .unwrap_or_else(|e| (format!("Error: {e}"), true));

    Ok(ToolResult {
        tool_call_id: id,
        output,
        is_error,
    })
}

/// Build the tool definitions for the LLM.
pub fn build_tool_definitions() -> Vec<Tool> {
    vec![
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "read".into(),
                description: "Read the contents of a file. Supports text files and images (jpg, png, gif, webp). For text files, defaults to first 2000 lines. Use offset/limit for large files.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file to read (relative or absolute)" },
                        "offset": { "type": "integer", "description": "Line number to start reading from (1-indexed)" },
                        "limit": { "type": "integer", "description": "Maximum number of lines to read" }
                    },
                    "required": ["path"]
                }),
            },
        },
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "write".into(),
                description: "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file to write (relative or absolute)" },
                        "content": { "type": "string", "description": "Content to write to the file" }
                    },
                    "required": ["path", "content"]
                }),
            },
        },
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "edit".into(),
                description: "Edit a file by replacing exact text. The oldText must match exactly (including whitespace). Use this for precise, surgical edits.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to the file to edit (relative or absolute)" },
                        "oldText": { "type": "string", "description": "Exact text to find and replace (must match exactly)" },
                        "newText": { "type": "string", "description": "New text to replace the old text with" }
                    },
                    "required": ["path", "oldText", "newText"]
                }),
            },
        },
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "bash".into(),
                description: "Execute a bash command in the current working directory. Returns stdout and stderr. Optionally provide a timeout in seconds.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "Bash command to execute" },
                        "timeout": { "type": "integer", "description": "Timeout in seconds (optional, no default timeout)" }
                    },
                    "required": ["command"]
                }),
            },
        },
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "grep".into(),
                description: "Search for a pattern in files using ripgrep. Returns matching lines with file paths and line numbers.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Regular expression pattern to search for" },
                        "path": { "type": "string", "description": "Directory or file to search in (relative or absolute, default: working directory)" }
                    },
                    "required": ["pattern"]
                }),
            },
        },
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "find".into(),
                description: "Find files matching a glob pattern. Returns a list of file paths.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Glob pattern to match files (e.g. '*.rs', 'src/**/*.ts')" },
                        "path": { "type": "string", "description": "Directory to search in (relative or absolute, default: working directory)" }
                    },
                    "required": ["pattern"]
                }),
            },
        },
        Tool {
            tool_type: "function".into(),
            function: FunctionTool {
                name: "ls".into(),
                description: "List the contents of a directory. Returns directory entries with file type markers.".into(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Directory path to list (relative or absolute, default: working directory)" }
                    },
                    "required": []
                }),
            },
        },
    ]
}

// ─── Tool implementations ────────────────────────────────────────────────────

async fn read_tool(args: &Value) -> Result<(String, bool)> {
    let path = args["path"].as_str().context("read: missing path")?;
    let abs = resolve_path(path)?;

    let meta = tokio::fs::metadata(&abs)
        .await
        .context("read: file not found")?;
    if meta.is_dir() {
        let mut entries = tokio::fs::read_dir(&abs).await?;
        let mut lines = vec![format!("Directory: {}", abs.display())];
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let ft = entry.file_type().await?;
            let marker = if ft.is_dir() { "d" } else { "f" };
            lines.push(format!("  [{marker}] {name}"));
        }
        return Ok((lines.join("\n"), false));
    }

    let ext = abs
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let is_image = matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp");

    if is_image {
        let bytes = tokio::fs::read(&abs)
            .await
            .context("read: failed to read image")?;
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes);
        let mime = match ext.as_str() {
            "jpg" | "jpeg" => "image/jpeg",
            "png" => "image/png",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => "image/png",
        };
        return Ok((
            format!(
                "Image file read: {}\n\ndata:{};base64,{}",
                abs.display(),
                mime,
                b64
            ),
            false,
        ));
    }

    let content = tokio::fs::read_to_string(&abs)
        .await
        .context("read: failed to read file")?;
    let lines: Vec<&str> = content.lines().collect();
    let total = lines.len();

    let offset = args["offset"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
    let limit = args["limit"].as_u64().unwrap_or(2000) as usize;
    let end = (offset + limit).min(total);

    let selected: Vec<&str> = lines[offset..end].to_vec();
    let mut out = selected.join("\n");
    if total > limit {
        out.push_str(&format!(
            "\n\n[... {} lines total, showing {}-{} ...]",
            total,
            offset + 1,
            end
        ));
    }
    Ok((out, false))
}

async fn write_tool(working_dir: &Path, args: &Value) -> Result<(String, bool)> {
    let path = args["path"].as_str().context("write: missing path")?;
    let content = args["content"].as_str().unwrap_or("");
    let abs = resolve_path_with_cwd(path, working_dir)?;

    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }
    tokio::fs::write(&abs, content)
        .await
        .context("write: failed to write file")?;
    Ok((format!("Wrote {}", abs.display()), false))
}

async fn edit_tool(working_dir: &Path, args: &Value) -> Result<(String, bool)> {
    let path = args["path"].as_str().context("edit: missing path")?;
    let old_text = args["oldText"].as_str().context("edit: missing oldText")?;
    let new_text = args["newText"].as_str().unwrap_or("");
    let abs = resolve_path_with_cwd(path, working_dir)?;

    let content = tokio::fs::read_to_string(&abs)
        .await
        .context("edit: failed to read file")?;
    if !content.contains(old_text) {
        return Ok((
            "edit: oldText not found in file (must match exactly)".into(),
            true,
        ));
    }
    let new_content = content.replacen(old_text, new_text, 1);
    tokio::fs::write(&abs, new_content)
        .await
        .context("edit: failed to write file")?;
    Ok((format!("Edited {}", abs.display()), false))
}

struct ChildGuard(tokio::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
    }
}

async fn bash_tool(working_dir: &Path, args: &Value) -> Result<(String, bool)> {
    let command = args["command"].as_str().context("bash: missing command")?;
    let timeout_secs = args["timeout"].as_u64();

    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg(command)
        .current_dir(working_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());

    let mut child = cmd.spawn().context("bash: failed to spawn")?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut child = ChildGuard(child);

    let run = async {
        let mut stdout = stdout;
        let mut stderr = stderr;
        let mut out = String::new();
        let mut err = String::new();

        let mut buf_out = vec![0u8; 8192];
        let mut buf_err = vec![0u8; 8192];
        let mut done_out = false;
        let mut done_err = false;
        let mut child_status: Option<std::process::ExitStatus> = None;

        loop {
            tokio::select! {
                n = stdout.read(&mut buf_out), if !done_out => {
                    let count = n.unwrap_or(0);
                    if count == 0 { done_out = true; }
                    else { out.push_str(&String::from_utf8_lossy(&buf_out[..count])); }
                }
                n = stderr.read(&mut buf_err), if !done_err => {
                    let count = n.unwrap_or(0);
                    if count == 0 { done_err = true; }
                    else { err.push_str(&String::from_utf8_lossy(&buf_err[..count])); }
                }
                s = child.0.wait(), if child_status.is_none() => {
                    child_status = Some(s?);
                }
            }
            if done_out && done_err {
                if let Some(status) = child_status {
                    break Ok::<_, anyhow::Error>((status, out, err));
                }
            }
        }
    };

    let (status, stdout_str, stderr_str) = if let Some(secs) = timeout_secs {
        match timeout(Duration::from_secs(secs), run).await {
            Ok(res) => res?,
            Err(_) => return Ok(("bash: command timed out".into(), true)),
        }
    } else {
        run.await?
    };

    let mut result = String::new();
    if !stdout_str.is_empty() {
        result.push_str(&stdout_str);
    }
    if !stderr_str.is_empty() {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(&stderr_str);
    }
    if result.is_empty() {
        result = format!("(exit code: {})", status.code().unwrap_or(-1));
    }

    // Truncate very large outputs to avoid flooding the LLM context
    const MAX_OUTPUT: usize = 100_000;
    if result.len() > MAX_OUTPUT {
        let truncated = &result[..MAX_OUTPUT];
        result = format!(
            "{truncated}\n\n[... output truncated at {MAX_OUTPUT} chars ...]"
        );
    }

    let is_error = !status.success();
    Ok((result, is_error))
}

async fn grep_tool(working_dir: &Path, args: &Value) -> Result<(String, bool)> {
    let pattern = args["pattern"].as_str().context("grep: missing pattern")?;
    let path = args["path"].as_str().unwrap_or(".");
    let target = resolve_path_with_cwd(path, working_dir)?;

    let output = Command::new("rg")
        .args(["--line-number", "--with-filename", "--color=never", pattern])
        .arg(&target)
        .current_dir(working_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await;

    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stdout.is_empty() && !stderr.is_empty() {
                Ok((stderr.to_string(), true))
            } else {
                Ok((stdout.to_string(), !out.status.success()))
            }
        }
        Err(_) => {
            // Fallback to grep if ripgrep is not installed
            let output = Command::new("grep")
                .args(["-r", "-n", "--color=never", pattern])
                .arg(&target)
                .current_dir(working_dir)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await;
            match output {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    Ok((stdout.to_string(), !out.status.success()))
                }
                Err(e) => Ok((format!("grep failed: {e}"), true)),
            }
        }
    }
}

async fn find_tool(working_dir: &Path, args: &Value) -> Result<(String, bool)> {
    let pattern = args["pattern"].as_str().context("find: missing pattern")?;
    let path = args["path"].as_str().unwrap_or(".");
    let target = resolve_path_with_cwd(path, working_dir)?;

    let entries = glob::glob(&format!("{}/{}", target.display(), pattern))
        .or_else(|_| glob::glob(pattern))
        .map_err(|e| anyhow::anyhow!("find: invalid glob pattern: {e}"))?;

    let mut lines = Vec::new();
    for entry in entries.flatten() {
        lines.push(entry.to_string_lossy().into_owned());
    }

    if lines.is_empty() {
        Ok(("No files found.".into(), false))
    } else {
        Ok((lines.join("\n"), false))
    }
}

async fn ls_tool(working_dir: &Path, args: &Value) -> Result<(String, bool)> {
    let path = args["path"].as_str().unwrap_or(".");
    let target = resolve_path_with_cwd(path, working_dir)?;

    let mut entries = tokio::fs::read_dir(&target).await?;
    let mut lines = vec![format!("Directory: {}", target.display())];
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ft = entry.file_type().await?;
        let marker = if ft.is_dir() { "d" } else { "f" };
        lines.push(format!("  [{marker}] {name}"));
    }
    Ok((lines.join("\n"), false))
}

fn resolve_path(path: &str) -> Result<PathBuf> {
    if path.starts_with('/') {
        Ok(PathBuf::from(path))
    } else if let Some(rest) = path.strip_prefix("~/") {
        let home = dirs::home_dir().context("could not find home dir")?;
        Ok(home.join(rest))
    } else {
        let cwd = std::env::current_dir()?;
        Ok(cwd.join(path))
    }
}

fn resolve_path_with_cwd(path: &str, cwd: &Path) -> Result<PathBuf> {
    if path.starts_with('/') {
        Ok(PathBuf::from(path))
    } else if let Some(rest) = path.strip_prefix("~/") {
        let home = dirs::home_dir().context("could not find home dir")?;
        Ok(home.join(rest))
    } else {
        Ok(cwd.join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::FunctionCall;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    fn temp_dir() -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().to_path_buf();
        (dir, path)
    }

    #[tokio::test]
    async fn test_write_tool_creates_file() {
        let (_tmp, cwd) = temp_dir();
        let args = json!({"path": "test.txt", "content": "hello world"});
        let (output, is_error) = write_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("Wrote"));
        assert_eq!(fs::read_to_string(cwd.join("test.txt")).unwrap(), "hello world");
    }

    #[tokio::test]
    async fn test_write_tool_creates_nested_dirs() {
        let (_tmp, cwd) = temp_dir();
        let args = json!({"path": "a/b/c.txt", "content": "nested"});
        let (_, is_error) = write_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(cwd.join("a/b/c.txt").exists());
    }

    #[tokio::test]
    async fn test_write_tool_overwrites() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("overwrite.txt"), "old").unwrap();
        let args = json!({"path": "overwrite.txt", "content": "new"});
        let (_, is_error) = write_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert_eq!(fs::read_to_string(cwd.join("overwrite.txt")).unwrap(), "new");
    }

    #[tokio::test]
    async fn test_read_tool_reads_file() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("read.txt"), "line1\nline2\nline3").unwrap();
        let args = json!({"path": cwd.join("read.txt").to_str()});
        let (output, is_error) = read_tool(&args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("line1"));
        assert!(output.contains("line2"));
        assert!(output.contains("line3"));
    }

    #[tokio::test]
    async fn test_read_tool_with_offset_and_limit() {
        let (_tmp, cwd) = temp_dir();
        let content: String = (1..=100).map(|i| format!("line{i}\n")).collect();
        fs::write(cwd.join("big.txt"), &content).unwrap();
        let args = json!({"path": cwd.join("big.txt").to_str(), "offset": 5, "limit": 3});
        let (output, is_error) = read_tool(&args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("line5"));
        assert!(output.contains("line6"));
        assert!(output.contains("line7"));
        assert!(!output.contains("line8"));
    }

    #[tokio::test]
    async fn test_read_tool_directory() {
        let (_tmp, cwd) = temp_dir();
        fs::create_dir(cwd.join("subdir")).unwrap();
        fs::write(cwd.join("subdir/file.txt"), "x").unwrap();
        let args = json!({"path": cwd.join("subdir").to_str()});
        let (output, is_error) = read_tool(&args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("Directory:"));
        assert!(output.contains("[f] file.txt"));
    }

    #[tokio::test]
    async fn test_read_tool_missing_file() {
        let args = json!({"path": "/does/not/exist"});
        let result = read_tool(&args).await;
        assert!(result.is_err() || result.unwrap().1);
    }

    #[tokio::test]
    async fn test_edit_tool_replaces_text() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("edit.txt"), "old text here").unwrap();
        let args = json!({"path": "edit.txt", "oldText": "old text", "newText": "new text"});
        let (output, is_error) = edit_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("Edited"));
        assert_eq!(fs::read_to_string(cwd.join("edit.txt")).unwrap(), "new text here");
    }

    #[tokio::test]
    async fn test_edit_tool_old_text_not_found() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("no_match.txt"), "content").unwrap();
        let args = json!({"path": "no_match.txt", "oldText": "missing", "newText": "x"});
        let (output, is_error) = edit_tool(&cwd, &args).await.unwrap();
        assert!(is_error);
        assert!(output.contains("not found"));
    }

    #[tokio::test]
    async fn test_edit_tool_only_replaces_first() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("multi.txt"), "aa aa aa").unwrap();
        let args = json!({"path": "multi.txt", "oldText": "aa", "newText": "bb"});
        edit_tool(&cwd, &args).await.unwrap();
        assert_eq!(fs::read_to_string(cwd.join("multi.txt")).unwrap(), "bb aa aa");
    }

    #[tokio::test]
    async fn test_bash_tool_echo() {
        let (_tmp, cwd) = temp_dir();
        let args = json!({"command": "echo hello"});
        let (output, is_error) = bash_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("hello"));
    }

    #[tokio::test]
    async fn test_bash_tool_exit_code() {
        let (_tmp, cwd) = temp_dir();
        let args = json!({"command": "exit 1"});
        let (output, is_error) = bash_tool(&cwd, &args).await.unwrap();
        assert!(is_error);
        assert!(output.contains("1"));
    }

    #[tokio::test]
    async fn test_bash_tool_timeout() {
        let (_tmp, cwd) = temp_dir();
        let args = json!({"command": "sleep 10", "timeout": 1});
        let (output, is_error) = bash_tool(&cwd, &args).await.unwrap();
        assert!(is_error);
        assert!(output.contains("timed out"));
    }

    #[tokio::test]
    async fn test_bash_tool_stderr() {
        let (_tmp, cwd) = temp_dir();
        let args = json!({"command": "echo err >&2"});
        let (output, is_error) = bash_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("err"));
    }

    #[tokio::test]
    async fn test_ls_tool() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("a.txt"), "").unwrap();
        fs::create_dir(cwd.join("b_dir")).unwrap();
        let args = json!({"path": "."});
        let (output, is_error) = ls_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("[f] a.txt"));
        assert!(output.contains("[d] b_dir"));
    }

    #[tokio::test]
    async fn test_find_tool() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("x.rs"), "").unwrap();
        fs::write(cwd.join("y.rs"), "").unwrap();
        fs::write(cwd.join("z.txt"), "").unwrap();
        let args = json!({"pattern": "*.rs"});
        let (output, is_error) = find_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("x.rs"));
        assert!(output.contains("y.rs"));
        assert!(!output.contains("z.txt"));
    }

    #[tokio::test]
    async fn test_grep_tool() {
        let (_tmp, cwd) = temp_dir();
        fs::write(cwd.join("grep.txt"), "hello world\nfoo bar\nhello again").unwrap();
        let args = json!({"pattern": "hello", "path": "."});
        let (output, is_error) = grep_tool(&cwd, &args).await.unwrap();
        assert!(!is_error);
        assert!(output.contains("hello world"));
        assert!(output.contains("hello again"));
        assert!(!output.contains("foo bar"));
    }

    #[tokio::test]
    async fn test_execute_tool_call_unknown_tool() {
        let tc = ToolCall {
            id: Some("1".into()),
            call_type: Some("function".into()),
            function: Some(FunctionCall {
                name: Some("nonexistent".into()),
                arguments: "{}".into(),
            }),
            index: None,
        };
        let result = execute_tool_call(Path::new("/tmp"), &tc).await.unwrap();
        assert!(result.is_error);
        assert!(result.output.contains("Unknown tool"));
    }

    #[tokio::test]
    async fn test_execute_tool_call_invalid_json() {
        let tc = ToolCall {
            id: Some("1".into()),
            call_type: Some("function".into()),
            function: Some(FunctionCall {
                name: Some("read".into()),
                arguments: "not json".into(),
            }),
            index: None,
        };
        let result = execute_tool_call(Path::new("/tmp"), &tc).await.unwrap();
        assert!(result.is_error);
        assert!(result.output.contains("Invalid JSON"));
    }

    #[test]
    fn test_resolve_path_absolute() {
        let p = resolve_path("/tmp/test").unwrap();
        assert_eq!(p, PathBuf::from("/tmp/test"));
    }

    #[test]
    fn test_resolve_path_relative() {
        let p = resolve_path("foo/bar").unwrap();
        assert!(p.is_absolute());
        assert!(p.ends_with("foo/bar"));
    }

    #[test]
    fn test_resolve_path_with_cwd() {
        let cwd = PathBuf::from("/tmp");
        let p = resolve_path_with_cwd("foo", &cwd).unwrap();
        assert_eq!(p, PathBuf::from("/tmp/foo"));
    }

    #[test]
    fn test_build_tool_definitions() {
        let tools = build_tool_definitions();
        let names: Vec<&str> = tools.iter().map(|t| t.function.name.as_str()).collect();
        assert!(names.contains(&"read"));
        assert!(names.contains(&"write"));
        assert!(names.contains(&"edit"));
        assert!(names.contains(&"bash"));
        assert!(names.contains(&"grep"));
        assert!(names.contains(&"find"));
        assert!(names.contains(&"ls"));
    }
}
