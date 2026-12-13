//! Interactive companion to the JSON agent commands. Only the event loop owns
//! the terminal; drop restores mouse, cursor and screen state on every exit.
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    execute, queue,
    style::{Color, Print, ResetColor, SetBackgroundColor, SetForegroundColor},
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use unicode_width::UnicodeWidthChar;
use vm_core::{BookFormat, BookSummary, Chapter, Loc};
use vm_store::{Command, Event as Reply, Store};

const BASE: Color = Color::Rgb {
    r: 20,
    g: 27,
    b: 32,
};
const TEXT: Color = Color::Rgb {
    r: 224,
    g: 229,
    b: 225,
};
const GREEN: Color = Color::Rgb {
    r: 119,
    g: 221,
    b: 189,
};
const MUTED: Color = Color::Rgb {
    r: 158,
    g: 179,
    b: 185,
};
const SELECTED: Color = Color::Rgb {
    r: 39,
    g: 74,
    b: 71,
};
const MENU: [&str; 5] = ["继续阅读", "返回书架", "刷新书架", "操作帮助", "退出终端"];

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            ResetColor,
            Show,
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn fit(s: &str, width: usize) -> String {
    let text = clean(s);
    let mut result = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let len = ch.width().unwrap_or(0);
        if used + len > width {
            break;
        }
        result.push(ch);
        used += len;
    }
    result.push_str(&" ".repeat(width.saturating_sub(used)));
    result
}

struct Reading {
    book: BookSummary,
    index: u32,
    chapter: Chapter,
    lines: Vec<(Loc, String)>,
    top: usize,
}

impl Reading {
    fn wrap(&mut self, width: usize, loc: Loc) {
        self.lines.clear();
        let width = width.max(2);
        for (para, text) in self.chapter.paragraphs.iter().enumerate() {
            let mut current = Loc {
                chapter: self.index,
                para: para as u32,
                off: 0,
            };
            let mut line = String::new();
            let mut used = 0;
            for (off, ch) in clean(text).chars().enumerate() {
                let n = ch.width().unwrap_or(0);
                if used + n > width {
                    self.lines.push((current, std::mem::take(&mut line)));
                    current.off = off as u32;
                    used = 0;
                }
                used += n;
                line.push(ch);
            }
            self.lines.push((current, line));
        }
        self.top = self
            .lines
            .partition_point(|(at, _)| *at <= loc)
            .saturating_sub(1);
    }
    fn position(&self) -> Loc {
        self.lines.get(self.top).map_or(
            Loc {
                chapter: self.index,
                ..Default::default()
            },
            |l| l.0,
        )
    }
}

#[derive(Default)]
struct View {
    books: Vec<BookSummary>,
    selected: usize,
    offset: u32,
    more: bool,
    reading: Option<Reading>,
    menu: Option<usize>,
    help: bool,
    status: String,
    width: usize,
    height: usize,
    waiting: bool,
    dirty: bool,
    startup: Option<(PathBuf, u64)>,
    confirm: bool,
    imported: Option<String>,
    exit: bool,
}

impl View {
    fn rows(&self) -> usize {
        self.height.saturating_sub(7).max(1)
    }
    fn start(&self) -> usize {
        self.selected / self.rows() * self.rows()
    }
    fn resize(&mut self, w: u16, h: u16) {
        self.width = usize::from(w);
        self.height = usize::from(h);
        if let Some(reading) = &mut self.reading {
            reading.wrap(self.width.saturating_sub(6), reading.position());
        }
    }
    fn load(&mut self, cmd: Command, store: &Store) {
        if self.waiting {
            return;
        }
        match store.send(cmd) {
            Ok(()) => {
                self.waiting = true;
                self.status = "正在读取…".into();
            }
            Err(e) => self.status = e.to_string(),
        }
    }
    fn save(&mut self, store: &Store) {
        if !self.dirty {
            return;
        }
        if let Some(reading) = &self.reading {
            let loc = reading.position();
            if let Err(error) = store.send(Command::SaveProgress {
                book_id: reading.book.id.clone(),
                loc,
            }) {
                self.status = error.to_string();
                return;
            }
            if let Some(book) = self
                .books
                .get_mut(self.selected)
                .filter(|b| b.id == reading.book.id)
            {
                book.progress = Some(loc);
            }
        }
        self.dirty = false;
    }
    fn reply(&mut self, reply: Reply, store: &Store) {
        if !matches!(
            reply,
            Reply::ProgressSaved { .. } | Reply::ImportProgress(_)
        ) {
            self.waiting = false;
            self.status.clear();
        }
        match reply {
            Reply::Ready => {
                if let Some((_, bytes)) = &self.startup {
                    if *bytes >= crate::LARGE_TXT_CONFIRM {
                        self.confirm = true;
                    } else {
                        self.import(store);
                    }
                } else {
                    self.load(Command::ListBooks { offset: 0 }, store);
                }
            }
            Reply::ImportProgress(percent) => self.status = format!("正在分段保存 · {percent}%"),
            Reply::BookInserted { book, .. } => {
                self.imported = Some(book.id);
                self.load(Command::ListBooks { offset: 0 }, store);
            }
            Reply::Books {
                offset,
                books,
                has_more,
            } => {
                self.offset = offset;
                self.selected = 0;
                self.books = books;
                self.more = has_more;
                if let Some(book_id) = self.imported.take() {
                    self.selected = self.books.iter().position(|b| b.id == book_id).unwrap_or(0);
                    self.load(Command::OpenBook { book_id }, store);
                }
            }
            Reply::BookOpened {
                book,
                chapter_index,
                chapter,
                ..
            } => {
                let loc = book.progress.unwrap_or_default();
                let mut reading = Reading {
                    book,
                    index: chapter_index,
                    chapter,
                    lines: vec![],
                    top: 0,
                };
                reading.wrap(self.width.saturating_sub(6), loc);
                self.reading = Some(reading);
            }
            Reply::ChapterRead {
                chapter_index,
                chapter,
                book_id,
            } => {
                if let Some(reading) = self.reading.as_mut().filter(|r| r.book.id == book_id) {
                    reading.chapter = chapter;
                    reading.index = chapter_index;
                    reading.wrap(self.width.saturating_sub(6), Loc::default());
                    self.dirty = true;
                }
            }
            Reply::Error { message, .. } => self.status = message,
            _ => {}
        }
    }

    fn import(&mut self, store: &Store) {
        if let Some((path, _)) = self.startup.take() {
            self.load(Command::ImportTxt { path }, store);
        }
    }

    fn input(&mut self, action: KeyCode, store: &Store) {
        use KeyCode::*;
        if self.confirm {
            match action {
                Enter | Char('y' | 'Y') => {
                    self.confirm = false;
                    self.import(store);
                }
                Esc | Char('n' | 'N') => {
                    self.confirm = false;
                    self.startup = None;
                    self.load(Command::ListBooks { offset: 0 }, store);
                }
                Char('q' | 'Q') => self.exit = true,
                _ => {}
            }
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        if action == Esc {
            self.menu = if self.menu.is_some() { None } else { Some(0) };
            return;
        }
        if let Some(index) = self.menu {
            match action {
                Down | Right => self.menu = Some((index + 1) % MENU.len()),
                Up | Left => self.menu = Some((index + MENU.len() - 1) % MENU.len()),
                Enter | Char(' ') => {
                    self.menu = None;
                    if matches!(index, 1 | 2 | 4) {
                        self.save(store);
                    }
                    match index {
                        1 => self.reading = None,
                        2 => {
                            self.reading = None;
                            self.load(Command::ListBooks { offset: 0 }, store);
                        }
                        3 => self.help = true,
                        4 => self.exit = true,
                        _ => {}
                    }
                }
                _ => {}
            }
            return;
        }
        if matches!(action, Char('q' | 'Q')) {
            self.save(store);
            self.exit = true;
            return;
        }
        if self.waiting {
            return;
        }
        let rows = self.rows();
        if let Some(read) = &mut self.reading {
            let bottom = read.lines.len().saturating_sub(rows);
            let previous = read.top;
            match action {
                Up => read.top = read.top.saturating_sub(1),
                Down => read.top = (read.top + 1).min(bottom),
                PageUp => read.top = read.top.saturating_sub(rows),
                PageDown | Char(' ') => read.top = (read.top + rows).min(bottom),
                Home => read.top = 0,
                End => read.top = bottom,
                Left | Right => {
                    if let Some(chapter) = read
                        .index
                        .checked_add_signed(if action == Left { -1 } else { 1 })
                        .filter(|n| *n < read.book.chapter_count)
                    {
                        let book_id = read.book.id.clone();
                        self.load(Command::ReadChapter { book_id, chapter }, store);
                    }
                    return;
                }
                Backspace => {
                    self.save(store);
                    self.reading = None;
                    return;
                }
                _ => {}
            }
            self.dirty |= read.top != previous;
        } else {
            let end = self.books.len().saturating_sub(1);
            match action {
                Up => self.selected = self.selected.saturating_sub(1),
                Down => self.selected = (self.selected + 1).min(end),
                PageUp => self.selected = self.selected.saturating_sub(rows),
                PageDown => self.selected = (self.selected + rows).min(end),
                Home => self.selected = 0,
                End => self.selected = end,
                Left if self.offset > 0 => self.load(
                    Command::ListBooks {
                        offset: self.offset.saturating_sub(60),
                    },
                    store,
                ),
                Right if self.more => self.load(
                    Command::ListBooks {
                        offset: self.offset + self.books.len() as u32,
                    },
                    store,
                ),
                Enter | Char(' ') => {
                    if let Some(book) = self.books.get(self.selected) {
                        if book.format == BookFormat::Cbz {
                            self.status = "漫画请在图形阅读器中打开".into();
                        } else {
                            self.load(
                                Command::OpenBook {
                                    book_id: book.id.clone(),
                                },
                                store,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn click(&mut self, row: usize, column: usize, store: &Store) {
        if self.confirm {
            let x = self.width.saturating_sub(42) / 2;
            if row == self.height / 2 + 1 && (x..x + 42).contains(&column) {
                self.input(
                    if column < x + 21 {
                        KeyCode::Enter
                    } else {
                        KeyCode::Esc
                    },
                    store,
                );
            }
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        if self.menu.is_some() {
            let y = self.height.saturating_sub(MENU.len()) / 2;
            let x = self.width.saturating_sub(30) / 2;
            if (y..y + MENU.len()).contains(&row) && (x..x + 30).contains(&column) {
                self.menu = Some(row - y);
                self.input(KeyCode::Enter, store);
            } else {
                self.menu = None;
            }
        } else if row < 2 || row >= self.height.saturating_sub(2) {
            self.menu = Some(0);
        } else if self.reading.is_some() {
            self.input(
                if column < self.width / 2 {
                    KeyCode::PageUp
                } else {
                    KeyCode::PageDown
                },
                store,
            );
        } else if (4..4 + self.rows()).contains(&row) {
            let choice = self.start() + row - 4;
            if choice < self.books.len() {
                self.selected = choice;
                self.input(KeyCode::Enter, store);
            }
        }
    }

    fn draw(&self, out: &mut impl Write) -> io::Result<()> {
        let (w, h) = (self.width, self.height);
        queue!(out, SetBackgroundColor(BASE), Clear(ClearType::All))?;
        if w < 32 || h < 10 {
            queue!(out, MoveTo(0, 0), Print("请放大终端 · Q 退出"))?;
            return out.flush();
        }
        let mut line = |x: usize,
                        y: usize,
                        text: &str,
                        width: usize,
                        fg: Color,
                        bg: Color|
         -> io::Result<()> {
            queue!(
                out,
                MoveTo(x as u16, y as u16),
                SetForegroundColor(fg),
                SetBackgroundColor(bg),
                Print(fit(text, width.min(w - x)))
            )
        };
        line(2, 1, " ◈  Velmira   /   阅读终端", w - 4, GREEN, BASE)?;
        line(w - 13, 1, " Esc 菜单 ", 10, TEXT, SELECTED)?;
        let hint = if let Some(reading) = &self.reading {
            let label = format!(
                "{}  /  {}    {} / {}",
                reading.book.title,
                reading.chapter.title,
                reading.index + 1,
                reading.book.chapter_count
            );
            line(3, 3, &label, w - 6, GREEN, BASE)?;
            for (i, (_, text)) in reading
                .lines
                .iter()
                .skip(reading.top)
                .take(self.rows())
                .enumerate()
            {
                line(3, i + 4, text, w - 6, TEXT, BASE)?;
            }
            "↑↓ 滚动   ←→ 换章   PgUp/PgDn 翻页   退格 书架"
        } else {
            line(
                3,
                3,
                &format!("我的书架   ·   第 {} 页", self.offset / 60 + 1),
                w - 6,
                MUTED,
                BASE,
            )?;
            if self.books.is_empty() && !self.waiting && !self.confirm {
                line(
                    3,
                    5,
                    "书架为空。请先在 Velmira 导入一本书。",
                    w - 6,
                    TEXT,
                    BASE,
                )?;
            }
            for (i, book) in self
                .books
                .iter()
                .enumerate()
                .skip(self.start())
                .take(self.rows())
            {
                let selected = i == self.selected;
                let badge = book.progress.map_or("未读".to_owned(), |at| {
                    format!("{}/{}", at.chapter + 1, book.chapter_count)
                });
                let row = format!(
                    " {}  {}  {}  {}",
                    if selected { "›" } else { " " },
                    fit(&book.format.as_str().to_uppercase(), 4),
                    fit(&book.title, w - 27),
                    badge
                );
                line(
                    2,
                    4 + i - self.start(),
                    &row,
                    w - 4,
                    if selected { GREEN } else { TEXT },
                    if selected { SELECTED } else { BASE },
                )?;
            }
            "↑↓ 选择   ←→ 换页   Enter 阅读   Esc 菜单"
        };
        line(
            2,
            h - 2,
            if self.status.is_empty() {
                hint
            } else {
                &self.status
            },
            w - 4,
            MUTED,
            BASE,
        )?;
        if let Some(selected) = self.menu {
            let x = (w - 30) / 2;
            let y = (h - MENU.len()) / 2;
            for (i, item) in MENU.iter().enumerate() {
                let label = format!("   {}  {item}", if i == selected { "›" } else { " " });
                line(
                    x,
                    y + i,
                    &label,
                    30,
                    TEXT,
                    if i == selected {
                        SELECTED
                    } else {
                        Color::DarkGrey
                    },
                )?;
            }
        }
        if self.help {
            for (i, text) in [
                "  操作帮助",
                "  方向键选择或切换章节",
                "  点击书名打开，滚轮滚动",
                "  左右半屏点击可翻页",
                "  按任意键返回",
            ]
            .iter()
            .enumerate()
            {
                line((w - 30) / 2, (h - 5) / 2 + i, text, 30, TEXT, SELECTED)?;
            }
        }
        if let Some((_, bytes)) = self.startup.as_ref().filter(|_| self.confirm) {
            let x = w.saturating_sub(42) / 2;
            let y = h / 2;
            let title = format!(" 大文件 · {:.1} MiB", *bytes as f64 / 1048576.0);
            line(x, y - 1, &title, 42, GREEN, SELECTED)?;
            line(x, y, " 将先保存到书库，再分段加载。", 42, TEXT, SELECTED)?;
            line(x, y + 1, "   继续  Enter", 21, BASE, GREEN)?;
            line(x + 21, y + 1, "  取消  Esc", 21, TEXT, Color::DarkGrey)?;
        }
        out.flush()
    }
}

pub fn launch(data: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let message = "无法启动系统终端，可在终端中使用 velmira-native --cli";
    #[cfg(target_os = "linux")]
    {
        for (terminal, flag) in [
            ("x-terminal-emulator", "-e"),
            ("gnome-terminal", "--"),
            ("konsole", "-e"),
            ("xterm", "-e"),
        ] {
            if std::process::Command::new(terminal)
                .arg(flag)
                .arg(&exe)
                .arg("--data-dir")
                .arg(data)
                .arg("--cli")
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
        Err(message.to_owned())
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        // Terminal opens executable .command files. Quote actual path bytes
        // rather than relying on shell parsing of a display string.
        let quote = |path: &Path| {
            let mut s = vec![b'\''];
            for byte in path.as_os_str().as_bytes() {
                if *byte == b'\'' {
                    s.extend_from_slice(b"'\\''");
                } else {
                    s.push(*byte);
                }
            }
            s.push(b'\'');
            s
        };
        let launch = || -> io::Result<()> {
            let mut script = tempfile::Builder::new()
                .prefix("Velmira-")
                .suffix(".command")
                .tempfile_in(data)?;
            script
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o700))?;
            script.write_all(b"#!/bin/sh\nrm -f \"$0\"\nexec ")?;
            script.write_all(&quote(&exe))?;
            script.write_all(b" --data-dir ")?;
            script.write_all(&quote(data))?;
            script.write_all(b" --cli\n")?;
            let (_, path) = script.keep().map_err(|e| e.error)?;
            if let Err(error) = std::process::Command::new("open")
                .args(["-a", "Terminal"])
                .arg(&path)
                .spawn()
            {
                let _ = std::fs::remove_file(path);
                return Err(error);
            }
            Ok(())
        };
        launch().map_err(|_| message.to_owned())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        std::process::Command::new(exe)
            .arg("--data-dir")
            .arg(data)
            .arg("--cli")
            .spawn()
            .map_err(|_| message.to_owned())?;
        Ok(())
    }
}

pub fn run(data: &Path, path: Option<PathBuf>) -> Result<(), String> {
    crate::pairing_cli::attach_console();
    #[cfg(windows)]
    if !io::stdin().is_terminal() && !io::stdout().is_terminal() {
        // A release binary launched by the settings page has no parent console.
        unsafe {
            windows_sys::Win32::System::Console::AllocConsole();
        }
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("交互模式需要终端。脚本请使用 agent 命令。".into());
    }
    let startup = if let Some(path) = path {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
            || !path.is_file()
        {
            return Err("终端导入需要可读取的 TXT 文件。".into());
        }
        let size = path.metadata().map_err(|e| e.to_string())?.len();
        Some((path, size))
    } else {
        None
    };
    let store = Store::spawn(data.join("velmira.db"), || {}).map_err(|e| e.to_string())?;
    session(store, startup).map_err(|e| e.to_string())
}

fn session(store: Store, startup: Option<(PathBuf, u64)>) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, EnableMouseCapture, Hide)?;
    let mut view = View {
        waiting: true,
        startup,
        ..Default::default()
    };
    let (w, h) = terminal::size()?;
    view.resize(w, h);
    let mut redraw = true;
    while !view.exit {
        while let Ok(reply) = store.events().try_recv() {
            view.reply(reply, &store);
            redraw = true;
        }
        if redraw {
            view.draw(&mut out)?;
            redraw = false;
        }
        if !event::poll(Duration::from_millis(90))? {
            view.save(&store);
            continue;
        }
        redraw = true;
        match event::read()? {
            Event::Resize(w, h) => view.resize(w, h),
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    view.exit = true;
                } else {
                    view.input(key.code, &store);
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    view.click(mouse.row as usize, mouse.column as usize, &store)
                }
                MouseEventKind::ScrollUp => view.input(KeyCode::Up, &store),
                MouseEventKind::ScrollDown => view.input(KeyCode::Down, &store),
                _ => redraw = false,
            },
            _ => {}
        }
    }
    view.save(&store);
    // A FIFO read after the last save is a completion barrier before exit.
    if store.send(Command::ListBooks { offset: 0 }).is_ok() {
        while let Ok(reply) = store.events().recv_timeout(Duration::from_secs(3)) {
            if matches!(reply, Reply::Books { .. } | Reply::Error { .. }) {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;
    #[test]
    fn layouts_and_mouse_menu_navigation() {
        assert_eq!(fit("青山\n界", 5).width(), 5);
        assert!(!fit("A\u{1b}[2J", 6).contains('\u{1b}'));
        let temp = tempfile::tempdir().unwrap();
        let store = Store::spawn(temp.path().join("library.db"), || {}).unwrap();
        let mut view = View::default();
        view.resize(80, 24);
        view.input(KeyCode::Esc, &store);
        view.input(KeyCode::Left, &store);
        assert_eq!(view.menu, Some(4));
        view.input(KeyCode::Right, &store);
        assert_eq!(view.menu, Some(0));
        view.click((24 - MENU.len()) / 2 + 3, 40, &store);
        assert!(view.help);
        view.input(KeyCode::Down, &store);
        assert!(!view.help);
        let mut buf = Vec::new();
        view.draw(&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf).contains("Velmira"));
    }
}
