//! `JSON.parse`'s error message (V8's `JsonParser`, as Node 22 to 26 print
//! it) for text serde rejects, so a broken registry or config reads as Node
//! reports it. Positions are UTF-16 offsets, as V8 counts them.

const MAX_CONTEXT: usize = 10;
const MIN_LENGTH_FOR_CONTEXT: usize = MAX_CONTEXT * 2 + 1;

struct P<'a> {
    s: &'a [u16],
    i: usize,
}

enum E {
    Eos,
    /// An unexpected character at its position.
    Token(usize),
    /// An unexpected number at a position.
    Number(usize),
    At(&'static str, usize),
}

impl P<'_> {
    fn peek(&self) -> Option<u16> {
        self.s.get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Result<(), E> {
        self.ws();
        match self.peek() {
            None => Err(E::Eos),
            Some(0x22) => self.string(),
            Some(0x7b) => self.object(),
            Some(0x5b) => self.array(),
            Some(c) if c == b'-' as u16 || (b'0' as u16..=b'9' as u16).contains(&c) => self.number(),
            Some(0x74) => self.literal("true"),
            Some(0x66) => self.literal("false"),
            Some(0x6e) => self.literal("null"),
            Some(_) => Err(E::Token(self.i)),
        }
    }

    fn literal(&mut self, word: &str) -> Result<(), E> {
        for b in word.encode_utf16() {
            match self.peek() {
                None => return Err(E::Eos),
                Some(c) if c == b => self.i += 1,
                Some(_) => return Err(E::Token(self.i)),
            }
        }
        Ok(())
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while self.peek().is_some_and(|c| (b'0' as u16..=b'9' as u16).contains(&c)) {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> Result<(), E> {
        if self.peek() == Some(b'-' as u16) {
            self.i += 1;
            if !self.peek().is_some_and(|c| (b'0' as u16..=b'9' as u16).contains(&c)) {
                return Err(E::At("No number after minus sign", self.i));
            }
        }
        if self.peek() == Some(b'0' as u16) {
            self.i += 1;
            if self.peek().is_some_and(|c| (b'0' as u16..=b'9' as u16).contains(&c)) {
                return Err(E::Number(self.i));
            }
        } else {
            self.digits();
        }
        if self.peek() == Some(b'.' as u16) {
            self.i += 1;
            if self.digits() == 0 {
                return Err(E::At("Unterminated fractional number", self.i));
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.i += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return Err(E::At("Exponent part is missing a number", self.i));
            }
        }
        Ok(())
    }

    fn string(&mut self) -> Result<(), E> {
        self.i += 1;
        loop {
            match self.peek() {
                None => return Err(E::At("Unterminated string", self.i)),
                Some(0x22) => {
                    self.i += 1;
                    return Ok(());
                }
                Some(0x5c) => {
                    self.i += 1;
                    match self.peek() {
                        None => return Err(E::Eos),
                        Some(0x22 | 0x5c | 0x2f | 0x62 | 0x66 | 0x6e | 0x72 | 0x74) => self.i += 1,
                        Some(0x75) => {
                            self.i += 1;
                            for _ in 0..4 {
                                match self.peek() {
                                    Some(c) if (c as u8 as u16 == c) && (c as u8).is_ascii_hexdigit() => self.i += 1,
                                    _ => return Err(E::At("Bad Unicode escape", self.i)),
                                }
                            }
                        }
                        Some(_) => return Err(E::At("Bad escaped character", self.i)),
                    }
                }
                Some(c) if c < 0x20 => return Err(E::At("Bad control character in string literal", self.i)),
                Some(_) => self.i += 1,
            }
        }
    }

    fn object(&mut self) -> Result<(), E> {
        self.i += 1;
        self.ws();
        if self.peek() == Some(0x7d) {
            self.i += 1;
            return Ok(());
        }
        let mut first = true;
        loop {
            self.ws();
            match self.peek() {
                Some(0x22) => self.string()?,
                _ if first => return Err(E::At("Expected property name or '}'", self.i)),
                _ => return Err(E::At("Expected double-quoted property name", self.i)),
            }
            first = false;
            self.ws();
            match self.peek() {
                Some(0x3a) => self.i += 1,
                _ => return Err(E::At("Expected ':' after property name", self.i)),
            }
            self.value()?;
            self.ws();
            match self.peek() {
                Some(0x2c) => self.i += 1,
                Some(0x7d) => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(E::At("Expected ',' or '}' after property value", self.i)),
            }
        }
    }

    fn array(&mut self) -> Result<(), E> {
        self.i += 1;
        self.ws();
        if self.peek() == Some(0x5d) {
            self.i += 1;
            return Ok(());
        }
        loop {
            self.value()?;
            self.ws();
            match self.peek() {
                Some(0x2c) => self.i += 1,
                Some(0x5d) => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(E::At("Expected ',' or ']' after array element", self.i)),
            }
        }
    }
}

fn line_column(s: &[u16], pos: usize) -> (usize, usize) {
    let mut line = 1;
    let mut start = 0;
    for (k, &c) in s.iter().enumerate().take(pos) {
        if c == 0x0a {
            line += 1;
            start = k + 1;
        }
    }
    (line, pos - start + 1)
}

fn at(s: &[u16], pos: usize) -> String {
    let (line, column) = line_column(s, pos);
    format!("in JSON at position {pos} (line {line} column {column})")
}

/// V8's text for `what` at `pos`; the trailing-text message already names JSON.
fn located(what: &str, s: &[u16], pos: usize) -> String {
    let place = at(s, pos);
    match what.strip_suffix(" after JSON") {
        Some(_) => format!("{what} {}", &place["in JSON ".len()..]),
        None => format!("{what} {place}"),
    }
}

/// The message `JSON.parse(text)` throws, or `None` when it parses.
pub fn parse_error(text: &str) -> Option<String> {
    let s: Vec<u16> = text.encode_utf16().collect();
    let mut p = P { s: &s, i: 0 };
    let result = p.value().and_then(|()| {
        p.ws();
        if p.i < s.len() { Err(E::At("Unexpected non-whitespace character after JSON", p.i)) } else { Ok(()) }
    });
    let err = result.err()?;
    Some(match err {
        E::Eos => "Unexpected end of JSON input".into(),
        E::Number(pos) => format!("Unexpected number {}", at(&s, pos)),
        E::At(what, pos) => located(what, &s, pos),
        E::Token(pos) => {
            if ["undefined", "NaN", "Infinity", "[object Object]"].contains(&text) {
                return Some(format!("\"{text}\" is not valid JSON"));
            }
            let token = String::from_utf16_lossy(&s[pos..pos + 1]);
            let len = s.len();
            let slice = |a: usize, b: usize| String::from_utf16_lossy(&s[a..b]);
            if len <= MIN_LENGTH_FOR_CONTEXT {
                format!("Unexpected token '{token}', \"{text}\" is not valid JSON")
            } else {
                let start = pos.saturating_sub(MAX_CONTEXT);
                let end = (pos + MAX_CONTEXT).min(len);
                let context = slice(start, end);
                match (start == 0, end == len) {
                    (true, _) => format!("Unexpected token '{token}', \"{context}\"... is not valid JSON"),
                    (false, true) => format!("Unexpected token '{token}', ...\"{context}\" is not valid JSON"),
                    (false, false) => format!("Unexpected token '{token}', ...\"{context}\"... is not valid JSON"),
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn messages_match_node() {
        let cases: serde_json::Value = serde_json::from_str(include_str!("../check/cli/json-errors.json")).unwrap();
        for c in cases.as_array().unwrap() {
            let input = c["input"].as_str().unwrap();
            assert_eq!(super::parse_error(input).as_deref(), c["error"].as_str(), "input {input:?}");
        }
    }
}
