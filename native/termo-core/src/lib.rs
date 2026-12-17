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
