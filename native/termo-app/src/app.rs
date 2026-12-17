use crate::config::ProviderConfig;
use crate::events::RuntimeEvent;
use crate::provider;
use crate::sessions::{self, Session};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    User,
    Assistant,
    Tool,
    Info,
    Error,
}

#[derive(Clone, Debug)]
pub struct UiMessage {
    pub kind: MessageKind,
    pub content: String,
}

pub struct App {
    pub project_root: PathBuf,
    pub provider: ProviderConfig,
    pub model_overridden: bool,
    pub session: Session,
    pub permission_mode: String,
    pub messages: Vec<UiMessage>,
    pub input: String,
    pub cursor: usize,
    pub history: Vec<String>,
    pub history_index: Option<usize>,
    pub status: String,
    pub scroll: usize,
    pub follow_output: bool,
    pub busy: bool,
    pub should_quit: bool,
    pub approval_command: Option<String>,
    approval_response: Option<oneshot::Sender<bool>>,
    conversation: Vec<Value>,
    events: Option<mpsc::UnboundedReceiver<RuntimeEvent>>,
}

impl App {
    pub fn new(
        project_root: PathBuf,
        provider: ProviderConfig,
        auto_approve: bool,
        loaded_session: Option<(Session, Vec<Value>)>,
    ) -> Self {
        let permission_mode = if auto_approve {
            "auto"
        } else {
            provider.permission_mode.as_str()
        }
        .to_owned();
        let system_prompt = format!(
            "You are Agent-Termo, an AI coding agent. The active project directory is {}.\n\n\
             Help the user modify and understand this project. Use file_read, file_write, file_edit, file_glob, grep, and git_status for project work. Use bash_execute for commands that need a shell.\n\
             File writes are approved automatically in Files and Auto modes; shell commands require approval in Ask and Files modes.\n\
             Do not claim that a command or file change succeeded unless its tool result confirms it.\n\
             This Rust runtime is an incremental port; only the tools listed above are currently available.",
            project_root.display()
        );
        let (session, mut conversation) = loaded_session.unwrap_or_else(|| {
            (
                sessions::create(&project_root, &provider.id, &provider.model),
                Vec::new(),
            )
        });
        if let Some(system) = conversation
            .first_mut()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("system"))
        {
            system["content"] = json!(system_prompt);
        } else {
            conversation.insert(0, json!({"role":"system", "content":system_prompt}));
        }

        let mut messages = vec![UiMessage {
            kind: MessageKind::Info,
            content: "Rust runtime preview · event-driven TUI · 7 native tools".to_owned(),
        }];
        for message in conversation.iter().skip(1) {
            let kind = match message.get("role").and_then(Value::as_str) {
                Some("user") => MessageKind::User,
                Some("assistant") => MessageKind::Assistant,
                Some("tool") => MessageKind::Tool,
                _ => continue,
            };
            let content = message
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !content.is_empty() {
                messages.push(UiMessage {
                    kind,
                    content: content.to_owned(),
                });
            }
        }

        Self {
            project_root,
            provider,
            model_overridden: false,
            session,
            permission_mode,
            messages,
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            history_index: None,
            status: "Ready".to_owned(),
            scroll: 0,
            follow_output: true,
            busy: false,
            should_quit: false,
            approval_command: None,
            approval_response: None,
            conversation,
            events: None,
        }
    }

    pub fn push_message(&mut self, kind: MessageKind, content: impl Into<String>) {
        self.messages.push(UiMessage {
            kind,
            content: content.into(),
        });
        if self.messages.len() > 300 {
            let excess = self.messages.len() - 300;
            self.messages.drain(0..excess);
        }
        self.follow_output = true;
    }

    pub fn start_turn(&mut self, prompt: String) {
        if self.busy || prompt.trim().is_empty() {
            return;
        }
        self.history.push(prompt.clone());
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.history_index = None;
        self.conversation
            .push(json!({"role": "user", "content": prompt}));
        self.persist_session();
        self.push_message(MessageKind::User, prompt);
        self.busy = true;
        self.status = format!("Connecting to {}…", self.provider.name);

        let (sender, receiver) = mpsc::unbounded_channel();
        self.events = Some(receiver);
        let provider = self.provider.clone();
        let project_root = self.project_root.clone();
        let session_id = self.session.id.clone();
        let conversation = self.conversation.clone();
        let permission_mode = self.permission_mode.clone();

        tokio::spawn(async move {
            let (runtime_sender, runtime_receiver) = mpsc::unbounded_channel();
            let task = tokio::spawn(provider::run_turn(
                provider,
                project_root,
                session_id,
                permission_mode,
                conversation.clone(),
                runtime_sender,
            ));
            let mut runtime_receiver = runtime_receiver;
            while let Some(event) = runtime_receiver.recv().await {
                let _ = sender.send(event);
            }
            match task.await {
                Ok(Ok(updated)) => {
                    let _ = sender.send(RuntimeEvent::Finished(Some(updated)));
                }
                Ok(Err(error)) => {
                    let _ = sender.send(RuntimeEvent::Error(error.to_string()));
                    let _ = sender.send(RuntimeEvent::Finished(None));
                }
                Err(error) => {
                    let _ =
                        sender.send(RuntimeEvent::Error(format!("Runtime task failed: {error}")));
                    let _ = sender.send(RuntimeEvent::Finished(None));
                }
            }
        });
    }

    pub async fn next_runtime_event(&mut self) -> Option<RuntimeEvent> {
        match self.events.as_mut() {
            Some(receiver) => receiver.recv().await,
            None => std::future::pending().await,
        }
    }

    pub fn handle_runtime_event(&mut self, event: RuntimeEvent) {
        match event {
            RuntimeEvent::Status(status) => self.status = status,
            RuntimeEvent::ContextCompacted {
                conversation,
                message,
            } => {
                self.conversation = conversation;
                self.persist_session();
                self.status = message;
            }
            RuntimeEvent::ConversationCheckpoint(conversation) => {
                self.conversation = conversation;
                self.persist_session();
            }
            RuntimeEvent::AssistantStart => self.push_message(MessageKind::Assistant, ""),
            RuntimeEvent::AssistantDelta(delta) => {
                if let Some(last) = self
                    .messages
                    .last_mut()
                    .filter(|message| message.kind == MessageKind::Assistant)
                {
                    last.content.push_str(&delta);
                } else {
                    self.push_message(MessageKind::Assistant, delta);
                }
                self.follow_output = true;
            }
            RuntimeEvent::ApprovalRequired { command, response } => {
                self.status = "Command approval required · Y to run, N to reject".to_owned();
                self.approval_command = Some(command);
                self.approval_response = Some(response);
            }
            RuntimeEvent::ToolFinished {
                command,
                output,
                success,
                conversation,
            } => {
                self.conversation = conversation;
                self.persist_session();
                let label = if success { "✓" } else { "✗" };
                self.push_message(MessageKind::Tool, format!("{label} {command}\n{output}"));
                self.approval_command = None;
                self.approval_response = None;
            }
            RuntimeEvent::Error(error) => self.push_message(MessageKind::Error, error),
            RuntimeEvent::Finished(conversation) => {
                if let Some(conversation) = conversation {
                    self.conversation = conversation;
                }
                self.events = None;
                self.busy = false;
                self.approval_command = None;
                self.approval_response = None;
                self.status = "Ready".to_owned();
                self.persist_session();
            }
        }
    }

    pub fn runtime_disconnected(&mut self) {
        self.events = None;
        if self.busy {
            self.busy = false;
            self.status = "Runtime event stream closed".to_owned();
        }
    }

    pub fn resolve_approval(&mut self, approved: bool) {
        if let Some(response) = self.approval_response.take() {
            let _ = response.send(approved);
        }
        if !approved {
            if let Some(command) = self.approval_command.take() {
                self.push_message(MessageKind::Info, format!("Rejected command: {command}"));
            }
        }
        self.approval_command = None;
    }

    pub fn insert_char(&mut self, character: char) {
        self.input.insert(self.cursor, character);
        self.cursor += character.len_utf8();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let previous = self.input[..self.cursor]
            .char_indices()
            .last()
            .map(|(index, _)| index)
            .unwrap_or(0);
        self.input.replace_range(previous..self.cursor, "");
        self.cursor = previous;
    }

    pub fn move_cursor_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor = self.input[..self.cursor]
            .char_indices()
            .last()
            .map(|(index, _)| index)
            .unwrap_or(0);
    }

    pub fn move_cursor_right(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        self.cursor = self.input[self.cursor..]
            .char_indices()
            .nth(1)
            .map(|(offset, _)| self.cursor + offset)
            .unwrap_or(self.input.len());
    }

    pub fn previous_history(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next = self
            .history_index
            .map_or(self.history.len() - 1, |index| index.saturating_sub(1));
        self.history_index = Some(next);
        self.input = self.history[next].clone();
        self.cursor = self.input.len();
    }

    pub fn next_history(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            self.history_index = Some(index + 1);
            self.input = self.history[index + 1].clone();
        } else {
            self.history_index = None;
            self.input.clear();
        }
        self.cursor = self.input.len();
    }

    pub fn clear_conversation(&mut self) {
        if self.busy {
            return;
        }
        if let Some(system) = self.conversation.first().cloned() {
            self.conversation.clear();
            self.conversation.push(system);
        }
        self.messages.clear();
        self.session =
            sessions::create(&self.project_root, &self.provider.id, &self.provider.model);
        self.status = "Conversation cleared".to_owned();
        self.persist_session();
    }

    pub fn list_sessions(&self) -> Vec<sessions::SessionSummary> {
        sessions::list(&self.project_root)
    }

    pub fn search_history(&self, query: &str) -> Vec<sessions::SessionHistoryMatch> {
        sessions::search_history(&self.project_root, query, 8)
    }

    pub fn fork_session(&mut self, id: Option<&str>) -> Result<()> {
        if self.busy {
            return Err(anyhow!(
                "Cannot fork a session while a response is running."
            ));
        }
        let source_id = if let Some(prefix) = id {
            let matches: Vec<_> = sessions::list(&self.project_root)
                .into_iter()
                .filter(|session| session.id.starts_with(prefix))
                .collect();
            match matches.as_slice() {
                [session] => session.id.clone(),
                [] => return Err(anyhow!("No saved session matches '{prefix}'.")),
                _ => {
                    return Err(anyhow!(
                        "Session ID prefix '{prefix}' is ambiguous; use more characters."
                    ))
                }
            }
        } else {
            self.session.id.clone()
        };
        let (session, conversation) = sessions::fork(&self.project_root, &source_id)?;
        if let Some(provider_id) = session.provider_id.as_deref() {
            if provider_id != self.provider.id {
                let restored_provider =
                    ProviderConfig::load_for(&self.project_root, Some(provider_id))?;
                if restored_provider.id != provider_id {
                    return Err(anyhow!(
                        "The active provider override is '{}', but this session belongs to '{}'. Clear AGENT_TERMO_PROVIDER to restore the session provider.",
                        restored_provider.id, provider_id
                    ));
                }
                self.provider = restored_provider;
            }
        }
        self.session = session;
        self.conversation = conversation;
        if !self.model_overridden {
            if let Some(model) = &self.session.model {
                self.provider.model = model.clone();
            }
        }
        self.update_system_prompt();
        self.restore_visible_messages();
        self.persist_session();
        self.status = format!("Forked session {}", short_id(&self.session.id));
        Ok(())
    }

    pub fn resume_session(&mut self, id: Option<&str>) -> Result<()> {
        if self.busy {
            return Err(anyhow!(
                "Cannot resume a session while a response is running."
            ));
        }
        let loaded = if let Some(id) = id {
            let matches: Vec<_> = sessions::list(&self.project_root)
                .into_iter()
                .filter(|session| session.id.starts_with(id))
                .collect();
            match matches.as_slice() {
                [session] => sessions::load(&self.project_root, &session.id),
                [] => return Err(anyhow!("No saved session matches '{id}'.")),
                _ => {
                    return Err(anyhow!(
                        "Session ID prefix '{id}' is ambiguous; use more characters."
                    ))
                }
            }
        } else {
            sessions::load_latest(&self.project_root)
        }
        .ok_or_else(|| anyhow!("No matching saved session was found."))?;
        if let Some(provider_id) = loaded.0.provider_id.as_deref() {
            if provider_id != self.provider.id {
                let restored_provider =
                    ProviderConfig::load_for(&self.project_root, Some(provider_id))?;
                if restored_provider.id != provider_id {
                    return Err(anyhow!(
                        "The active provider override is '{}', but this session belongs to '{}'. Clear AGENT_TERMO_PROVIDER to restore the session provider.",
                        restored_provider.id, provider_id
                    ));
                }
                self.provider = restored_provider;
            }
        }
        self.session = loaded.0;
        self.conversation = loaded.1;
        self.update_system_prompt();
        if !self.model_overridden {
            if let Some(model) = &self.session.model {
                self.provider.model = model.clone();
            }
        }
        self.restore_visible_messages();
        self.status = format!("Resumed session {}", short_id(&self.session.id));
        Ok(())
    }

    fn update_system_prompt(&mut self) {
        let system = format!(
            "You are Agent-Termo, an AI coding agent. The active project directory is {}.\n\n\
             Help the user modify and understand this project. Use file_read, file_write, file_edit, file_glob, grep, and git_status for project work. Use bash_execute for commands that need a shell.\n\
             File writes are approved automatically in Files and Auto modes; shell commands require approval in Ask and Files modes.\n\
             Do not claim that a command or file change succeeded unless its tool result confirms it.\n\
             This Rust runtime is an incremental port; only the tools listed above are currently available.",
            self.project_root.display()
        );
        if let Some(first) = self
            .conversation
            .first_mut()
            .filter(|message| message.get("role").and_then(Value::as_str) == Some("system"))
        {
            first["content"] = json!(system);
        } else {
            self.conversation
                .insert(0, json!({"role":"system", "content":system}));
        }
    }

    fn restore_visible_messages(&mut self) {
        self.messages.clear();
        self.messages.push(UiMessage {
            kind: MessageKind::Info,
            content: format!("Resumed session · {}", self.session.title),
        });
        for message in self.conversation.iter().skip(1) {
            let kind = match message.get("role").and_then(Value::as_str) {
                Some("user") => MessageKind::User,
                Some("assistant") => MessageKind::Assistant,
                Some("tool") => MessageKind::Tool,
                _ => continue,
            };
            let content = message
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !content.is_empty() {
                self.messages.push(UiMessage {
                    kind,
                    content: content.to_owned(),
                });
            }
        }
    }

    fn persist_session(&mut self) {
        if let Err(error) = sessions::save(
            &self.project_root,
            &mut self.session,
            &self.conversation,
            &self.provider.id,
            &self.provider.model,
        ) {
            self.push_message(
                MessageKind::Error,
                format!("Could not save session: {error}"),
            );
        }
    }
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new(
            PathBuf::from("/tmp/project"),
            ProviderConfig {
                id: "nvidia".into(),
                name: "NVIDIA NIM".into(),
                base_url: "https://example.com/v1".into(),
                api_key: "test".into(),
                model: "model".into(),
                protocol: "openai".into(),
                permission_mode: "ask".into(),
            },
            false,
            None,
        )
    }

    #[test]
    fn editing_input_preserves_utf8_boundaries() {
        let mut app = app();
        app.insert_char('a');
        app.insert_char('🦀');
        app.backspace();
        assert_eq!(app.input, "a");
        assert_eq!(app.cursor, 1);
    }

    #[test]
    fn history_moves_to_latest_and_back_to_empty() {
        let mut app = app();
        app.history = vec!["first".into(), "second".into()];
        app.previous_history();
        assert_eq!(app.input, "second");
        app.previous_history();
        assert_eq!(app.input, "first");
        app.next_history();
        assert_eq!(app.input, "second");
        app.next_history();
        assert!(app.input.is_empty());
    }

    #[test]
    fn loaded_session_is_restored_and_its_system_prompt_is_replaced() {
        let project_root = std::env::temp_dir().join("termo-rust-resume-test");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut session = sessions::create(&project_root, "nvidia", "model");
        let conversation = vec![
            json!({"role":"system", "content":"old full-runtime system prompt"}),
            json!({"role":"user", "content":"Earlier request"}),
        ];
        sessions::save(
            &project_root,
            &mut session,
            &conversation,
            "nvidia",
            "model",
        )
        .unwrap();
        let loaded = sessions::load(&project_root, &session.id).unwrap();
        let mut app = App::new(
            project_root.clone(),
            ProviderConfig {
                id: "nvidia".into(),
                name: "NVIDIA NIM".into(),
                base_url: "https://example.com/v1".into(),
                api_key: "test".into(),
                model: "model".into(),
                protocol: "openai".into(),
                permission_mode: "ask".into(),
            },
            false,
            Some(loaded),
        );
        assert!(app.conversation[0]["content"]
            .as_str()
            .unwrap()
            .contains("incremental port"));
        assert_eq!(
            app.messages
                .iter()
                .find(|message| message.kind == MessageKind::User)
                .unwrap()
                .content,
            "Earlier request"
        );
        let id_prefix = session.id[..8].to_owned();
        app.resume_session(Some(&id_prefix)).unwrap();
        assert!(app.status.contains(&id_prefix));
        std::fs::remove_dir_all(project_root).unwrap();
    }

    #[test]
    fn failed_request_keeps_the_last_compacted_checkpoint() {
        let mut app = app();
        let compacted = vec![
            json!({"role":"system", "content":"compacted system summary"}),
            json!({"role":"user", "content":"latest request"}),
        ];
        app.handle_runtime_event(RuntimeEvent::ContextCompacted {
            conversation: compacted.clone(),
            message: "Context compacted".into(),
        });
        app.handle_runtime_event(RuntimeEvent::Finished(None));
        assert_eq!(app.conversation, compacted);
        assert!(!app.busy);
    }

    #[test]
    fn tool_call_batch_is_persisted_before_tool_execution() {
        let project_root = std::env::temp_dir().join("termo-rust-tool-checkpoint-test");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut app = App::new(
            project_root.clone(),
            ProviderConfig {
                id: "nvidia".into(),
                name: "NVIDIA NIM".into(),
                base_url: "https://example.com/v1".into(),
                api_key: "test".into(),
                model: "model".into(),
                protocol: "openai".into(),
                permission_mode: "ask".into(),
            },
            false,
            None,
        );
        let call_batch = vec![
            app.conversation[0].clone(),
            json!({"role":"user", "content":"inspect file"}),
            json!({"role":"assistant", "content":null, "tool_calls":[
                {"id":"call_1", "type":"function", "function":{"name":"file_read", "arguments":"{\"path\":\"src/lib.rs\"}"}}
            ]}),
        ];
        app.handle_runtime_event(RuntimeEvent::ConversationCheckpoint(call_batch));
        let (_, restored) = sessions::load(&project_root, &app.session.id).unwrap();
        assert_eq!(restored[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(restored[2]["role"], "assistant");
        assert_eq!(restored[3]["tool_call_id"], "call_1");
        std::fs::remove_dir_all(project_root).unwrap();
    }

    #[test]
    fn forking_current_session_creates_independent_active_session() {
        let project_root = std::env::temp_dir().join("termo-rust-fork-test");
        std::fs::create_dir_all(&project_root).unwrap();
        let mut app = App::new(
            project_root.clone(),
            ProviderConfig {
                id: "nvidia".into(),
                name: "NVIDIA NIM".into(),
                base_url: "https://example.com/v1".into(),
                api_key: "test".into(),
                model: "model".into(),
                protocol: "openai".into(),
                permission_mode: "ask".into(),
            },
            false,
            None,
        );
        let parent_id = app.session.id.clone();
        app.conversation
            .push(json!({"role":"user", "content":"parent message"}));
        app.persist_session();
        app.fork_session(None).unwrap();
        assert_ne!(app.session.id, parent_id);
        assert!(app
            .list_sessions()
            .iter()
            .any(|session| session.id == app.session.id));
        assert!(app
            .conversation
            .iter()
            .any(|message| message["content"] == "parent message"));
        std::fs::remove_dir_all(project_root).unwrap();
    }
}
