use crate::config::ProviderConfig;
use crate::context;
use crate::events::RuntimeEvent;
use crate::sessions;
use crate::tools;
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};

const MAX_STREAM_OUTPUT: usize = 1_000_000;
const MAX_SSE_EVENT_BYTES: usize = 1_000_000;
const MAX_TOOL_ROUNDS: usize = 8;

#[derive(Default)]
struct ToolCallDelta {
    id: String,
    name: String,
    arguments: String,
}

fn native_tool_definitions() -> Value {
    json!([
        {"type":"function","function":{"name":"file_read","description":"Read a UTF-8 text file inside the current project. Paths must stay inside the project root.","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}},
        {"type":"function","function":{"name":"file_write","description":"Create or replace a UTF-8 text file inside the current project. File writes follow the active permission mode.","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}},
        {"type":"function","function":{"name":"file_edit","description":"Replace one exact unique text occurrence in a project file. The edit is rejected if the old text occurs zero or multiple times.","parameters":{"type":"object","properties":{"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"}},"required":["path","old_string","new_string"]}}},
        {"type":"function","function":{"name":"file_glob","description":"List project files matching a glob pattern such as **/*.rs or src/**/*.ts.","parameters":{"type":"object","properties":{"pattern":{"type":"string"}},"required":["pattern"]}}},
        {"type":"function","function":{"name":"grep","description":"Find literal text in project files. Returns matching file paths, line numbers, and lines.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string","description":"Optional project-relative directory to search"}},"required":["pattern"]}}},
        {"type":"function","function":{"name":"git_status","description":"Show the current Git branch and short working-tree status.","parameters":{"type":"object","properties":{}}}},
        {"type":"function","function":{"name":"bash_execute","description":"Run a shell command in the current project directory. Agent-Termo asks for approval unless permission mode is Auto.","parameters":{"type":"object","properties":{"command":{"type":"string","description":"Shell command to run"}},"required":["command"]}}}
    ])
}

struct AssistantTurn {
    content: String,
    tool_calls: Vec<(String, String, String)>,
}

pub async fn run_turn(
    provider: ProviderConfig,
    project_root: PathBuf,
    session_id: String,
    permission_mode: String,
    mut messages: Vec<Value>,
    events: mpsc::UnboundedSender<RuntimeEvent>,
) -> Result<Vec<Value>> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(180))
        .build()?;

    for round in 0..MAX_TOOL_ROUNDS {
        let preparation =
            context::prepare(&mut messages, &provider.model, &native_tool_definitions())?;
        if !preparation.archived_messages.is_empty() {
            sessions::append_archive(&project_root, &session_id, &preparation.archived_messages)?;
        }
        if preparation.compacted {
            let _ = events.send(RuntimeEvent::ContextCompacted {
                conversation: messages.clone(),
                message: format!(
                    "Context compacted · {} → {} estimated tokens / {} input budget ({} output reserve, {} safety margin)",
                    preparation.estimated_before_tokens,
                    preparation.estimated_after_tokens,
                    preparation.budget.input_budget_tokens,
                    preparation.budget.output_reserve_tokens,
                    preparation.budget.safety_margin_tokens
                ),
            });
        }
        let _ = events.send(RuntimeEvent::Status(format!(
            "{} · {} · context {} / {} input tokens · {} total · output reserve {}",
            provider.name,
            provider.model,
            preparation.estimated_after_tokens,
            preparation.budget.input_budget_tokens,
            preparation.budget.context_window_tokens,
            preparation.budget.output_reserve_tokens
        )));
        let _ = events.send(RuntimeEvent::AssistantStart);
        let turn = stream_completion(
            &client,
            &provider,
            &messages,
            preparation.budget.max_output_tokens,
            &events,
        )
        .await?;
        if turn.tool_calls.is_empty() {
            messages.push(json!({"role": "assistant", "content": turn.content}));
            return Ok(messages);
        }

        let calls: Vec<Value> = turn
            .tool_calls
            .iter()
            .map(|(id, name, args)| {
                json!({
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args }
                })
            })
            .collect();
        messages.push(json!({
            "role": "assistant",
            "content": if turn.content.is_empty() { Value::Null } else { Value::String(turn.content) },
            "tool_calls": calls
        }));
        let _ = events.send(RuntimeEvent::ConversationCheckpoint(messages.clone()));

        for (id, name, arguments) in turn.tool_calls {
            let parsed: Value = serde_json::from_str(&arguments).unwrap_or(Value::Null);
            let canonical_name = tools::canonical_tool_name(&name);
            let label = tools::approval_label(&name, &parsed);
            let approved = if tools::requires_approval(&name, &permission_mode) {
                let (response_tx, response_rx) = oneshot::channel();
                events
                    .send(RuntimeEvent::ApprovalRequired {
                        command: label.clone(),
                        response: response_tx,
                    })
                    .map_err(|_| anyhow!("The terminal UI closed before tool approval."))?;
                response_rx.await.unwrap_or(false)
            } else {
                true
            };

            let (output, success) = if !approved {
                ("Tool execution rejected by the user.".to_owned(), false)
            } else {
                let _ = events.send(RuntimeEvent::Status(format!("Running {label}…")));
                let result = if canonical_name == "bash_execute" {
                    let command = parsed
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    tools::execute_shell(command, &project_root).await
                } else {
                    tools::execute_file_tool(&name, &parsed, &project_root).await
                };
                match result {
                    Ok((output, success)) => (tools::truncate_tool_output(output), success),
                    Err(error) => (error.to_string(), false),
                }
            };

            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": if success {
                    output.clone()
                } else {
                    format!("Status: failure\n{output}")
                }
            }));
            let _ = events.send(RuntimeEvent::ToolFinished {
                command: label,
                output: output.clone(),
                success,
                conversation: messages.clone(),
            });
        }

        if round + 1 == MAX_TOOL_ROUNDS {
            messages.push(json!({
                "role": "system",
                "content": "Tool execution stopped after reaching Agent-Termo's limit of 8 consecutive tool rounds. Summarize completed work and ask before continuing."
            }));
        }
    }
    Ok(messages)
}

async fn stream_completion(
    client: &reqwest::Client,
    provider: &ProviderConfig,
    messages: &[Value],
    max_output_tokens: usize,
    events: &mpsc::UnboundedSender<RuntimeEvent>,
) -> Result<AssistantTurn> {
    let url = format!(
        "{}/chat/completions",
        provider.base_url.trim_end_matches('/')
    );
    let body = json!({
        "model": provider.model,
        "messages": messages,
        "max_tokens": max_output_tokens,
        "stream": true,
        "tools": native_tool_definitions(),
        "tool_choice": "auto"
    });
    let mut response = client
        .post(url)
        .bearer_auth(&provider.api_key)
        .json(&body)
        .send()
        .await
        .context("Could not connect to the configured model provider")?;
    if !response.status().is_success() {
        let status = response.status();
        let mut body = Vec::with_capacity(4_000);
        let mut truncated = false;
        while let Some(chunk) = response.chunk().await? {
            let remaining = 4_000usize.saturating_sub(body.len());
            let keep = chunk.len().min(remaining);
            body.extend_from_slice(&chunk[..keep]);
            if keep < chunk.len() {
                truncated = true;
                break;
            }
        }
        let body = String::from_utf8_lossy(&body);
        return Err(anyhow!(
            "Provider returned HTTP {status}: {}{}",
            truncate(&body, 4_000),
            if truncated {
                " [error body truncated]"
            } else {
                ""
            }
        ));
    }

    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut content = String::new();
    let mut tool_calls: BTreeMap<usize, ToolCallDelta> = BTreeMap::new();
    let mut output_bytes = 0usize;

    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk.context("Failed while reading the provider stream")?);
        while let Some(event) = take_sse_event(&mut buffer) {
            if event.len() > MAX_SSE_EVENT_BYTES {
                return Err(anyhow!(
                    "Provider SSE event exceeded the 1,000,000-byte safety limit."
                ));
            }
            parse_sse_event(
                &event,
                &mut content,
                &mut tool_calls,
                &mut output_bytes,
                events,
            )?;
        }
        if buffer.len() > MAX_SSE_EVENT_BYTES {
            return Err(anyhow!(
                "Provider SSE event exceeded the 1,000,000-byte safety limit."
            ));
        }
        if output_bytes > MAX_STREAM_OUTPUT {
            return Err(anyhow!(
                "Model response exceeded the 1,000,000-byte stream safety limit."
            ));
        }
    }
    if !buffer.is_empty() {
        if buffer.len() > MAX_SSE_EVENT_BYTES {
            return Err(anyhow!(
                "Provider SSE event exceeded the 1,000,000-byte safety limit."
            ));
        }
        parse_sse_event(
            &buffer,
            &mut content,
            &mut tool_calls,
            &mut output_bytes,
            events,
        )?;
    }

    Ok(AssistantTurn {
        content,
        tool_calls: tool_calls
            .into_values()
            .map(|call| (call.id, call.name, call.arguments))
            .collect(),
    })
}

fn parse_sse_event(
    event: &[u8],
    content: &mut String,
    calls: &mut BTreeMap<usize, ToolCallDelta>,
    output_bytes: &mut usize,
    events: &mpsc::UnboundedSender<RuntimeEvent>,
) -> Result<()> {
    let text = String::from_utf8_lossy(event);
    let mut data = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim_start());
        }
    }
    if data.is_empty() || data == "[DONE]" {
        return Ok(());
    }
    let value: Value = serde_json::from_str(&data).context("Provider sent malformed SSE JSON")?;
    let Some(delta) = value.pointer("/choices/0/delta") else {
        return Ok(());
    };

    if let Some(chunk) = delta.get("content").and_then(Value::as_str) {
        *output_bytes = output_bytes.saturating_add(chunk.len());
        if *output_bytes > MAX_STREAM_OUTPUT {
            return Err(anyhow!(
                "Model response exceeded the 1,000,000-byte stream safety limit."
            ));
        }
        content.push_str(chunk);
        let _ = events.send(RuntimeEvent::AssistantDelta(chunk.to_owned()));
    }
    if let Some(chunks) = delta.get("tool_calls").and_then(Value::as_array) {
        for chunk in chunks {
            let index = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            let call = calls.entry(index).or_default();
            if let Some(id) = chunk.get("id").and_then(Value::as_str) {
                *output_bytes = output_bytes.saturating_add(id.len());
                call.id.push_str(id);
            }
            if let Some(function) = chunk.get("function") {
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    *output_bytes = output_bytes.saturating_add(name.len());
                    call.name.push_str(name);
                }
                if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                    *output_bytes = output_bytes.saturating_add(arguments.len());
                    call.arguments.push_str(arguments);
                }
            }
            if *output_bytes > MAX_STREAM_OUTPUT {
                return Err(anyhow!(
                    "Model response exceeded the 1,000,000-byte stream safety limit."
                ));
            }
        }
    }
    Ok(())
}

fn take_sse_event(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut boundary: Option<(usize, usize)> = None;
    for (needle, length) in [(&b"\r\n\r\n"[..], 4), (&b"\n\n"[..], 2)] {
        if let Some(index) = buffer
            .windows(needle.len())
            .position(|window| window == needle)
        {
            if boundary.is_none_or(|current| index < current.0) {
                boundary = Some((index, length));
            }
        }
    }
    let (index, length) = boundary?;
    let remainder = buffer.split_off(index + length);
    let mut event = std::mem::replace(buffer, remainder);
    event.truncate(index);
    Some(event)
}

fn truncate(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertises_only_tools_implemented_by_the_rust_runtime() {
        let definitions = native_tool_definitions();
        let names: Vec<&str> = definitions
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| {
                tool.pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap()
            })
            .collect();
        assert_eq!(
            names,
            [
                "file_read",
                "file_write",
                "file_edit",
                "file_glob",
                "grep",
                "git_status",
                "bash_execute",
            ]
        );
    }

    #[test]
    fn sse_parser_emits_text_and_assembles_tool_calls() {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mut content = String::new();
        let mut calls = BTreeMap::new();
        let mut output_bytes = 0;
        parse_sse_event(
            br#"data: {"choices":[{"delta":{"content":"hello"}}]}"#,
            &mut content,
            &mut calls,
            &mut output_bytes,
            &sender,
        )
        .unwrap();
        assert_eq!(content, "hello");
        assert!(matches!(
            receiver.try_recv().unwrap(),
            RuntimeEvent::AssistantDelta(delta) if delta == "hello"
        ));

        parse_sse_event(
            br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"file_read","arguments":"{\"path\":\"src/main.rs\"}"}}]}}]}"#,
            &mut content,
            &mut calls,
            &mut output_bytes,
            &sender,
        )
        .unwrap();
        let call = calls.get(&0).unwrap();
        assert_eq!(call.id, "call_1");
        assert_eq!(call.name, "file_read");
        assert_eq!(call.arguments, r#"{"path":"src/main.rs"}"#);
    }

    #[test]
    fn sse_parser_handles_lf_and_crlf_boundaries() {
        let mut buffer = b"data: {\"a\":1}\r\n\r\ndata: {\"b\":2}\n\npartial".to_vec();
        assert_eq!(take_sse_event(&mut buffer).unwrap(), b"data: {\"a\":1}");
        assert_eq!(take_sse_event(&mut buffer).unwrap(), b"data: {\"b\":2}");
        assert_eq!(buffer, b"partial");
        assert!(take_sse_event(&mut buffer).is_none());
    }

    #[test]
    fn sse_boundary_can_arrive_in_a_later_chunk() {
        let mut buffer = b"data: {\"delta\":".to_vec();
        assert!(take_sse_event(&mut buffer).is_none());
        buffer.extend_from_slice(b"\"hello\"}\n\n");
        assert_eq!(
            take_sse_event(&mut buffer).unwrap(),
            b"data: {\"delta\":\"hello\"}"
        );
    }

    #[test]
    fn truncation_keeps_utf8_boundaries() {
        let value = "hello 🦀 world";
        assert_eq!(truncate(value, 8), "hello ");
    }
}
