//! Terminal client (ratatui). Quitting leaves drives mounted.

use std::io;
use std::time::Duration;

use nocrate::container::Mode;
use nocrate::form::{Form, Level};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

const BACKGROUND: Color = Color::Rgb(0x11, 0x13, 0x18);
const CARD: Color = Color::Rgb(0x1a, 0x1d, 0x24);
const TEXT: Color = Color::Rgb(0xd1, 0xd5, 0xdb);
const DIM: Color = Color::Rgb(0x4b, 0x55, 0x63);
const BLUE: Color = Color::Rgb(0x60, 0xa5, 0xfa);
const GREEN: Color = Color::Rgb(0x34, 0xd3, 0x99);
const RED: Color = Color::Rgb(0xf8, 0x71, 0x71);
const GREY: Color = Color::Rgb(0x9c, 0xa3, 0xaf);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    File,
    Mountpoint,
    Mode,
    Size,
    Password,
    Create,
    Mount,
    Unmount,
}

const ITEMS: [Item; 8] = [
    Item::File,
    Item::Mountpoint,
    Item::Mode,
    Item::Size,
    Item::Password,
    Item::Create,
    Item::Mount,
    Item::Unmount,
];

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Dynamic => "Dynamic (grows, uses PC free space)",
        Mode::Capped => "Dynamic + Cap (up to max limit)",
        Mode::Fixed => "Fixed .img Size (random noise)",
    }
}

struct Tui {
    form: Form,
    focus: Item,
    /// Cursor position in the focused text field, in characters.
    cursor: usize,
    /// Where each item was last drawn, for mouse clicks.
    areas: Vec<(Item, Rect)>,
    quit: bool,
}

impl Tui {
    fn new() -> Self {
        let form = Form::new();
        let cursor = form.file.chars().count();
        Tui { form, focus: Item::File, cursor, areas: Vec::new(), quit: false }
    }

    fn enabled(&self, item: Item) -> bool {
        match item {
            Item::Size => self.form.mode.needs_size(),
            Item::Create | Item::Mount => self.form.can_open(),
            Item::Unmount => self.form.can_unmount(),
            _ => true,
        }
    }

    fn text(&mut self, item: Item) -> Option<&mut String> {
        match item {
            Item::File => Some(&mut self.form.file),
            Item::Mountpoint => Some(&mut self.form.mountpoint),
            Item::Size => Some(&mut self.form.size),
            Item::Password => Some(&mut self.form.password),
            _ => None,
        }
    }

    fn set_focus(&mut self, item: Item) {
        self.focus = item;
        self.cursor = self.text(item).map_or(0, |t| t.chars().count());
    }

    fn move_focus(&mut self, step: usize) {
        let start = ITEMS.iter().position(|i| *i == self.focus).unwrap_or(0);
        let next = (1..=ITEMS.len())
            .map(|n| ITEMS[(start + n * step) % ITEMS.len()])
            .find(|i| self.enabled(*i));
        if let Some(item) = next {
            self.set_focus(item);
        }
    }

    fn cycle_mode(&mut self, step: usize) {
        let index = Mode::ALL.iter().position(|m| *m == self.form.mode).unwrap_or(0);
        self.form.mode = Mode::ALL[(index + step) % Mode::ALL.len()];
    }

    fn activate(&mut self, item: Item) {
        match item {
            Item::Create => self.form.create(),
            Item::Mount => self.form.mount(),
            Item::Unmount => self.form.unmount(),
            Item::Mode => self.cycle_mode(1),
            _ => self.move_focus(1),
        }
    }

    fn insert(&mut self, typed: &str) {
        let cursor = self.cursor;
        let clean: String = typed.chars().filter(|c| !c.is_control()).collect();
        let Some(text) = self.text(self.focus) else { return };
        let at = text.char_indices().nth(cursor).map_or(text.len(), |(i, _)| i);
        text.insert_str(at, &clean);
        self.cursor += clean.chars().count();
    }

    /// Deletes the character at `index`, if there is one.
    fn delete(&mut self, index: usize) {
        if let Some(text) = self.text(self.focus) {
            if let Some((at, _)) = text.char_indices().nth(index) {
                text.remove(at);
            }
        }
    }

    fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let len = self.text(self.focus).map(|t| t.chars().count());
        match key.code {
            KeyCode::Esc => self.quit = true,
            // AltGr arrives as Ctrl+Alt and types ordinary characters.
            KeyCode::Char('q' | 'c') if ctrl && !alt => self.quit = true,
            KeyCode::Char('q') if len.is_none() => self.quit = true,
            KeyCode::Tab | KeyCode::Down => self.move_focus(1),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(ITEMS.len() - 1),
            KeyCode::Enter => self.activate(self.focus),
            KeyCode::Char(' ') if len.is_none() => self.activate(self.focus),
            KeyCode::Right if self.focus == Item::Mode => self.cycle_mode(1),
            KeyCode::Left if self.focus == Item::Mode => self.cycle_mode(Mode::ALL.len() - 1),
            KeyCode::Right if len.is_none() => self.move_focus(1),
            KeyCode::Left if len.is_none() => self.move_focus(ITEMS.len() - 1),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len.unwrap_or(0)),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len.unwrap_or(0),
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.delete(self.cursor);
            }
            KeyCode::Delete => self.delete(self.cursor),
            KeyCode::Char(c) if ctrl == alt => self.insert(c.encode_utf8(&mut [0; 4])),
            _ => {}
        }
    }

    fn on_click(&mut self, column: u16, row: u16) {
        let hit = self.areas.iter().find(|(_, a)| a.contains(Position::new(column, row)));
        if let Some(&(item, _)) = hit {
            if self.enabled(item) {
                self.set_focus(item);
                if !matches!(item, Item::File | Item::Mountpoint | Item::Size | Item::Password) {
                    self.activate(item);
                }
            }
        }
    }

    fn border(&self, item: Item, color: Color) -> Style {
        if !self.enabled(item) {
            Style::new().fg(DIM)
        } else if self.focus == item {
            Style::new().fg(color).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(GREY)
        }
    }

    fn draw_text(&mut self, frame: &mut Frame, item: Item, title: &str, area: Rect) {
        let style = self.border(item, BLUE);
        let focused = self.focus == item;
        let cursor = self.cursor;
        let text = self.text(item).map(|t| t.clone()).unwrap_or_default();
        let shown = if item == Item::Password { "•".repeat(text.chars().count()) } else { text };

        let width = area.width.saturating_sub(2) as usize;
        let before: String = shown.chars().take(cursor).collect();
        let column = Line::from(before).width();
        let scroll = if focused { column.saturating_sub(width.saturating_sub(1)) } else { 0 };
        let color = if self.enabled(item) { TEXT } else { DIM };
        frame.render_widget(
            Paragraph::new(shown)
                .style(Style::new().fg(color))
                .scroll((0, scroll as u16))
                .block(Block::bordered().title(title.to_string()).border_style(style)),
            area,
        );
        if focused {
            frame.set_cursor_position((area.x + 1 + (column - scroll) as u16, area.y + 1));
        }
        self.areas.push((item, area));
    }

    fn draw_button(&mut self, frame: &mut Frame, item: Item, label: &str, color: Color, area: Rect) {
        let focused = self.focus == item && self.enabled(item);
        let label_style = if !self.enabled(item) {
            Style::new().fg(DIM)
        } else if focused {
            Style::new().fg(BACKGROUND).bg(color).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(color)
        };
        frame.render_widget(
            Paragraph::new(label)
                .centered()
                .style(label_style)
                .block(Block::bordered().border_style(self.border(item, color))),
            area,
        );
        self.areas.push((item, area));
    }

    fn draw(&mut self, frame: &mut Frame) {
        self.areas.clear();
        let screen = frame.area();
        frame.render_widget(Block::new().style(Style::new().bg(BACKGROUND)), screen);

        let width = screen.width.min(78);
        let height = screen.height.min(24);
        let outer = Rect::new(
            (screen.width - width) / 2,
            (screen.height - height) / 2,
            width,
            height,
        );
        let card = Block::bordered()
            .border_type(BorderType::Thick)
            .border_style(Style::new().fg(BLUE))
            .style(Style::new().bg(CARD).fg(TEXT))
            .title(Line::from(" NoCrate TUI (Connected to NoDaemon) ").centered())
            .title_bottom(
                Line::from(" Tab: next | Enter: press | ←/→: change mode | Esc: quit ").centered(),
            );
        let inner = card.inner(outer);
        frame.render_widget(card, outer);

        let [file, mount, storage, password, buttons, status, _] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(4),
            Constraint::Min(0),
        ])
        .areas(inner);
        let [mode, size] =
            Layout::horizontal([Constraint::Percentage(65), Constraint::Percentage(35)])
                .areas(storage);
        let [create, open, lock] = Layout::horizontal([Constraint::Ratio(1, 3); 3]).areas(buttons);

        let mount_title = if cfg!(windows) { "Drive Letter" } else { "Mount Folder" };
        self.draw_text(frame, Item::File, "Container File (.nocrate)", file);
        self.draw_text(frame, Item::Mountpoint, mount_title, mount);
        frame.render_widget(
            Paragraph::new(format!("◀ {} ▶", mode_label(self.form.mode))).block(
                Block::bordered()
                    .title("Storage Mode (for Create New)")
                    .border_style(self.border(Item::Mode, BLUE)),
            ),
            mode,
        );
        self.areas.push((Item::Mode, mode));
        self.draw_text(frame, Item::Size, "Capacity (MB)", size);
        self.draw_text(frame, Item::Password, "Password", password);
        self.draw_button(frame, Item::Create, "Create New", BLUE, create);
        self.draw_button(frame, Item::Mount, "Login & Mount", GREEN, open);
        self.draw_button(frame, Item::Unmount, "Lock & Unmount", RED, lock);

        let color = match self.form.level {
            Level::Info => GREY,
            Level::Busy => BLUE,
            Level::Ok => GREEN,
            Level::Error => RED,
        };
        frame.render_widget(
            Paragraph::new(format!("Status: {}", self.form.status))
                .centered()
                .wrap(Wrap { trim: true })
                .style(Style::new().fg(color))
                .block(Block::bordered().border_type(BorderType::Rounded)),
            status,
        );
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        while !self.quit {
            self.form.poll();
            // A finished action can shorten the text or disable the focused button.
            let len = self.text(self.focus).map_or(0, |t| t.chars().count());
            self.cursor = self.cursor.min(len);
            if !self.form.busy() && !self.enabled(self.focus) {
                self.move_focus(1);
            }
            terminal.draw(|frame| self.draw(frame))?;

            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => self.on_key(key),
                Event::Mouse(m) if m.kind == MouseEventKind::Down(MouseButton::Left) => {
                    self.on_click(m.column, m.row);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn main() -> io::Result<()> {
    let mut terminal = ratatui::init();
    let result = execute!(io::stdout(), EnableMouseCapture)
        .and_then(|()| Tui::new().run(&mut terminal));
    let _ = execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}
