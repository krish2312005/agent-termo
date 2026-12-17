use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::PathBuf;

const DEFAULT_CONTEXT_WINDOW: usize = 190_000;
const DEFAULT_OUTPUT_RESERVE: usize = 8_192;
const DEFAULT_SAFETY_MARGIN: usize = 2_048;
const SUMMARY_HEADER: &str = "\n\n## Compacted Conversation Context\n";
const SUMMARY_LIMIT: usize = 12_000;
const TOOL_MESSAGE_LIMIT: usize = 10_000;
const COMPACTION_TARGET_RATIO: f64 = 0.78;

#[derive(Clone, Copy, Debug)]
pub struct ContextBudget {
    pub context_window_tokens: usize,
    pub output_reserve_tokens: usize,
    pub safety_margin_tokens: usize,
    pub input_budget_tokens: usize,
    pub max_output_tokens: usize,
}

#[derive(Debug)]
pub struct ContextPreparation {
    pub estimated_before_tokens: usize,
    pub estimated_after_tokens: usize,
    pub budget: ContextBudget,
    pub archived_messages: Vec<Value>,
    pub compacted: bool,
}

pub fn resolve_budget(model: &str) -> ContextBudget {
    let environment_context_window = env::var("AGENT_TERMO_CONTEXT_WINDOW").ok();
    let configured = saved_context_window(model)
        .or_else(|| {
            environment_context_window
                .as_deref()
                .and_then(parse_context_window)
        })
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let (provider_window, provider_max_output, provider_default_output) = model_limits(model);
    let window = configured
        .max(4_096)
        .min(provider_window.unwrap_or(usize::MAX));
    let default_output = provider_default_output
        .unwrap_or(DEFAULT_OUTPUT_RESERVE)
        .min(window / 4);
    let configured_output = positive_integer(
        env::var("AGENT_TERMO_OUTPUT_RESERVE_TOKENS")
            .ok()
            .as_deref(),
    )
    .unwrap_or(default_output);
    let max_output = configured_output
        .min(provider_max_output.unwrap_or(usize::MAX))
        .min(window.saturating_sub(1_024))
        .max(1);
    let configured_margin = positive_integer(
        env::var("AGENT_TERMO_CONTEXT_SAFETY_MARGIN")
            .ok()
            .as_deref(),
    )
    .unwrap_or(DEFAULT_SAFETY_MARGIN.min(window / 10));
    let safety_margin = configured_margin.min(window.saturating_sub(max_output + 512));
    ContextBudget {
        context_window_tokens: window,
        output_reserve_tokens: max_output,
        safety_margin_tokens: safety_margin,
        input_budget_tokens: window.saturating_sub(max_output + safety_margin).max(512),
        max_output_tokens: max_output,
    }
}

fn positive_integer(value: Option<&str>) -> Option<usize> {
    let parsed = value?.trim().parse::<usize>().ok()?;
    (parsed > 0).then_some(parsed)
}

fn parse_context_window(value: &str) -> Option<usize> {
    let normalized = value.trim().replace(',', "");
    let (number, multiplier) = match normalized.chars().last()? {
        'k' | 'K' => (&normalized[..normalized.len() - 1], 1_000.0),
        'm' | 'M' => (&normalized[..normalized.len() - 1], 1_000_000.0),
        _ => (normalized.as_str(), 1.0),
    };
    let parsed = (number.parse::<f64>().ok()? * multiplier).round();
    if parsed.is_finite() && (4_096.0..=usize::MAX as f64).contains(&parsed) {
        Some(parsed as usize)
    } else {
        None
    }
}

fn saved_context_window(model: &str) -> Option<usize> {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    let directory = match env::var_os("AGENT_TERMO_DIR") {
        Some(path) => {
            let path = PathBuf::from(path);
            if path.is_absolute() {
                path
            } else {
                home.join(path)
            }
        }
        None => home.join(".agent-termo"),
    };
    let bytes = fs::read(directory.join("config.json")).ok()?;
    let config: Value = serde_json::from_slice(&bytes).ok()?;
    let value = config.get("contextWindows")?.get(model)?.as_u64()?;
    let value = usize::try_from(value).ok()?;
    (value >= 4_096).then_some(value)
}

fn model_limits(model: &str) -> (Option<usize>, Option<usize>, Option<usize>) {
    match model {
        "deepseek-ai/deepseek-r1" => (Some(131_072), None, None),
        "nvidia/llama-3.1-nemotron-70b-instruct"
        | "qwen/qwq-32b"
        | "meta/llama-3.1-8b-instruct"
        | "meta/llama-3.1-70b-instruct"
        | "meta/llama-3.3-70b-instruct" => (Some(131_072), Some(4_096), None),
        "meta/llama-3.1-405b-instruct" => (Some(131_072), None, None),
        "moonshotai/kimi-k2-instruct" => (Some(131_072), Some(16_384), None),
        "deepseek-ai/deepseek-v4-pro" | "deepseek-ai/deepseek-v4-flash" => {
            (Some(1_000_000), Some(16_384), Some(16_384))
        }
        "mistralai/mistral-large-3-675b-instruct-2512" => (Some(262_144), None, None),
        "stepfun-ai/step-3.7-flash" => (Some(262_144), Some(262_144), None),
        "qwen/qwen2.5-coder-32b-instruct" => (Some(32_768), Some(4_000), None),
        "openai/gpt-oss-120b" => (Some(128_000), Some(4_096), None),
        "nvidia/nemotron-3-ultra-550b-a55b" => (Some(1_000_000), Some(32_768), Some(32_768)),
        "nvidia/nemotron-3.5-super-vl-120b-a12b" => (Some(262_144), None, None),
        _ => (None, None, None),
    }
}

pub fn estimate_tokens(messages: &[Value], tools: &Value, _model: &str) -> usize {
    let mut text_characters = 0usize;
    let mut structured_characters = 0usize;
    let mut framing_tokens = 0usize;
    for message in messages {
        if let Some(content) = message.get("content") {
            text_characters = text_characters.saturating_add(match content {
                Value::String(text) => text.encode_utf16().count(),
                Value::Null => 0,
                other => other.to_string().encode_utf16().count(),
            });
        }
        if let Some(reasoning) = message.get("reasoning_content").and_then(Value::as_str) {
            text_characters = text_characters.saturating_add(reasoning.encode_utf16().count());
        }
        framing_tokens = framing_tokens.saturating_add(8);
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            structured_characters = structured_characters
                .saturating_add(message["tool_calls"].to_string().encode_utf16().count());
            framing_tokens = framing_tokens.saturating_add(calls.len() * 8);
        }
    }
    let tool_count = tools.as_array().map_or(0, Vec::len);
    if tool_count > 0 {
        structured_characters =
            structured_characters.saturating_add(tools.to_string().encode_utf16().count());
        framing_tokens = framing_tokens.saturating_add(tool_count * 8);
    }
    text_characters
        .div_ceil(4)
        .saturating_add(structured_characters.div_ceil(3))
        .saturating_add(framing_tokens)
}

pub fn prepare(
    messages: &mut Vec<Value>,
    model: &str,
    tools: &Value,
) -> Result<ContextPreparation> {
    prepare_with_budget(messages, model, tools, resolve_budget(model))
}

fn prepare_with_budget(
    messages: &mut Vec<Value>,
    model: &str,
    tools: &Value,
    budget: ContextBudget,
) -> Result<ContextPreparation> {
    let mut working_messages = messages.clone();
    repair_tool_calls(&mut working_messages, false);
    let estimated_before_tokens = estimate_tokens(&working_messages, tools, model);
    let target = (budget.input_budget_tokens as f64 * COMPACTION_TARGET_RATIO) as usize;

    let mut archived_messages = shorten_tool_messages(&mut working_messages, TOOL_MESSAGE_LIMIT);
    let estimated_after_shortening = estimate_tokens(&working_messages, tools, model);
    if estimated_after_shortening <= target {
        repair_tool_calls(&mut working_messages, true);
        let estimated_after_tokens = estimate_tokens(&working_messages, tools, model);
        *messages = working_messages;
        return Ok(ContextPreparation {
            estimated_before_tokens,
            estimated_after_tokens,
            budget,
            compacted: !archived_messages.is_empty(),
            archived_messages,
        });
    }

    let turns = group_turns(&working_messages);
    let mut snapshot = None;
    let maximum_recent = 4.min(turns.len().saturating_sub(1));
    for keep in (1..=maximum_recent).rev() {
        let candidate = make_compaction_snapshot(&working_messages, keep);
        if let Some(candidate) = candidate {
            let estimate = estimate_tokens(&candidate.messages, tools, model);
            snapshot = Some(candidate);
            if estimate <= target {
                break;
            }
        }
    }

    let mut working = snapshot
        .as_ref()
        .map(|snapshot| snapshot.messages.clone())
        .unwrap_or_else(|| working_messages.clone());
    let mut archived_ids: HashSet<String> =
        archived_messages.iter().filter_map(archive_key).collect();
    if let Some(snapshot) = snapshot {
        for message in snapshot.archived_messages {
            if archive_key(&message).is_none_or(|key| archived_ids.insert(key)) {
                archived_messages.push(message);
            }
        }
    }

    if estimate_tokens(&working, tools, model) > target {
        let shortened = shorten_tool_messages(&mut working, TOOL_MESSAGE_LIMIT * 6 / 10);
        for message in shortened {
            if archive_key(&message).is_none_or(|key| archived_ids.insert(key)) {
                archived_messages.push(message);
            }
        }
    }
    repair_tool_calls(&mut working, true);
    let estimated_after_tokens = estimate_tokens(&working, tools, model);
    let compacted = !archived_messages.is_empty() || working != working_messages;
    if estimated_after_tokens > budget.input_budget_tokens {
        return Err(anyhow!(
            "Unable to fit the conversation into the model input budget after compaction. Model: {model}; estimated input: {estimated_after_tokens} tokens; available: {} tokens. Shorten the current request or select a model with a larger context window.",
            budget.input_budget_tokens
        ));
    }
    if compacted {
        *messages = working;
    }
    Ok(ContextPreparation {
        estimated_before_tokens,
        estimated_after_tokens,
        budget,
        archived_messages,
        compacted,
    })
}

struct CompactionSnapshot {
    messages: Vec<Value>,
    archived_messages: Vec<Value>,
}

fn group_turns(messages: &[Value]) -> Vec<Vec<usize>> {
    let start = usize::from(
        messages
            .first()
            .is_some_and(|message| message.get("role").and_then(Value::as_str) == Some("system")),
    );
    let mut turns: Vec<Vec<usize>> = Vec::new();
    for (index, message) in messages.iter().enumerate().skip(start) {
        if message.get("role").and_then(Value::as_str) == Some("user") || turns.is_empty() {
            turns.push(Vec::new());
        }
        turns.last_mut().unwrap().push(index);
    }
    turns
}

fn make_compaction_snapshot(
    messages: &[Value],
    keep_recent_turns: usize,
) -> Option<CompactionSnapshot> {
    if messages.first()?.get("role")?.as_str()? != "system" {
        return None;
    }
    let turns = group_turns(messages);
    if turns.len() <= keep_recent_turns {
        return None;
    }
    let removed_indices: HashSet<usize> = turns
        .iter()
        .take(turns.len() - keep_recent_turns)
        .flatten()
        .copied()
        .collect();
    let mut protected: HashSet<usize> = HashSet::new();
    protected.insert(0);
    let user_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            (message.get("role").and_then(Value::as_str) == Some("user")).then_some(index)
        })
        .collect();
    if let Some(first) = user_indices.first() {
        protected.insert(*first);
    }
    if let Some(last) = user_indices.last() {
        protected.insert(*last);
    }

    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            (message.get("role").and_then(Value::as_str) == Some("tool")).then_some(index)
        })
        .collect();
    if let Some(last) = tool_indices.last() {
        protected.insert(*last);
    }
    if let Some(failed) = tool_indices.iter().rev().find(|index| {
        messages[**index]
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|content| content.contains("Status: failure"))
    }) {
        protected.insert(*failed);
    }

    // Keep each assistant tool-call batch and all its immediate results together
    // whenever any one result is protected.
    for (index, message) in messages.iter().enumerate() {
        let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let call_ids: HashSet<&str> = calls
            .iter()
            .filter_map(|call| call.get("id").and_then(Value::as_str))
            .collect();
        let result_indices: Vec<usize> = (index + 1..messages.len())
            .take_while(|next| messages[*next].get("role").and_then(Value::as_str) == Some("tool"))
            .filter(|next| {
                messages[*next]
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| call_ids.contains(id))
            })
            .collect();
        if result_indices
            .iter()
            .any(|result| protected.contains(result))
        {
            protected.insert(index);
            protected.extend(result_indices);
        }
    }

    let removed: Vec<usize> = removed_indices.iter().copied().collect();
    let summarized: Vec<usize> = removed
        .iter()
        .copied()
        .filter(|index| !protected.contains(index))
        .collect();
    if summarized.is_empty() {
        return None;
    }
    let mut retained: Vec<usize> = removed
        .iter()
        .copied()
        .filter(|index| protected.contains(index))
        .collect();
    retained.extend((0..messages.len()).filter(|index| !removed_indices.contains(index)));
    retained.sort_unstable();

    let system_content = messages[0].get("content")?.as_str()?;
    let summary_index = system_content.rfind(SUMMARY_HEADER);
    let base_prompt = summary_index.map_or(system_content, |index| &system_content[..index]);
    let previous =
        summary_index.map_or("", |index| &system_content[index + SUMMARY_HEADER.len()..]);
    let original_objective = user_indices
        .first()
        .map(|index| summarize_message(&messages[*index]));
    let user_requests: Vec<String> = summarized
        .iter()
        .map(|index| &messages[*index])
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .rev()
        .take(4)
        .map(summarize_message)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let decisions: Vec<String> = summarized
        .iter()
        .map(|index| &messages[*index])
        .filter(|message| {
            message.get("role").and_then(Value::as_str) == Some("assistant")
                && message
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty())
        })
        .rev()
        .take(8)
        .map(summarize_message)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let evidence: Vec<String> = summarized
        .iter()
        .map(|index| &messages[*index])
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .rev()
        .take(10)
        .map(summarize_message)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let all_history: Vec<String> = summarized
        .iter()
        .map(|index| summarize_message(&messages[*index]))
        .collect();
    let mut sections = Vec::new();
    if let Some(objective) = previous_section(previous, "Original objective").or(original_objective)
    {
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
    if !evidence.is_empty() {
        sections.push(format!(
            "## Completed tool evidence\n{}",
            evidence.join("\n")
        ));
    }
    if !all_history.is_empty() {
        sections.push(format!("## Compacted history\n{}", all_history.join("\n")));
    }
    let summary = merge_summary(previous, &sections.join("\n\n"));

    let mut system = messages[0].clone();
    system["content"] = json!(format!("{base_prompt}{SUMMARY_HEADER}{summary}"));
    let mut next_messages = vec![system];
    let mut archived_messages = Vec::new();
    for (index, message) in messages.iter().enumerate().skip(1) {
        if !removed_indices.contains(&index) || protected.contains(&index) {
            if retained.binary_search(&index).is_ok() {
                next_messages.push(message.clone());
            }
        } else {
            archived_messages.push(message.clone());
        }
    }
    Some(CompactionSnapshot {
        messages: next_messages,
        archived_messages,
    })
}

fn previous_section(summary: &str, title: &str) -> Option<String> {
    let marker = format!("## {title}\n");
    let start = summary.find(&marker)? + marker.len();
    let remainder = &summary[start..];
    let end = remainder.find("\n\n## ").unwrap_or(remainder.len());
    Some(remainder[..end].trim().to_owned())
}

fn summarize_message(message: &Value) -> String {
    let role = message
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_ascii_uppercase();
    let mut pieces = vec![format!("{role}:")];
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        let call_summary: Vec<String> = calls
            .iter()
            .map(|call| {
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let args = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                format!("{name}({})", truncate_chars(args, 1_800))
            })
            .collect();
        pieces.push(format!("tool calls: {}", call_summary.join("; ")));
    }
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if !content.is_empty() {
        let limit = match role.as_str() {
            "TOOL" => 2_400,
            "USER" => 2_000,
            _ => 1_400,
        };
        pieces.push(truncate_excerpt(&content, limit));
    }
    pieces.join(" ")
}

fn truncate_excerpt(value: &str, limit: usize) -> String {
    if value.len() <= limit {
        return value.to_owned();
    }
    let head = floor_char_boundary(value, limit.saturating_sub(80).min(value.len()));
    let tail_start = ceil_char_boundary(value, value.len().saturating_sub(60));
    format!(
        "{} … [excerpt truncated] … {}",
        &value[..head],
        &value[tail_start..]
    )
}

fn truncate_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn merge_summary(previous: &str, addition: &str) -> String {
    let combined = [previous.trim(), addition.trim()]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if combined.len() <= SUMMARY_LIMIT {
        return combined;
    }
    let first_part = 2_400;
    let recent_part = SUMMARY_LIMIT - first_part - 90;
    let head = floor_char_boundary(&combined, first_part);
    let tail = ceil_char_boundary(&combined, combined.len() - recent_part);
    format!(
        "{}\n\n[Older intermediate history omitted to keep this summary bounded.]\n\n{}",
        &combined[..head],
        &combined[tail..]
    )
}

fn floor_char_boundary(value: &str, mut index: usize) -> usize {
    index = index.min(value.len());
    while !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(value: &str, mut index: usize) -> usize {
    index = index.min(value.len());
    while !value.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn shorten_tool_messages(messages: &mut [Value], max_length: usize) -> Vec<Value> {
    let marker = "\n\n[Tool output shortened to bound active conversation memory; rerun the tool or read the saved file for full details.]\n\n";
    let mut archived = Vec::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            continue;
        };
        if content.len() <= max_length {
            continue;
        }
        archived.push(message.clone());
        let side = max_length.saturating_sub(marker.len()) / 2;
        let head = floor_char_boundary(content, side.min(content.len()));
        let tail_start = ceil_char_boundary(content, content.len().saturating_sub(side));
        let shortened = format!("{}{}{}", &content[..head], marker, &content[tail_start..]);
        message["content"] = json!(shortened);
    }
    archived
}

fn archive_key(message: &Value) -> Option<String> {
    message
        .get("tool_call_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| message.get("id").and_then(Value::as_str).map(str::to_owned))
}

fn repair_tool_calls(messages: &mut Vec<Value>, normalize_orphans: bool) {
    let mut repaired = Vec::with_capacity(messages.len());
    let mut paired_results = HashSet::new();
    let mut index = 0usize;
    while index < messages.len() {
        let message = &messages[index];
        repaired.push(message.clone());
        let calls = if message.get("role").and_then(Value::as_str) == Some("assistant") {
            message.get("tool_calls").and_then(Value::as_array)
        } else {
            None
        };
        if let Some(calls) = calls {
            let mut results = HashMap::new();
            let mut orphans = Vec::new();
            let mut next = index + 1;
            while next < messages.len()
                && messages[next].get("role").and_then(Value::as_str) == Some("tool")
            {
                if let Some(id) = messages[next].get("tool_call_id").and_then(Value::as_str) {
                    if calls
                        .iter()
                        .any(|call| call.get("id").and_then(Value::as_str) == Some(id))
                    {
                        results.insert(id.to_owned(), messages[next].clone());
                    } else {
                        orphans.push(messages[next].clone());
                    }
                } else {
                    orphans.push(messages[next].clone());
                }
                next += 1;
            }
            for call in calls {
                let Some(id) = call.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let result = results.remove(id).unwrap_or_else(|| json!({
                    "role":"tool", "tool_call_id":id,
                    "content":"No tool result was saved before the session stopped. Verify the action's current state before attempting it again."
                }));
                paired_results.insert(repaired.len());
                repaired.push(result);
            }
            for orphan in orphans {
                repaired.push(orphan);
            }
            index = next;
        } else {
            index += 1;
        }
    }
    if normalize_orphans {
        for (index, message) in repaired.iter_mut().enumerate() {
            if message.get("role").and_then(Value::as_str) == Some("tool")
                && !paired_results.contains(&index)
            {
                message["role"] = json!("assistant");
            }
        }
    }
    *messages = repaired;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_context_defaults_reserve_output_and_apply_documented_caps() {
        let default = resolve_budget("custom-model");
        assert_eq!(default.context_window_tokens, DEFAULT_CONTEXT_WINDOW);
        assert_eq!(default.output_reserve_tokens, DEFAULT_OUTPUT_RESERVE);
        let known = resolve_budget("qwen/qwen2.5-coder-32b-instruct");
        assert_eq!(known.context_window_tokens, 32_768);
        assert_eq!(known.max_output_tokens, 4_000);
        assert!(known.input_budget_tokens < known.context_window_tokens);
    }

    #[test]
    fn context_window_parser_accepts_k_and_m_suffixes() {
        assert_eq!(parse_context_window("190k"), Some(190_000));
        assert_eq!(parse_context_window("1.5m"), Some(1_500_000));
        assert_eq!(parse_context_window("3k"), None);
        assert_eq!(parse_context_window("not-a-size"), None);
    }

    #[test]
    fn compaction_keeps_system_original_and_latest_requests_and_complete_tool_batches() {
        let mut messages = vec![json!({"role":"system", "content":"System prompt"})];
        for turn in 0..7 {
            messages.push(json!({"role":"user", "content":format!("User request {turn} {}", "a".repeat(8_000))}));
            messages.push(json!({"role":"assistant", "content":format!("Assistant answer {turn} {}", "b".repeat(8_000))}));
            if turn == 1 {
                messages.push(json!({"role":"assistant", "content":null, "tool_calls":[
                    {"id":"call-a", "type":"function", "function":{"name":"file_read", "arguments":"{}"}},
                    {"id":"call-b", "type":"function", "function":{"name":"grep", "arguments":"{}"}}
                ]}));
                messages.push(
                    json!({"role":"tool", "tool_call_id":"call-a", "content":"Tool evidence a"}),
                );
                messages.push(
                    json!({"role":"tool", "tool_call_id":"call-b", "content":"Status: failure"}),
                );
            }
        }
        let before = estimate_tokens(&messages, &json!([]), "custom-model");
        let mut repaired_input = messages.clone();
        repair_tool_calls(&mut repaired_input, false);
        assert!(
            repaired_input
                .iter()
                .any(|message| message.get("tool_calls").is_some()),
            "repair removed the call batch: {repaired_input:#?}"
        );
        assert!(
            make_compaction_snapshot(&repaired_input, 4).is_some(),
            "snapshot could not be created"
        );
        let budget = ContextBudget {
            context_window_tokens: 15_000,
            output_reserve_tokens: 2_000,
            safety_margin_tokens: 1_000,
            input_budget_tokens: 12_000,
            max_output_tokens: 2_000,
        };
        let result =
            prepare_with_budget(&mut messages, "custom-model", &json!([]), budget).unwrap();
        assert!(result.compacted);
        assert!(result.estimated_after_tokens < before);
        assert_eq!(messages[0]["role"], "system");
        assert!(messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("Original objective"));
        assert!(messages.iter().any(|message| message["content"]
            .as_str()
            .unwrap_or("")
            .starts_with("User request 0")));
        assert!(messages.iter().any(|message| message["content"]
            .as_str()
            .unwrap_or("")
            .starts_with("User request 6")));
        let call_index = messages
            .iter()
            .position(|message| message.get("tool_calls").is_some())
            .unwrap_or_else(|| panic!("protected tool-call batch was lost: {messages:#?}"));
        assert_eq!(messages[call_index + 1]["tool_call_id"], "call-a");
        assert_eq!(messages[call_index + 2]["tool_call_id"], "call-b");
        assert!(!result.archived_messages.is_empty());
    }

    #[test]
    fn tool_output_is_shortened_and_full_original_is_archived() {
        let original = "x".repeat(20_000);
        let mut messages = vec![
            json!({"role":"system", "content":"prompt"}),
            json!({
                "role":"user", "content":"request"
            }),
            json!({"role":"assistant", "tool_calls":[{"id":"call-1"}]}),
            json!({
                "role":"tool", "tool_call_id":"call-1", "content":original
            }),
        ];
        let archived = shorten_tool_messages(&mut messages, TOOL_MESSAGE_LIMIT);
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0]["content"].as_str().unwrap().len(), 20_000);
        let shortened = messages[3]["content"].as_str().unwrap();
        assert!(shortened.len() <= TOOL_MESSAGE_LIMIT);
        assert!(shortened.contains("Tool output shortened"));
    }

    #[test]
    fn interrupted_tool_batches_are_repaired_and_orphans_normalized() {
        let mut messages = vec![
            json!({"role":"system", "content":"prompt"}),
            json!({"role":"assistant", "content":null, "tool_calls":[{"id":"call-1"}]}),
            json!({"role":"tool", "tool_call_id":"orphan", "content":"old output"}),
        ];
        repair_tool_calls(&mut messages, true);
        assert_eq!(messages[2]["tool_call_id"], "call-1");
        assert!(messages[2]["content"]
            .as_str()
            .unwrap()
            .contains("No tool result"));
        assert_eq!(messages[3]["role"], "assistant");
    }

    #[test]
    fn orphan_tool_output_is_preserved_until_it_can_be_archived() {
        let mut messages = vec![
            json!({"role":"system", "content":"prompt"}),
            json!({"role":"user", "content":"request"}),
            json!({"role":"tool", "tool_call_id":"orphan", "content":"important old output"}),
        ];
        repair_tool_calls(&mut messages, false);
        assert_eq!(messages[2]["role"], "tool");
        repair_tool_calls(&mut messages, true);
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[2]["content"], "important old output");
    }

    #[test]
    fn failed_compaction_does_not_mutate_the_original_messages() {
        let original = vec![
            json!({"role":"system", "content":"System prompt"}),
            json!({"role":"user", "content":"request"}),
            json!({"role":"tool", "content":"x".repeat(25_000)}),
        ];
        let mut messages = original.clone();
        let budget = ContextBudget {
            context_window_tokens: 1_024,
            output_reserve_tokens: 128,
            safety_margin_tokens: 128,
            input_budget_tokens: 512,
            max_output_tokens: 128,
        };
        assert!(prepare_with_budget(&mut messages, "custom-model", &json!([]), budget).is_err());
        assert_eq!(messages, original);
    }

    #[test]
    fn truncation_helpers_do_not_split_utf8_characters() {
        let text = "a🦀b🦀c".repeat(4_000);
        let shortened = truncate_excerpt(&text, 200);
        assert!(shortened.is_char_boundary(shortened.len()));
        let mut messages = vec![json!({"role":"tool", "content":text})];
        let archived = shorten_tool_messages(&mut messages, 500);
        assert_eq!(archived.len(), 1);
        let content = messages[0]["content"].as_str().unwrap();
        assert!(content.is_char_boundary(content.len()));
    }
}
