use std::collections::{HashMap, VecDeque};

use napi::bindgen_prelude::*;
use napi_derive::napi;
use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 500;
const MAX_TEXT: usize = 8_000;
const MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    agent_id: String,
    at: u64,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    message_id: Option<String>,
    #[serde(default)]
    final_text: Option<String>,
    #[serde(default)]
    call_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    args: Option<String>,
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolEntry {
    call_id: String,
    name: String,
    args: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<String>,
    started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    agent_id: String,
    kind: String,
    at: u64,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    streaming: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<ToolEntry>,
}

#[derive(Default)]
struct AgentState {
    entries: VecDeque<Entry>,
    bytes: usize,
}

impl AgentState {
    fn entry_id(&self, agent_id: &str) -> String {
        let max = self
            .entries
            .iter()
            .filter_map(|entry| entry.id.split_once(':')?.0.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        format!("{}:{agent_id}", max + 1)
    }

    fn push(&mut self, entry: Entry) {
        self.bytes += entry_size(&entry);
        self.entries.push_back(entry);
    }

    fn remove(&mut self, index: usize) {
        if let Some(entry) = self.entries.remove(index) {
            self.bytes = self.bytes.saturating_sub(entry_size(&entry));
        }
    }

    fn update<F>(&mut self, index: usize, update: F)
    where
        F: FnOnce(&mut Entry),
    {
        if let Some(entry) = self.entries.get_mut(index) {
            let before = entry_size(entry);
            update(entry);
            self.bytes = self
                .bytes
                .saturating_sub(before)
                .saturating_add(entry_size(entry));
        }
    }

    fn assistant_index(&self, agent_id: &str, message_id: &str) -> Option<usize> {
        self.entries.iter().rposition(|entry| {
            entry.kind == "assistant"
                && entry.agent_id == agent_id
                && entry.message_id.as_deref() == Some(message_id)
        })
    }

    fn apply(&mut self, event: Event) -> napi::Result<()> {
        let agent_id = event.agent_id.clone();
        let agent_id_ref = agent_id.as_str();
        match event.kind.as_str() {
            "user" => self.push(Entry {
                id: self.entry_id(agent_id_ref),
                agent_id: event.agent_id,
                kind: "user".into(),
                at: event.at,
                text: clip(event.text.unwrap_or_default(), MAX_TEXT),
                streaming: None,
                message_id: None,
                tool: None,
            }),
            "assistant.start" => self.push(Entry {
                id: self.entry_id(agent_id_ref),
                agent_id: event.agent_id,
                kind: "assistant".into(),
                at: event.at,
                text: String::new(),
                streaming: Some(true),
                message_id: event.message_id,
                tool: None,
            }),
            "assistant.delta" => {
                let Some(message_id) = event.message_id.as_deref() else {
                    return Ok(());
                };
                let Some(index) = self.assistant_index(agent_id_ref, message_id) else {
                    return Ok(());
                };
                let delta = event.text.unwrap_or_default();
                self.update(index, |entry| {
                    if utf16_len(&entry.text) < MAX_TEXT {
                        entry.text.push_str(&delta);
                    }
                    entry.text = clip(std::mem::take(&mut entry.text), MAX_TEXT);
                });
            }
            "assistant.end" => {
                let Some(message_id) = event.message_id.as_deref() else {
                    return Ok(());
                };
                let Some(index) = self.assistant_index(agent_id_ref, message_id) else {
                    return Ok(());
                };
                let final_text = event.final_text.map(|value| clip(value, MAX_TEXT));
                let keep = !final_text
                    .as_deref()
                    .unwrap_or(&self.entries[index].text)
                    .trim()
                    .is_empty();
                if keep {
                    self.update(index, |entry| {
                        entry.streaming = Some(false);
                        if let Some(text) = final_text {
                            entry.text = text;
                        }
                    });
                } else {
                    self.remove(index);
                }
            }
            "tool.start" => {
                let name = event.name.unwrap_or_default();
                let args = event.args.unwrap_or_default();
                let text = if args.is_empty() {
                    name.clone()
                } else {
                    format!("{name}({args})")
                };
                self.push(Entry {
                    id: self.entry_id(agent_id_ref),
                    agent_id: event.agent_id,
                    kind: "tool".into(),
                    at: event.at,
                    text: clip(text, MAX_TEXT),
                    streaming: None,
                    message_id: None,
                    tool: Some(ToolEntry {
                        call_id: event.call_id.unwrap_or_default(),
                        name,
                        args: clip(args, MAX_TEXT),
                        state: "running".into(),
                        result: None,
                        started_at: event.at,
                        ended_at: None,
                    }),
                });
            }
            "tool.end" => {
                let call_id = event.call_id.as_deref().unwrap_or_default();
                let index = self.entries.iter().position(|entry| {
                    entry.kind == "tool"
                        && entry.agent_id == agent_id
                        && entry
                            .tool
                            .as_ref()
                            .is_some_and(|tool| tool.call_id == call_id)
                });
                let Some(index) = index else {
                    return Ok(());
                };
                let result = event.result.map(|value| clip(value, MAX_TEXT));
                let at = event.at;
                let ok = event.ok.unwrap_or(false);
                self.update(index, |entry| {
                    if let Some(tool) = entry.tool.as_mut() {
                        tool.state = if ok { "ok" } else { "failed" }.into();
                        if result.is_some() {
                            tool.result = result;
                        }
                        tool.ended_at = Some(at);
                    }
                });
            }
            "status" => {
                let status = event.status.unwrap_or_default();
                let detail = event.detail.unwrap_or_default();
                let text = if detail.is_empty() {
                    status
                } else {
                    format!("{status} · {detail}")
                };
                for entry in self.entries.iter().rev() {
                    if entry.kind != "status" || entry.agent_id != agent_id {
                        continue;
                    }
                    if entry.text == text {
                        return Ok(());
                    }
                    break;
                }
                self.push(Entry {
                    id: self.entry_id(agent_id_ref),
                    agent_id: event.agent_id,
                    kind: "status".into(),
                    at: event.at,
                    text: clip(text, MAX_TEXT),
                    streaming: None,
                    message_id: None,
                    tool: None,
                });
            }
            "error" => {
                for index in 0..self.entries.len() {
                    if self.entries[index].kind == "assistant"
                        && self.entries[index].agent_id == agent_id
                        && self.entries[index].streaming == Some(true)
                    {
                        self.update(index, |entry| entry.streaming = Some(false));
                    }
                }
                self.push(Entry {
                    id: self.entry_id(agent_id_ref),
                    agent_id: event.agent_id,
                    kind: "error".into(),
                    at: event.at,
                    text: clip(event.message.unwrap_or_default(), MAX_TEXT),
                    streaming: None,
                    message_id: None,
                    tool: None,
                });
            }
            other => {
                return Err(Error::from_reason(format!(
                    "Unknown transcript event: {other}"
                )))
            }
        }
        self.clamp(agent_id_ref, event.at);
        Ok(())
    }

    fn clamp(&mut self, agent_id: &str, at: u64) {
        if self.entries.len() <= 1 && self.bytes <= MAX_BYTES {
            return;
        }
        let mut dropped = false;
        loop {
            let has_marker = self
                .entries
                .front()
                .is_some_and(|entry| entry.kind == "truncated");
            let limit = MAX_ENTRIES - usize::from(!has_marker);
            if !(self.entries.len() > limit || (self.entries.len() > 1 && self.bytes > MAX_BYTES)) {
                break;
            }
            self.remove(if has_marker { 1 } else { 0 });
            dropped = true;
            if self.entries.len() <= 1 {
                break;
            }
        }
        if dropped
            && !self
                .entries
                .front()
                .is_some_and(|entry| entry.kind == "truncated")
        {
            let marker = Entry {
                id: self.entry_id(agent_id), agent_id: agent_id.into(), kind: "truncated".into(), at,
                text: format!("Older activity was dropped (transcript limit: {MAX_ENTRIES} entries / {} KiB).", MAX_BYTES / 1024),
                streaming: None, message_id: None, tool: None,
            };
            self.bytes += entry_size(&marker);
            self.entries.push_front(marker);
        }
    }
}

fn entry_size(entry: &Entry) -> usize {
    entry.text.len()
        + entry.tool.as_ref().map_or(0, |tool| {
            tool.args.len() + tool.result.as_ref().map_or(0, String::len)
        })
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn clip(text: String, max: usize) -> String {
    if utf16_len(&text) <= max {
        return text;
    }
    let mut result = String::new();
    let mut units = 0;
    for character in text.chars() {
        let width = character.len_utf16();
        if units + width > max.saturating_sub(1) {
            break;
        }
        result.push(character);
        units += width;
    }
    result.push('…');
    result
}

#[napi]
#[derive(Default)]
pub struct NativeTranscriptStore {
    by_agent: HashMap<String, AgentState>,
    agent_order: Vec<String>,
}

#[napi]
impl NativeTranscriptStore {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi(js_name = "append")]
    pub fn append(&mut self, event_json: String) -> napi::Result<()> {
        let event: Event = serde_json::from_str(&event_json)
            .map_err(|error| Error::from_reason(format!("Invalid transcript event: {error}")))?;
        let agent_id = event.agent_id.clone();
        if !self.by_agent.contains_key(&agent_id) {
            self.agent_order.push(agent_id.clone());
        }
        self.by_agent.entry(agent_id).or_default().apply(event)
    }

    #[napi(js_name = "get")]
    pub fn get(&self, agent_id: String) -> napi::Result<String> {
        match self.by_agent.get(&agent_id) {
            Some(state) => serde_json::to_string(&state.entries),
            None => Ok("[]".into()),
        }
        .map_err(|error| Error::from_reason(error.to_string()))
    }

    #[napi(js_name = "clearAgent")]
    pub fn clear_agent(&mut self, agent_id: String) -> bool {
        let removed = self.by_agent.remove(&agent_id).is_some();
        if removed {
            self.agent_order.retain(|id| id != &agent_id);
        }
        removed
    }

    #[napi(js_name = "clearAll")]
    pub fn clear_all(&mut self) -> napi::Result<String> {
        let ids = std::mem::take(&mut self.agent_order);
        self.by_agent.clear();
        serde_json::to_string(&ids).map_err(|error| Error::from_reason(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, extra: &str) -> Event {
        serde_json::from_str(&format!(
            r#"{{"type":"{kind}","agentId":"agent-1","at":1{extra}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn coalesces_deltas_and_finishes_stream() {
        let mut state = AgentState::default();
        state
            .apply(event("assistant.start", r#", "messageId":"m1""#))
            .unwrap();
        state
            .apply(event(
                "assistant.delta",
                r#", "messageId":"m1", "text":"hello""#,
            ))
            .unwrap();
        state
            .apply(event(
                "assistant.delta",
                r#", "messageId":"m1", "text":" world""#,
            ))
            .unwrap();
        state
            .apply(event("assistant.end", r#", "messageId":"m1""#))
            .unwrap();
        let entry = state.entries.front().unwrap();
        assert_eq!(entry.text, "hello world");
        assert_eq!(entry.streaming, Some(false));
    }

    #[test]
    fn removes_empty_assistant_messages() {
        let mut state = AgentState::default();
        state
            .apply(event("assistant.start", r#", "messageId":"m1""#))
            .unwrap();
        state
            .apply(event("assistant.end", r#", "messageId":"m1""#))
            .unwrap();
        assert!(state.entries.is_empty());
    }

    #[test]
    fn caps_entry_count_and_tracks_truncation() {
        let mut state = AgentState::default();
        for index in 0..520 {
            let value = serde_json::from_str::<Event>(&format!(
                r#"{{"type":"user","agentId":"agent-1","at":{index},"text":"entry {index}"}}"#
            ))
            .unwrap();
            state.apply(value).unwrap();
        }
        assert_eq!(state.entries.len(), MAX_ENTRIES);
        assert_eq!(state.entries.front().unwrap().kind, "truncated");
        assert!(state.bytes <= MAX_BYTES);
    }

    #[test]
    fn incrementally_tracks_tool_output_bytes() {
        let mut state = AgentState::default();
        state
            .apply(event(
                "tool.start",
                r#", "callId":"c1", "name":"bash:execute", "args":"echo hi""#,
            ))
            .unwrap();
        state
            .apply(event(
                "tool.end",
                r#", "callId":"c1", "ok":true, "result":"done""#,
            ))
            .unwrap();
        assert_eq!(
            state.bytes,
            state.entries.iter().map(entry_size).sum::<usize>()
        );
        assert_eq!(
            state
                .entries
                .front()
                .unwrap()
                .tool
                .as_ref()
                .unwrap()
                .result
                .as_deref(),
            Some("done")
        );
    }
}

// ── Conversation context engine ─────────────────────────────────────────────

use serde_json::{json, Value};

fn json_text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

const CONTEXT_SUMMARY_HEADER: &str = "\n\n## Compacted Conversation Context\n";
const CONTEXT_SUMMARY_LIMIT: usize = 12_000;

fn message_role(message: &Value) -> &str {
    json_text(message, "role")
}

fn summarize_context_message(message: &Value) -> String {
    let role = message_role(message).to_uppercase();
    let mut pieces = vec![format!("{role}:")];
    if let Some(calls) = message.get("toolCalls").and_then(Value::as_array) {
        if !calls.is_empty() {
            let mut summaries = Vec::new();
            for call in calls {
                let name = json_text(call, "name");
                let args = call.get("arguments").unwrap_or(&Value::Null);
                let encoded = serde_json::to_string(args).unwrap_or_else(|_| "{}".into());
                summaries.push(format!("{name}({encoded})"));
            }
            let calls = summaries.join("; ");
            pieces.push(format!(
                "tool calls: {}",
                calls.chars().take(1_800).collect::<String>()
            ));
        }
    }
    let content = json_text(message, "content")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !content.is_empty() {
        let limit = match message_role(message) {
            "tool" => 2_400,
            "user" => 2_000,
            _ => 1_400,
        };
        let content_chars = content.chars().count();
        let body = if content_chars > limit {
            let head: String = content.chars().take(limit - 80).collect();
            let tail: String = content
                .chars()
                .rev()
                .take(60)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("{head} … [excerpt truncated] … {tail}")
        } else {
            content
        };
        pieces.push(body);
    }
    pieces.join(" ")
}

fn merge_context_summary(previous: &str, addition: &str) -> String {
    let combined = [previous.trim(), addition.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if combined.chars().count() <= CONTEXT_SUMMARY_LIMIT {
        return combined;
    }
    let first: String = combined.chars().take(2_400).collect();
    let recent_limit = CONTEXT_SUMMARY_LIMIT - 2_400 - 90;
    let recent = combined
        .chars()
        .rev()
        .take(recent_limit)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!(
        "{first}\n\n[Older intermediate history omitted to keep this summary bounded.]\n\n{recent}"
    )
}

fn previous_original_objective(previous: &str) -> Option<String> {
    let start = previous.find("## Original objective\n")? + "## Original objective\n".len();
    let tail = &previous[start..];
    let end = tail.find("\n\n## ").unwrap_or(tail.len());
    Some(tail[..end].to_string())
}

fn build_context_compaction_snapshot(
    conversation: &[Value],
    keep_recent_turns: usize,
) -> Option<Value> {
    let system = conversation.first()?;
    if message_role(system) != "system" {
        return None;
    }

    let mut protected = vec![false; conversation.len()];
    protected[0] = true;

    let user_indices = conversation
        .iter()
        .enumerate()
        .filter_map(|(index, message)| (message_role(message) == "user").then_some(index))
        .collect::<Vec<_>>();
    if let Some(first) = user_indices.first() {
        protected[*first] = true;
    }
    if let Some(last) = user_indices.last() {
        protected[*last] = true;
    }

    let tool_indices = conversation
        .iter()
        .enumerate()
        .filter_map(|(index, message)| (message_role(message) == "tool").then_some(index))
        .collect::<Vec<_>>();
    if let Some(last) = tool_indices.last() {
        protected[*last] = true;
    }
    if let Some(latest_failure) = tool_indices
        .iter()
        .rev()
        .find(|index| json_text(&conversation[**index], "content").contains("Status: failure"))
    {
        protected[*latest_failure] = true;
    }

    for (index, assistant) in conversation.iter().enumerate() {
        if message_role(assistant) != "assistant" {
            continue;
        }
        let calls = assistant.get("toolCalls").and_then(Value::as_array);
        let Some(calls) = calls else {
            continue;
        };
        if calls.is_empty() {
            continue;
        }
        let ids = calls
            .iter()
            .filter_map(|call| call.get("id").and_then(Value::as_str))
            .collect::<std::collections::HashSet<_>>();
        let mut results = Vec::new();
        let mut next = index + 1;
        while next < conversation.len() && message_role(&conversation[next]) == "tool" {
            if ids.contains(json_text(&conversation[next], "id")) {
                results.push(next);
            }
            next += 1;
        }
        if results.iter().any(|result| protected[*result]) {
            protected[index] = true;
            for result in results {
                protected[result] = true;
            }
        }
    }

    let mut turns: Vec<Vec<usize>> = Vec::new();
    for (index, message) in conversation.iter().enumerate().skip(1) {
        if message_role(message) == "user" || turns.is_empty() {
            turns.push(Vec::new());
        }
        if let Some(turn) = turns.last_mut() {
            turn.push(index);
        }
    }
    if turns.len() <= keep_recent_turns {
        return None;
    }

    let removed_turn_count = turns.len() - keep_recent_turns;
    let removed = turns[..removed_turn_count]
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    let retained = turns[removed_turn_count..]
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    let removed_protected = removed
        .iter()
        .copied()
        .filter(|index| protected[*index])
        .collect::<Vec<_>>();
    let removed_summarized = removed
        .iter()
        .copied()
        .filter(|index| !protected[*index])
        .collect::<Vec<_>>();
    if removed_summarized.is_empty() {
        return None;
    }

    let summary_index = json_text(system, "content").rfind(CONTEXT_SUMMARY_HEADER);
    let base_prompt;
    let previous;
    if let Some(position) = summary_index {
        base_prompt = &json_text(system, "content")[..position];
        previous = &json_text(system, "content")[position + CONTEXT_SUMMARY_HEADER.len()..];
    } else {
        base_prompt = json_text(system, "content");
        previous = "";
    }

    let original_objective = turns
        .iter()
        .flatten()
        .map(|index| &conversation[*index])
        .find(|message| message_role(message) == "user")
        .map(summarize_context_message);
    let objective = previous_original_objective(previous)
        .or(original_objective)
        .unwrap_or_default();

    let user_requests = removed_summarized
        .iter()
        .map(|index| &conversation[*index])
        .filter(|message| message_role(message) == "user")
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(summarize_context_message)
        .collect::<Vec<_>>();
    let decisions = removed_summarized
        .iter()
        .map(|index| &conversation[*index])
        .filter(|message| {
            message_role(message) == "assistant" && !json_text(message, "content").trim().is_empty()
        })
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(summarize_context_message)
        .collect::<Vec<_>>();
    let tool_evidence = removed_summarized
        .iter()
        .map(|index| &conversation[*index])
        .filter(|message| message_role(message) == "tool")
        .rev()
        .take(10)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(summarize_context_message)
        .collect::<Vec<_>>();

    let mut sections = Vec::new();
    if !objective.is_empty() {
        sections.push(format!("## Original objective\n{objective}"));
    }
    if !user_requests.is_empty() {
        sections.push(format!(
            "## Earlier user instructions\n{}",
            user_requests.join("\n")
        ));
    }
    if !decisions.is_empty() {
        sections.push(format!(
            "## Decisions and findings\n{}",
            decisions.join("\n")
        ));
    }
    if !tool_evidence.is_empty() {
        sections.push(format!(
            "## Completed tool evidence\n{}",
            tool_evidence.join("\n")
        ));
    }
    if !removed_summarized.is_empty() {
        let history = removed_summarized
            .iter()
            .map(|index| summarize_context_message(&conversation[*index]))
            .collect::<Vec<_>>();
        sections.push(format!("## Compacted history\n{}", history.join("\n")));
    }
    let summary = merge_context_summary(previous, &sections.join("\n\n"));
    let mut updated_system = system.clone();
    if let Some(object) = updated_system.as_object_mut() {
        object.insert(
            "content".into(),
            Value::String(format!("{base_prompt}{CONTEXT_SUMMARY_HEADER}{summary}")),
        );
    }

    let mut output_messages = vec![updated_system];
    output_messages.extend(
        removed_protected
            .into_iter()
            .map(|index| conversation[index].clone()),
    );
    output_messages.extend(
        retained
            .into_iter()
            .map(|index| conversation[index].clone()),
    );
    let archived = removed_summarized
        .into_iter()
        .map(|index| conversation[index].clone())
        .collect::<Vec<_>>();
    Some(json!({ "messages": output_messages, "archivedMessages": archived }))
}

#[napi(js_name = "makeContextCompactionSnapshot")]
pub fn make_context_compaction_snapshot(
    messages_json: String,
    keep_recent_turns: u32,
) -> napi::Result<Option<String>> {
    let messages: Value = serde_json::from_str(&messages_json)
        .map_err(|error| Error::from_reason(format!("Invalid messages JSON: {error}")))?;
    let Some(messages) = messages.as_array() else {
        return Err(Error::from_reason("Conversation must be a JSON array."));
    };
    let snapshot = build_context_compaction_snapshot(messages, keep_recent_turns.max(1) as usize);
    snapshot
        .map(|value| {
            serde_json::to_string(&value).map_err(|error| Error::from_reason(error.to_string()))
        })
        .transpose()
}

// ── Session repair and history search ───────────────────────────────────────

fn current_epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn repair_session_messages_value(messages: Vec<Value>) -> Vec<Value> {
    let mut repaired = Vec::with_capacity(messages.len());
    let mut index = 0usize;
    while index < messages.len() {
        let message = &messages[index];
        repaired.push(message.clone());
        if message_role(message) != "assistant" {
            index += 1;
            continue;
        }
        let calls = message.get("toolCalls").and_then(Value::as_array);
        let Some(calls) = calls else {
            index += 1;
            continue;
        };
        if calls.is_empty() {
            index += 1;
            continue;
        }

        let mut saved_results: HashMap<String, Value> = HashMap::new();
        let mut next = index + 1;
        while next < messages.len() && message_role(&messages[next]) == "tool" {
            saved_results.insert(
                json_text(&messages[next], "id").to_string(),
                messages[next].clone(),
            );
            next += 1;
        }
        for call in calls {
            let call_id = json_text(call, "id");
            if let Some(saved) = saved_results.get(call_id) {
                repaired.push(saved.clone());
            } else {
                repaired.push(json!({
                    "id": call_id,
                    "role": "tool",
                    "content": "No tool result was saved before the session stopped. Verify the action's current state before attempting it again.",
                    "timestamp": current_epoch_millis()
                }));
            }
        }
        index = next;
    }
    repaired
}

#[napi(js_name = "repairSessionMessages")]
pub fn repair_session_messages(messages_json: String) -> napi::Result<String> {
    let messages: Value = serde_json::from_str(&messages_json)
        .map_err(|error| Error::from_reason(format!("Invalid session messages JSON: {error}")))?;
    let messages = messages
        .as_array()
        .cloned()
        .ok_or_else(|| Error::from_reason("Session messages must be a JSON array."))?;
    serde_json::to_string(&repair_session_messages_value(messages))
        .map_err(|error| Error::from_reason(error.to_string()))
}

fn timestamp_string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

fn search_session_items(
    active_messages: Vec<Value>,
    archive_jsonl: &str,
    query: &str,
    limit: usize,
    session_id: &str,
    title: &str,
) -> Vec<Value> {
    let needle = query.trim().to_lowercase();
    if needle.chars().count() < 2 || limit == 0 {
        return Vec::new();
    }

    let mut candidates = active_messages
        .into_iter()
        .filter(|item| message_role(item) != "system")
        .collect::<Vec<_>>();
    for line in archive_jsonl.lines().filter(|line| !line.trim().is_empty()) {
        if let Ok(item) = serde_json::from_str::<Value>(line) {
            if item.get("content").and_then(Value::as_str).is_some()
                && item.get("role").and_then(Value::as_str).is_some()
            {
                candidates.push(item);
            }
        }
    }

    let mut matches = Vec::new();
    for item in candidates.iter().rev() {
        let body = json_text(item, "content");
        let lower = body.to_lowercase();
        let Some(byte_index) = lower.find(&needle) else {
            continue;
        };
        let index = lower[..byte_index].encode_utf16().count();
        let body_units = body.encode_utf16().collect::<Vec<_>>();
        let needle_units = needle.encode_utf16().count();
        let start = index.saturating_sub(180);
        let end = (index + needle_units + 420).min(body_units.len());
        let excerpt = String::from_utf16_lossy(&body_units[start..end])
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let excerpt = format!(
            "{}{}{}",
            if start > 0 { "…" } else { "" },
            excerpt,
            if end < body_units.len() { "…" } else { "" }
        );
        matches.push(json!({
            "sessionId": session_id,
            "title": title,
            "role": message_role(item),
            "timestamp": timestamp_string(item.get("timestamp").unwrap_or(&Value::Null)),
            "excerpt": excerpt
        }));
        if matches.len() >= limit {
            break;
        }
    }
    matches
}

#[napi(js_name = "searchSessionMessages")]
pub fn search_session_messages(
    messages_json: String,
    archive_jsonl: Option<String>,
    query: String,
    limit: u32,
    session_id: String,
    title: String,
) -> napi::Result<String> {
    let messages: Value = serde_json::from_str(&messages_json)
        .map_err(|error| Error::from_reason(format!("Invalid session messages JSON: {error}")))?;
    let messages = messages
        .as_array()
        .cloned()
        .ok_or_else(|| Error::from_reason("Session messages must be a JSON array."))?;
    let matches = search_session_items(
        messages,
        archive_jsonl.as_deref().unwrap_or(""),
        &query,
        limit as usize,
        &session_id,
        &title,
    );
    serde_json::to_string(&matches).map_err(|error| Error::from_reason(error.to_string()))
}

#[cfg(test)]
mod context_session_tests {
    use super::*;

    #[test]
    fn context_compaction_keeps_objective_current_goal_and_latest_tool_pair() {
        let messages = vec![
            json!({"id":"system","role":"system","content":"system prompt"}),
            json!({"id":"u1","role":"user","content":"original objective"}),
            json!({"id":"a1","role":"assistant","content":"old response"}),
            json!({"id":"u2","role":"user","content":"second turn"}),
            json!({"id":"a2","role":"assistant","content":"older tool call","toolCalls":[{"id":"c1","name":"file:read","arguments":{"path":"a.ts"}}]}),
            json!({"id":"c1","role":"tool","content":"Status: success"}),
            json!({"id":"u3","role":"user","content":"current goal"}),
            json!({"id":"a3","role":"assistant","content":"current response"}),
        ];
        let snapshot = build_context_compaction_snapshot(&messages, 1).unwrap();
        let compacted = snapshot["messages"].as_array().unwrap();
        let ids = compacted
            .iter()
            .map(|message| json_text(message, "id"))
            .collect::<Vec<_>>();
        assert!(ids.contains(&"system"));
        assert!(ids.contains(&"u1"));
        assert!(ids.contains(&"u3"));
        assert!(ids.contains(&"a2"));
        assert!(ids.contains(&"c1"));
        assert!(compacted[0]["content"]
            .as_str()
            .unwrap()
            .contains("Original objective"));
        assert_eq!(snapshot["archivedMessages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn session_repair_inserts_only_missing_tool_results() {
        let messages = vec![
            json!({"id":"a1","role":"assistant","content":"","toolCalls":[{"id":"c1","name":"file:read"},{"id":"c2","name":"bash:execute"}]}),
            json!({"id":"c1","role":"tool","content":"already ran"}),
            json!({"id":"u1","role":"user","content":"next"}),
        ];
        let repaired = repair_session_messages_value(messages);
        assert_eq!(repaired.len(), 4);
        assert_eq!(repaired[1]["content"], "already ran");
        assert_eq!(repaired[2]["id"], "c2");
        assert!(repaired[2]["content"]
            .as_str()
            .unwrap()
            .contains("No tool result was saved"));
        assert_eq!(repaired[3]["id"], "u1");
    }

    #[test]
    fn history_search_includes_archived_jsonl_and_returns_compact_excerpts() {
        let active = vec![
            json!({"id":"u1","role":"user","content":"recent message","timestamp":"2026-01-01T00:00:00.000Z"}),
        ];
        let archive = r#"{"id":"u0","role":"assistant","content":"An older archived discovery mentions Rust memory optimization in this project.","timestamp":"2025-12-01T00:00:00.000Z"}"#;
        let found = search_session_items(
            active,
            archive,
            "rust memory",
            4,
            "session-1",
            "Test session",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["role"], "assistant");
        assert!(found[0]["excerpt"]
            .as_str()
            .unwrap()
            .contains("Rust memory"));
    }
}
