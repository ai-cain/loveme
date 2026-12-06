use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use serde_json::json;

#[derive(Default)]
pub struct Reminder {
    title: String,
    date: String,
    date_focused: bool,
    notice: Option<String>,
    pending: Option<(String, i64, String)>,
}

impl Reminder {
    fn save(&mut self) {
        if self.title.trim().is_empty() {
            self.notice = Some("Enter a reminder title.".into());
            return;
        }
        let due = match parse_utc(&self.date) {
            Ok(due) => due,
            Err(error) => {
                self.notice = Some(error.into());
                return;
            }
        };
        let id = match &self.pending {
            Some((title, old_due, id)) if title == &self.title && *old_due == due => id.clone(),
            _ => match super::request_id() {
                Ok(id) => id,
                Err(error) => {
                    self.notice = Some(format!("Unable to create request: {error}"));
                    return;
                }
            },
        };
        self.pending = Some((self.title.clone(), due, id.clone()));
        match super::request_with_id(
            "reminders.create",
            json!({"title": self.title, "due_epoch": due}),
            &id,
        ) {
            Ok(_) => {
                self.title.clear();
                self.date.clear();
                self.pending = None;
                self.notice = Some(
                    "Reminder saved. Delivery requires a running daemon and desktop notifications."
                        .into(),
                );
            }
            Err(error) => {
                self.notice = Some(format!(
                    "Save result unknown: {error}. Ctrl+S retries the same request."
                ))
            }
        }
    }
    pub fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab => self.date_focused = !self.date_focused,
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => self.save(),
            KeyCode::Backspace => {
                if self.date_focused {
                    self.date.pop();
                } else {
                    self.title.pop();
                }
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control() =>
            {
                let (field, limit) = if self.date_focused {
                    (&mut self.date, 16)
                } else {
                    (&mut self.title, 1024)
                };
                if field.len() + c.len_utf8() <= limit {
                    field.push(c);
                }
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
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(frame.area());
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(Span::styled(
                    "loveme ♡",
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                )),
                Line::from("One-time reminder · UTC"),
            ])
            .block(Block::default().borders(Borders::BOTTOM)),
            areas[0],
        );
        frame.render_widget(
            Paragraph::new(super::tui::safe_text(&self.title)).block(
                Block::default()
                    .title(if self.date_focused {
                        " Title "
                    } else {
                        " Title * "
                    })
                    .borders(Borders::ALL),
            ),
            areas[1],
        );
        frame.render_widget(
            Paragraph::new(super::tui::safe_text(&self.date)).block(
                Block::default()
                    .title(if self.date_focused {
                        " UTC YYYY-MM-DD HH:MM * "
                    } else {
                        " UTC YYYY-MM-DD HH:MM "
                    })
                    .borders(Borders::ALL),
            ),
            areas[2],
        );
        let note = self.notice.as_deref().unwrap_or("Times are UTC. Past times are delivered as soon as possible. This is a one-time reminder.");
        frame.render_widget(
            Paragraph::new(super::tui::safe_text(note)).wrap(Wrap { trim: false }),
            areas[3],
        );
        frame.render_widget(
            Paragraph::new("Tab switch field  Ctrl+S save  Ctrl+U chat  Ctrl+Q quit")
                .style(Style::default().fg(muted)),
            areas[4],
        );
    }
}

/// Parse a UTC calendar minute to Unix seconds using the proleptic Gregorian calendar.
fn parse_utc(value: &str) -> Result<i64, &'static str> {
    let bytes = value.as_bytes();
    if bytes.len() != 16
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b' '
        || bytes[13] != b':'
    {
        return Err("Use UTC format YYYY-MM-DD HH:MM.");
    }
    let number = |start: usize, end: usize| -> Result<i64, &'static str> {
        let digits = &bytes[start..end];
        if !digits.iter().all(u8::is_ascii_digit) {
            return Err("Use UTC format YYYY-MM-DD HH:MM.");
        }
        Ok(digits
            .iter()
            .fold(0, |n, byte| n * 10 + i64::from(byte - b'0')))
    };
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || hour > 23 || minute > 59 {
        return Err("Invalid UTC date or time.");
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day < 1 || day > days_in_month {
        return Err("Invalid UTC date or time.");
    }
    let years = year - 1;
    let base = 1969;
    let leap_days = |y: i64| y / 4 - y / 100 + y / 400;
    let month_offsets = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let days = (year - 1970) * 365 + leap_days(years) - leap_days(base)
        + month_offsets[(month - 1) as usize]
        + i64::from(leap && month > 2)
        + day
        - 1;
    Ok(days * 86_400 + hour * 3600 + minute * 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_utc_dates_and_rejects_invalid_calendar_values() {
        assert_eq!(parse_utc("1970-01-01 00:00"), Ok(0));
        assert_eq!(parse_utc("2000-02-29 12:34"), Ok(951827640));
        assert_eq!(parse_utc("2026-12-06 00:00"), Ok(1796515200));
        for value in [
            "2026-02-29 00:00",
            "2100-02-29 00:00",
            "2026-13-01 00:00",
            "2026-01-01 24:00",
            "2026-01-01 00:60",
            "2026-01-01T00:00",
            "é026-01-01 00:00",
        ] {
            assert!(parse_utc(value).is_err(), "{value}");
        }
    }
}
