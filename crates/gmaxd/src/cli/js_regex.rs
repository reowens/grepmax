//! `new RegExp(source, "i")` as Node reads it (no `u` flag, so Annex B's
//! grammar and UTF-16 code units), translated to a fancy-regex that means
//! the same. The search filters (`--name`, MCP `name_pattern`) build their
//! regex this way, and where JavaScript throws, they skip the filter.
//!
//! The translation keeps JavaScript's meaning rather than fancy-regex's:
//! every character set is written out as code points, so `\w`, `\d`, `\s`,
//! `\b` and `.` are JavaScript's sets; text is matched as UTF-16 code units
//! (a surrogate stands as a code point of plane 15, `unit_char`); case is
//! folded with JavaScript's `Canonicalize` (`canon`), not Unicode's case
//! folding; and a backreference to a group that has not matched matches the
//! empty string. With no `(?-i:` group, the text itself is canonicalized, so
//! backreferences compare case-insensitively as JavaScript's do.
//!
//! What fancy-regex cannot express is refused with a reason: a
//! backreference to a group inside a repeated part (JavaScript clears it on
//! each repetition), a backreference inside a lookbehind (JavaScript matches
//! it right to left), a case-insensitive backreference in a pattern that
//! also turns case-insensitivity off, and what fancy-regex cannot compile,
//! such as a lookbehind of no fixed length.

use std::collections::HashMap;
use std::sync::OnceLock;

/// A compiled `new RegExp(source, "i")`.
#[derive(Debug)]
pub struct JsRegex {
    re: fancy_regex::Regex,
    fold: bool,
}

impl JsRegex {
    /// `regex.test(text)`; a match that exceeds fancy-regex's backtracking
    /// limit counts as no match.
    pub fn is_match(&self, text: &str) -> bool {
        let units: String = text.encode_utf16().map(|u| unit_char(if self.fold { canon(u) } else { u })).collect();
        self.re.is_match(&units).unwrap_or(false)
    }
}

/// `new RegExp(source, "i")`: `Ok(None)` where JavaScript throws, `Err` with
/// the reason where fancy-regex cannot say the same.
pub fn new_regexp_i(source: &str) -> Result<Option<JsRegex>, String> {
    let src: Vec<u16> = source.encode_utf16().collect();
    let scan = prescan(&src);
    let mut p = Parser { src: &src, pos: 0, scan, groups: vec![], named: vec![], path: vec![], disjunctions: 0, backrefs: vec![], behind: 0, case_off: false };
    let flags = Flags { i: true, m: false, s: false };
    let Ok(body) = p.disjunction(flags) else { return Ok(None) };
    if p.pos < src.len() {
        return Ok(None); // an unmatched `)`
    }
    for b in &p.backrefs {
        if b.behind {
            return Err("a backreference inside a lookbehind, which JavaScript matches right to left".into());
        }
        if b.targets.iter().any(|&n| p.groups[n - 1].repeated) {
            return Err("a backreference to a group inside a repeated part, which JavaScript clears on each repetition".into());
        }
        if p.case_off && b.ignore_case && !b.targets.is_empty() {
            return Err("a case-insensitive backreference in a pattern that also turns case-insensitivity off".into());
        }
    }
    match fancy_regex::Regex::new(&body) {
        Ok(re) => Ok(Some(JsRegex { re, fold: !p.case_off })),
        Err(e) => Err(format!("what fancy-regex cannot compile ({e})")),
    }
}

/// JavaScript's `Canonicalize(rer, ch)` without the `u` flag: the unit's
/// uppercase when that is 1 code unit and does not turn a non-ASCII unit
/// into an ASCII one, else the unit.
fn canon(u: u16) -> u16 {
    canon_table()[u as usize]
}

fn canon_table() -> &'static [u16] {
    static TABLE: OnceLock<Vec<u16>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=0xFFFFu32)
            .map(|u| {
                let Some(ch) = char::from_u32(u) else { return u as u16 };
                let mut up = ch.to_uppercase();
                match (up.next(), up.next()) {
                    (Some(c), None) if (c as u32) <= 0xFFFF && !(u >= 128 && (c as u32) < 128) => c as u32 as u16,
                    _ => u as u16,
                }
            })
            .collect()
    })
}

/// The units that canonicalize alike, for each canonical unit shared by
/// more than 1.
fn canon_classes() -> &'static HashMap<u16, Vec<u16>> {
    static CLASSES: OnceLock<HashMap<u16, Vec<u16>>> = OnceLock::new();
    CLASSES.get_or_init(|| {
        let mut all: HashMap<u16, Vec<u16>> = HashMap::new();
        for (u, &c) in canon_table().iter().enumerate() {
            all.entry(c).or_default().push(u as u16);
        }
        all.retain(|_, v| v.len() > 1);
        all
    })
}

/// A UTF-16 unit as the code point that stands for it: itself, or for a
/// surrogate, a code point of plane 15 that no UTF-16 text can hold
/// unpaired.
fn unit_char(u: u16) -> char {
    let cp = if (0xD800..=0xDFFF).contains(&u) { 0xF0000 + (u as u32 - 0xD800) } else { u as u32 };
    char::from_u32(cp).unwrap_or('\u{FFFD}')
}

/// A set of UTF-16 units.
#[derive(Clone)]
struct Set(Vec<u64>);

impl Set {
    fn empty() -> Set {
        Set(vec![0; 1024])
    }
    fn of(ranges: &[(u16, u16)]) -> Set {
        let mut s = Set::empty();
        for &(lo, hi) in ranges {
            s.add_range(lo, hi);
        }
        s
    }
    fn add(&mut self, u: u16) {
        self.0[u as usize >> 6] |= 1 << (u & 63);
    }
    fn add_range(&mut self, lo: u16, hi: u16) {
        for u in lo..=hi {
            self.add(u);
        }
    }
    fn has(&self, u: u16) -> bool {
        self.0[u as usize >> 6] & (1 << (u & 63)) != 0
    }
    fn union(&mut self, other: &Set) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
    }
    fn invert(mut self) -> Set {
        for w in &mut self.0 {
            *w = !*w;
        }
        self
    }
    /// Every unit whose canonical form is that of a member.
    fn case_closed(&self) -> Set {
        let table = canon_table();
        let mut canons = Set::empty();
        for u in 0..=0xFFFF {
            if self.has(u) {
                canons.add(table[u as usize]);
            }
        }
        let mut out = Set::empty();
        for u in 0..=0xFFFF {
            if canons.has(table[u as usize]) {
                out.add(u);
            }
        }
        out
    }
    fn ranges(&self) -> Vec<(u16, u16)> {
        let mut out: Vec<(u16, u16)> = vec![];
        for u in 0..=0xFFFFu16 {
            if self.0[u as usize >> 6] == 0 {
                continue;
            }
            if self.has(u) {
                match out.last_mut() {
                    Some(r) if r.1 + 1 == u => r.1 = u,
                    _ => out.push((u, u)),
                }
            }
        }
        out
    }
}

/// A set as a fancy-regex class of the code points that stand for its units.
fn emit_set(set: &Set) -> String {
    let mut pieces = vec![];
    for (lo, hi) in set.ranges() {
        // The surrogates move as a block, so a range is cut at its edges.
        for (a, b) in [(0, 0xD7FF), (0xD800, 0xDFFF), (0xE000, 0xFFFF)] {
            let (l, h) = (lo.max(a), hi.min(b));
            if l <= h {
                pieces.push((unit_char(l), unit_char(h)));
            }
        }
    }
    match pieces.as_slice() {
        // An empty class, which fancy-regex, unlike `(?!)`, lets a quantifier take.
        [] => "[^\\x{0}-\\x{10FFFF}]".into(),
        [(l, h)] if l == h => hex(*l),
        _ => {
            let body: String = pieces.iter().map(|&(l, h)| if l == h { hex(l) } else { format!("{}-{}", hex(l), hex(h)) }).collect();
            format!("[{body}]")
        }
    }
}

fn hex(c: char) -> String {
    format!("\\x{{{:X}}}", c as u32)
}

const WORD: &[(u16, u16)] = &[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)];
const DIGIT: &[(u16, u16)] = &[(0x30, 0x39)];
const LINE_TERMINATORS: &[(u16, u16)] = &[(0x0A, 0x0A), (0x0D, 0x0D), (0x2028, 0x2029)];
/// `WhiteSpace` and `LineTerminator`.
const SPACE: &[(u16, u16)] = &[
    (0x09, 0x0D),
    (0x20, 0x20),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
    (0xFEFF, 0xFEFF),
];

/// `\d`, `\D`, `\s`, `\S`, `\w`, `\W`.
fn class_escape(c: u16) -> Option<Set> {
    let (ranges, negated) = match c as u8 {
        b'd' => (DIGIT, false),
        b'D' => (DIGIT, true),
        b's' => (SPACE, false),
        b'S' => (SPACE, true),
        b'w' => (WORD, false),
        b'W' => (WORD, true),
        _ => return None,
    };
    let s = Set::of(ranges);
    Some(if negated { s.invert() } else { s })
}

/// What a first pass over the whole pattern tells the parser, as
/// `CountLeftCapturingParensWithin` and the named-group check do: the
/// number of capturing groups and each one's name.
struct Scan {
    names: Vec<Option<String>>,
    any_named: bool,
}

fn prescan(src: &[u16]) -> Scan {
    let (mut names, mut any_named, mut class, mut i) = (vec![], false, false, 0);
    while i < src.len() {
        match src[i] {
            0x5C => i += 1,
            0x5D if class => class = false,
            _ if class => {}
            0x5B => class = true,
            0x28 if src.get(i + 1) == Some(&0x3F) => {
                if src.get(i + 2) == Some(&0x3C) && !matches!(src.get(i + 3), Some(0x3D | 0x21)) {
                    any_named = true;
                    names.push(group_name(src, i + 3).ok().map(|(name, _)| name));
                }
            }
            0x28 => names.push(None),
            _ => {}
        }
        i += 1;
    }
    Scan { names, any_named }
}

/// A `RegExpIdentifierName` from `at` up to and past its `>`.
fn group_name(src: &[u16], mut at: usize) -> Result<(String, usize), ()> {
    let hex = |s: &[u16]| -> Option<u32> { String::from_utf16(s).ok().and_then(|t| if t.chars().all(|c| c.is_ascii_hexdigit()) { u32::from_str_radix(&t, 16).ok() } else { None }) };
    let mut name = String::new();
    loop {
        let unit = *src.get(at).ok_or(())?;
        if unit == 0x3E {
            break;
        }
        let (cp, next) = if unit == 0x5C {
            if src.get(at + 1) != Some(&0x75) {
                return Err(());
            }
            if src.get(at + 2) == Some(&0x7B) {
                let close = src[at + 3..].iter().position(|&u| u == 0x7D).ok_or(())? + at + 3;
                let v = if close > at + 3 { hex(&src[at + 3..close]).ok_or(())? } else { return Err(()) };
                (v, close + 1)
            } else {
                let lead = hex(src.get(at + 2..at + 6).ok_or(())?).ok_or(())?;
                let trail = (src.get(at + 6..at + 8) == Some(&[0x5C, 0x75][..])).then(|| src.get(at + 8..at + 12).and_then(hex)).flatten();
                match trail {
                    Some(t) if (0xD800..0xDC00).contains(&lead) && (0xDC00..0xE000).contains(&t) => (0x10000 + ((lead - 0xD800) << 10) + (t - 0xDC00), at + 12),
                    _ => (lead, at + 6),
                }
            }
        } else {
            match src.get(at + 1) {
                Some(&t) if (0xD800..0xDC00).contains(&unit) && (0xDC00..0xE000).contains(&t) => (0x10000 + ((unit as u32 - 0xD800) << 10) + (t as u32 - 0xDC00), at + 2),
                _ => (unit as u32, at + 1),
            }
        };
        let c = char::from_u32(cp).ok_or(())?;
        let ok = if name.is_empty() { id_start(c) } else { id_continue(c) };
        if !ok {
            return Err(());
        }
        name.push(c);
        at = next;
    }
    if name.is_empty() { Err(()) } else { Ok((name, at + 1)) }
}

/// `ID_Start`, `$` or `_`, as Node 26's V8 reads them. unicode-ident holds
/// `XID_Start`, which leaves out the few characters whose NFKC form is not
/// an identifier, and Unicode 17's additions, which V8 does not have yet.
fn id_start(c: char) -> bool {
    c == '$' || c == '_' || ((unicode_ident::is_xid_start(c) || NOT_XID_START.contains(&c)) && !in_v8_gap(c))
}

/// `ID_Continue`, `$`, ZWNJ or ZWJ, as for `id_start`.
fn id_continue(c: char) -> bool {
    c == '$' || c == '\u{200C}' || c == '\u{200D}' || ((unicode_ident::is_xid_continue(c) || NOT_XID_CONTINUE.contains(&c)) && !in_v8_gap(c))
}

fn in_v8_gap(c: char) -> bool {
    NOT_IN_V8.iter().any(|&(lo, hi)| (lo..=hi).contains(&(c as u32)))
}

/// Characters unicode-ident 1.0.27 reads as identifier characters that
/// Node 26's V8 does not (Unicode 17 additions).
const NOT_IN_V8: &[(u32, u32)] = &[
    (0x558, 0x558), (0x58B, 0x58C), (0x5C8, 0x5C9), (0xB53, 0xB54), (0x1ADE, 0x1ADF),
    (0x1AEC, 0x1AF0), (0x208F, 0x208F), (0x209D, 0x209F), (0xA7DD, 0xA7DD), (0xA7E2, 0xA7E2),
    (0xAB6C, 0xAB6D), (0x107BB, 0x107BF), (0x10ECB, 0x10ECF), (0x10ED9, 0x10EEE),
    (0x10EF0, 0x10EF9), (0x11B0A, 0x11B0A), (0x11DF0, 0x11DF0), (0x11DF1, 0x11DF1),
    (0x1246F, 0x1246F), (0x12475, 0x1247F), (0x12550, 0x12686), (0x18CD6, 0x18CDA),
    (0x18D1F, 0x18D20), (0x18E00, 0x19191), (0x191A0, 0x191D2), (0x1B123, 0x1B128),
    (0x1B168, 0x1B168), (0x1D127, 0x1D128), (0x1D250, 0x1D252), (0x1D25B, 0x1D25C),
    (0x1D25F, 0x1D25F), (0x1D280, 0x1D281), (0x1D6A6, 0x1D6A6), (0x1DF1F, 0x1DF24),
    (0x1DF2B, 0x1DF81), (0x1DF90, 0x1DF96), (0x1DFCD, 0x1DFFF), (0x2B81E, 0x2B81E),
    (0x3D000, 0x3FC3F),
];

const NOT_XID_START: &[char] = &['\u{37A}', '\u{E33}', '\u{EB3}', '\u{309B}', '\u{309C}', '\u{FC5E}', '\u{FC5F}', '\u{FC60}', '\u{FC61}', '\u{FC62}', '\u{FC63}', '\u{FDFA}', '\u{FDFB}', '\u{FE70}', '\u{FE72}', '\u{FE74}', '\u{FE76}', '\u{FE78}', '\u{FE7A}', '\u{FE7C}', '\u{FE7E}', '\u{FF9E}', '\u{FF9F}'];
const NOT_XID_CONTINUE: &[char] = &['\u{37A}', '\u{309B}', '\u{309C}', '\u{FC5E}', '\u{FC5F}', '\u{FC60}', '\u{FC61}', '\u{FC62}', '\u{FC63}', '\u{FDFA}', '\u{FDFB}', '\u{FE70}', '\u{FE72}', '\u{FE74}', '\u{FE76}', '\u{FE78}', '\u{FE7A}', '\u{FE7C}', '\u{FE7E}'];

#[derive(Clone, Copy)]
struct Flags {
    i: bool,
    m: bool,
    s: bool,
}

struct Group {
    closed: bool,
    repeated: bool,
}

struct Backref {
    targets: Vec<usize>,
    ignore_case: bool,
    behind: bool,
}

/// JavaScript throws.
struct Throw;

struct Parser<'a> {
    src: &'a [u16],
    pos: usize,
    scan: Scan,
    groups: Vec<Group>,
    /// Each named group's name, number and the alternatives it sits in.
    named: Vec<(String, Vec<(usize, usize)>)>,
    path: Vec<(usize, usize)>,
    disjunctions: usize,
    backrefs: Vec<Backref>,
    behind: usize,
    case_off: bool,
}

/// An ASCII test on a UTF-16 unit.
fn ascii(c: u16, test: fn(&u8) -> bool) -> bool {
    c < 0x80 && test(&(c as u8))
}

const fn u(c: char) -> u16 {
    c as u16
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.src.get(self.pos).copied()
    }
    fn at(&self, off: usize) -> Option<u16> {
        self.src.get(self.pos + off).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(u(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn disjunction(&mut self, flags: Flags) -> Result<String, Throw> {
        let id = self.disjunctions;
        self.disjunctions += 1;
        let mut alts = vec![];
        loop {
            self.path.push((id, alts.len()));
            let alt = self.alternative(flags);
            self.path.pop();
            alts.push(alt?);
            if !self.eat('|') {
                return Ok(alts.join("|"));
            }
        }
    }

    fn alternative(&mut self, flags: Flags) -> Result<String, Throw> {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == u('|') || c == u(')') {
                break;
            }
            out.push_str(&self.term(flags)?);
        }
        Ok(out)
    }

    fn term(&mut self, flags: Flags) -> Result<String, Throw> {
        let c = self.peek().ok_or(Throw)?;
        let lt = || emit_set(&Set::of(LINE_TERMINATORS));
        let word = || emit_set(&Set::of(WORD));
        // Assertions no quantifier may follow.
        match c {
            0x5E => {
                self.pos += 1;
                return Ok(if flags.m { format!("(?:^|(?<={}))", lt()) } else { "^".into() });
            }
            0x24 => {
                self.pos += 1;
                return Ok(if flags.m { format!("(?:$|(?={}))", lt()) } else { "$".into() });
            }
            0x5C if self.at(1) == Some(u('b')) => {
                self.pos += 2;
                let word = word();
                return Ok(format!("(?:(?<={word})(?!{word})|(?<!{word})(?={word}))"));
            }
            0x5C if self.at(1) == Some(u('B')) => {
                self.pos += 2;
                let word = word();
                return Ok(format!("(?:(?<={word})(?={word})|(?<!{word})(?!{word}))"));
            }
            0x28 if self.at(1) == Some(u('?')) && self.at(2) == Some(u('<')) && matches!(self.at(3), Some(0x3D | 0x21)) => {
                let negative = self.at(3) == Some(u('!'));
                self.pos += 4;
                self.behind += 1;
                let body = self.disjunction(flags);
                self.behind -= 1;
                let body = body?;
                if !self.eat(')') {
                    return Err(Throw);
                }
                return Ok(format!("(?<{}{body})", if negative { '!' } else { '=' }));
            }
            _ => {}
        }
        let groups_before = self.groups.len();
        let (atom, lookahead) = self.atom(flags)?;
        let Some((min, max, lazy)) = self.quantifier()? else { return Ok(atom) };
        if lookahead {
            // Each repetition of a lookahead matches the empty string, so past
            // its minimum none is kept; below it, 1 stands for all.
            return Ok(if min == 0 { format!("(?:(?!){atom}|)") } else { atom });
        }
        if max.is_none_or(|m| m > 1) {
            for g in &mut self.groups[groups_before..] {
                g.repeated = true;
            }
        }
        let count = match max {
            Some(m) if m == min => format!("{{{min}}}"),
            Some(m) => format!("{{{min},{m}}}"),
            None => format!("{{{min},}}"),
        };
        // fancy-regex repeats no empty group or bare assertion, which
        // JavaScript does; a unit repeated 0 times makes any group repeatable.
        let pad = if atom.is_empty() || atom.starts_with("(?:") { "\\x{0}{0}" } else { "" };
        Ok(format!("(?:{atom}{pad}){count}{}", if lazy { "?" } else { "" }))
    }

    /// `*`, `+`, `?` or a braced count, then `?` for lazy, with V8's counts:
    /// a number past `i32::MAX` is `i32::MAX`, and a maximum of `i32::MAX` is
    /// no maximum.
    fn quantifier(&mut self) -> Result<Option<(u32, Option<u32>, bool)>, Throw> {
        let (min, max) = match self.peek() {
            Some(0x2A) => (0, None),
            Some(0x2B) => (1, None),
            Some(0x3F) => (0, Some(1)),
            Some(0x7B) => match braced(self.src, self.pos) {
                Some((min, max, end)) => {
                    self.pos = end - 1;
                    (min, max)
                }
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        self.pos += 1;
        let lazy = self.eat('?');
        if max.is_some_and(|m| m < min) {
            return Err(Throw);
        }
        Ok(Some((min, max.filter(|&m| m != i32::MAX as u32), lazy)))
    }

    /// An atom, and whether it is a lookahead.
    fn atom(&mut self, flags: Flags) -> Result<(String, bool), Throw> {
        let c = self.peek().ok_or(Throw)?;
        match c {
            0x2A | 0x2B | 0x3F => Err(Throw),
            0x7B if braced(self.src, self.pos).is_some() => Err(Throw),
            0x2E => {
                self.pos += 1;
                let set = if flags.s { Set::empty().invert() } else { Set::of(LINE_TERMINATORS).invert() };
                Ok((emit_set(&set), false))
            }
            0x5B => {
                self.pos += 1;
                Ok((self.class(flags)?, false))
            }
            0x28 => self.group(flags),
            0x5C => {
                self.pos += 1;
                Ok((self.atom_escape(flags)?, false))
            }
            _ => {
                self.pos += 1;
                Ok((literal(c, flags), false))
            }
        }
    }

    fn group(&mut self, flags: Flags) -> Result<(String, bool), Throw> {
        self.pos += 1;
        if !self.eat('?') {
            return self.capture(flags, None);
        }
        let (open, lookahead, inner) = match self.peek() {
            Some(0x3D) => ("(?=", true, flags),
            Some(0x21) => ("(?!", true, flags),
            Some(0x3A) => ("(?:", false, flags),
            Some(0x3C) => {
                let (name, end) = group_name(self.src, self.pos + 1).map_err(|_| Throw)?;
                self.pos = end;
                return self.capture(flags, Some(name));
            }
            _ => {
                let inner = self.modifiers(flags)?;
                self.pos -= 1;
                ("(?:", false, inner)
            }
        };
        self.pos += 1;
        let body = self.disjunction(inner)?;
        if !self.eat(')') {
            return Err(Throw);
        }
        Ok((format!("{open}{body})"), lookahead))
    }

    /// `(?ims-ims:`: the flags it adds and removes, each at most once.
    fn modifiers(&mut self, mut flags: Flags) -> Result<Flags, Throw> {
        let mut seen = vec![];
        let mut removing = false;
        loop {
            let c = self.peek().ok_or(Throw)?;
            self.pos += 1;
            match c as u8 {
                b':' if c < 0x80 => break,
                b'-' if c < 0x80 && !removing => removing = true,
                b'i' | b'm' | b's' if c < 0x80 && !seen.contains(&c) => {
                    seen.push(c);
                    match c as u8 {
                        b'i' => flags.i = !removing,
                        b'm' => flags.m = !removing,
                        _ => flags.s = !removing,
                    }
                    if removing && c == u('i') {
                        self.case_off = true;
                    }
                }
                _ => return Err(Throw),
            }
        }
        // `(?-:` adds and removes nothing.
        if removing && seen.is_empty() {
            return Err(Throw);
        }
        Ok(flags)
    }

    fn capture(&mut self, flags: Flags, name: Option<String>) -> Result<(String, bool), Throw> {
        self.groups.push(Group { closed: false, repeated: false });
        let index = self.groups.len();
        if let Some(name) = name {
            // A name may repeat only where the 2 groups sit in different
            // alternatives of 1 disjunction.
            let clash = self.named.iter().any(|(n, path)| *n == name && !path.iter().any(|(d, a)| self.path.iter().any(|(d2, a2)| d == d2 && a != a2)));
            if clash {
                return Err(Throw);
            }
            self.named.push((name, self.path.clone()));
        }
        let body = self.disjunction(flags)?;
        if !self.eat(')') {
            return Err(Throw);
        }
        self.groups[index - 1].closed = true;
        Ok((format!("({body})"), false))
    }

    /// After `\` outside a class.
    fn atom_escape(&mut self, flags: Flags) -> Result<String, Throw> {
        let c = self.peek().ok_or(Throw)?;
        if (u('1')..=u('9')).contains(&c) {
            let start = self.pos;
            let mut n: u64 = 0;
            while let Some(d) = self.peek().filter(|&d| ascii(d, u8::is_ascii_digit)) {
                n = (n * 10 + (d - u('0')) as u64).min(u32::MAX as u64);
                self.pos += 1;
            }
            if n as usize <= self.scan.names.len() {
                return Ok(self.backref(vec![n as usize], flags));
            }
            self.pos = start;
        }
        if c == u('k') && self.scan.any_named {
            if self.at(1) != Some(u('<')) {
                return Err(Throw);
            }
            let (name, end) = group_name(self.src, self.pos + 2).map_err(|_| Throw)?;
            let targets: Vec<usize> = self.scan.names.iter().enumerate().filter(|(_, n)| n.as_deref() == Some(name.as_str())).map(|(i, _)| i + 1).collect();
            if targets.is_empty() {
                return Err(Throw);
            }
            self.pos = end;
            return Ok(self.backref(targets, flags));
        }
        if let Some(set) = class_escape(c) {
            self.pos += 1;
            return Ok(emit_set(&if flags.i { set.case_closed() } else { set }));
        }
        let unit = self.character_escape(false)?;
        Ok(literal(unit, flags))
    }

    /// A backreference: the empty string for a group not yet closed (it is
    /// cleared or unset whenever this runs), else each named group's text
    /// once it has matched.
    fn backref(&mut self, targets: Vec<usize>, flags: Flags) -> String {
        let closed: Vec<usize> = targets.into_iter().filter(|&n| self.groups.get(n - 1).is_some_and(|g| g.closed)).collect();
        let out = closed.iter().rev().fold(String::new(), |rest, n| format!("(?({n})\\{n}|{rest})"));
        self.backrefs.push(Backref { targets: closed, ignore_case: flags.i, behind: self.behind > 0 });
        out
    }

    /// A `CharacterEscape` after `\`, Annex B's legacy forms included; in a
    /// class, `\c` may also take a digit or `_`.
    fn character_escape(&mut self, in_class: bool) -> Result<u16, Throw> {
        let c = self.peek().ok_or(Throw)?;
        self.pos += 1;
        let hex = |p: &Self, from: usize, n: usize| -> Option<u16> {
            let s = p.src.get(from..from + n)?;
            s.iter().all(|&d| ascii(d, u8::is_ascii_hexdigit)).then(|| u16::from_str_radix(&String::from_utf16_lossy(s), 16).ok()).flatten()
        };
        let octal = |d: Option<u16>| d.filter(|d| (u('0')..=u('7')).contains(d));
        Ok(match c as u32 {
            0x66 => 0x0C,
            0x6E => 0x0A,
            0x72 => 0x0D,
            0x74 => 0x09,
            0x76 => 0x0B,
            0x63 => match self.peek() {
                Some(l) if ascii(l, u8::is_ascii_alphabetic) || (in_class && (ascii(l, u8::is_ascii_digit) || l == u('_'))) => {
                    self.pos += 1;
                    l % 32
                }
                // `\c` before anything else is a backslash; the `c` is read next.
                _ => {
                    self.pos -= 1;
                    u('\\')
                }
            },
            0x78 => match hex(self, self.pos, 2) {
                Some(v) => {
                    self.pos += 2;
                    v
                }
                None => c,
            },
            0x75 => match hex(self, self.pos, 4) {
                Some(v) => {
                    self.pos += 4;
                    v
                }
                None => c,
            },
            0x30..=0x37 => {
                let mut v = c - u('0');
                if let Some(d) = octal(self.peek()) {
                    v = v * 8 + d - u('0');
                    self.pos += 1;
                    if c <= u('3')
                        && let Some(d) = octal(self.peek())
                    {
                        v = v * 8 + d - u('0');
                        self.pos += 1;
                    }
                }
                v
            }
            0x6B if self.scan.any_named => return Err(Throw),
            _ => c,
        })
    }

    /// After `[`: the class's units, case-closed under `i`, as a set.
    fn class(&mut self, flags: Flags) -> Result<String, Throw> {
        let negated = self.eat('^');
        let mut set = Set::empty();
        loop {
            let c = self.peek().ok_or(Throw)?;
            if c == u(']') {
                self.pos += 1;
                break;
            }
            let a = self.class_atom()?;
            if self.peek() == Some(u('-')) && self.at(1).is_some_and(|n| n != u(']')) {
                self.pos += 1;
                let b = self.class_atom()?;
                match (a, b) {
                    (ClassAtom::Unit(x), ClassAtom::Unit(y)) => {
                        if x > y {
                            return Err(Throw);
                        }
                        set.add_range(x, y);
                    }
                    // Annex B: a range with a class escape at either end is
                    // both ends and the `-`.
                    (a, b) => {
                        a.add_to(&mut set);
                        b.add_to(&mut set);
                        set.add(u('-'));
                    }
                }
            } else {
                a.add_to(&mut set);
            }
        }
        let set = if flags.i { set.case_closed() } else { set };
        Ok(emit_set(&if negated { set.invert() } else { set }))
    }

    fn class_atom(&mut self) -> Result<ClassAtom, Throw> {
        let c = self.peek().ok_or(Throw)?;
        self.pos += 1;
        if c != u('\\') {
            return Ok(ClassAtom::Unit(c));
        }
        let e = self.peek().ok_or(Throw)?;
        if let Some(set) = class_escape(e) {
            self.pos += 1;
            return Ok(ClassAtom::Set(set));
        }
        if e == u('b') {
            self.pos += 1;
            return Ok(ClassAtom::Unit(0x08));
        }
        if e == u('8') || e == u('9') {
            self.pos += 1;
            return Ok(ClassAtom::Unit(e));
        }
        Ok(ClassAtom::Unit(self.character_escape(true)?))
    }
}

enum ClassAtom {
    Unit(u16),
    Set(Set),
}

impl ClassAtom {
    fn add_to(self, set: &mut Set) {
        match self {
            ClassAtom::Unit(c) => set.add(c),
            ClassAtom::Set(s) => set.union(&s),
        }
    }
}

/// A literal unit, with every unit that canonicalizes alike under `i`.
fn literal(c: u16, flags: Flags) -> String {
    let mut set = Set::empty();
    match canon_classes().get(&canon(c)) {
        Some(all) if flags.i => all.iter().for_each(|&x| set.add(x)),
        _ => set.add(c),
    }
    emit_set(&set)
}

/// `{n}`, `{n,}` or `{n,m}` at `at`: its counts and the index past `}`.
fn braced(src: &[u16], at: usize) -> Option<(u32, Option<u32>, usize)> {
    let digits = |mut i: usize| -> (Option<u32>, usize) {
        let start = i;
        let mut n: u64 = 0;
        while let Some(d) = src.get(i).filter(|&&d| ascii(d, u8::is_ascii_digit)) {
            n = (n * 10 + (d - u('0')) as u64).min(i32::MAX as u64);
            i += 1;
        }
        ((i > start).then_some(n as u32), i)
    };
    let (min, mut i) = digits(at + 1);
    let min = min?;
    let max = if src.get(i) == Some(&u(',')) {
        let (max, j) = digits(i + 1);
        i = j;
        max.or(Some(u32::MAX))
    } else {
        Some(min)
    };
    if src.get(i) != Some(&u('}')) {
        return None;
    }
    Some((min, max.filter(|&m| m != u32::MAX), i + 1))
}


#[cfg(test)]
mod tests {
    use super::new_regexp_i;

    // Each expected value is Node 26's `new RegExp(pattern, "i").test(text)`.
    const MATCHES: &[(&str, &[(&str, bool)])] = &[
        ("a{,5}", &[("a{,5}", true), ("aaa", false)]),
        ("a{1,2", &[("a{1,2", true), ("a", false)]),
        ("x{", &[("x{", true)]),
        ("[]a]", &[("a]", false), ("a", false)]),
        ("[^]", &[("x", true), ("", false)]),
        (r"^\w+$", &[("abc_1", true), ("\u{e9}", false), ("\u{212a}", false)]),
        (r"\d", &[("7", true), ("\u{660}", false)]),
        (r"\s", &[("\u{a0}", true), ("\u{feff}", true), ("\u{85}", false), ("\u{2028}", true)]),
        (r"a\b", &[("a-", true), ("a\u{e9}", true), ("ab", false)]),
        (r"\B", &[("\u{e9}", true)]),
        ("(?i:a)B", &[("AB", true), ("ab", true)]),
        ("(?-i:a)", &[("a", true), ("A", false)]),
        ("(?-i:(?i:a))", &[("A", true)]),
        ("(?i-:a)", &[("A", true)]),
        ("(?m:^b)", &[("a\nb", true), ("ab", false)]),
        ("(?s:a.b)", &[("a\nb", true)]),
        ("a.b", &[("a\nb", false), ("a\rb", false), ("a\u{2028}b", false), ("a\u{85}b", true)]),
        (r"(a)|\1b", &[("b", true)]),
        (r"\1(a)", &[("a", true)]),
        (r"(a\1)", &[("a", true)]),
        (r"(?:(a)|c)\1b", &[("cb", true), ("aab", true), ("ab", false)]),
        (r"(a)\1", &[("aA", true), ("ab", false)]),
        (r"(?<n>.)\k<n>", &[("xX", true), ("xy", false)]),
        (r"(?=(a))\1", &[("a", true)]),
        (r"(?!(a))\1b", &[("b", true)]),
        (r"\a\e\z", &[("aez", true)]),
        (r"\8\9", &[("89", true)]),
        (r"(a)\10", &[("a\u{8}", true)]),
        (r"(a)\18", &[("a\u{1}8", true)]),
        (r"\08", &[("\u{0}8", true)]),
        (r"\377\400", &[("\u{ff} 0", true)]),
        (r"\x4", &[("x4", true)]),
        (r"\x41\u0042", &[("AB", true)]),
        (r"\u{41}", &[("uuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuuu", true), ("A", false)]),
        (r"\p{L}", &[("p{L}", true), ("x", false)]),
        (r"\k<a>", &[("k<a>", true)]),
        (r"\c1", &[(r"\c1", true)]),
        (r"\cJ", &[("\n", true)]),
        (r"[\c1]", &[("\u{11}", true)]),
        (r"[\c_]", &[("\u{1f}", true)]),
        (r"[\c*]", &[(r"\", true), ("c", true), ("*", true)]),
        (r"[\b]", &[("\u{8}", true), ("b", false)]),
        (r"[\B]", &[("B", true)]),
        (r"[\18]", &[("\u{1}", true), ("8", true)]),
        (r"[\w-z]", &[("-", true), ("z", true), ("y", true)]),
        (r"[a-\d]", &[("-", true), ("b", false), ("5", true)]),
        (r"[a\-z]", &[("-", true), ("b", false)]),
        ("]}", &[("]}", true)]),
        ("k", &[("K", true), ("\u{212a}", false)]),
        ("s", &[("S", true), ("\u{17f}", false)]),
        ("[a-z]", &[("\u{212a}", false), ("\u{17f}", false)]),
        ("[^a-z]", &[("K", false), ("\u{212a}", true)]),
        ("\u{df}", &[("\u{1e9e}", false)]),
        ("\u{3c3}", &[("\u{3c2}", true), ("\u{3a3}", true)]),
        ("\u{1c6}", &[("\u{1c4}", true), ("\u{1c5}", true)]),
        (r"\W", &[("k", false), ("\u{212a}", true)]),
        ("^.$", &[("\u{1d4b3}", false)]),
        ("^..$", &[("\u{1d4b3}", true)]),
        ("^[\u{1d4b3}]$", &[("\u{1d4b3}", false)]),
        ("^[^a]$", &[("\u{1d4b3}", false)]),
        (r"\ud835\udcb3", &[("\u{1d4b3}", true)]),
        (r"((?<a>x)|(?<a>y))\k<a>", &[("yy", true), ("yx", false), ("xx", true)]),
        (r"(?<\u0061>x)\k<a>", &[("xx", true)]),
        ("(?<$\u{e9}>x)\\k<$\u{e9}>", &[("xx", true)]),
        ("(?<\u{37a}>x)", &[("x", true)]),
        ("(?=a)*b", &[("b", true)]),
        ("(?=a)+b", &[("ab", false)]),
        ("(?!a)?a", &[("a", true)]),
        ("(?:)*a", &[("a", true)]),
        ("(?:^){2}a", &[("a", true), ("ba", false)]),
        ("a{0}", &[("b", true)]),
        ("^get", &[("getUser", true), ("GETTER", true), ("forget", false)]),
        ("handler$", &[("ClickHandler", true), ("handlers", false)]),
        ("^(get|set)[A-Z]", &[("getX", true), ("setup", true)]),
        ("(?-i:^[A-Z])", &[("Foo", true), ("foo", false)]),
    ];
    const THROWS: &[&str] = &[
        "(", ")", "[", r"\", "a**", "a{2}{3}", "{1}", "a{2,1}", "^*", r"\b+", "(?<=a)*", "(?-:a)", "(?ii:a)",
        "(?i-i:a)", "(?x:a)", "(?i)a", "[z-a]", r"(?<n>a)\k", r"(?<n>a)\k<n", r"(?<n>a)[\k]", r"(?<a>x)\k<b>",
        "(?<a>x)(?<a>y)", "(?<a>x)(?:(?<a>y)|z)", "(?<1a>x)", "(?<\u{1df1f}>x)", "(?>a)", "a++", "(?P<n>x)",
    ];
    const REFUSED: &[&str] = &[
        "(?<=a+)b", r"(?:(a)|b)+\1", r"(a)*\1", r"(?<=(a)\1)b", r"(?-i:x)(a)\1", "a{2147483647}",
    ];

    #[test]
    fn matches_as_javascript_does() {
        for (pattern, cases) in MATCHES {
            let re = new_regexp_i(pattern).unwrap_or_else(|e| panic!("{pattern}: refused: {e}")).unwrap_or_else(|| panic!("{pattern}: read as a throw"));
            for (text, want) in *cases {
                assert_eq!(re.is_match(text), *want, "{pattern} on {text:?}");
            }
        }
    }

    #[test]
    fn throws_where_javascript_does() {
        for pattern in THROWS {
            assert!(matches!(new_regexp_i(pattern), Ok(None)), "{pattern}");
        }
    }

    #[test]
    fn refuses_what_fancy_regex_cannot_say() {
        for pattern in REFUSED {
            assert!(new_regexp_i(pattern).is_err(), "{pattern}");
        }
    }
}
