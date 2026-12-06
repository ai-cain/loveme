use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    layout::{Alignment, Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use serde_json::{json, Value};

#[derive(Debug, PartialEq)]
struct Task {
    id: String,
    title: String,
    status: String,
}

#[derive(Default)]
pub struct Tasks {
    items: Vec<Task>,
    input: String,
    error: Option<String>,
    selected: usize,
    after: i64,
    next: Option<i64>,
    previous: Vec<i64>,
    pending: Option<(String, String)>,
}

impl Tasks {
    pub fn refresh(&mut self) {
        self.load(self.after);
    }
    fn load(&mut self, after: i64) -> bool {
        let result = super::request("tasks.list", json!({"limit": 50, "after": after}))
            .map_err(|error| {
                if error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    )
                }) {
                    "Daemon unavailable. Run `cargo run -p lovemed` in another terminal.".to_owned()
                } else {
                    error.to_string()
                }
            })
            .and_then(|value| parse_page(&value, after));
        match result {
            Ok((items, next)) => {
                self.items = items;
                self.next = next;
                self.after = after;
                self.selected = 0;
                self.error = None;
                true
            }
            Err(error) => {
                self.error = Some(format!("Unable to load tasks: {error}"));
                false
            }
        }
    }
    fn create(&mut self) {
        if self.input.trim().is_empty() {
            return;
        }
        let title = self.input.clone();
        let id = match &self.pending {
            Some((old, id)) if old == &title => id.clone(),
            _ => match super::request_id() {
                Ok(id) => id,
                Err(error) => {
                    self.error = Some(format!("Unable to create request: {error}"));
                    return;
                }
            },
        };
        self.pending = Some((title.clone(), id.clone()));
        match super::request_with_id("tasks.create", json!({"title": title}), &id) {
            Ok(_) => {
                self.input.clear();
                self.pending = None;
                self.refresh();
                if self.next.is_some() && self.error.is_none() {
                    self.error = Some("Task saved. Use Ctrl+N to reach newer tasks.".into());
                }
            }
            Err(error) => {
                self.error = Some(format!(
                    "Create result unknown: {error}. Press Enter to retry."
                ))
            }
        }
    }
    fn complete(&mut self) {
        let Some(task) = self.items.get(self.selected) else {
            return;
        };
        if task.status == "completed" {
            return;
        }
        match super::request("tasks.complete", json!({"id": task.id})) {
            Ok(_) => self.refresh(),
            Err(error) => {
                self.error = Some(format!(
                    "Unable to complete task: {error}. Refresh to check its status."
                ))
            }
        }
    }
    pub fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => self.refresh(),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => self.complete(),
            KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(next) = self.next {
                    let previous = self.after;
                    if self.load(next) {
                        if self.previous.len() == 100 {
                            self.previous.remove(0);
                        }
                        self.previous.push(previous);
                    }
                }
            }
            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(previous) = self.previous.last().copied() {
                    if self.load(previous) {
                        self.previous.pop();
                    }
                }
            }
            KeyCode::Down => {
                if self.selected + 1 < self.items.len() {
                    self.selected += 1;
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Enter => self.create(),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control()
                    && self.input.len() + c.len_utf8() <= 1024 =>
            {
                self.input.push(c)
            }
            _ => {}
        }
    }
    pub fn render(&self, frame: &mut Frame, color: bool) {
        let accent = if color {
            Color::LightMagenta
        } else {
            Color::Reset
        };
        let muted = if color { Color::Gray } else { Color::Reset };
        let areas = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(3),
            Constraint::Length(2),
        ])
        .split(frame.area());
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "loveme ♡",
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )),
                Line::from("Tasks · Ctrl+T returns to chat"),
            ])
            .block(Block::default().borders(Borders::BOTTOM)),
            areas[0],
        );
        let mut lines = Vec::new();
        if self.items.is_empty() {
            lines.push(Line::from("No tasks on this page."));
        }
        for (index, task) in self.items.iter().enumerate() {
            let selected = if index == self.selected { "›" } else { " " };
            let state = if task.status == "completed" {
                "✓"
            } else {
                " "
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{selected} [{state}] "),
                    Style::default().fg(accent),
                ),
                Span::raw(super::tui::safe_text(&task.title)),
            ]));
        }
        if self.next.is_some() {
            lines.push(Line::from("More tasks available · Ctrl+N next page"));
        }
        if let Some(error) = &self.error {
            lines.push(Line::from(super::tui::safe_text(error)));
        }
        let scroll = self
            .selected
            .saturating_sub(usize::from(areas[1].height.saturating_sub(3)))
            .min(u16::MAX as usize) as u16;
        frame.render_widget(
            Paragraph::new(lines)
                .scroll((scroll, 0))
                .block(Block::default().title(" Tasks ").borders(Borders::ALL))
                .wrap(Wrap { trim: false }),
            areas[1],
        );
        frame.render_widget(
            Paragraph::new(super::tui::safe_text(&self.input))
                .block(Block::default().title(" New task ").borders(Borders::ALL)),
            areas[2],
        );
        frame.render_widget(
            Paragraph::new("Enter Add  ↑↓ Select  Ctrl+D Complete  Ctrl+P/N Pages  Ctrl+T Chat")
                .style(Style::default().fg(muted))
                .alignment(Alignment::Center),
            areas[3],
        );
    }
}

fn parse_page(value: &Value, after: i64) -> Result<(Vec<Task>, Option<i64>), String> {
    let tasks = value["tasks"]
        .as_array()
        .ok_or("Invalid task response")?
        .iter()
        .map(|task| {
            let field = |name: &str| {
                task[name]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("Invalid task response")
            };
            Ok(Task {
                id: field("id")?,
                title: field("title")?,
                status: field("status")?,
            })
        })
        .collect::<Result<Vec<_>, &str>>()?;
    let next = match value.get("next_cursor") {
        Some(Value::Null) => None,
        Some(cursor) => Some(
            cursor
                .as_i64()
                .filter(|cursor| *cursor > after)
                .ok_or("Invalid task cursor")?,
        ),
        None => return Err("Missing task cursor".into()),
    };
    Ok((tasks, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_task_page_and_rejects_invalid_cursor() {
        let page =
            json!({"tasks":[{"id":"a","title":"Read","status":"pending"}], "next_cursor": 10});
        let (tasks, next) = parse_page(&page, 0).unwrap();
        assert_eq!(tasks[0].title, "Read");
        assert_eq!(next, Some(10));
        assert!(parse_page(&page, 10).is_err());
        assert!(parse_page(&json!({"tasks":[{"id":"a"}], "next_cursor":null}), 0).is_err());
    }
}
