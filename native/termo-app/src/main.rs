mod app;
mod config;
mod context;
mod events;
mod provider;
mod sessions;
mod tools;
mod ui;

use anyhow::{anyhow, Context, Result};
use app::{App, MessageKind};
use config::ProviderConfig;
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::env;
use std::io::{self, IsTerminal};
use std::path::{Component, Path, PathBuf};

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
            DisableMouseCapture,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}

fn normalize_path(path: PathBuf) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if normalized.file_name().is_some() {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push("..");
                }
            }
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Path::new(component.as_os_str())),
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

struct Options {
    project: PathBuf,
    model: Option<String>,
    auto_approve: bool,
}

fn parse_args() -> Result<Option<Options>> {
    let mut args = env::args().skip(1);
    let mut project = env::current_dir()?;
    let mut model = None;
    let mut auto_approve = false;
    let mut project_set = false;

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--help" | "-h" => {
                println!("Agent-Termo Rust runtime preview\n\nUSAGE:\n  termo-rust [project] [--model MODEL] [--yes]\n\nOPTIONS:\n  -m, --model MODEL   Override the active provider model\n  -y, --yes           Use Auto mode for file writes and shell commands\n  -h, --help          Print this help\n\nThe existing 'agent-termo' command remains the full-featured runtime.");
                return Ok(None);
            }
            "--version" | "-V" => {
                println!("termo-rust {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--yes" | "-y" => auto_approve = true,
            "--model" | "-m" => {
                model = Some(
                    args.next()
                        .ok_or_else(|| anyhow!("{argument} requires a model ID"))?,
                )
            }
            value if value.starts_with('-') => {
                return Err(anyhow!("Unknown option: {value}. Use --help."))
            }
            value if !project_set => {
                project = PathBuf::from(value);
                project_set = true;
            }
            value => return Err(anyhow!("Unexpected argument: {value}. Use --help.")),
        }
    }

    if !project.is_absolute() {
        project = env::current_dir()?.join(project);
    }
    project = normalize_path(project);
    if !project.is_dir() {
        return Err(anyhow!(
            "Project directory does not exist: {}",
            project.display()
        ));
    }
    Ok(Some(Options {
        project,
        model,
        auto_approve,
    }))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let Some(options) = parse_args()? else {
        return Ok(());
    };
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(anyhow!(
            "The Rust runtime requires an interactive terminal (TTY)."
        ));
    }

    let loaded_session = sessions::load_latest(&options.project);
    let saved_provider = loaded_session
        .as_ref()
        .and_then(|(session, _)| session.provider_id.as_deref());
    let mut provider = ProviderConfig::load_for(&options.project, saved_provider)?;
    let environment_model_override = env::var_os("AGENT_TERMO_MODEL").is_some()
        || (provider.id == "nvidia" && env::var_os("NIM_MODEL").is_some());
    let model_overridden = options.model.is_some() || environment_model_override;
    if let Some(model) = &options.model {
        provider.model = model.clone();
    }
    if provider.protocol != "openai" {
        return Err(anyhow!(
            "Provider '{}' is not supported by this Rust runtime yet.",
            provider.id
        ));
    }

    if !model_overridden {
        if let Some((session, _)) = &loaded_session {
            if session.provider_id.as_deref() == Some(provider.id.as_str())
                || (session.provider_id.is_none() && provider.id == "nvidia")
            {
                if let Some(model) = &session.model {
                    provider.model = model.clone();
                }
            }
        }
    }

    let mut app = App::new(
        options.project,
        provider,
        options.auto_approve,
        loaded_session,
    );
    app.model_overridden = model_overridden;
    run_tui(&mut app)
        .await
        .context("Agent-Termo Rust terminal UI failed")
}

async fn run_tui(app: &mut App) -> Result<()> {
    enable_raw_mode().context("Could not enable terminal raw mode")?;
    let _guard = TerminalGuard;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .context("Could not enter the alternate terminal screen")?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let mut terminal_events = EventStream::new();

    while !app.should_quit {
        terminal.draw(|frame| ui::draw(frame, app))?;
        enum UiEvent {
            Runtime(Option<crate::events::RuntimeEvent>),
            Terminal(Option<io::Result<Event>>),
        }
        let next_event = {
            let runtime_event = app.next_runtime_event();
            tokio::pin!(runtime_event);
            tokio::select! {
                event = &mut runtime_event => UiEvent::Runtime(event),
                event = terminal_events.next() => UiEvent::Terminal(event),
            }
        };
        match next_event {
            UiEvent::Runtime(Some(event)) => app.handle_runtime_event(event),
            UiEvent::Runtime(None) => app.runtime_disconnected(),
            UiEvent::Terminal(Some(Ok(Event::Key(key)))) if key.kind == KeyEventKind::Press => {
                handle_key(app, key)
            }
            UiEvent::Terminal(Some(Ok(Event::Paste(text))))
                if app.approval_command.is_none() && !app.busy =>
            {
                for character in text.chars() {
                    app.insert_char(character);
                }
            }
            UiEvent::Terminal(Some(Ok(Event::Mouse(mouse)))) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    app.follow_output = false;
                    app.scroll = app.scroll.saturating_sub(5);
                }
                MouseEventKind::ScrollDown => {
                    app.scroll = app.scroll.saturating_add(5);
                }
                _ => {}
            },
            UiEvent::Terminal(Some(Ok(_))) => {}
            UiEvent::Terminal(Some(Err(error))) => return Err(error.into()),
            UiEvent::Terminal(None) => app.should_quit = true,
        }
    }
    Ok(())
}

fn handle_key(app: &mut App, key: KeyEvent) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.resolve_approval(false);
        app.should_quit = true;
        return;
    }

    if app.approval_command.is_some() {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => app.resolve_approval(true),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => app.resolve_approval(false),
            _ => {}
        }
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('l') => app.clear_conversation(),
            KeyCode::Char('a') => app.cursor = 0,
            KeyCode::Char('e') => app.cursor = app.input.len(),
            KeyCode::Char('u') => {
                app.input.clear();
                app.cursor = 0;
            }
            _ => {}
        }
        return;
    }

    match key.code {
        KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => app.insert_char('\n'),
        KeyCode::Enter => submit_input(app),
        KeyCode::Char(character) if !app.busy => app.insert_char(character),
        KeyCode::Backspace if !app.busy => app.backspace(),
        KeyCode::Left if !app.busy => app.move_cursor_left(),
        KeyCode::Right if !app.busy => app.move_cursor_right(),
        KeyCode::Home if !app.busy => app.cursor = 0,
        KeyCode::End if !app.busy => app.cursor = app.input.len(),
        KeyCode::Up if !app.busy => app.previous_history(),
        KeyCode::Down if !app.busy => app.next_history(),
        KeyCode::PageUp => {
            app.follow_output = false;
            app.scroll = app.scroll.saturating_sub(10);
        }
        KeyCode::PageDown => app.scroll = app.scroll.saturating_add(10),
        KeyCode::Esc if app.busy => {
            app.status = "A request is active; Ctrl-C exits the Rust preview.".to_owned()
        }
        KeyCode::Tab if !app.busy => {
            app.insert_char(' ');
            app.insert_char(' ');
        }
        _ => {}
    }
}

fn submit_input(app: &mut App) {
    if app.busy {
        return;
    }
    let prompt = app.input.trim().to_owned();
    app.input.clear();
    app.cursor = 0;
    if prompt.is_empty() {
        return;
    }

    if prompt.starts_with('/') {
        handle_command(app, &prompt);
    } else {
        app.start_turn(prompt);
    }
}

fn handle_command(app: &mut App, input: &str) {
    let mut parts = input.splitn(2, char::is_whitespace);
    let command = parts.next().unwrap_or_default().to_ascii_lowercase();
    let argument = parts.next().unwrap_or_default().trim();
    match command.as_str() {
        "/exit" | "/quit" => app.should_quit = true,
        "/clear" | "/cls" => app.clear_conversation(),
        "/new" => app.clear_conversation(),
        "/sessions" => {
            let sessions = app.list_sessions();
            let output = if sessions.is_empty() {
                "No saved sessions for this project.".to_owned()
            } else {
                sessions
                    .iter()
                    .take(20)
                    .map(|session| format!(
                        "{}  {}  ({} messages · {})",
                        &session.id[..8], session.title, session.message_count, session.updated_at
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            app.push_message(MessageKind::Info, output);
        }
        "/fork" => match app.fork_session(if argument.is_empty() { None } else { Some(argument) }) {
            Ok(()) => app.push_message(MessageKind::Info, format!("Created fork {}.", &app.session.id[..8])),
            Err(error) => app.push_message(MessageKind::Error, error.to_string()),
        },
        "/search" => {
            let matches = app.search_history(argument);
            let output = if matches.is_empty() {
                "No saved messages matched that search. Use at least two characters.".to_owned()
            } else {
                matches
                    .iter()
                    .map(|item| {
                        format!(
                            "{} · {} · {} · {}\n{}",
                            &item.session_id[..8],
                            item.role,
                            item.title,
                            item.timestamp,
                            item.excerpt
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            };
            app.push_message(MessageKind::Info, output);
        }
        "/resume" => match app.resume_session(if argument.is_empty() { None } else { Some(argument) }) {
            Ok(()) => app.push_message(MessageKind::Info, format!("Resumed session {}.", &app.session.id[..8])),
            Err(error) => app.push_message(MessageKind::Error, error.to_string()),
        },
        "/help" | "/" => app.push_message(MessageKind::Info, "Available in Rust preview: /help, /clear, /new, /sessions, /resume [id], /fork [id], /search <query>, /status, /model [id], /permissions [ask|files|auto], /providers, /exit. The existing CLI retains all commands and tools."),
        "/status" => app.push_message(MessageKind::Info, format!(
            "Project: {}\nProvider: {} ({})\nModel: {}\nPermission mode: {}\nRuntime: Rust",
            app.project_root.display(), app.provider.name, app.provider.id, app.provider.model, app.permission_mode
        )),
        "/model" => {
            if argument.is_empty() {
                app.push_message(MessageKind::Info, format!("Current model: {}", app.provider.model));
            } else {
                app.provider.model = argument.to_owned();
                app.push_message(MessageKind::Info, format!("Model set to {} for this session.", argument));
            }
        }
        "/providers" => app.push_message(MessageKind::Info, format!(
            "Active provider: {} ({})\nConfigure saved providers in ~/.agent-termo/config.json or set AGENT_TERMO_PROVIDER / AGENT_TERMO_API_KEY / AGENT_TERMO_BASE_URL. The Rust preview currently supports OpenAI-compatible protocols.",
            app.provider.name, app.provider.id
        )),
        "/permissions" => match argument {
            "ask" => {
                app.permission_mode = "ask".to_owned();
                app.push_message(MessageKind::Info, "Permission mode: ask. Shell commands require Y/N approval.");
            }
            "files" => {
                app.permission_mode = "files".to_owned();
                app.push_message(MessageKind::Info, "Permission mode: files. Project file writes apply automatically; shell commands require Y/N approval.");
            }
            "auto" => {
                app.permission_mode = "auto".to_owned();
                app.push_message(MessageKind::Info, "Permission mode: auto. Shell commands will run without per-command approval.");
            }
            _ => app.push_message(MessageKind::Info, format!("Permission mode: {}. Use /permissions ask, /permissions files, or /permissions auto.", app.permission_mode)),
        },
        _ => app.push_message(MessageKind::Error, format!("Command '{command}' has not been ported to the Rust runtime yet. Use the existing 'agent-termo' CLI for full functionality.")),
    }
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
                model: "test-model".into(),
                protocol: "openai".into(),
                permission_mode: "ask".into(),
            },
            false,
            None,
        )
    }

    #[test]
    fn status_command_reports_active_runtime_and_provider() {
        let mut app = app();
        handle_command(&mut app, "/status");
        let message = &app.messages.last().unwrap().content;
        assert!(message.contains("Runtime: Rust"));
        assert!(message.contains("NVIDIA NIM"));
    }

    #[test]
    fn permissions_command_updates_the_active_mode() {
        let mut app = app();
        handle_command(&mut app, "/permissions auto");
        assert_eq!(app.permission_mode, "auto");
        handle_command(&mut app, "/permissions files");
        assert_eq!(app.permission_mode, "files");
        handle_command(&mut app, "/permissions ask");
        assert_eq!(app.permission_mode, "ask");
    }

    #[test]
    fn project_paths_are_normalized_without_resolving_symlinks() {
        assert_eq!(
            normalize_path(PathBuf::from("/tmp/project/src/../main.rs")),
            PathBuf::from("/tmp/project/main.rs")
        );
        assert_eq!(
            normalize_path(PathBuf::from("/../tmp/project")),
            PathBuf::from("/tmp/project")
        );
    }
}
