use serde_json::Value;
use tokio::sync::oneshot;

pub enum RuntimeEvent {
    Status(String),
    ContextCompacted {
        conversation: Vec<Value>,
        message: String,
    },
    ConversationCheckpoint(Vec<Value>),
    AssistantStart,
    AssistantDelta(String),
    ApprovalRequired {
        command: String,
        response: oneshot::Sender<bool>,
    },
    ToolFinished {
        command: String,
        output: String,
        success: bool,
        conversation: Vec<Value>,
    },
    Error(String),
    Finished(Option<Vec<Value>>),
}
