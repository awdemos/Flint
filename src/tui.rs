use crossterm::{
    cursor::{self, MoveToColumn},
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    style::{Color, ResetColor, SetForegroundColor},
    terminal::{self, Clear, ClearType},
    ExecutableCommand, QueueableCommand,
};
use std::io::{self, Write};

/// A line of rendered output (may contain ANSI codes).
pub type Line = String;

/// A component that can render itself.
pub trait Component: Send {
    fn render(&mut self, width: u16) -> Vec<Line>;
    fn handle_input(&mut self, _key: KeyEvent) -> Option<InputAction> {
        None
    }
    fn is_active(&self) -> bool {
        false
    }
    fn set_active(&mut self, _active: bool) {}
}

/// Actions the TUI should take in response to input.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum InputAction {
    Submit(String),
    Quit,
    Cancel,
}

/// A container that stacks components vertically.
pub struct Container {
    pub children: Vec<Box<dyn Component>>,
}

impl Container {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
        }
    }
    pub fn add(&mut self, child: Box<dyn Component>) {
        self.children.push(child);
    }
}

impl Component for Container {
    fn render(&mut self, width: u16) -> Vec<Line> {
        let mut lines = Vec::new();
        for child in &mut self.children {
            lines.extend(child.render(width));
        }
        lines
    }
    fn handle_input(&mut self, key: KeyEvent) -> Option<InputAction> {
        for child in self.children.iter_mut().rev() {
            if child.is_active() {
                return child.handle_input(key);
            }
        }
        None
    }
}

/// The main TUI with differential rendering.
pub struct Tui {
    backbuffer: Vec<Line>,
    container: Container,
    width: u16,
    height: u16,
}

impl Tui {
    pub fn new() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut stdout = io::stdout();
        stdout.execute(cursor::Hide)?;
        // Clear screen and scrollback, then move to home
        stdout.queue(cursor::MoveTo(0, 0))?;
        stdout.queue(Clear(ClearType::All))?;
        stdout.flush()?;
        let (cols, rows) = terminal::size()?;
        let width = cols.max(20);
        let height = rows.max(5);
        Ok(Self {
            backbuffer: Vec::new(),
            container: Container::new(),
            width,
            height,
        })
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = width.max(20);
        self.height = height.max(5);
        // Force full redraw on resize
        self.backbuffer.clear();
    }

    pub fn container_mut(&mut self) -> &mut Container {
        &mut self.container
    }

    /// Render and perform full redraw.
    pub fn draw(&mut self) -> io::Result<()> {
        let width = self.width.max(20);
        let new_lines = self.container.render(width);
        let stdout = &mut io::stdout();

        stdout.queue(cursor::Hide)?;
        stdout.queue(cursor::MoveTo(0, 0))?;
        stdout.queue(Clear(ClearType::All))?;

        for (i, line) in new_lines.iter().enumerate() {
            stdout.write_all(line.as_bytes())?;
            if i + 1 < new_lines.len() {
                stdout.write_all(b"\r\n")?;
            }
        }

        self.position_cursor(stdout, &new_lines)?;
        stdout.flush()?;

        self.backbuffer = new_lines;
        Ok(())
    }

    fn position_cursor(&self, stdout: &mut io::Stdout, lines: &[Line]) -> io::Result<()> {
        if let Some(last_line) = lines.last() {
            let plain = strip_ansi_escapes::strip_str(last_line);
            let len = unicode_width::UnicodeWidthStr::width(&*plain).min(self.width as usize);
            stdout.queue(MoveToColumn(len as u16))?;
        }
        stdout.queue(cursor::Show)?;
        Ok(())
    }

    pub fn poll_event(&self) -> io::Result<Option<Event>> {
        if event::poll(std::time::Duration::from_millis(50))? {
            Ok(Some(event::read()?))
        } else {
            Ok(None)
        }
    }

    pub fn shutdown(&mut self) -> io::Result<()> {
        let mut stdout = io::stdout();
        stdout.execute(cursor::Show)?;
        terminal::disable_raw_mode()?;
        Ok(())
    }
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// A simple text editor component.
#[derive(Clone)]
pub struct Editor {
    pub prompt: String,
    pub buffer: String,
    pub cursor: usize,
    pub active: bool,
    pub multiline: bool,
    history: Vec<String>,
    history_index: Option<usize>,
}

impl Editor {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            buffer: String::new(),
            cursor: 0,
            active: true,
            multiline: false,
            history: Vec::new(),
            history_index: None,
        }
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
        self.history_index = None;
    }

    fn wrap_lines(&self, width: u16) -> Vec<Line> {
        let prefix = format!("{} ", self.prompt);
        let text = format!("{}{}", prefix, self.buffer);
        let prefix_plain = strip_ansi_escapes::strip_str(&prefix);
        let prefix_width = unicode_width::UnicodeWidthStr::width(&*prefix_plain);
        let avail = width.saturating_sub(2) as usize;

        let mut lines = Vec::new();
        let mut current = String::new();
        let mut current_width = 0usize;
        for ch in text.chars() {
            let ch_width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if current_width + ch_width > avail && ch != '\n' && current_width > 0 {
                lines.push(current.clone());
                current.clear();
                // indent continuation
                for _ in 0..prefix_width.min(avail) {
                    current.push(' ');
                }
                current_width = prefix_width.min(avail);
            }
            if ch == '\n' {
                lines.push(current.clone());
                current.clear();
                for _ in 0..prefix_width.min(avail) {
                    current.push(' ');
                }
                current_width = prefix_width.min(avail);
            } else {
                current.push(ch);
                current_width += ch_width;
            }
        }
        if !current.is_empty() || lines.is_empty() {
            lines.push(current);
        }
        lines
    }
}

impl Component for Editor {
    fn render(&mut self, width: u16) -> Vec<Line> {
        let mut lines = self.wrap_lines(width);
        // Highlight active state
        if self.active && !lines.is_empty() {
            let last = lines.len() - 1;
            lines[last].push_str("\x1b[0m");
        }
        lines
    }

    fn handle_input(&mut self, key: KeyEvent) -> Option<InputAction> {
        match key.code {
            KeyCode::Enter => {
                if key.modifiers.contains(KeyModifiers::ALT)
                    || key.modifiers.contains(KeyModifiers::SHIFT)
                    || self.multiline
                {
                    self.buffer.insert(self.cursor, '\n');
                    self.cursor += 1;
                    return None;
                }
                let text = std::mem::take(&mut self.buffer);
                self.cursor = 0;
                if !text.is_empty() {
                    self.history.push(text.clone());
                }
                self.history_index = None;
                return Some(InputAction::Submit(text));
            }
            KeyCode::Char(c) => {
                self.buffer.insert(self.cursor, c);
                self.cursor += 1;
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.buffer.remove(self.cursor);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.buffer.len() {
                    self.buffer.remove(self.cursor);
                }
            }
            KeyCode::Left => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                }
            }
            KeyCode::Right => {
                if self.cursor < self.buffer.len() {
                    self.cursor += 1;
                }
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.buffer.len(),
            KeyCode::Up => {
                if self.history.is_empty() {
                    return None;
                }
                let idx = match self.history_index {
                    Some(i) if i > 0 => i - 1,
                    Some(_) => 0,
                    None => self.history.len() - 1,
                };
                self.history_index = Some(idx);
                self.buffer = self.history[idx].clone();
                self.cursor = self.buffer.len();
            }
            KeyCode::Down => {
                if let Some(idx) = self.history_index {
                    if idx + 1 < self.history.len() {
                        self.history_index = Some(idx + 1);
                        self.buffer = self.history[idx + 1].clone();
                        self.cursor = self.buffer.len();
                    } else {
                        self.history_index = None;
                        self.buffer.clear();
                        self.cursor = 0;
                    }
                }
            }
            KeyCode::Esc => return Some(InputAction::Cancel),
            KeyCode::Tab => {
                // Simple autocomplete placeholder: insert 4 spaces
                self.buffer.insert_str(self.cursor, "    ");
                self.cursor += 4;
            }
            _ => {}
        }
        None
    }

    fn is_active(&self) -> bool {
        self.active
    }
    fn set_active(&mut self, active: bool) {
        self.active = active;
    }
}

/// A message component (user or assistant).
pub struct MessageComponent {
    pub role: String,
    pub content: String,
    cached_lines: Option<Vec<Line>>,
}

impl MessageComponent {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            cached_lines: None,
        }
    }
    #[allow(dead_code)]
    pub fn append(&mut self, text: &str) {
        self.content.push_str(text);
        self.cached_lines = None;
    }
}

impl Component for MessageComponent {
    fn render(&mut self, width: u16) -> Vec<Line> {
        if let Some(ref lines) = self.cached_lines {
            return lines.clone();
        }
        let avail = width.saturating_sub(4) as usize;
        let prefix = match self.role.as_str() {
            "user" => format!("{}> ", SetForegroundColor(Color::Cyan)),
            "assistant" => format!("{}◆ ", SetForegroundColor(Color::Green)),
            "tool" => format!("{}  ", SetForegroundColor(Color::DarkGrey)),
            _ => "  ".to_string(),
        };
        let prefix_plain = strip_ansi_escapes::strip_str(&prefix);
        let prefix_width = unicode_width::UnicodeWidthStr::width(&*prefix_plain);
        let reset = format!("{ResetColor}");

        let mut lines = Vec::new();
        for para in self.content.split('\n') {
            let mut current = prefix.clone();
            let mut current_width = prefix_width;

            for word in para.split(' ') {
                let word_width = unicode_width::UnicodeWidthStr::width(word);

                if word.is_empty() {
                    if current_width + 1 <= avail + prefix_width {
                        current.push(' ');
                        current_width += 1;
                    }
                    continue;
                }

                if current_width > prefix_width
                    && current_width + 1 + word_width > avail + prefix_width
                {
                    current.push_str(&reset);
                    lines.push(current);
                    current = prefix.clone();
                    current_width = prefix_width;
                }

                if current_width > prefix_width {
                    current.push(' ');
                    current_width += 1;
                }

                if word_width > avail {
                    for ch in word.chars() {
                        let ch_width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                        if current_width + ch_width > avail + prefix_width
                            && current_width > prefix_width
                        {
                            current.push_str(&reset);
                            lines.push(current);
                            current = prefix.clone();
                            current_width = prefix_width;
                        }
                        current.push(ch);
                        current_width += ch_width;
                    }
                } else {
                    current.push_str(word);
                    current_width += word_width;
                }
            }

            if current_width > prefix_width {
                current.push_str(&reset);
                lines.push(current);
            } else {
                lines.push(prefix.clone() + &reset);
            }
        }
        if lines.is_empty() {
            lines.push(prefix + &reset);
        }
        self.cached_lines = Some(lines.clone());
        lines
    }
}

/// A simple spinner/status component.
pub struct StatusComponent {
    pub text: String,
}

impl Component for StatusComponent {
    fn render(&mut self, _width: u16) -> Vec<Line> {
        vec![format!("{}…", self.text)]
    }
}
