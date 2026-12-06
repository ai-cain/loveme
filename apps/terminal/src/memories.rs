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
struct Memory {
    id: String,
    category: String,
    content: String,
}

#[derive(Default)]
pub struct Memories {
    items: Vec<Memory>,
    input: String,
    error: Option<String>,
    selected: usize,
    after: i64,
    next: Option<i64>,
    previous: Vec<i64>,
    pending: Option<(String, String)>,
    editing: Option<(String, String)>,
    deleting: Option<String>,
}

impl Memories {
    pub fn refresh(&mut self) {
        self.load(self.after);
    }
    fn load(&mut self, after: i64) -> bool {
        let result = super::request("memory.list", json!({"after": after}))
            .map_err(|error| error.to_string())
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
                self.error = Some(format!("Unable to load memories: {error}"));
                false
            }
        }
    }
    fn save(&mut self) {
        if self.input.trim().is_empty() {
            return;
        }
        if let Some((id, category)) = &self.editing {
            match super::request(
                "memory.update",
                json!({"id": id, "category": category, "content": self.input}),
            ) {
                Ok(result) if result["updated"] == true => {
                    self.editing = None;
                    self.input.clear();
                    self.refresh();
                }
                Ok(_) => self.error = Some("Memory no longer exists. Refresh the list.".into()),
                Err(error) => {
                    self.error = Some(format!("Update result unknown: {error}. Refresh to check."))
                }
            }
            return;
        }
        let content = self.input.clone();
        let id = match &self.pending {
            Some((old, id)) if old == &content => id.clone(),
            _ => match super::request_id() {
                Ok(id) => id,
                Err(error) => {
                    self.error = Some(format!("Unable to create request: {error}"));
                    return;
                }
            },
        };
        self.pending = Some((content.clone(), id.clone()));
        match super::request_with_id(
            "memory.create",
            json!({"category":"preference", "content":content, "consent":true}),
            &id,
        ) {
            Ok(_) => {
                self.input.clear();
                self.pending = None;
                self.refresh();
                if self.next.is_some() && self.error.is_none() {
                    self.error = Some("Memory saved. Use Ctrl+N to reach newer entries.".into());
                }
            }
            Err(error) => {
                self.error = Some(format!(
                    "Save result unknown: {error}. Press Ctrl+S to retry."
                ))
            }
        }
    }
    fn edit(&mut self) {
        if let Some(item) = self.items.get(self.selected) {
            self.input = item.content.clone();
            self.editing = Some((item.id.clone(), item.category.clone()));
            self.deleting = None;
            self.error = Some("Editing memory. Ctrl+S saves; Ctrl+X cancels.".into());
        }
    }
    fn delete(&mut self) {
        let Some(item) = self.items.get(self.selected) else {
            return;
        };
        let id = item.id.clone();
        if self.deleting.as_ref() != Some(&id) {
            self.deleting = Some(id);
            self.error = Some("Press Ctrl+D again to delete the selected memory.".into());
            return;
        }
        self.deleting = None;
        match super::request("memory.delete", json!({"id":id})) {
            Ok(result) if result["deleted"] == true => {
                self.editing = None;
                self.input.clear();
                self.refresh();
            }
            Ok(_) => self.error = Some("Memory no longer exists. Refresh the list.".into()),
            Err(error) => {
                self.error = Some(format!("Delete result unknown: {error}. Refresh to check."))
            }
        }
    }
    pub fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => self.refresh(),
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => self.save(),
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => self.edit(),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => self.delete(),
            KeyCode::Char('x') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.editing = None;
                self.deleting = None;
                self.input.clear();
                self.error = None;
            }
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
                self.deleting = None;
                if self.selected + 1 < self.items.len() {
                    self.selected += 1;
                }
            }
            KeyCode::Up => {
                self.deleting = None;
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control()
                    && self.input.len() + c.len_utf8() <= 32 * 1024 =>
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
            Constraint::Length(3),
        ])
        .split(frame.area());
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "loveme ♡",
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )),
                Line::from("Memories · Ctrl+B returns to chat"),
            ])
            .block(Block::default().borders(Borders::BOTTOM)),
            areas[0],
        );
        let mut lines = Vec::new();
        if self.items.is_empty() {
            lines.push(Line::from("No memories on this page."));
        }
        for (index, item) in self.items.iter().enumerate() {
            let selected = if index == self.selected { "›" } else { " " };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{selected} {}  ", super::tui::safe_text(&item.category)),
                    Style::default().fg(accent),
                ),
                Span::raw(super::tui::safe_text(&item.content)),
            ]));
        }
        if self.next.is_some() {
            lines.push(Line::from("More memories available · Ctrl+N next page"));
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
                .block(Block::default().title(" Memories ").borders(Borders::ALL))
                .wrap(Wrap { trim: false }),
            areas[1],
        );
        let title = if self.editing.is_some() {
            " Edit memory "
        } else {
            " New memory (preference) "
        };
        frame.render_widget(
            Paragraph::new(super::tui::safe_text(&self.input))
                .block(Block::default().title(title).borders(Borders::ALL)),
            areas[2],
        );
        frame.render_widget(
            Paragraph::new(vec![
                Line::from("Ctrl+S Save and consent  ↑↓ Select  Ctrl+E Edit  Ctrl+D Delete"),
                Line::from("Ctrl+X Cancel  Ctrl+P/N Pages  Ctrl+B Chat  Ctrl+Q Quit"),
            ])
            .style(Style::default().fg(muted))
            .alignment(Alignment::Center),
            areas[3],
        );
    }
}

fn parse_page(value: &Value, after: i64) -> Result<(Vec<Memory>, Option<i64>), String> {
    let memories = value["memories"]
        .as_array()
        .ok_or("Invalid memory response")?
        .iter()
        .map(|item| {
            let field = |name: &str| {
                item[name]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("Invalid memory response")
            };
            Ok(Memory {
                id: field("id")?,
                category: field("category")?,
                content: field("content")?,
            })
        })
        .collect::<Result<Vec<_>, &str>>()?;
    let next = match value.get("next_cursor") {
        Some(Value::Null) => None,
        Some(cursor) => Some(
            cursor
                .as_i64()
                .filter(|cursor| *cursor > after)
                .ok_or("Invalid memory cursor")?,
        ),
        None => return Err("Missing memory cursor".into()),
    };
    Ok((memories, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_memory_page_and_rejects_invalid_cursor() {
        let page = json!({"memories":[{"id":"a","category":"preference","content":"tea"}], "next_cursor": 10});
        let (items, next) = parse_page(&page, 0).unwrap();
        assert_eq!(items[0].content, "tea");
        assert_eq!(next, Some(10));
        assert!(parse_page(&page, 10).is_err());
        assert!(parse_page(&json!({"memories":[{"id":"a"}], "next_cursor":null}), 0).is_err());
    }
}
