//! `@clack/prompts` 1.9 on `@clack/core` 1.6 as `gmax setup` drives them
//! with stdin and stdout off a TTY: no colors, 80 columns, 20 rows. On a
//! terminal the same frames are drawn in raw mode with its rows, still
//! without colors or spinner frames. The
//! intro, the spinner, log lines, `select`, `confirm`, `cancel` and
//! `outro` print Node's bytes, and a prompt redraws with core's line diff.
//!
//! Keys come from a port of Node's `emitKeys` (`internal/readline/utils`).
//! Stdin is read as libuv reads it, at most 64 KiB at a time, and keys left
//! in a read after a prompt closes are lost, as they are in Node. Each
//! prompt's readline interface is kept only as far as it decides whether
//! Ctrl-D closes it (which pauses stdin): its history, yank and undo are not.

use std::time::Duration;

const ESC: &str = "\x1b";
const ROWS: usize = 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Key {
    pub sequence: String,
    pub name: Option<String>,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

/// A key `emitKeys` emits: `s` (undefined for an escape sequence) and the key.
#[derive(Clone, Debug, PartialEq)]
pub struct Press {
    pub s: Option<String>,
    pub key: Key,
}

fn digit(c: &str) -> bool {
    c.len() == 1 && c.as_bytes()[0].is_ascii_digit()
}

/// `/^(?:(\d\d?)(?:;(\d))?([~^$])|(\d{3}~))$/`: the code suffix and modifier.
fn csi_number(cmd: &str) -> Option<(String, i64)> {
    let b = cmd.as_bytes();
    if b.len() == 4 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b'~' {
        return Some((cmd.to_string(), 0));
    }
    let digits = b.iter().take(2).take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let mut i = digits;
    let mut modifier = 1;
    if b.get(i) == Some(&b';') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        modifier = (b[i + 1] - b'0') as i64;
        i += 2;
    }
    match (b.get(i), b.len() == i + 1) {
        (Some(t @ (b'~' | b'^' | b'$')), true) => Some((format!("{}{}", &cmd[..digits], *t as char), modifier - 1)),
        _ => None,
    }
}

/// `/^((\d;)?(\d))?([A-Za-z])$/`: the letter and modifier.
fn csi_letter(cmd: &str) -> Option<(String, i64)> {
    let b = cmd.as_bytes();
    let letter = |c: u8| c.is_ascii_alphabetic();
    match b {
        [l] if letter(*l) => Some(((*l as char).to_string(), 0)),
        [d, l] if d.is_ascii_digit() && letter(*l) => Some(((*l as char).to_string(), (d - b'0') as i64 - 1)),
        [a, b';', d, l] if a.is_ascii_digit() && d.is_ascii_digit() && letter(*l) => {
            Some(((*l as char).to_string(), (d - b'0') as i64 - 1))
        }
        _ => None,
    }
}

/// `emitKeys`' table from a code to a key name, with the flag some set.
fn code_name(code: &str) -> (&'static str, Option<&'static str>) {
    let n = match code {
        "[P" | "OP" | "[11~" | "[[A" => "f1",
        "[Q" | "OQ" | "[12~" | "[[B" => "f2",
        "[R" | "OR" | "[13~" | "[[C" => "f3",
        "[S" | "OS" | "[14~" | "[[D" => "f4",
        "[200~" => "paste-start",
        "[201~" => "paste-end",
        "[[E" | "[15~" => "f5",
        "[17~" => "f6",
        "[18~" => "f7",
        "[19~" => "f8",
        "[20~" => "f9",
        "[21~" => "f10",
        "[23~" => "f11",
        "[24~" => "f12",
        "[A" | "OA" => "up",
        "[B" | "OB" => "down",
        "[C" | "OC" => "right",
        "[D" | "OD" => "left",
        "[E" | "OE" => "clear",
        "[F" | "OF" | "[4~" | "[8~" => "end",
        "[H" | "OH" | "[1~" | "[7~" => "home",
        "[2~" => "insert",
        "[3~" => "delete",
        "[5~" | "[[5~" => "pageup",
        "[6~" | "[[6~" => "pagedown",
        "[a" => return ("up", Some("shift")),
        "[b" => return ("down", Some("shift")),
        "[c" => return ("right", Some("shift")),
        "[d" => return ("left", Some("shift")),
        "[e" => return ("clear", Some("shift")),
        "[2$" => return ("insert", Some("shift")),
        "[3$" => return ("delete", Some("shift")),
        "[5$" => return ("pageup", Some("shift")),
        "[6$" => return ("pagedown", Some("shift")),
        "[7$" => return ("home", Some("shift")),
        "[8$" => return ("end", Some("shift")),
        "Oa" => return ("up", Some("ctrl")),
        "Ob" => return ("down", Some("ctrl")),
        "Oc" => return ("right", Some("ctrl")),
        "Od" => return ("left", Some("ctrl")),
        "Oe" => return ("clear", Some("ctrl")),
        "[2^" => return ("insert", Some("ctrl")),
        "[3^" => return ("delete", Some("ctrl")),
        "[5^" => return ("pageup", Some("ctrl")),
        "[6^" => return ("pagedown", Some("ctrl")),
        "[7^" => return ("home", Some("ctrl")),
        "[8^" => return ("end", Some("ctrl")),
        "[Z" => return ("tab", Some("shift")),
        _ => "undefined",
    };
    (n, None)
}

/// One pass of `emitKeys`' loop over the characters received since the
/// last key: `None` while the sequence needs more, else whether and what
/// it emits. Each character is one code point; `""` is the escape timeout.
fn parse_key(chars: &[String]) -> Option<Option<Press>> {
    let mut at = 0;
    let mut next = || {
        let c = chars.get(at).cloned();
        at += 1;
        c
    };
    let mut ch = next()?;
    let mut s = ch.clone();
    let mut escaped = false;
    let mut key = Key::default();
    if ch == ESC {
        escaped = true;
        ch = next()?;
        s += &ch;
        if ch == ESC {
            ch = next()?;
            s += &ch;
        }
    }
    if escaped && (ch == "O" || ch == "[") {
        let mut code = ch.clone();
        let mut modifier = 0i64;
        if ch == "O" {
            ch = next()?;
            s += &ch;
            if digit(&ch) {
                modifier = ch.parse::<i64>().unwrap_or(0) - 1;
                ch = next()?;
                s += &ch;
            }
            code += &ch;
        } else {
            ch = next()?;
            s += &ch;
            if ch == "[" {
                code += &ch;
                ch = next()?;
                s += &ch;
            }
            let cmd_start = s.len() - ch.len();
            if digit(&ch) {
                ch = next()?;
                s += &ch;
                if digit(&ch) {
                    ch = next()?;
                    s += &ch;
                    if digit(&ch) {
                        ch = next()?;
                        s += &ch;
                    }
                }
            }
            if ch == ";" {
                ch = next()?;
                s += &ch;
                if digit(&ch) {
                    s += &next()?;
                }
            }
            let cmd = &s[cmd_start..];
            if let Some((c, m)) = csi_number(cmd).or_else(|| csi_letter(cmd)) {
                code += &c;
                modifier = m;
            } else {
                code += cmd;
            }
        }
        key.ctrl = modifier & 4 != 0;
        key.meta = modifier & 10 != 0;
        key.shift = modifier & 1 != 0;
        let (name, flag) = code_name(&code);
        key.name = Some(name.into());
        match flag {
            Some("shift") => key.shift = true,
            Some("ctrl") => key.ctrl = true,
            _ => {}
        }
    } else {
        let named = |n: &str| Some(n.to_string());
        let first = ch.chars().next();
        match ch.as_str() {
            "\r" => (key.name, key.meta) = (named("return"), escaped),
            "\n" => (key.name, key.meta) = (named("enter"), escaped),
            "\t" => (key.name, key.meta) = (named("tab"), escaped),
            "\x08" | "\x7f" => (key.name, key.meta) = (named("backspace"), escaped),
            ESC => (key.name, key.meta) = (named("escape"), escaped),
            " " => (key.name, key.meta) = (named("space"), escaped),
            _ if !escaped && first.is_none_or(|c| c <= '\x1a') => {
                // `String.fromCharCode(code + 96)`; "" gives NaN, so "\0".
                let code = first.map_or(0, |c| c as u32 + 96);
                key.name = Some(char::from_u32(code).unwrap_or('\0').to_string());
                key.ctrl = true;
            }
            _ if first.is_some_and(|c| c.is_ascii_alphanumeric()) => {
                key.name = Some(ch.to_ascii_lowercase());
                key.shift = first.is_some_and(|c| c.is_ascii_uppercase());
                key.meta = escaped;
            }
            _ if escaped => {
                key.name = if ch.is_empty() { named("escape") } else { None };
                key.meta = true;
            }
            _ => {}
        }
    }
    key.sequence = s.clone();
    let emits = !s.is_empty() && (key.name.is_some() || escaped || s.chars().count() == 1);
    Some(emits.then(|| Press { s: if escaped { None } else { Some(s) }, key }))
}

/// A readline interface's line, as far as Ctrl-D needs it.
#[derive(Default)]
pub struct Line {
    chars: Vec<char>,
    cursor: usize,
    pub closed: bool,
    /// Ctrl-Z asked the process to stop itself.
    pub suspend: bool,
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Line {
    /// How many characters before the cursor `/^\s*(?:[^\w\s]+|\w+)?/`
    /// takes from the reversed text.
    fn word_left(&self) -> usize {
        let rev: Vec<char> = self.chars[..self.cursor].iter().rev().copied().collect();
        let mut n = rev.iter().take_while(|c| c.is_whitespace()).count();
        if let Some(&c) = rev.get(n) {
            let same = |x: &char| if word(c) { word(*x) } else { !word(*x) && !x.is_whitespace() };
            n += rev[n..].iter().take_while(|x| same(x)).count();
        }
        n
    }

    /// How many characters after the cursor `/^(?:\s+|[^\w\s]+|\w+)\s*/` takes.
    fn word_right(&self) -> usize {
        let rest = &self.chars[self.cursor..];
        let Some(&c) = rest.first() else { return 0 };
        let class = |x: &char| if x.is_whitespace() { 0 } else if word(*x) { 1 } else { 2 };
        let mut n = rest.iter().take_while(|x| class(x) == class(&c)).count();
        if !c.is_whitespace() {
            n += rest[n..].iter().take_while(|x| x.is_whitespace()).count();
        }
        n
    }

    fn delete(&mut self, from: usize, to: usize) {
        self.chars.drain(from..to);
        self.cursor = from;
    }

    /// `Interface[kTtyWrite](s, key)` for what changes the line.
    pub fn key(&mut self, s: Option<&str>, key: &Key) {
        if self.closed {
            return;
        }
        let name = key.name.as_deref().unwrap_or("");
        let (len, cur) = (self.chars.len(), self.cursor);
        if name == "escape" {
            return;
        }
        if key.ctrl && key.shift {
            match name {
                "backspace" => self.delete(0, cur),
                "delete" => self.chars.truncate(cur),
                _ => {}
            }
        } else if key.ctrl {
            match name {
                "c" => self.closed = true,
                "h" => self.delete(cur.saturating_sub(1), cur),
                "d" if cur == 0 && len == 0 => self.closed = true,
                "d" if cur < len => self.delete(cur, cur + 1),
                "u" => self.delete(0, cur),
                "k" => self.chars.truncate(cur),
                "a" => self.cursor = 0,
                "e" => self.cursor = len,
                "b" => self.cursor = cur.saturating_sub(1),
                "f" => self.cursor = (cur + 1).min(len),
                "z" => self.suspend = true,
                "w" | "backspace" => self.delete(cur - self.word_left(), cur),
                "delete" => {
                    let n = self.word_right();
                    self.chars.drain(cur..cur + n);
                }
                "left" => self.cursor -= self.word_left(),
                "right" => self.cursor += self.word_right(),
                _ => {}
            }
        } else if key.meta {
            match name {
                "b" => self.cursor -= self.word_left(),
                "f" => self.cursor += self.word_right(),
                "d" | "delete" => {
                    let n = self.word_right();
                    self.chars.drain(cur..cur + n);
                }
                "backspace" => self.delete(cur - self.word_left(), cur),
                _ => {}
            }
        } else {
            match name {
                "return" | "enter" => self.delete(0, len),
                "backspace" => self.delete(cur.saturating_sub(1), cur),
                "delete" if cur < len => self.delete(cur, cur + 1),
                "left" => self.cursor = cur.saturating_sub(1),
                "right" => self.cursor = (cur + 1).min(len),
                "home" => self.cursor = 0,
                "end" => self.cursor = len,
                "up" | "down" | "delete" => {}
                _ => {
                    // Text with a line ending submits the line before it.
                    for c in s.unwrap_or("").chars() {
                        if c == '\r' || c == '\n' {
                            self.chars.clear();
                            self.cursor = 0;
                        } else {
                            self.chars.insert(self.cursor, c);
                            self.cursor += 1;
                        }
                    }
                }
            }
        }
    }
}

/// `sisteransi`'s `cursor.move(x, y)`.
fn move_cursor(x: i64, y: i64) -> String {
    let mut r = String::new();
    if x < 0 {
        r += &format!("\x1b[{}D", -x);
    } else if x > 0 {
        r += &format!("\x1b[{x}C");
    }
    if y < 0 {
        r += &format!("\x1b[{}A", -y);
    } else if y > 0 {
        r += &format!("\x1b[{y}B");
    }
    r
}

const HIDE: &str = "\x1b[?25l";
const SHOW: &str = "\x1b[?25h";
const ERASE_DOWN: &str = "\x1b[J";
const ERASE_LINE: &str = "\x1b[2K\x1b[G";

/// The output side: clack's symbols (`isUnicodeSupported()`: `TERM` is not
/// `linux`), the spinner's accessible mode (`ACCESSIBLE`), and the bytes
/// written so far.
pub struct Ui {
    pub out: String,
    unicode: bool,
    accessible: bool,
    live: bool,
    /// The terminal's rows on a TTY, else 20 as clack assumes.
    rows: usize,
}

/// stdout's rows when it is a terminal.
fn terminal_rows() -> Option<usize> {
    // SAFETY: TIOCGWINSZ fills a winsize.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut size) } == 0;
    (ok && size.ws_row > 0).then_some(size.ws_row as usize)
}

/// Stdin in raw mode while a prompt reads keys, as `setRawMode(true)` sets
/// it (libuv's raw mode, output processing kept); restored on drop.
pub struct RawMode(Option<libc::termios>);

impl RawMode {
    pub fn enable() -> RawMode {
        if !crate::cli::out::is_tty(0) {
            return RawMode(None);
        }
        // SAFETY: tcgetattr fills a termios for a terminal fd.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &mut saved) } != 0 {
            return RawMode(None);
        }
        let mut raw = saved;
        raw.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
        raw.c_oflag |= libc::ONLCR;
        raw.c_cflag |= libc::CS8;
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: a termios copied from tcgetattr.
        unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &raw) };
        RawMode(Some(saved))
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(saved) = self.0 {
            // SAFETY: the termios tcgetattr gave.
            unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &saved) };
        }
    }
}

pub enum Sym {
    Active,
    Cancel,
    Submit,
    Bar,
    BarStart,
    BarEnd,
    RadioOn,
    RadioOff,
    Info,
    Warn,
}

impl Ui {
    pub fn new(unicode: bool, accessible: bool, live: bool) -> Ui {
        Ui { out: String::new(), unicode, accessible, live, rows: ROWS }
    }

    /// From the environment, writing to stdout.
    pub fn from_env() -> Ui {
        let accessible = std::env::var("ACCESSIBLE").is_ok_and(|v| !v.is_empty() && v != "0" && v != "false");
        let mut ui = Ui::new(std::env::var("TERM").as_deref() != Ok("linux"), accessible, true);
        ui.rows = terminal_rows().unwrap_or(ROWS);
        ui
    }

    pub fn sym(&self, s: Sym) -> &'static str {
        let (u, a) = match s {
            Sym::Active => ("\u{25C6}", "*"),
            Sym::Cancel => ("\u{25A0}", "x"),
            Sym::Submit => ("\u{25C7}", "o"),
            Sym::Bar => ("\u{2502}", "|"),
            Sym::BarStart => ("\u{250C}", "T"),
            Sym::BarEnd => ("\u{2514}", "\u{2014}"),
            Sym::RadioOn => ("\u{25CF}", ">"),
            Sym::RadioOff => ("\u{25CB}", " "),
            Sym::Info => ("\u{25CF}", "\u{2022}"),
            Sym::Warn => ("\u{25B2}", "!"),
        };
        if self.unicode { u } else { a }
    }

    pub fn write(&mut self, s: &str) {
        self.out += s;
    }

    /// Sends what is held to stdout when live.
    pub fn flush(&mut self) {
        if self.live && !self.out.is_empty() {
            crate::cli::out::stdout(&std::mem::take(&mut self.out));
        }
    }

    pub fn intro(&mut self, title: &str) {
        let s = format!("{}  {title}\n", self.sym(Sym::BarStart));
        self.write(&s);
    }

    fn message(&mut self, symbol: Sym, text: &str) {
        let s = format!("{}\n{}  {text}\n", self.sym(Sym::Bar), self.sym(symbol));
        self.write(&s);
    }

    pub fn info(&mut self, text: &str) {
        self.message(Sym::Info, text);
    }

    pub fn success(&mut self, text: &str) {
        self.message(Sym::Active, text);
    }

    pub fn warn(&mut self, text: &str) {
        self.message(Sym::Warn, text);
    }

    pub fn cancel(&mut self, text: &str) {
        let s = format!("{}  {text}\n\n", self.sym(Sym::BarEnd));
        self.write(&s);
    }

    pub fn outro(&mut self, text: &str) {
        let s = format!("{}\n{}  {text}\n\n", self.sym(Sym::Bar), self.sym(Sym::BarEnd));
        self.write(&s);
    }

    /// `spinner().start(start)`.
    pub fn spinner_start(&mut self, start: &str) {
        let s = if self.accessible { format!("{}\n", start.trim_end_matches('.')) } else { format!("{HIDE}{}\n", self.sym(Sym::Bar)) };
        self.write(&s);
    }

    /// `.stop(done)`; `drew` when a frame was drawn since the start, which
    /// the stop erases.
    pub fn spinner_stop(&mut self, done: &str, drew: bool) {
        let s = if self.accessible {
            format!("{done}\n")
        } else {
            format!("{}{}  {done}\n{SHOW}", if drew { "\x1b[1G\x1b[J" } else { "" }, self.sym(Sym::Submit))
        };
        self.write(&s);
    }

    /// The escape timeout of the readline interface that first asked for
    /// keypress events: the spinner's (500 ms) unless accessible.
    pub fn escape_timeout(&self) -> Duration {
        Duration::from_millis(if self.accessible { 50 } else { 500 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Initial,
    Active,
    Submit,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Submit,
    Cancel,
}

pub enum Kind {
    /// Options as (label, hint) and the cursor.
    Select { options: Vec<(String, String)>, cursor: usize },
    Confirm { value: bool },
}

/// A core `Prompt` as `select` or `confirm` builds it.
pub struct Prompt {
    pub kind: Kind,
    message: String,
    state: State,
    prev: String,
    listening: bool,
    subscribed: bool,
    pub result: Option<Outcome>,
    pub line: Line,
}

impl Prompt {
    /// `select({ message, options, initialValue })`; `initial` is the
    /// index of the option whose value is the initial one.
    pub fn select(message: &str, options: Vec<(String, String)>, initial: Option<usize>) -> Prompt {
        Prompt::new(message, Kind::Select { options, cursor: initial.unwrap_or(0) })
    }

    pub fn confirm(message: &str, initial: bool) -> Prompt {
        Prompt::new(message, Kind::Confirm { value: initial })
    }

    fn new(message: &str, kind: Kind) -> Prompt {
        Prompt {
            kind,
            message: message.into(),
            state: State::Initial,
            prev: String::new(),
            listening: false,
            subscribed: true,
            result: None,
            line: Line::default(),
        }
    }

    fn frame(&self, ui: &Ui) -> String {
        let bar = ui.sym(Sym::Bar);
        let symbol = ui.sym(match self.state {
            State::Initial | State::Active => Sym::Active,
            State::Cancel => Sym::Cancel,
            State::Submit => Sym::Submit,
        });
        let head = format!("{bar}\n{symbol}  {}\n", self.message);
        match &self.kind {
            Kind::Select { options, cursor } => {
                let label = &options[*cursor].0;
                match self.state {
                    State::Submit => format!("{head}{bar}  {label}"),
                    State::Cancel => format!("{head}{bar}  {label}\n{bar}"),
                    _ => {
                        let lines: Vec<String> = options
                            .iter()
                            .enumerate()
                            .map(|(i, (label, hint))| {
                                if i == *cursor {
                                    let hint = if hint.is_empty() { String::new() } else { format!(" ({hint})") };
                                    format!("{} {label}{hint}", ui.sym(Sym::RadioOn))
                                } else {
                                    format!("{} {label}", ui.sym(Sym::RadioOff))
                                }
                            })
                            .collect();
                        format!(
                            "{head}{bar}  {}\n{bar}  \u{2191}/\u{2193} to navigate \u{2022} Enter: confirm\n{}\n",
                            lines.join(&format!("\n{bar}  ")),
                            ui.sym(Sym::BarEnd)
                        )
                    }
                }
            }
            Kind::Confirm { value } => {
                let chosen = if *value { "Yes" } else { "No" };
                match self.state {
                    State::Submit => format!("{head}{bar}  {chosen}"),
                    State::Cancel => format!("{head}{bar}  {chosen}\n{bar}"),
                    _ => {
                        let (on, off) = (ui.sym(Sym::RadioOn), ui.sym(Sym::RadioOff));
                        let (yes, no) = if *value { (on, off) } else { (off, on) };
                        format!("{head}{bar}  {yes} Yes / {no} No\n{}\n", ui.sym(Sym::BarEnd))
                    }
                }
            }
        }
    }

    /// `Prompt.render()`: the first frame whole, then core's line diff.
    fn render(&mut self, ui: &mut Ui) {
        let frame = self.frame(ui);
        if frame == self.prev {
            return;
        }
        if self.state == State::Initial {
            ui.write(HIDE);
            ui.write(&frame);
            self.state = State::Active;
            self.prev = frame;
            return;
        }
        let before: Vec<&str> = self.prev.split('\n').collect();
        let after: Vec<&str> = frame.split('\n').collect();
        let changed: Vec<usize> = (0..before.len().max(after.len())).filter(|&i| before.get(i) != after.get(i)).collect();
        ui.write(&move_cursor(-999, -(before.len() as i64 - 1)));
        let s = after.len().saturating_sub(ui.rows);
        let r = before.len().saturating_sub(ui.rows);
        let Some(&first) = changed.iter().find(|&&i| i >= s) else {
            self.prev = frame;
            return;
        };
        if changed.len() == 1 {
            ui.write(&move_cursor(0, first as i64 - r as i64));
            ui.write(ERASE_LINE);
            ui.write(after[first]);
            ui.write(&move_cursor(0, after.len() as i64 - first as i64 - 1));
        } else {
            let from = if s < r {
                s
            } else {
                ui.write(&move_cursor(0, (first as i64 - r as i64).max(0)));
                first
            };
            ui.write(ERASE_DOWN);
            ui.write(&after[from..].join("\n"));
        }
        self.prev = frame;
    }

    /// `prompt()` up to waiting for keys.
    pub fn start(&mut self, ui: &mut Ui) {
        self.listening = true;
        self.render(ui);
    }

    fn cursor_event(&mut self, action: &str) {
        if !self.subscribed {
            return;
        }
        match &mut self.kind {
            Kind::Select { options, cursor } => {
                let n = options.len() as i64;
                let step = match action {
                    "left" | "up" => -1,
                    "down" | "right" => 1,
                    _ => return,
                };
                let t = *cursor as i64 + step;
                *cursor = if t < 0 { (n - 1).max(0) as usize } else if t > n - 1 { 0 } else { t as usize };
            }
            Kind::Confirm { value } => *value = !*value,
        }
    }

    fn close(&mut self, ui: &mut Ui) {
        self.listening = false;
        ui.write("\n");
        self.line.closed = true;
        if self.subscribed {
            match self.state {
                State::Submit => self.result = Some(Outcome::Submit),
                State::Cancel => self.result = Some(Outcome::Cancel),
                _ => {}
            }
            if self.result.is_some() {
                ui.write(SHOW);
            }
            self.subscribed = false;
        }
    }

    /// `Prompt.onKeypress(char, key)` for a prompt that does not track text.
    pub fn on_keypress(&mut self, ui: &mut Ui, s: Option<&str>, key: &Key) {
        if !self.listening {
            return;
        }
        let name = key.name.as_deref();
        if let Some(n) = name {
            let alias = match n {
                "k" => Some("up"),
                "j" => Some("down"),
                "h" => Some("left"),
                "l" => Some("right"),
                "escape" => Some("cancel"),
                _ => None,
            };
            if let Some(a) = alias {
                self.cursor_event(a);
            }
            if ["up", "down", "left", "right", "space", "enter", "cancel"].contains(&n) {
                self.cursor_event(n);
            }
        }
        if let Some(t) = s {
            let lower = t.to_lowercase();
            if (lower == "y" || lower == "n") && self.subscribed && matches!(self.kind, Kind::Confirm { .. }) {
                ui.write(&move_cursor(0, -1));
                self.kind = Kind::Confirm { value: lower == "y" };
                self.state = State::Submit;
                self.close(ui);
            }
        }
        if name == Some("return") {
            self.state = State::Submit;
        }
        if s == Some("\x03") || name == Some("escape") || key.sequence == "\x03" {
            self.state = State::Cancel;
        }
        self.render(ui);
        if matches!(self.state, State::Submit | State::Cancel) {
            self.close(ui);
        }
    }

    pub fn value(&self) -> usize {
        match self.kind {
            Kind::Select { cursor, .. } => cursor,
            Kind::Confirm { value } => value as usize,
        }
    }
}

/// What a wait for stdin gave.
pub enum Read {
    Data(Vec<u8>),
    Eof,
    Timeout,
}

/// Stdin: `read(wait)` returns the next chunk, or `Timeout` once `wait`
/// passes with none.
pub trait Source {
    fn read(&mut self, wait: Option<Duration>) -> Read;
}

/// The keypress decoder on stdin, shared by every prompt of the run:
/// UTF-8 split across reads, the escape sequence in progress, the pending
/// escape timeout, and whether stdin has ended.
#[derive(Default)]
pub struct Keys {
    utf8: Vec<u8>,
    pending: Vec<String>,
    escape_pending: bool,
    ended: bool,
}

impl Keys {
    fn feed(&mut self, ch: String, prompt: &mut Prompt, ui: &mut Ui) {
        self.pending.push(ch);
        if let Some(press) = parse_key(&self.pending) {
            self.pending.clear();
            if let Some(Press { s, key }) = press
                && prompt.listening
            {
                prompt.line.key(s.as_deref(), &key);
                prompt.on_keypress(ui, s.as_deref(), &key);
            }
        }
    }

    fn chunk(&mut self, bytes: &[u8], prompt: &mut Prompt, ui: &mut Ui) {
        self.utf8.extend_from_slice(bytes);
        let mut text = String::new();
        let mut rest: &[u8] = &std::mem::take(&mut self.utf8);
        loop {
            match std::str::from_utf8(rest) {
                Ok(t) => {
                    text += t;
                    break;
                }
                Err(e) => {
                    text += std::str::from_utf8(&rest[..e.valid_up_to()]).unwrap_or_default();
                    match e.error_len() {
                        Some(n) => {
                            text.push('\u{FFFD}');
                            rest = &rest[e.valid_up_to() + n..];
                        }
                        None => {
                            self.utf8 = rest[e.valid_up_to()..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        if text.is_empty() {
            return;
        }
        self.escape_pending = false;
        for c in text.chars() {
            self.feed(c.to_string(), prompt, ui);
        }
        self.escape_pending = text.ends_with('\x1b');
    }

    /// Runs `prompt` until it closes: `Some` with how, or `None` when
    /// Node's event loop would drain first (stdin ended or paused), which
    /// ends the process with exit code 0.
    pub fn ask(&mut self, prompt: &mut Prompt, ui: &mut Ui, src: &mut impl Source) -> Option<Outcome> {
        prompt.start(ui);
        loop {
            ui.flush();
            if let Some(r) = prompt.result {
                return Some(r);
            }
            if prompt.line.suspend {
                prompt.line.suspend = false;
                // SAFETY: the process stops itself as Node's readline does.
                unsafe { libc::raise(libc::SIGTSTP) };
                prompt.line.closed = true;
            }
            let paused = prompt.line.closed || self.ended;
            if self.escape_pending {
                let wait = ui.escape_timeout();
                let read = if paused {
                    std::thread::sleep(wait);
                    Read::Timeout
                } else {
                    src.read(Some(wait))
                };
                match read {
                    Read::Timeout => {
                        self.escape_pending = false;
                        self.feed(String::new(), prompt, ui);
                    }
                    Read::Data(b) => self.chunk(&b, prompt, ui),
                    Read::Eof => self.ended = true,
                }
                continue;
            }
            if paused {
                return None;
            }
            match src.read(None) {
                Read::Data(b) => self.chunk(&b, prompt, ui),
                Read::Eof | Read::Timeout => self.ended = true,
            }
        }
    }
}

/// Stdin as libuv reads it: up to 64 KiB per read.
pub struct Stdin;

impl Source for Stdin {
    fn read(&mut self, wait: Option<Duration>) -> Read {
        if let Some(w) = wait {
            let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd.
            let n = unsafe { libc::poll(&mut fd, 1, w.as_millis() as i32) };
            if n == 0 {
                return Read::Timeout;
            }
        }
        let mut buf = vec![0u8; 65536];
        loop {
            // SAFETY: reads into a buffer of its length.
            let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                buf.truncate(n as usize);
                return Read::Data(buf);
            }
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Read::Eof;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Chunks(Vec<Option<&'static [u8]>>);

    impl Source for Chunks {
        fn read(&mut self, wait: Option<Duration>) -> Read {
            if self.0.is_empty() {
                return Read::Eof;
            }
            match self.0.remove(0) {
                Some(b) => Read::Data(b.to_vec()),
                None if wait.is_some() => Read::Timeout,
                None => self.read(wait),
            }
        }
    }

    fn keys(input: &str) -> Vec<Press> {
        let mut out = vec![];
        let mut pending = vec![];
        for c in input.chars() {
            pending.push(c.to_string());
            if let Some(p) = parse_key(&pending) {
                pending.clear();
                out.extend(p);
            }
        }
        out
    }

    fn names(input: &str) -> Vec<String> {
        keys(input).iter().map(|p| p.key.name.clone().unwrap_or_default()).collect()
    }

    #[test]
    fn parses_keys_as_emit_keys_does() {
        assert_eq!(names("\x1b[A\x1b[B\x1bOC\x1b[1;5D"), ["up", "down", "right", "left"]);
        assert!(keys("\x1b[1;5D")[0].key.ctrl);
        assert_eq!(names("\r\n\t \x7f\x03Ab"), ["return", "enter", "tab", "space", "backspace", "c", "a", "b"]);
        assert!(keys("A")[0].key.shift);
        assert_eq!(keys("\x1b[A")[0].s, None);
        assert_eq!(names("\x1b[200~\x1b[3~\x1b[Z\x1b[9q"), ["paste-start", "delete", "tab", "undefined"]);
        // An escape is incomplete until more arrives or the timeout feeds "".
        assert_eq!(parse_key(&["\x1b".into()]), None);
        let esc = parse_key(&["\x1b".into(), String::new()]).unwrap().unwrap();
        assert_eq!(esc.key.name.as_deref(), Some("escape"));
        assert_eq!(parse_key(&[String::new()]), Some(None));
        assert_eq!(names("."), [""]);
        assert_eq!(keys(".")[0].s.as_deref(), Some("."));
    }

    fn run(input: Vec<Option<&'static [u8]>>, prompts: &mut [Prompt]) -> (String, Vec<Option<Outcome>>) {
        let mut ui = Ui::new(true, false, false);
        let mut k = Keys::default();
        let mut src = Chunks(input);
        let mut got = vec![];
        for p in prompts.iter_mut() {
            let r = k.ask(p, &mut ui, &mut src);
            got.push(r);
            if r.is_none() {
                break;
            }
        }
        (ui.out, got)
    }

    fn tiers() -> Prompt {
        Prompt::select(
            "Model size",
            vec![("small".into(), "recommended".into()), ("standard".into(), "32GB".into())],
            None,
        )
    }

    #[test]
    fn redraws_with_the_line_diff_and_drops_keys_after_a_close() {
        let (out, got) = run(vec![Some(b"\x1b[B\ry")], &mut [tiers(), Prompt::confirm("Install?", true)]);
        assert_eq!(got, [Some(Outcome::Submit), None]);
        let expected = concat!(
            "\x1b[?25l\u{2502}\n\u{25C6}  Model size\n\u{2502}  \u{25CF} small (recommended)\n\u{2502}  \u{25CB} standard\n",
            "\u{2502}  \u{2191}/\u{2193} to navigate \u{2022} Enter: confirm\n\u{2514}\n",
            "\x1b[999D\x1b[6A\x1b[2B\x1b[J\u{2502}  \u{25CB} small\n\u{2502}  \u{25CF} standard (32GB)\n",
            "\u{2502}  \u{2191}/\u{2193} to navigate \u{2022} Enter: confirm\n\u{2514}\n",
            "\x1b[999D\x1b[6A\x1b[1B\x1b[J\u{25C7}  Model size\n\u{2502}  standard\n\x1b[?25h",
            "\x1b[?25l\u{2502}\n\u{25C6}  Install?\n\u{2502}  \u{25CF} Yes / \u{25CB} No\n\u{2514}\n",
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn confirm_by_letter_closes_twice() {
        let (out, got) = run(vec![Some(b"n")], &mut [Prompt::confirm("Install?", true)]);
        assert_eq!(got, [Some(Outcome::Submit)]);
        assert!(out.ends_with("\u{2514}\n\x1b[1A\n\x1b[?25h\x1b[999D\x1b[4A\x1b[1B\x1b[J\u{25C7}  Install?\n\u{2502}  No\n"));
    }

    #[test]
    fn ctrl_d_on_an_empty_line_pauses_stdin_after_the_read() {
        let (_, got) = run(vec![Some(b"\x04"), Some(b"\r")], &mut [tiers()]);
        assert_eq!(got, [None]);
        let (_, got) = run(vec![Some(b"x\x04"), Some(b"\r")], &mut [tiers()]);
        assert_eq!(got, [Some(Outcome::Submit)]);
        let (_, got) = run(vec![Some(b"\x04\r")], &mut [tiers()]);
        assert_eq!(got, [Some(Outcome::Submit)]);
    }

    #[test]
    fn a_trailing_escape_cancels_after_its_timeout_unless_more_arrives() {
        let (out, got) = run(vec![Some(b"\x1b"), None], &mut [tiers()]);
        assert_eq!(got, [Some(Outcome::Cancel)]);
        assert!(out.ends_with("\u{25A0}  Model size\n\u{2502}  small\n\u{2502}\n\x1b[?25h"));
        let (_, got) = run(vec![Some(b"\x1b"), Some(b"[B\r")], &mut [tiers()]);
        assert_eq!(got, [Some(Outcome::Submit)]);
        // The timeout still fires after the end of input.
        let (_, got) = run(vec![Some(b"\x1b")], &mut [tiers()]);
        assert_eq!(got, [Some(Outcome::Cancel)]);
    }

    #[test]
    fn line_words() {
        let mut l = Line::default();
        for c in "ab cd".chars() {
            l.key(Some(&c.to_string()), &Key { name: Some(c.to_string()), ..Key::default() });
        }
        assert_eq!(l.word_left(), 2);
        l.key(None, &Key { name: Some("w".into()), ctrl: true, ..Key::default() });
        assert_eq!(l.chars.iter().collect::<String>(), "ab ");
        l.key(None, &Key { name: Some("u".into()), ctrl: true, ..Key::default() });
        l.key(None, &Key { name: Some("d".into()), ctrl: true, ..Key::default() });
        assert!(l.closed);
    }
}
