//! `picomatch.makeRe(glob, { dot: true })` 4.0.7, the call `@parcel/watcher`
//! 2.6.0's `wrapper.js` makes for every glob ignore, ported for the glob
//! characters gmax produces (letters, digits, `_ . - /`, space, `*`, and the
//! `!` inside `**/.!*!*`): `parse.fastpaths`, `parse`'s plain-string fast
//! path and its tokenizer for text, dots, slashes and stars. The result is
//! the regex source Parcel compiles, byte for byte.

const DOT_LITERAL: &str = r"\.";
const SLASH_LITERAL: &str = r"\/";
const ONE_CHAR: &str = "(?=.)";
const STAR: &str = "[^/]*?";
const START_ANCHOR: &str = r"(?:^|\/)";
const DOTS_SLASH: &str = r"\.{1,2}(?:\/|$)";
const NO_DOTS: &str = r"(?!(?:^|\/)\.{1,2}(?:\/|$))";
const NO_DOT_SLASH: &str = r"(?!\.{0,1}(?:\/|$))";
const NO_DOTS_SLASH: &str = r"(?!\.{1,2}(?:\/|$))";

fn globstar() -> String {
    format!("(?:(?:(?!{START_ANCHOR}{DOTS_SLASH}).)*?)")
}

fn replacement(input: &str) -> &str {
    match input {
        "***" => "*",
        "**/**" | "**/**/**" => "**",
        _ => input,
    }
}

fn remove_prefix(input: &str) -> &str {
    input.strip_prefix("./").unwrap_or(input)
}

/// The characters this port covers. Anything else returns `None`.
fn supported(input: &str) -> bool {
    !input.is_empty()
        && !input.starts_with('!')
        && input.chars().all(|c| c.is_ascii_alphanumeric() || "_.-/ *!".contains(c))
        && !input.contains("!(")
}

/// `picomatch.makeRe(input, { dot: true }).source`.
pub fn make_re_source(input: &str) -> Option<String> {
    if !supported(input) {
        return None;
    }
    let mut output = None;
    if input.starts_with('.') || input.starts_with('*') {
        output = fastpaths(input);
    }
    let output = output.unwrap_or_else(|| parse(input));
    Some(format!("^(?:{output})$"))
}

/// `parse.fastpaths`.
fn fastpaths(input: &str) -> Option<String> {
    let input = remove_prefix(replacement(input));
    create(input).map(|s| format!("{s}{SLASH_LITERAL}?"))
}

fn create(s: &str) -> Option<String> {
    let nodot = NO_DOTS;
    let slash_dot = NO_DOTS_SLASH;
    let gs = globstar();
    Some(match s {
        "*" => format!("{nodot}{ONE_CHAR}{STAR}"),
        ".*" => format!("{DOT_LITERAL}{ONE_CHAR}{STAR}"),
        "*.*" => format!("{nodot}{STAR}{DOT_LITERAL}{ONE_CHAR}{STAR}"),
        "*/*" => format!("{nodot}{STAR}{SLASH_LITERAL}{ONE_CHAR}{slash_dot}{STAR}"),
        "**" => format!("{nodot}{gs}"),
        "**/*" => format!("(?:{nodot}{gs}{SLASH_LITERAL})?{slash_dot}{ONE_CHAR}{STAR}"),
        "**/*.*" => format!("(?:{nodot}{gs}{SLASH_LITERAL})?{slash_dot}{STAR}{DOT_LITERAL}{ONE_CHAR}{STAR}"),
        "**/.*" => format!("(?:{nodot}{gs}{SLASH_LITERAL})?{DOT_LITERAL}{ONE_CHAR}{STAR}"),
        _ => {
            // /^(.*?)\.(\w+)$/: the first dot followed only by word characters.
            let bytes = s.as_bytes();
            let at = (0..bytes.len()).find(|&i| {
                bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
            })?;
            let source = create(&s[..at])?;
            format!("{source}{DOT_LITERAL}{}", &s[at + 1..])
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Bos,
    Text,
    Dot,
    Slash,
    Star,
    Globstar,
    MaybeSlash,
}

struct Token {
    kind: Kind,
    value: String,
    output: Option<String>,
    star: bool,
    prev: Option<usize>,
}

/// `str.slice(0, -n)`: JavaScript gives "" when n is 0.
fn slice_neg(s: &mut String, n: usize) {
    if n == 0 || n > s.len() {
        s.clear();
    } else {
        s.truncate(s.len() - n);
    }
}

/// `REGEX_NON_SPECIAL_CHARS`: `/^[^@![\].,$*+?^{}()|\\/]+/`.
fn non_special_len(rest: &[u8]) -> usize {
    rest.iter().take_while(|b| !b"@![].,$*+?^{}()|\\/".contains(b)).count()
}

/// `parse(input, { dot: true }).output`.
fn parse(input: &str) -> String {
    let input = remove_prefix(replacement(input));
    if !input.starts_with(['*', '!']) && !input.contains(['/', '(', ')', '[', ']', '{', '}', '"']) {
        return format!("^(?:{})$", plain_fast_path(input));
    }
    let bytes = input.as_bytes();
    let len = bytes.len() as isize;
    let mut tokens: Vec<Token> =
        vec![Token { kind: Kind::Bos, value: String::new(), output: Some(String::new()), star: false, prev: None }];
    let mut prev = 0usize;
    let mut out = String::new();
    let mut index: isize = -1;
    let mut start: isize = 0;
    let mut backtrack = false;

    fn output_of(t: &Token) -> String {
        t.output.clone().unwrap_or_else(|| t.value.clone())
    }

    // `push`: merges consecutive text, and turns a globstar not followed by
    // a slash back into a star.
    let push = |tokens: &mut Vec<Token>, prev: &mut usize, out: &mut String, mut tok: Token| {
        if tokens[*prev].kind == Kind::Globstar && tok.kind != Kind::Slash {
            let n = output_of(&tokens[*prev]).len();
            slice_neg(out, n);
            let p = &mut tokens[*prev];
            p.kind = Kind::Star;
            p.value = "*".into();
            p.output = Some(STAR.into());
            out.push_str(STAR);
        }
        if !tok.value.is_empty() || tok.output.as_ref().is_some_and(|o| !o.is_empty()) {
            out.push_str(&output_of(&tok));
        }
        if tokens[*prev].kind == Kind::Text && tok.kind == Kind::Text {
            let p = &mut tokens[*prev];
            let base = match &p.output {
                Some(o) if !o.is_empty() => o.clone(),
                _ => p.value.clone(),
            };
            p.output = Some(base + &tok.value);
            p.value.push_str(&tok.value);
            return;
        }
        tok.prev = Some(*prev);
        tokens.push(tok);
        *prev = tokens.len() - 1;
    };
    let tok = |kind: Kind, value: &str, output: Option<&str>| Token {
        kind,
        value: value.to_string(),
        output: output.map(str::to_string),
        star: false,
        prev: None,
    };

    while index != len - 1 {
        index += 1;
        let i = index as usize;
        let value = bytes[i] as char;
        let peek = |n: usize| bytes.get(i + n).copied().map(|b| b as char);
        if value == '/' {
            if tokens[prev].kind == Kind::Dot && index == start + 1 {
                start = index + 1;
                out.clear();
                tokens.pop();
                prev = 0;
                continue;
            }
            push(&mut tokens, &mut prev, &mut out, tok(Kind::Slash, "/", Some(SLASH_LITERAL)));
            continue;
        }
        if value == '.' {
            let kind = tokens[prev].kind;
            if kind != Kind::Bos && kind != Kind::Slash {
                push(&mut tokens, &mut prev, &mut out, tok(Kind::Text, ".", Some(DOT_LITERAL)));
            } else {
                push(&mut tokens, &mut prev, &mut out, tok(Kind::Dot, ".", Some(DOT_LITERAL)));
            }
            continue;
        }
        if value != '*' {
            let mut v = value.to_string();
            let n = non_special_len(&bytes[i + 1..]);
            v.push_str(&input[i + 1..i + 1 + n]);
            index += n as isize;
            push(&mut tokens, &mut prev, &mut out, tok(Kind::Text, &v, None));
            continue;
        }
        // Stars.
        if tokens[prev].kind == Kind::Globstar || tokens[prev].star {
            let p = &mut tokens[prev];
            p.kind = Kind::Star;
            p.star = true;
            p.value.push('*');
            p.output = Some(STAR.into());
            backtrack = true;
            continue;
        }
        let mut rest = &input[i + 1..];
        if tokens[prev].kind == Kind::Star {
            let prior = tokens[prev].prev.expect("a star follows a token");
            let before = tokens[prior].prev;
            let prior_kind = tokens[prior].kind;
            let is_start = prior_kind == Kind::Slash || prior_kind == Kind::Bos;
            let after_star = before.is_some_and(|b| matches!(tokens[b].kind, Kind::Star | Kind::Globstar));
            if !is_start {
                push(&mut tokens, &mut prev, &mut out, tok(Kind::Star, "*", Some("")));
                continue;
            }
            while rest.starts_with("/**") {
                let after = bytes.get(index as usize + 4).copied();
                if after.is_some_and(|a| a != b'/') {
                    break;
                }
                rest = &rest[3..];
                index += 3;
            }
            let is_end = index == len - 1;
            let prior_prev_bos = tokens[prior].prev.is_some_and(|pp| tokens[pp].kind == Kind::Bos);
            let gs = globstar();
            if prior_kind == Kind::Bos && is_end {
                let p = &mut tokens[prev];
                p.kind = Kind::Globstar;
                p.value.push('*');
                p.output = Some(gs.clone());
                out = gs;
                continue;
            }
            if prior_kind == Kind::Slash && !prior_prev_bos && !after_star && is_end {
                let n = output_of(&tokens[prior]).len() + output_of(&tokens[prev]).len();
                slice_neg(&mut out, n);
                let prior_out = format!("(?:{}", output_of(&tokens[prior]));
                tokens[prior].output = Some(prior_out.clone());
                let p = &mut tokens[prev];
                p.kind = Kind::Globstar;
                p.output = Some(format!("{gs}|$)"));
                p.value.push('*');
                out.push_str(&prior_out);
                out.push_str(&format!("{gs}|$)"));
                continue;
            }
            if prior_kind == Kind::Slash && !prior_prev_bos && rest.starts_with('/') {
                let end = if rest.len() > 1 { "|$" } else { "" };
                let n = output_of(&tokens[prior]).len() + output_of(&tokens[prev]).len();
                slice_neg(&mut out, n);
                let prior_out = format!("(?:{}", output_of(&tokens[prior]));
                tokens[prior].output = Some(prior_out.clone());
                let globbed = format!("{gs}{SLASH_LITERAL}|{SLASH_LITERAL}{end})");
                let p = &mut tokens[prev];
                p.kind = Kind::Globstar;
                p.output = Some(globbed.clone());
                p.value.push('*');
                out.push_str(&prior_out);
                out.push_str(&globbed);
                index += 1;
                push(&mut tokens, &mut prev, &mut out, tok(Kind::Slash, "/", Some("")));
                continue;
            }
            if prior_kind == Kind::Bos && rest.starts_with('/') {
                let globbed = format!("(?:^|{SLASH_LITERAL}|{gs}{SLASH_LITERAL})");
                let p = &mut tokens[prev];
                p.kind = Kind::Globstar;
                p.value.push('*');
                p.output = Some(globbed.clone());
                out = globbed;
                index += 1;
                push(&mut tokens, &mut prev, &mut out, tok(Kind::Slash, "/", Some("")));
                continue;
            }
            let n = output_of(&tokens[prev]).len();
            slice_neg(&mut out, n);
            let p = &mut tokens[prev];
            p.kind = Kind::Globstar;
            p.output = Some(gs.clone());
            p.value.push('*');
            out.push_str(&gs);
            continue;
        }
        let prev_kind = tokens[prev].kind;
        if index == start || prev_kind == Kind::Slash || prev_kind == Kind::Dot {
            let guard = if prev_kind == Kind::Dot { NO_DOT_SLASH } else { NO_DOTS_SLASH };
            out.push_str(guard);
            let p = &mut tokens[prev];
            p.output = Some(output_of(p) + guard);
            if peek(1) != Some('*') {
                out.push_str(ONE_CHAR);
                let p = &mut tokens[prev];
                p.output = Some(output_of(p) + ONE_CHAR);
            }
        }
        push(&mut tokens, &mut prev, &mut out, tok(Kind::Star, "*", Some(STAR)));
    }
    if tokens[prev].kind == Kind::Star {
        push(&mut tokens, &mut prev, &mut out, tok(Kind::MaybeSlash, "", Some(&format!("{SLASH_LITERAL}?"))));
    }
    if backtrack {
        out = tokens.iter().map(output_of).collect();
    }
    out
}

/// `parse`'s fast path for a string with no slash that does not start with
/// `*`: each run of one non-word character is replaced (`REGEX_SPECIAL_CHARS_BACKREF`).
fn plain_fast_path(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j] == c {
            j += 1;
        }
        let run: String = chars[i..j].iter().collect();
        match c {
            '.' => out.push_str(&DOT_LITERAL.repeat(j - i)),
            '*' => out.push_str(STAR),
            _ => {
                out.push('\\');
                out.push_str(&run);
            }
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_equal_picomatch() {
        for (glob, want) in [
            ("**/node_modules", r"^(?:(?:^|\/|(?:(?:(?!(?:^|\/)\.{1,2}(?:\/|$)).)*?)\/)node_modules)$"),
            ("dist/**", r"^(?:dist(?:\/(?!\.{1,2}(?:\/|$))(?:(?:(?!(?:^|\/)\.{1,2}(?:\/|$)).)*?)|$))$"),
            ("**/.!*!*", r"^(?:(?:^|\/|(?:(?:(?!(?:^|\/)\.{1,2}(?:\/|$)).)*?)\/)\.![^/]*?![^/]*?\/?)$"),
            (
                "**/*.min.js",
                r"^(?:(?:(?!(?:^|\/)\.{1,2}(?:\/|$))(?:(?:(?!(?:^|\/)\.{1,2}(?:\/|$)).)*?)\/)?(?!\.{1,2}(?:\/|$))(?=.)[^/]*?\.min\.js\/?)$",
            ),
            (
                "sub/**/build",
                r"^(?:sub(?:\/(?!\.{1,2}(?:\/|$))(?:(?:(?!(?:^|\/)\.{1,2}(?:\/|$)).)*?)\/|\/|$)build)$",
            ),
            ("*.log", r"^(?:(?!(?:^|\/)\.{1,2}(?:\/|$))(?=.)[^/]*?\.log\/?)$"),
            ("x/*/y", r"^(?:x\/(?!\.{1,2}(?:\/|$))(?=.)[^/]*?\/y)$"),
        ] {
            assert_eq!(make_re_source(glob).as_deref(), Some(want), "{glob}");
        }
        assert_eq!(make_re_source("!x"), None);
    }
}
