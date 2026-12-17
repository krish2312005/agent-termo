use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use uuid::Uuid;

const SESSION_DIRECTORY: &str = ".agent-termo/sessions";
const MAX_SESSION_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SESSION_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    metadata: Value,
}

pub fn fork(project_root: &Path, id: &str) -> Result<(Session, Vec<Value>)> {
    let (mut session, conversation) =
        load(project_root, id).ok_or_else(|| anyhow!("No matching saved session was found."))?;
    let parent_id = session.id.clone();
    session.id = Uuid::new_v4().to_string();
    session.title = if session.title == "New session" {
        "Forked session".to_owned()
    } else {
        format!("{} (fork)", session.title)
            .chars()
            .take(80)
            .collect()
    };
    session.created_at = now_iso();
    session.updated_at = session.created_at.clone();
    session.metadata["parentId"] = json!(parent_id);
    let provider_id = session
        .provider_id
        .clone()
        .unwrap_or_else(|| "nvidia".to_owned());
    let model = session.model.clone().unwrap_or_default();
    save(
        project_root,
        &mut session,
        &conversation,
        &provider_id,
        &model,
    )?;
    Ok((session, conversation))
}

pub fn search_history(project_root: &Path, query: &str, limit: usize) -> Vec<SessionHistoryMatch> {
    let needle = query.trim().to_lowercase();
    if needle.chars().count() < 2 || limit == 0 {
        return Vec::new();
    }
    let mut matches = Vec::new();
    for summary in list(project_root).into_iter().take(40).rev() {
        let Ok(archive_path) = session_archive_path(project_root, &summary.id) else {
            continue;
        };
        if let Ok(metadata) = fs::symlink_metadata(&archive_path) {
            if metadata.is_file()
                && !metadata.file_type().is_symlink()
                && metadata.len() <= MAX_SESSION_ARCHIVE_BYTES
            {
                if let Ok(file) = fs::File::open(&archive_path) {
                    let mut reader = BufReader::new(file);
                    let mut line = Vec::new();
                    loop {
                        line.clear();
                        match reader.read_until(b'\n', &mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(length) if length > MAX_FILE_RECORD_BYTES => continue,
                            Ok(_) => {}
                        }
                        let Ok(record) = serde_json::from_slice::<Value>(&line) else {
                            continue;
                        };
                        push_history_match(&mut matches, limit, &summary, &needle, &record);
                    }
                }
            }
        }

        if let Ok(path) = session_path(project_root, &summary.id) {
            if let Ok(bytes) = fs::read(path) {
                if bytes.len() as u64 <= MAX_SESSION_BYTES {
                    if let Ok(session) = serde_json::from_slice::<Value>(&bytes) {
                        if let Some(messages) = session.get("messages").and_then(Value::as_array) {
                            for message in messages {
                                push_history_match(&mut matches, limit, &summary, &needle, message);
                            }
                        }
                    }
                }
            }
        }
    }
    matches.reverse();
    matches
}

const MAX_FILE_RECORD_BYTES: usize = 1_000_000;

fn push_history_match(
    matches: &mut Vec<SessionHistoryMatch>,
    limit: usize,
    session: &SessionSummary,
    needle: &str,
    message: &Value,
) {
    if message.get("role").and_then(Value::as_str) == Some("system") {
        return;
    }
    let Some(content) = message.get("content").and_then(Value::as_str) else {
        return;
    };
    let folded = content.to_lowercase();
    let Some(index) = folded.find(needle) else {
        return;
    };
    let match_start = folded[..index].chars().count();
    let match_end = match_start + needle.chars().count();
    let start = match_start.saturating_sub(180);
    let end = match_end.saturating_add(420).min(content.chars().count());
    let excerpt = content
        .chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let excerpt = format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        excerpt,
        if end < content.chars().count() {
            "…"
        } else {
            ""
        }
    );
    matches.push(SessionHistoryMatch {
        session_id: session.id.clone(),
        title: session.title.clone(),
        role: message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned(),
        timestamp: message
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        excerpt,
    });
    if matches.len() > limit {
        matches.remove(0);
    }
}

fn session_archive_path(project_root: &Path, id: &str) -> Result<PathBuf> {
    let id = Uuid::parse_str(id).map_err(|_| anyhow!("Invalid session ID."))?;
    Ok(sessions_directory(project_root, false)?.join(format!("{id}.archive.jsonl")))
}

#[derive(Clone, Debug)]
pub struct SessionHistoryMatch {
    pub session_id: String,
    pub title: String,
    pub role: String,
    pub timestamp: String,
    pub excerpt: String,
}

fn parse_timestamp(value: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339).ok()
}

#[derive(Clone, Debug)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: String,
    pub message_count: usize,
}

pub fn load_latest(project_root: &Path) -> Option<(Session, Vec<Value>)> {
    list(project_root)
        .into_iter()
        .next()
        .and_then(|summary| load(project_root, &summary.id))
}

pub fn list(project_root: &Path) -> Vec<SessionSummary> {
    let Ok(directory) = sessions_directory(project_root, false) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut summaries = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        if Uuid::parse_str(id).is_err() {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.len() > MAX_SESSION_BYTES
        {
            continue;
        }
        let Ok(input) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&input) else {
            continue;
        };
        if value.get("id").and_then(Value::as_str) != Some(id)
            || value.get("projectRoot").and_then(Value::as_str)
                != Some(path_string(project_root).as_str())
        {
            continue;
        }
        let Some(updated_at) = value.get("updatedAt").and_then(Value::as_str) else {
            continue;
        };
        let messages = value
            .get("messages")
            .and_then(Value::as_array)
            .map(|messages| {
                messages
                    .iter()
                    .filter(|message| message.get("role").and_then(Value::as_str) != Some("system"))
                    .count()
            })
            .unwrap_or_default();
        summaries.push(SessionSummary {
            id: id.to_owned(),
            title: value
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("New session")
                .to_owned(),
            updated_at: updated_at.to_owned(),
            message_count: messages,
        });
    }

    summaries.sort_by(|left, right| {
        parse_timestamp(&right.updated_at).cmp(&parse_timestamp(&left.updated_at))
    });
    summaries
}

pub fn load(project_root: &Path, id: &str) -> Option<(Session, Vec<Value>)> {
    let id = Uuid::parse_str(id).ok()?.to_string();
    let path = session_path(project_root, &id).ok()?;
    let metadata = fs::symlink_metadata(&path).ok()?;
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() > MAX_SESSION_BYTES
    {
        return None;
    }
    let input = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&input).ok()?;
    if value.get("id").and_then(Value::as_str) != Some(id.as_str())
        || value.get("projectRoot").and_then(Value::as_str)
            != Some(path_string(project_root).as_str())
    {
        return None;
    }
    let messages = value.get("messages")?.as_array()?;
    let conversation = from_stored_messages(messages);
    let mut metadata = value.clone();
    if metadata
        .pointer("/taskState/status")
        .and_then(Value::as_str)
        == Some("running")
    {
        metadata["taskState"]["status"] = json!("interrupted");
        metadata["taskState"]["reason"] = json!("Agent-Termo restarted before the task finished.");
    }
    if metadata.pointer("/taskPlan/status").and_then(Value::as_str) == Some("approved")
        && metadata
            .pointer("/taskState/status")
            .and_then(Value::as_str)
            == Some("interrupted")
    {
        metadata["taskPlan"]["status"] = json!("in_progress");
    }
    let session = Session {
        id,
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("New session")
            .to_owned(),
        created_at: value.get("createdAt")?.as_str()?.to_owned(),
        updated_at: value.get("updatedAt")?.as_str()?.to_owned(),
        provider_id: value
            .get("providerId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        model: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        metadata,
    };
    Some((session, conversation))
}

pub fn create(_project_root: &Path, provider_id: &str, model: &str) -> Session {
    let now = now_iso();
    Session {
        id: Uuid::new_v4().to_string(),
        title: "New session".to_owned(),
        created_at: now.clone(),
        updated_at: now,
        provider_id: Some(provider_id.to_owned()),
        model: Some(model.to_owned()),
        metadata: Value::Object(Default::default()),
    }
}

pub fn save(
    project_root: &Path,
    session: &mut Session,
    conversation: &[Value],
    provider_id: &str,
    model: &str,
) -> Result<()> {
    let directory = sessions_directory(project_root, true)?;
    let messages = to_stored_messages(conversation);
    let first_request = messages
        .iter()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if session.title == "New session" && !first_request.is_empty() {
        session.title = first_request.chars().take(80).collect();
    }
    session.updated_at = now_iso();
    session.provider_id = Some(provider_id.to_owned());
    session.model = Some(model.to_owned());

    let mut value = session.metadata.clone();
    if !value.is_object() {
        value = Value::Object(Default::default());
    }
    value["id"] = json!(session.id);
    value["projectRoot"] = json!(path_string(project_root));
    value["title"] = json!(session.title);
    value["createdAt"] = json!(session.created_at);
    value["updatedAt"] = json!(session.updated_at);
    value["messages"] = json!(messages);
    value["providerId"] = json!(session.provider_id);
    value["model"] = json!(session.model);
    session.metadata = value.clone();
    let contents = serde_json::to_vec_pretty(&value)?;
    if contents.len() as u64 > MAX_SESSION_BYTES {
        return Err(anyhow!("Session exceeds the 16 MB persistence limit."));
    }
    let path = directory.join(format!("{}.json", session.id));
    let temporary = directory.join(format!("{}.{}.tmp", session.id, Uuid::new_v4()));

    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(&contents)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(&temporary, &path).context("Could not atomically replace session file")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn append_archive(project_root: &Path, session_id: &str, messages: &[Value]) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let id = Uuid::parse_str(session_id).map_err(|_| anyhow!("Invalid session ID."))?;
    let directory = sessions_directory(project_root, true)?;
    let path = directory.join(format!("{id}.archive.jsonl"));
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err(anyhow!(
                "Refusing to append to a non-regular session archive."
            ));
        }
        Ok(metadata) if metadata.len() > MAX_SESSION_ARCHIVE_BYTES => {
            return Err(anyhow!("Session archive reached its 64 MB safety limit."));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let stored = to_stored_messages(messages);
    let mut records = Vec::new();
    for message in stored {
        serde_json::to_writer(&mut records, &message)?;
        records.push(b'\n');
    }
    let existing = fs::metadata(&path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if existing.saturating_add(records.len() as u64) > MAX_SESSION_ARCHIVE_BYTES {
        return Err(anyhow!(
            "Appending these messages would exceed the 64 MB session archive limit."
        ));
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(&records)?;
    file.sync_data()?;
    Ok(())
}

pub fn to_stored_messages(conversation: &[Value]) -> Vec<Value> {
    conversation
        .iter()
        .filter_map(|message| {
            let role = message.get("role")?.as_str()?;
            if !matches!(role, "system" | "user" | "assistant" | "tool") {
                return None;
            }
            let content = message
                .get("content")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| json!(""));
            let id = if role == "tool" {
                message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            } else {
                Uuid::new_v4().to_string()
            };
            let mut stored = json!({
                "id": id,
                "role": role,
                "content": content,
                "timestamp": now_iso(),
            });
            if role == "assistant" {
                if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    let calls: Vec<Value> = calls
                        .iter()
                        .filter_map(|call| {
                            Some(json!({
                                "id": call.get("id")?.as_str()?,
                                "name": call.pointer("/function/name")?.as_str()?,
                                "arguments": serde_json::from_str::<Value>(
                                    call.pointer("/function/arguments")?.as_str()?
                                ).unwrap_or(Value::Null),
                            }))
                        })
                        .collect();
                    if !calls.is_empty() {
                        stored["toolCalls"] = json!(calls);
                    }
                }
            }
            Some(stored)
        })
        .collect()
}

fn from_stored_messages(messages: &[Value]) -> Vec<Value> {
    let mut conversation = Vec::new();
    for message in messages {
        let Some(role) = message.get("role").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(role, "system" | "user" | "assistant" | "tool") {
            continue;
        }
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            continue;
        };
        let mut restored = json!({"role": role, "content": content});
        if role == "tool" {
            if let Some(id) = message.get("id").and_then(Value::as_str) {
                restored["tool_call_id"] = json!(id);
            }
        }
        if role == "assistant" {
            if let Some(calls) = message.get("toolCalls").and_then(Value::as_array) {
                let calls: Vec<Value> = calls
                    .iter()
                    .filter_map(|call| {
                        Some(json!({
                            "id": call.get("id")?.as_str()?,
                            "type": "function",
                            "function": {
                                "name": call.get("name")?.as_str()?,
                                "arguments": call.get("arguments")?.to_string(),
                            }
                        }))
                    })
                    .collect();
                if !calls.is_empty() {
                    restored["tool_calls"] = json!(calls);
                }
            }
        }
        conversation.push(restored);
    }
    repair_pending_tool_calls(conversation)
}

fn repair_pending_tool_calls(messages: Vec<Value>) -> Vec<Value> {
    let mut repaired = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        repaired.push(message.clone());
        let calls = if message.get("role").and_then(Value::as_str) == Some("assistant") {
            message.get("tool_calls").and_then(Value::as_array)
        } else {
            None
        };
        if let Some(calls) = calls {
            let mut saved_results = std::collections::HashMap::new();
            let mut orphaned = Vec::new();
            let mut next = index + 1;
            while next < messages.len()
                && messages[next].get("role").and_then(Value::as_str) == Some("tool")
            {
                if let Some(id) = messages[next].get("tool_call_id").and_then(Value::as_str) {
                    let expected = calls
                        .iter()
                        .any(|call| call.get("id").and_then(Value::as_str) == Some(id));
                    if expected && !saved_results.contains_key(id) {
                        saved_results.insert(id.to_owned(), messages[next].clone());
                    } else {
                        orphaned.push(messages[next].clone());
                    }
                } else {
                    orphaned.push(messages[next].clone());
                }
                next += 1;
            }
            let mut ordered = Vec::new();
            for call in calls {
                let Some(id) = call.get("id").and_then(Value::as_str) else {
                    continue;
                };
                ordered.push(saved_results.remove(id).unwrap_or_else(|| {
                    json!({
                        "role": "tool",
                        "tool_call_id": id,
                        "content": "No tool result was saved before the session stopped. Verify the action's current state before attempting it again."
                    })
                }));
            }
            if !orphaned.is_empty() {
                let recovered = orphaned
                    .iter()
                    .filter_map(|message| message.get("content").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if let Some(first) = ordered.first_mut() {
                    let content = first
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    first["content"] = json!(format!(
                        "{content}\n\nRecovered unmatched tool output:\n{recovered}"
                    ));
                }
            }
            repaired.extend(ordered);
            index = next;
        } else {
            if message.get("role").and_then(Value::as_str) == Some("tool") {
                repaired.last_mut().unwrap()["role"] = json!("assistant");
            }
            index += 1;
        }
    }
    repaired
}

fn sessions_directory(project_root: &Path, create: bool) -> Result<PathBuf> {
    let root = project_root.canonicalize()?;
    let agent_root = root.join(".agent-termo");
    match fs::symlink_metadata(&agent_root) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(anyhow!("Agent-Termo data directory must not be a symlink."));
            }
            if !metadata.is_dir() {
                return Err(anyhow!("Agent-Termo data path is not a directory."));
            }
            let resolved_agent_root = agent_root.canonicalize()?;
            if !resolved_agent_root.starts_with(&root) {
                return Err(anyhow!(
                    "Agent-Termo data directory resolves outside the project root."
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let directory = root.join(SESSION_DIRECTORY);
    let resolved = match fs::symlink_metadata(&directory) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(anyhow!("Session directory must not be a symlink."));
        }
        Ok(metadata) if metadata.is_dir() => directory.canonicalize()?,
        Ok(_) => return Err(anyhow!("Session path exists but is not a directory.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
            fs::create_dir_all(&directory)?;
            directory.canonicalize()?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => directory,
        Err(error) => return Err(error.into()),
    };
    if !resolved.starts_with(&root) {
        return Err(anyhow!(
            "Session directory resolves outside the project root."
        ));
    }
    if create {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&resolved, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(resolved)
}

fn session_path(project_root: &Path, id: &str) -> Result<PathBuf> {
    let parsed = Uuid::parse_str(id).map_err(|_| anyhow!("Invalid session ID."))?;
    Ok(sessions_directory(project_root, false)?.join(format!("{parsed}.json")))
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn now_iso() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    fn project() -> PathBuf {
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("termo-rust-session-{}-{id}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn saves_and_loads_a_session_compatible_with_typescript() {
        let root = project();
        let mut session = create(&root, "nvidia", "model-a");
        let conversation = vec![
            json!({"role":"system", "content":"system prompt"}),
            json!({"role":"user", "content":"Fix the bug"}),
            json!({
                "role":"assistant",
                "content":null,
                "tool_calls":[{"id":"call_1", "type":"function", "function":{"name":"file_read", "arguments":"{\"path\":\"src/main.rs\"}"}}]
            }),
            json!({"role":"tool", "tool_call_id":"call_1", "content":"file contents"}),
            json!({"role":"assistant", "content":"Done"}),
        ];
        save(&root, &mut session, &conversation, "nvidia", "model-a").unwrap();
        assert_eq!(session.title, "Fix the bug");
        let (loaded, restored) = load(&root, &session.id).unwrap();
        assert_eq!(loaded.id, session.id);
        assert_eq!(loaded.provider_id.as_deref(), Some("nvidia"));
        assert_eq!(loaded.model.as_deref(), Some("model-a"));
        assert_eq!(restored.len(), conversation.len());
        assert_eq!(
            restored[2]["tool_calls"][0]["function"]["name"],
            "file_read"
        );
        assert_eq!(restored[3]["tool_call_id"], "call_1");
        let mut loaded = loaded;
        loaded.metadata["currentGoal"] = json!("keep this metadata");
        save(&root, &mut loaded, &restored, "nvidia", "model-b").unwrap();
        let saved = serde_json::from_slice::<Value>(
            &fs::read(
                root.join(SESSION_DIRECTORY)
                    .join(format!("{}.json", loaded.id)),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(saved["currentGoal"], "keep this metadata");
        assert_eq!(saved["model"], "model-b");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn latest_session_is_selected_and_session_listing_is_sorted() {
        let root = project();
        let mut first = create(&root, "nvidia", "model");
        let mut second = create(&root, "nvidia", "model");
        save(
            &root,
            &mut first,
            &[json!({"role":"user","content":"first"})],
            "nvidia",
            "model",
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        save(
            &root,
            &mut second,
            &[json!({"role":"user","content":"second"})],
            "nvidia",
            "model",
        )
        .unwrap();
        let summaries = list(&root);
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].id, second.id);
        assert_eq!(load_latest(&root).unwrap().0.id, second.id);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn interrupted_tool_calls_receive_a_compatible_placeholder_result() {
        let stored = vec![json!({
            "id":"assistant-1",
            "role":"assistant",
            "content":"",
            "toolCalls":[{"id":"call_1", "name":"bash_execute", "arguments":{"command":"pwd"}}]
        })];
        let restored = from_stored_messages(&stored);
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[1]["role"], "tool");
        assert_eq!(restored[1]["tool_call_id"], "call_1");
        assert!(restored[1]["content"]
            .as_str()
            .unwrap()
            .contains("Verify the action's current state"));
    }

    #[test]
    fn session_repair_preserves_unmatched_tool_output() {
        let messages = vec![
            json!({"role":"system", "content":"prompt"}),
            json!({"role":"assistant", "content":"", "toolCalls":[
                {"id":"call-1", "name":"bash_execute", "arguments":{"command":"pwd"}}
            ]}),
            json!({"role":"tool", "id":"orphan-1", "content":"Important recovered output"}),
        ];
        let restored = from_stored_messages(&messages);
        assert_eq!(restored[2]["tool_call_id"], "call-1");
        assert!(restored[2]["content"]
            .as_str()
            .unwrap()
            .contains("Important recovered output"));
    }

    #[test]
    fn running_task_metadata_is_marked_interrupted_on_resume() {
        let root = project();
        let mut session = create(&root, "nvidia", "model");
        session.metadata["taskState"] = json!({"status":"running", "goal":"build"});
        session.metadata["taskPlan"] = json!({"status":"approved"});
        save(&root, &mut session, &[], "nvidia", "model").unwrap();
        let (loaded, _) = load(&root, &session.id).unwrap();
        assert_eq!(loaded.metadata["taskState"]["status"], "interrupted");
        assert_eq!(loaded.metadata["taskPlan"]["status"], "in_progress");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn session_directory_is_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let root = project();
        let mut session = create(&root, "nvidia", "model");
        save(&root, &mut session, &[], "nvidia", "model").unwrap();
        let permissions = fs::metadata(root.join(SESSION_DIRECTORY))
            .unwrap()
            .permissions();
        assert_eq!(permissions.mode() & 0o777, 0o700);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn session_loading_rejects_symlinked_session_files() {
        use std::os::unix::fs::symlink;
        let root = project();
        let mut session = create(&root, "nvidia", "model");
        save(&root, &mut session, &[], "nvidia", "model").unwrap();
        let session_file = root
            .join(SESSION_DIRECTORY)
            .join(format!("{}.json", session.id));
        let outside = root.join("outside.json");
        fs::write(&outside, fs::read(&session_file).unwrap()).unwrap();
        fs::remove_file(&session_file).unwrap();
        symlink(&outside, &session_file).unwrap();
        assert!(load(&root, &session.id).is_none());
        assert!(list(&root).is_empty());
        fs::remove_file(&session_file).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn session_directory_rejects_project_escape_symlinks() {
        use std::os::unix::fs::symlink;
        let root = project();
        let outside = root.parent().unwrap().join(format!(
            "termo-rust-outside-sessions-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&outside).unwrap();
        symlink(&outside, root.join(".agent-termo")).unwrap();
        let mut session = create(&root, "nvidia", "model");
        assert!(save(&root, &mut session, &[], "nvidia", "model").is_err());
        assert!(!outside.join("sessions").exists());
        fs::remove_file(root.join(".agent-termo")).unwrap();
        fs::remove_dir_all(&outside).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn archived_messages_are_written_as_compatible_jsonl() {
        let root = project();
        let mut session = create(&root, "nvidia", "model");
        save(&root, &mut session, &[], "nvidia", "model").unwrap();
        append_archive(
            &root,
            &session.id,
            &[
                json!({"role":"user", "content":"archived request"}),
                json!({"role":"tool", "tool_call_id":"call-1", "content":"full tool output"}),
            ],
        )
        .unwrap();
        let archive_path = root
            .join(SESSION_DIRECTORY)
            .join(format!("{}.archive.jsonl", session.id));
        let content = fs::read_to_string(&archive_path).unwrap();
        let records: Vec<Value> = content
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["role"], "user");
        assert_eq!(records[1]["id"], "call-1");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_search_includes_active_and_archived_messages_in_reverse_chronology() {
        let root = project();
        let mut session = create(&root, "nvidia", "model");
        let messages = vec![
            json!({"role":"system", "content":"never searchable system prompt"}),
            json!({"role":"user", "content":"active Needle request", "timestamp":"2026-01-02T00:00:00Z"}),
        ];
        save(&root, &mut session, &messages, "nvidia", "model").unwrap();
        append_archive(
            &root,
            &session.id,
            &[json!({"role":"tool", "content":"archived needle evidence", "timestamp":"2026-01-01T00:00:00Z"})],
        ).unwrap();
        let results = search_history(&root, "NEEDLE", 8);
        assert_eq!(results.len(), 2);
        assert!(results[0].excerpt.contains("active Needle"));
        assert!(results[1].excerpt.contains("archived needle"));
        assert!(!results[0].timestamp.is_empty());
        assert!(search_history(&root, "never searchable", 8).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn forked_session_keeps_messages_and_links_to_parent() {
        let root = project();
        let mut session = create(&root, "nvidia", "model");
        let messages = vec![json!({"role":"user", "content":"original request"})];
        save(&root, &mut session, &messages, "nvidia", "model").unwrap();
        let (forked, conversation) = fork(&root, &session.id).unwrap();
        assert_ne!(forked.id, session.id);
        assert_eq!(forked.metadata["parentId"], session.id);
        assert!(forked.title.ends_with("(fork)"));
        assert_eq!(conversation.len(), messages.len());
        assert!(load(&root, &forked.id).is_some());
        fs::remove_dir_all(root).unwrap();
    }
}
