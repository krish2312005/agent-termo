use anyhow::{anyhow, Result};
use glob::Pattern;
use serde_json::Value;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const MAX_TOOL_OUTPUT: usize = 64 * 1024;
const MAX_FILE_BYTES: u64 = 1_000_000;
const MAX_SEARCH_RESULTS: usize = 100;
const MAX_VISITED_FILES: usize = 10_000;

pub async fn execute_shell(command: &str, project_root: &Path) -> Result<(String, bool)> {
    if command.trim().is_empty() {
        return Err(anyhow!(
            "The bash_execute tool requires a non-empty command."
        ));
    }

    let mut process = if cfg!(windows) {
        let mut process = Command::new("cmd");
        process.args(["/C", command]);
        process
    } else {
        let mut process = Command::new("sh");
        process.args(["-lc", command]);
        process
    };
    process
        .current_dir(project_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = process.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("Could not capture command stdout."))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("Could not capture command stderr."))?;
    let stdout_task = tokio::spawn(read_bounded(stdout));
    let stderr_task = tokio::spawn(read_bounded(stderr));
    let status = match tokio::time::timeout(Duration::from_secs(300), child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            return Err(anyhow!("Command timed out after 300 seconds."));
        }
    };
    let (stdout, stdout_truncated) = stdout_task.await??;
    let (stderr, stderr_truncated) = stderr_task.await??;
    let mut text = String::from_utf8_lossy(&stdout).into_owned();
    if !stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&stderr));
    }
    if text.is_empty() {
        text = format!("Process exited with code {}.", status.code().unwrap_or(-1));
    }
    if stdout_truncated || stderr_truncated {
        text.push_str("\n[output truncated by Agent-Termo]");
    }
    Ok((truncate_tool_output(text), status.success()))
}

async fn read_bounded<R: AsyncRead + Unpin>(mut reader: R) -> std::io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::with_capacity(MAX_TOOL_OUTPUT);
    let mut buffer = [0u8; 8 * 1024];
    let mut truncated = false;
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        let remaining = MAX_TOOL_OUTPUT.saturating_sub(output.len());
        let keep = count.min(remaining);
        output.extend_from_slice(&buffer[..keep]);
        truncated |= keep < count;
    }
    Ok((output, truncated))
}

pub fn truncate_tool_output(mut text: String) -> String {
    if text.len() > MAX_TOOL_OUTPUT {
        let mut boundary = MAX_TOOL_OUTPUT;
        while !text.is_char_boundary(boundary) {
            boundary -= 1;
        }
        text.truncate(boundary);
        text.push_str("\n[output truncated by Agent-Termo]");
    }
    text
}

pub fn canonical_tool_name(name: &str) -> &'static str {
    match name
        .to_ascii_lowercase()
        .replace([':', '-', ' '], "_")
        .as_str()
    {
        "bash_execute" | "bash" | "shell" | "run_command" | "execute_command" => "bash_execute",
        "file_read" | "read_file" | "read" => "file_read",
        "file_write" | "write_file" | "write" | "create_file" => "file_write",
        "file_edit" | "edit_file" | "edit" | "replace_in_file" => "file_edit",
        "file_glob" | "glob_files" | "glob" | "list_files" => "file_glob",
        "grep" | "search_files" | "search" | "grep_search" => "grep",
        "git_status" | "git_status_short" => "git_status",
        _ => "",
    }
}

pub fn requires_approval(tool: &str, permission_mode: &str) -> bool {
    match canonical_tool_name(tool) {
        "bash_execute" => permission_mode != "auto",
        "file_write" | "file_edit" => permission_mode == "ask",
        _ => false,
    }
}

pub fn approval_label(tool: &str, arguments: &Value) -> String {
    let name = canonical_tool_name(tool);
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("<missing path>");
    match name {
        "bash_execute" => arguments
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("Run shell command")
            .to_owned(),
        "file_write" => format!("Write file: {path}"),
        "file_edit" => format!("Edit file: {path}"),
        _ => format!("Run tool: {tool}"),
    }
}

pub async fn execute_file_tool(
    tool: &str,
    arguments: &Value,
    project_root: &Path,
) -> Result<(String, bool)> {
    match canonical_tool_name(tool) {
        "file_read" => file_read(arguments, project_root),
        "file_write" => file_write(arguments, project_root),
        "file_edit" => file_edit(arguments, project_root),
        "file_glob" => file_glob(arguments, project_root),
        "grep" => grep(arguments, project_root),
        "git_status" => execute_shell("git status --short --branch", project_root).await,
        _ => Err(anyhow!(
            "Tool '{tool}' is not implemented by the Rust runtime."
        )),
    }
}

fn required_string<'a>(arguments: &'a Value, key: &str) -> Result<&'a str> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow!("Tool arguments require a non-empty '{key}' string."))
}

fn project_path(project_root: &Path, supplied: &str) -> Result<PathBuf> {
    let root = project_root.canonicalize()?;
    let requested = Path::new(supplied);
    let relative = if requested.is_absolute() {
        requested
            .strip_prefix(&root)
            .map_err(|_| anyhow!("Path is outside the project directory: {supplied}"))?
    } else {
        requested
    };
    if relative.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(anyhow!("Path traversal is not allowed: {supplied}"));
    }
    let candidate = root.join(relative);
    let resolved = match fs::symlink_metadata(&candidate) {
        Ok(metadata) if metadata.file_type().is_symlink() => candidate
            .canonicalize()
            .map_err(|_| anyhow!("Refusing to follow a broken symlink: {supplied}"))?,
        Ok(_) => candidate.canonicalize()?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = candidate
                .parent()
                .ok_or_else(|| anyhow!("Invalid project path: {supplied}"))?
                .canonicalize()?;
            let filename = candidate
                .file_name()
                .ok_or_else(|| anyhow!("Invalid project path: {supplied}"))?;
            parent.join(filename)
        }
        Err(error) => return Err(error.into()),
    };
    if !resolved.starts_with(&root) {
        return Err(anyhow!(
            "Path resolves outside the project directory: {supplied}"
        ));
    }
    Ok(resolved)
}

fn file_read(arguments: &Value, project_root: &Path) -> Result<(String, bool)> {
    let supplied = required_string(arguments, "path")?;
    let path = project_path(project_root, supplied)?;
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(anyhow!("Not a regular file: {supplied}"));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(anyhow!("File exceeds the 1 MB read limit: {supplied}"));
    }
    Ok((truncate_tool_output(fs::read_to_string(path)?), true))
}

fn file_write(arguments: &Value, project_root: &Path) -> Result<(String, bool)> {
    let supplied = required_string(arguments, "path")?;
    let content = arguments
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Tool arguments require a string 'content'."))?;
    if content.len() as u64 > MAX_FILE_BYTES {
        return Err(anyhow!("File content exceeds the 1 MB write limit."));
    }
    let path = project_path(project_root, supplied)?;
    fs::write(&path, content)?;
    Ok((
        format!("Wrote {} bytes to {supplied}.", content.len()),
        true,
    ))
}

fn file_edit(arguments: &Value, project_root: &Path) -> Result<(String, bool)> {
    let supplied = required_string(arguments, "path")?;
    let old = arguments
        .get("old_string")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Tool arguments require a string 'old_string'."))?;
    let new = arguments
        .get("new_string")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Tool arguments require a string 'new_string'."))?;
    if old.is_empty() {
        return Err(anyhow!("The old_string value cannot be empty."));
    }
    let path = project_path(project_root, supplied)?;
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(anyhow!(
            "File is not regular or exceeds the 1 MB edit limit: {supplied}"
        ));
    }
    let original = fs::read_to_string(&path)?;
    let matches = original.matches(old).count();
    if matches != 1 {
        return Err(anyhow!(
            "Expected exactly one match in {supplied}, found {matches}. No changes were made."
        ));
    }
    let updated = original.replacen(old, new, 1);
    if updated.len() as u64 > MAX_FILE_BYTES {
        return Err(anyhow!("Edited file would exceed the 1 MB write limit."));
    }
    fs::write(&path, updated)?;
    Ok((format!("Updated {supplied} (one exact replacement)."), true))
}

fn file_glob(arguments: &Value, project_root: &Path) -> Result<(String, bool)> {
    let pattern_text = required_string(arguments, "pattern")?;
    let pattern =
        Pattern::new(pattern_text).map_err(|error| anyhow!("Invalid glob pattern: {error}"))?;
    let root = project_root.canonicalize()?;
    let mut results = Vec::new();
    let mut visited = 0usize;
    walk_files(&root, &root, 0, &mut visited, &mut |_, relative| {
        let normalized = relative.to_string_lossy().replace('\\', "/");
        if pattern.matches(&normalized) {
            results.push(normalized);
        }
        Ok(results.len() < MAX_SEARCH_RESULTS)
    })?;
    let output = if results.is_empty() {
        "No files matched the requested pattern.".to_owned()
    } else {
        results.join("\n")
    };
    Ok((truncate_tool_output(output), true))
}

fn grep(arguments: &Value, project_root: &Path) -> Result<(String, bool)> {
    let query = required_string(arguments, "pattern")?;
    let root = match arguments.get("path").and_then(Value::as_str) {
        Some(path) if !path.trim().is_empty() => project_path(project_root, path)?,
        _ => project_root.canonicalize()?,
    };
    if !root.is_dir() {
        return Err(anyhow!(
            "Search path is not a directory: {}",
            root.display()
        ));
    }
    let project_root = project_root.canonicalize()?;
    let mut results = Vec::new();
    let mut result_bytes = 0usize;
    let mut visited = 0usize;
    walk_files(
        &root,
        &project_root,
        0,
        &mut visited,
        &mut |path, relative| {
            let Ok(metadata) = fs::metadata(path) else {
                return Ok(true);
            };
            if metadata.len() > MAX_FILE_BYTES {
                return Ok(true);
            }
            let Ok(content) = fs::read_to_string(path) else {
                return Ok(true);
            };
            for (index, line) in content.lines().enumerate() {
                if line.contains(query) {
                    let result = format!("{}:{}: {}", relative.display(), index + 1, line.trim());
                    result_bytes += result.len() + 1;
                    results.push(result);
                    if results.len() >= MAX_SEARCH_RESULTS || result_bytes >= MAX_TOOL_OUTPUT {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        },
    )?;
    let output = if results.is_empty() {
        format!("No literal matches found for '{query}'.")
    } else {
        results.join("\n")
    };
    Ok((truncate_tool_output(output), true))
}

fn walk_files<F>(
    directory: &Path,
    project_root: &Path,
    depth: usize,
    visited: &mut usize,
    callback: &mut F,
) -> Result<bool>
where
    F: FnMut(&Path, &Path) -> Result<bool>,
{
    if depth > 8 || *visited >= MAX_VISITED_FILES {
        return Ok(false);
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return Ok(true),
    };
    for entry in entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if file_type.is_dir() {
            if matches!(
                name.as_ref(),
                ".git" | "node_modules" | ".agent-termo" | "target" | "dist" | "build" | "coverage"
            ) {
                continue;
            }
            if !walk_files(&entry.path(), project_root, depth + 1, visited, callback)? {
                return Ok(false);
            }
        } else if file_type.is_file() {
            *visited += 1;
            let path = entry.path();
            let relative = path.strip_prefix(project_root).unwrap_or(&path);
            if !callback(&path, relative)? {
                return Ok(false);
            }
            if *visited >= MAX_VISITED_FILES {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    static NEXT_TEST_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    fn project() -> PathBuf {
        let index = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("termo-rust-tools-{}-{index}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn file_tools_read_write_edit_and_block_path_traversal() {
        let root = project();
        let write = serde_json::json!({"path":"sample.txt", "content":"before value"});
        assert!(file_write(&write, &root).unwrap().1);
        let read = serde_json::json!({"path":"sample.txt"});
        assert_eq!(file_read(&read, &root).unwrap().0, "before value");
        let edit =
            serde_json::json!({"path":"sample.txt", "old_string":"before", "new_string":"after"});
        assert!(file_edit(&edit, &root).unwrap().1);
        assert_eq!(file_read(&read, &root).unwrap().0, "after value");
        assert!(file_read(&serde_json::json!({"path":"../outside.txt"}), &root).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn file_tools_reject_symlinks_that_escape_the_project() {
        use std::os::unix::fs::symlink;

        let root = project();
        let outside = root.parent().unwrap().join(format!(
            "termo-rust-outside-{}-{}.txt",
            std::process::id(),
            NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&outside, "private").unwrap();
        symlink(&outside, root.join("outside.txt")).unwrap();
        assert!(file_read(&serde_json::json!({"path":"outside.txt"}), &root).is_err());
        fs::remove_file(root.join("outside.txt")).unwrap();
        fs::remove_file(outside).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn file_write_rejects_dangling_symlink_targets() {
        use std::os::unix::fs::symlink;

        let root = project();
        let outside = root.parent().unwrap().join(format!(
            "termo-rust-dangling-{}-{}.txt",
            std::process::id(),
            NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        symlink(&outside, root.join("dangling.txt")).unwrap();
        let write = serde_json::json!({"path":"dangling.txt", "content":"must not escape"});
        assert!(file_write(&write, &root).is_err());
        assert!(!outside.exists());
        fs::remove_file(root.join("dangling.txt")).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_edit_rejects_ambiguous_matches_without_writing() {
        let root = project();
        fs::write(root.join("sample.txt"), "same same").unwrap();
        let edit =
            serde_json::json!({"path":"sample.txt", "old_string":"same", "new_string":"new"});
        assert!(file_edit(&edit, &root).is_err());
        assert_eq!(
            fs::read_to_string(root.join("sample.txt")).unwrap(),
            "same same"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn permission_modes_match_file_and_command_policy() {
        assert!(requires_approval("bash_execute", "ask"));
        assert!(requires_approval("bash_execute", "files"));
        assert!(!requires_approval("bash_execute", "auto"));
        assert!(requires_approval("file_write", "ask"));
        assert!(!requires_approval("file_write", "files"));
        assert!(!requires_approval("file_read", "ask"));
    }

    #[test]
    fn glob_and_literal_search_skip_runtime_directories() {
        let root = project();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(
            root.join("src/main.rs"),
            "fn main() { println!(\"needle\"); }\n",
        )
        .unwrap();
        fs::write(root.join("node_modules/pkg/ignored.rs"), "needle\n").unwrap();

        let glob_result = file_glob(&serde_json::json!({"pattern":"**/*.rs"}), &root)
            .unwrap()
            .0;
        assert!(glob_result.contains("src/main.rs"));
        assert!(!glob_result.contains("node_modules"));

        let grep_result = grep(&serde_json::json!({"pattern":"needle"}), &root)
            .unwrap()
            .0;
        assert!(grep_result.contains("src/main.rs:1"));
        assert!(!grep_result.contains("node_modules"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn bounded_reader_drains_excess_output_without_retaining_it() {
        let (mut writer, reader) = tokio::io::duplex(16 * 1024);
        let expected = vec![b'x'; MAX_TOOL_OUTPUT + 8 * 1024];
        let writer_task = tokio::spawn(async move {
            writer.write_all(&expected).await.unwrap();
        });
        let (output, truncated) = read_bounded(reader).await.unwrap();
        writer_task.await.unwrap();
        assert_eq!(output.len(), MAX_TOOL_OUTPUT);
        assert!(truncated);
    }

    #[tokio::test]
    async fn shell_output_is_bounded_even_for_large_process_output() {
        let root = project();
        let command = if cfg!(windows) {
            "for /L %i in (1,1,100000) do @echo 1234567890"
        } else {
            "yes 1234567890 | head -c 2000000"
        };
        let (output, success) = execute_shell(command, &root).await.unwrap();
        assert!(success);
        assert!(output.len() <= MAX_TOOL_OUTPUT + 64);
        assert!(output.contains("output truncated"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn git_status_tool_uses_the_bounded_shell_capture() {
        let root = project();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        let (output, success) = execute_file_tool("git_status", &Value::Null, &root)
            .await
            .unwrap();
        assert!(success);
        assert!(output.contains("##"));
        fs::remove_dir_all(root).unwrap();
    }
}
