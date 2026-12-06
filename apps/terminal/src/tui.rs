use std::io::{self, stdout};
use std::time::Duration;

use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame, Terminal,
};
use serde_json::json;

const CONVERSATION: &str = "default";
const MAX_INPUT_BYTES: usize = 32 * 1024;
const MAX_PAGE_HISTORY: usize = 100;
type Message = (String, String);

struct Screen;

impl Screen {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(stdout(), EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        Ok(Self)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), LeaveAlternateScreen);
    }
}

#[derive(Default)]
struct Chat {
    messages: Vec<(String, String)>,
    input: String,
    error: Option<String>,
    pending: Option<(String, String)>,
    page_after: i64,
    previous_pages: Vec<i64>,
    next_page: Option<i64>,
    provider: Provider,
    model: String,
    avatar_enabled: bool,
    active: Option<ActiveChat>,
    cancel_result: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
}

struct ActiveChat {
    id: String,
    text: String,
    started: bool,
    cancelling: bool,
    partial: String,
    events: std::sync::mpsc::Receiver<super::stream::Event>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Provider {
    #[default]
    Unknown,
    Mock,
    OpenRouter,
    Ovh,
    Claude,
}

impl Provider {
    fn as_str(self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::OpenRouter => "openrouter",
            Self::Ovh => "ovh",
            Self::Claude => "claude",
            Self::Unknown => "unknown",
        }
    }

    fn from_status(value: &serde_json::Value) -> Self {
        match value.get("provider").and_then(|value| value.as_str()) {
            Some("mock") => Self::Mock,
            Some("openrouter") => Self::OpenRouter,
            Some("ovh") => Self::Ovh,
            Some("claude") => Self::Claude,
            _ => Self::Unknown,
        }
    }
}

impl Chat {
    fn refresh(&mut self) {
        match super::daemon_status() {
            Ok(status) => {
                self.provider = Provider::from_status(&status);
                self.model = status["model"].as_str().unwrap_or_default().to_owned();
            }
            Err(_) => {
                self.provider = Provider::Unknown;
                self.model.clear();
            }
        }
        self.load_page(self.page_after);
    }

    fn load_page(&mut self, after: i64) -> bool {
        let params = history_params(after);
        let result = super::request("chat.history", params)
            .map_err(|error| {
                if error.downcast_ref::<io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    )
                }) {
                    "Daemon unavailable. Run `cargo run -p lovemed` in another terminal.".to_owned()
                } else {
                    error.to_string()
                }
            })
            .and_then(|result| parse_history_page(&result, after));
        match result {
            Ok((messages, next)) => {
                self.messages = messages;
                self.page_after = after;
                self.next_page = next;
                self.error = None;
                true
            }
            Err(error) => {
                self.error = Some(format!("Unable to load history: {error}"));
                false
            }
        }
    }

    fn next(&mut self) {
        if let Some(next) = self.next_page {
            let previous = self.page_after;
            if self.load_page(next) {
                if self.previous_pages.len() == MAX_PAGE_HISTORY {
                    self.previous_pages.remove(0);
                }
                self.previous_pages.push(previous);
            }
        }
    }

    fn previous(&mut self) {
        if let Some(previous) = self.previous_pages.last().copied() {
            if self.load_page(previous) {
                self.previous_pages.pop();
            }
        }
    }

    fn id_for_message(&mut self, text: &str) -> io::Result<String> {
        if let Some((pending_text, id)) = &self.pending {
            if pending_text == text {
                return Ok(id.clone());
            }
        }
        let id = super::request_id()?;
        self.pending = Some((text.to_owned(), id.clone()));
        Ok(id)
    }

    fn send(&mut self) {
        if self.input.trim().is_empty() || self.active.is_some() {
            return;
        }
        let previous_provider = self.provider;
        match super::daemon_status() {
            Ok(status) => self.provider = Provider::from_status(&status),
            Err(error) => {
                self.provider = Provider::Unknown;
                self.error = Some(format!("Unable to check provider: {error}"));
                return;
            }
        }
        if self.provider == Provider::Unknown {
            self.error =
                Some("Provider is unknown. Refresh or update the daemon before sending.".into());
            return;
        }
        if self.provider != previous_provider {
            self.error =
                Some("Provider changed. Review the notice and press Enter to send.".into());
            return;
        }
        let text = std::mem::take(&mut self.input);
        let id = match self.id_for_message(&text) {
            Ok(id) => id,
            Err(error) => {
                self.error = Some(format!("Unable to create request: {error}"));
                self.input = text;
                return;
            }
        };
        let cloud = matches!(
            self.provider,
            Provider::OpenRouter | Provider::Ovh | Provider::Claude
        );
        let events = super::stream::start(
            id.clone(),
            text.clone(),
            self.provider.as_str().to_owned(),
            cloud,
        );
        self.active = Some(ActiveChat {
            id,
            text,
            started: false,
            cancelling: false,
            partial: String::new(),
            events,
        });
        self.error = None;
    }

    fn cancel(&mut self) {
        if let Some(active) = &mut self.active {
            if active.started && !active.cancelling {
                active.cancelling = true;
                self.cancel_result = Some(super::stream::cancel(active.id.clone()));
            }
        }
    }

    fn poll(&mut self) {
        if let Some(receiver) = &self.cancel_result {
            if let Ok(result) = receiver.try_recv() {
                if let Err(error) = result {
                    self.error = Some(format!("Cancellation failed: {error}"));
                    if let Some(active) = &mut self.active {
                        active.cancelling = false;
                    }
                }
                self.cancel_result = None;
            }
        }
        let mut finished = None;
        if let Some(active) = &mut self.active {
            loop {
                match active.events.try_recv() {
                    Ok(super::stream::Event::Started) => active.started = true,
                    Ok(super::stream::Event::Delta(text)) => active.partial.push_str(&text),
                    Ok(super::stream::Event::Finished(result)) => {
                        finished = Some(result);
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        finished = Some(Err("Chat worker stopped unexpectedly".into()));
                        break;
                    }
                }
            }
        }
        if let Some(result) = finished {
            let active = self.active.take().expect("active stream");
            self.cancel_result = None;
            match result {
                Ok(()) => {
                    self.pending = None;
                    self.refresh();
                    if self.next_page.is_some() && self.error.is_none() {
                        self.error =
                            Some("Message saved. Use Ctrl+N to reach newer history.".into());
                    }
                }
                Err(error) => {
                    self.input = active.text;
                    if error.starts_with("CONFLICT:") {
                        self.refresh();
                        self.error = Some(format!(
                            "Chat conflict: {error}. Review the provider notice before retrying."
                        ));
                    } else {
                        self.error = Some(format!(
                            "Chat ended: {error}. Refresh history before retrying."
                        ));
                    }
                }
            }
        }
    }
}

fn history_params(after: i64) -> serde_json::Value {
    if after == 0 {
        json!({"conversation_id": CONVERSATION})
    } else {
        json!({"conversation_id": CONVERSATION, "after": after})
    }
}

fn parse_history_page(
    result: &serde_json::Value,
    after: i64,
) -> Result<(Vec<Message>, Option<i64>), String> {
    let messages = parse_messages(result)?;
    let next = match result.get("next_cursor") {
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(
            value
                .as_i64()
                .filter(|cursor| *cursor > after)
                .ok_or("Invalid history cursor")?,
        ),
        None => return Err("Missing history cursor".into()),
    };
    Ok((messages, next))
}

fn parse_messages(result: &serde_json::Value) -> Result<Vec<Message>, String> {
    let messages = result["messages"]
        .as_array()
        .ok_or("Invalid history response")?;
    messages
        .iter()
        .map(|message| {
            let role = message["role"].as_str().ok_or("Invalid history response")?;
            let content = message["content"]
                .as_str()
                .ok_or("Invalid history response")?;
            Ok((role.to_owned(), content.to_owned()))
        })
        .collect()
}

pub fn run(avatar_enabled: bool) -> Result<(), Box<dyn std::error::Error>> {
    let _screen = Screen::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    let mut chat = Chat {
        avatar_enabled,
        ..Default::default()
    };
    chat.refresh();
    let color = std::env::var_os("NO_COLOR").is_none();
    let mut tasks = super::tasks::Tasks::default();
    let mut memories = super::memories::Memories::default();
    let mut reminder = super::reminder::Reminder::default();
    let mut reminder_view = false;
    let mut memories_view = false;
    let mut tasks_view = false;

    loop {
        chat.poll();
        terminal.draw(|frame| {
            if reminder_view {
                reminder.render(frame, color)
            } else if memories_view {
                memories.render(frame, color)
            } else if tasks_view {
                tasks.render(frame, color)
            } else {
                render(frame, &chat, color)
            }
        })?;
        if event::poll(Duration::from_millis(250))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    if key.code == KeyCode::Char('u')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        reminder_view = !reminder_view;
                        memories_view = false;
                        tasks_view = false;
                        continue;
                    }
                    if key.code == KeyCode::Char('b')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        memories_view = !memories_view;
                        tasks_view = false;
                        reminder_view = false;
                        if memories_view {
                            memories.refresh();
                        }
                        continue;
                    }
                    if key.code == KeyCode::Char('t')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        tasks_view = !tasks_view;
                        memories_view = false;
                        reminder_view = false;
                        if tasks_view {
                            tasks.refresh();
                        }
                        continue;
                    }
                    if matches!(key.code, KeyCode::Esc)
                        || (key.code == KeyCode::Char('q')
                            && key.modifiers.contains(KeyModifiers::CONTROL))
                    {
                        break;
                    }
                    if reminder_view {
                        reminder.key(key);
                        continue;
                    }
                    if memories_view {
                        memories.key(key);
                        continue;
                    }
                    if tasks_view {
                        tasks.key(key);
                        continue;
                    }
                    match key.code {
                        KeyCode::Esc => break,
                        KeyCode::Char('q') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            break
                        }
                        KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            chat.avatar_enabled = !chat.avatar_enabled;
                        }
                        KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            chat.refresh()
                        }
                        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            chat.next()
                        }
                        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            chat.previous()
                        }
                        KeyCode::Char('k') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            chat.cancel()
                        }
                        KeyCode::Enter => chat.send(),
                        KeyCode::Backspace => {
                            chat.input.pop();
                        }
                        KeyCode::Char(c)
                            if !key
                                .modifiers
                                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                                && !c.is_control()
                                && chat.input.len() + c.len_utf8() <= MAX_INPUT_BYTES =>
                        {
                            chat.input.push(c)
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn safe_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}

fn render(frame: &mut Frame, chat: &Chat, color: bool) {
    let accent = if color {
        Color::LightMagenta
    } else {
        Color::Reset
    };
    let muted = if color { Color::Gray } else { Color::Reset };
    let regions = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(3),
        Constraint::Length(3),
        Constraint::Length(2),
    ])
    .split(frame.area());
    let provider_notice = match chat.provider {
        Provider::Mock => "Mock provider · replies are simulated",
        Provider::OpenRouter => {
            "OpenRouter · message and recent conversation history are sent to OpenRouter, including earlier mock messages"
        }
        Provider::Ovh => "OVHcloud · message and recent history are sent to OVHcloud, including mock messages; service and cost unverified",
        Provider::Claude => "Claude CLI · message and recent history go to Anthropic through your signed-in claude, text-only",
        Provider::Unknown => "Provider unknown · refresh before sending",
    };
    let provider_notice = if chat.model.is_empty() {
        provider_notice.to_owned()
    } else {
        format!("Model: {} · {provider_notice}", chat.model)
    };
    let title = Paragraph::new(vec![
        Line::from(Span::styled(
            "loveme ♡",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(provider_notice, Style::default().fg(muted))),
    ])
    .wrap(Wrap { trim: false })
    .block(Block::default().borders(Borders::BOTTOM));
    frame.render_widget(title, regions[0]);

    let mut conversation_area = regions[1];
    if chat.avatar_enabled && regions[1].width >= 72 && regions[1].height >= 8 {
        let columns =
            Layout::horizontal([Constraint::Length(22), Constraint::Min(1)]).split(regions[1]);
        let state = match chat.provider {
            Provider::Unknown => "Provider unknown",
            Provider::Mock => "Mock provider",
            Provider::OpenRouter => "OpenRouter",
            Provider::Ovh => "OVHcloud",
            Provider::Claude => "Claude CLI",
        };
        let avatar = Paragraph::new(vec![
            Line::from(""),
            Line::from(r"    /\_/\"),
            Line::from("   ( o.o )"),
            Line::from("    > ^ <"),
            Line::from(""),
            Line::from(state),
        ])
        .style(Style::default().fg(accent))
        .block(Block::default().title(" Companion ").borders(Borders::ALL));
        frame.render_widget(avatar, columns[0]);
        conversation_area = columns[1];
    }
    let mut lines = Vec::new();
    if chat.messages.is_empty() {
        lines.push(Line::from("Say hello ♡"));
    }
    for (role, text) in &chat.messages {
        let label = if role == "user" { "You" } else { "loveme" };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{label}  "),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::raw(safe_text(text)),
        ]));
        lines.push(Line::default());
    }
    if let Some(active) = &chat.active {
        lines.push(Line::from(format!("You  {}", safe_text(&active.text))));
        if !active.partial.is_empty() {
            lines.push(Line::from(format!(
                "loveme  {}",
                safe_text(&active.partial)
            )));
        }
        lines.push(Line::from(if active.cancelling {
            "Cancelling..."
        } else if active.started {
            "Receiving response... Ctrl+K to cancel"
        } else {
            "Sending..."
        }));
    }
    if chat.next_page.is_some() {
        lines.push(Line::from("More history available · Ctrl+N next page"));
    }
    if let Some(error) = &chat.error {
        lines.push(Line::from(safe_text(error)));
    }
    let width = usize::from(conversation_area.width.saturating_sub(2)).max(1);
    let content_height: usize = lines
        .iter()
        .map(|line| line.width().max(1).div_ceil(width))
        .sum();
    let scroll = content_height
        .saturating_sub(usize::from(conversation_area.height.saturating_sub(2)))
        .min(u16::MAX as usize) as u16;
    let body = Paragraph::new(lines)
        .block(
            Block::default()
                .title(" Conversation ")
                .borders(Borders::ALL),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(body.scroll((scroll, 0)), conversation_area);
    frame.render_widget(
        Paragraph::new(safe_text(&chat.input))
            .block(Block::default().title(" Message ").borders(Borders::ALL))
            .wrap(Wrap { trim: false }),
        regions[2],
    );
    frame.render_widget(
        Paragraph::new("Enter Send  Ctrl+P/N Pages  Ctrl+R Refresh  Ctrl+K Cancel  Ctrl+A Avatar  Ctrl+T Tasks  Ctrl+B Memory  Ctrl+U Reminder  Ctrl+Q/Esc Quit")
            .style(Style::default().fg(muted))
            .alignment(Alignment::Center),
        regions[3],
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn avatar_is_optional_and_adapts_to_narrow_terminals() {
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        let mut chat = Chat {
            avatar_enabled: true,
            provider: Provider::Mock,
            ..Default::default()
        };
        terminal.draw(|frame| render(frame, &chat, false)).unwrap();
        let display = format!("{:?}", terminal.backend().buffer());
        assert!(display.contains("Companion"));
        assert!(display.contains("Mock provider"));
        chat.avatar_enabled = false;
        terminal.draw(|frame| render(frame, &chat, false)).unwrap();
        assert!(!format!("{:?}", terminal.backend().buffer()).contains("Companion"));
        chat.avatar_enabled = true;
        let mut narrow = Terminal::new(TestBackend::new(50, 24)).unwrap();
        narrow.draw(|frame| render(frame, &chat, false)).unwrap();
        assert!(!format!("{:?}", narrow.backend().buffer()).contains("Companion"));
    }

    #[test]
    fn the_active_model_is_shown_next_to_the_provider() {
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).unwrap();
        let chat = Chat {
            provider: Provider::Claude,
            model: "claude-haiku-5-5".into(),
            ..Default::default()
        };
        terminal.draw(|frame| render(frame, &chat, false)).unwrap();
        let display = format!("{:?}", terminal.backend().buffer());
        assert!(display.contains("claude-haiku-5-5"));
    }

    #[test]
    fn provider_notice_uses_daemon_status() {
        assert!(Provider::from_status(&json!({"provider":"openrouter"})) == Provider::OpenRouter);
        assert!(Provider::from_status(&json!({"provider":"mock"})) == Provider::Mock);
        assert!(Provider::from_status(&json!({"provider":"ovh"})) == Provider::Ovh);
        assert!(Provider::from_status(&json!({"provider":"claude"})) == Provider::Claude);
        assert!(Provider::from_status(&json!({})) == Provider::Unknown);
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        let chat = Chat {
            provider: Provider::OpenRouter,
            ..Default::default()
        };
        terminal.draw(|frame| render(frame, &chat, false)).unwrap();
        let display = format!("{:?}", terminal.backend().buffer());
        assert!(display.contains("OpenRouter"));
        assert!(display.contains("recent conversation history"));
        let chat = Chat {
            provider: Provider::Ovh,
            ..Default::default()
        };
        terminal.draw(|frame| render(frame, &chat, false)).unwrap();
        let display = format!("{:?}", terminal.backend().buffer());
        assert!(display.contains("OVHcloud"));
        assert!(display.contains("recent history"));
        assert!(display.contains("service and cost unverified"));
    }

    #[test]
    fn parses_individual_history_pages_and_cursors() {
        assert_eq!(history_params(0), json!({"conversation_id": "default"}));
        assert_eq!(
            history_params(4),
            json!({"conversation_id": "default", "after": 4})
        );
        let first = parse_history_page(
            &json!({"messages": [{"role": "user", "content": "first"}], "next_cursor": 4}),
            0,
        )
        .unwrap();
        let second = parse_history_page(
            &json!({"messages": [{"role": "assistant", "content": "second"}], "next_cursor": null}),
            4,
        )
        .unwrap();
        assert_eq!(first, (vec![("user".into(), "first".into())], Some(4)));
        assert_eq!(second, (vec![("assistant".into(), "second".into())], None));
        assert!(parse_history_page(&json!({"messages": [], "next_cursor": 4}), 4).is_err());
    }

    #[test]
    fn retries_keep_request_id_and_new_messages_get_new_ids() {
        let mut chat = Chat::default();
        let original = chat.id_for_message("hello").unwrap();
        assert_eq!(chat.id_for_message("hello").unwrap(), original);
        assert_ne!(chat.id_for_message("changed").unwrap(), original);
        chat.pending = None;
        assert_ne!(chat.id_for_message("hello").unwrap(), original);
    }

    #[test]
    fn renders_mock_chat_and_errors() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let chat = Chat {
            provider: Provider::Mock,
            messages: vec![
                ("user".into(), "hello".into()),
                ("assistant".into(), "hi".into()),
            ],
            error: Some("offline".into()),
            ..Default::default()
        };
        terminal.draw(|frame| render(frame, &chat, false)).unwrap();
        let display = format!("{:?}", terminal.backend().buffer());
        for expected in ["Mock provider", "hello", "loveme", "offline"] {
            assert!(display.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn validates_history_and_removes_terminal_controls() {
        assert!(
            parse_messages(&json!({"messages": [{"role": "user", "content": "hello"}]})).is_ok()
        );
        assert!(parse_messages(&json!({"messages": [{"role": "user"}]})).is_err());
        assert_eq!(safe_text("a\u{1b}b"), "a b");
    }
}
