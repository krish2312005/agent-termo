use crate::app::{App, MessageKind};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

pub fn draw(frame: &mut Frame<'_>, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(4),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(frame.area());

    let mut lines = Vec::new();
    for message in &app.messages {
        let (label, color) = match message.kind {
            MessageKind::User => ("you", Color::Cyan),
            MessageKind::Assistant => ("termo", Color::Green),
            MessageKind::Tool => ("tool", Color::Yellow),
            MessageKind::Info => ("info", Color::DarkGray),
            MessageKind::Error => ("error", Color::Red),
        };
        lines.push(Line::from(Span::styled(
            format!("{label}  "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )));
        if message.content.is_empty() {
            lines.push(Line::from(Span::styled(
                "…",
                Style::default().fg(Color::DarkGray),
            )));
        } else {
            for line in message.content.lines() {
                lines.push(Line::from(line.to_owned()));
            }
        }
        lines.push(Line::from(""));
    }

    let log_height = chunks[0].height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(log_height);
    let scroll = if app.follow_output {
        max_scroll
    } else {
        app.scroll.min(max_scroll)
    };
    let log = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" Agent-Termo · {} ", app.provider.model)),
        )
        .wrap(Wrap { trim: false })
        .scroll((scroll.min(u16::MAX as usize) as u16, 0));
    frame.render_widget(log, chunks[0]);

    let composer_title = if let Some(command) = &app.approval_command {
        format!(
            " Approve command? [Y] run · [N] reject · {} ",
            command.chars().take(48).collect::<String>()
        )
    } else if app.busy {
        " Message · response in progress (Ctrl-C exits) ".to_owned()
    } else {
        " Message · Enter to send · /help for commands ".to_owned()
    };
    let composer = Paragraph::new(app.input.as_str())
        .block(Block::default().borders(Borders::ALL).title(composer_title))
        .wrap(Wrap { trim: false });
    frame.render_widget(composer, chunks[1]);

    if !app.busy && app.approval_command.is_none() {
        let width = chunks[1].width.saturating_sub(2).max(1) as usize;
        let before_cursor = &app.input[..app.cursor];
        let current_line = before_cursor.rsplit('\n').next().unwrap_or_default();
        let line = before_cursor.matches('\n').count() + current_line.chars().count() / width;
        let column = current_line.chars().count() % width;
        let x = chunks[1].x.saturating_add(1).saturating_add(column as u16);
        let y = chunks[1].y.saturating_add(1).saturating_add(line as u16);
        if y < chunks[1]
            .y
            .saturating_add(chunks[1].height.saturating_sub(1))
        {
            frame.set_cursor_position((x, y));
        }
    }

    let footer = format!(
        " {}  ·  {}  ·  permissions: {}  ·  Ctrl-C quit",
        app.status,
        app.project_root.display(),
        app.permission_mode
    );
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
        chunks[2],
    );
}
