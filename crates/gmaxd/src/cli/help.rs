//! commander 15's `Help` (`help.js`) with its default, unstyled output:
//! `formatHelp`, `formatItem` and `boxWrap`, widths in UTF-16 units as
//! JavaScript measures them.

use super::parse::effective_default;
use super::table::{Cmd, Opt};

const MIN_WIDTH_TO_WRAP: usize = 40;
const HELP_DESCRIPTION: &str = "display help for command";

/// An option as help lists it: the command's own, or the help option.
pub struct Shown<'a> {
    pub flags: String,
    pub long: Option<String>,
    description: String,
    group: Option<&'a str>,
}

fn width(s: &str) -> usize {
    s.encode_utf16().count()
}

/// JavaScript's `\s`.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// `optionDescription`.
fn option_description(cmd: &Cmd, o: &Opt) -> String {
    let mut extra: Vec<String> = vec![];
    if let Some(choices) = &o.choices {
        extra.push(format!(
            "choices: {}",
            choices.iter().map(|c| serde_json::to_string(c).unwrap_or_default()).collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(default) = effective_default(cmd, o) {
        let show = o.required || o.optional || (o.is_boolean() && default.is_boolean());
        if show {
            let shown = o.default_value_description.clone().unwrap_or_else(|| super::out::json_stringify(&default));
            extra.push(format!("default: {shown}"));
        }
    }
    if let (Some(p), true) = (&o.preset_arg, o.optional) {
        extra.push(format!("preset: {p}"));
    }
    if let Some(e) = &o.env_var {
        extra.push(format!("env: {e}"));
    }
    if extra.is_empty() {
        return o.description.clone();
    }
    let extra = format!("({})", extra.join(", "));
    if o.description.is_empty() { extra } else { format!("{} {extra}", o.description) }
}

/// `visibleOptions`: the command's visible options, then the help option
/// unless the command took its flags.
pub fn visible_options(cmd: &Cmd) -> Vec<Shown<'_>> {
    let mut v: Vec<Shown> = cmd
        .options
        .iter()
        .filter(|o| !o.hidden)
        .map(|o| Shown { flags: o.flags.clone(), long: o.long.clone(), description: option_description(cmd, o), group: o.help_group.as_deref() })
        .collect();
    let short = cmd.find_option("-h").is_some();
    let long = cmd.find_option("--help").is_some();
    let help = match (short, long) {
        (false, false) => Some(("-h, --help", Some("--help"))),
        (true, false) => Some(("--help", Some("--help"))),
        (false, true) => Some(("-h", None)),
        (true, true) => None,
    };
    if let Some((flags, long)) = help {
        v.push(Shown { flags: flags.into(), long: long.map(str::to_string), description: HELP_DESCRIPTION.into(), group: None });
    }
    v
}

/// `visibleCommands`: (term, description, group).
fn visible_commands(cmd: &Cmd) -> Vec<(String, String, Option<&str>)> {
    let mut v: Vec<(String, String, Option<&str>)> = cmd
        .commands
        .iter()
        .filter(|c| !c.hidden)
        .map(|c| {
            let args = c.arguments.iter().map(|a| a.human()).collect::<Vec<_>>().join(" ");
            let mut term = c.name.clone();
            if let Some(a) = c.aliases.first() {
                term.push('|');
                term.push_str(a);
            }
            if !c.options.is_empty() {
                term.push_str(" [options]");
            }
            if !args.is_empty() {
                term.push(' ');
                term.push_str(&args);
            }
            (term, c.summary.clone().unwrap_or_else(|| c.description.clone()), c.help_group.as_deref())
        })
        .collect();
    if cmd.has_help_command() {
        v.push(("help [command]".into(), HELP_DESCRIPTION.into(), None));
    }
    v
}

/// `commandUsage`.
fn usage(chain: &[&Cmd]) -> String {
    let cmd = chain[chain.len() - 1];
    let mut name = cmd.name.clone();
    if let Some(a) = cmd.aliases.first() {
        name = format!("{name}|{a}");
    }
    let ancestors: String = chain[..chain.len() - 1].iter().map(|c| format!("{} ", c.name)).collect();
    let usage = cmd.usage.clone().unwrap_or_else(|| {
        let mut parts: Vec<String> = vec!["[options]".into()];
        if !cmd.commands.is_empty() {
            parts.push("[command]".into());
        }
        parts.extend(cmd.arguments.iter().map(|a| a.human()));
        parts.join(" ")
    });
    format!("{ancestors}{name} {usage}")
}

/// `boxWrap`.
pub fn box_wrap(s: &str, w: usize) -> String {
    if w < MIN_WIDTH_TO_WRAP {
        return s.to_string();
    }
    let mut wrapped: Vec<String> = vec![];
    for line in s.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        // `/[\s]*[^\s]+/g`
        let mut chunks: Vec<&str> = vec![];
        let mut start = 0;
        let chars: Vec<(usize, char)> = line.char_indices().collect();
        let mut k = 0;
        while k < chars.len() {
            let s0 = chars[k].0;
            while k < chars.len() && js_space(chars[k].1) {
                k += 1;
            }
            if k == chars.len() {
                break;
            }
            while k < chars.len() && !js_space(chars[k].1) {
                k += 1;
            }
            let end = if k < chars.len() { chars[k].0 } else { line.len() };
            chunks.push(&line[s0..end]);
            start = end;
        }
        let _ = start;
        if chunks.is_empty() {
            wrapped.push(String::new());
            continue;
        }
        let mut sum: Vec<String> = vec![chunks[0].to_string()];
        let mut sum_width = width(chunks[0]);
        for chunk in &chunks[1..] {
            let cw = width(chunk);
            if sum_width + cw <= w {
                sum.push(chunk.to_string());
                sum_width += cw;
                continue;
            }
            wrapped.push(sum.concat());
            let next = chunk.trim_start_matches(js_space);
            sum = vec![next.to_string()];
            sum_width = width(next);
        }
        wrapped.push(sum.concat());
    }
    wrapped.join("\n")
}

/// `preformatted`: `/\n[^\S\r\n]/`.
fn preformatted(s: &str) -> bool {
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\n'
            && let Some(&n) = it.peek()
            && js_space(n)
            && n != '\r'
            && n != '\n'
        {
            return true;
        }
    }
    false
}

/// `formatItem`.
fn format_item(term: &str, term_width: usize, description: &str, help_width: usize) -> String {
    let indent = "  ";
    if description.is_empty() {
        return format!("{indent}{term}");
    }
    let padded = format!("{term}{}", " ".repeat(term_width.saturating_sub(width(term))));
    let remaining = help_width as isize - term_width as isize - 2 - 2;
    let formatted = if remaining < MIN_WIDTH_TO_WRAP as isize || preformatted(description) {
        description.to_string()
    } else {
        box_wrap(description, remaining as usize).replace('\n', &format!("\n{}", " ".repeat(term_width + 2)))
    };
    format!("{indent}{padded}  {}", formatted.replace('\n', &format!("\n{indent}")))
}

fn item_list(out: &mut Vec<String>, heading: &str, items: Vec<String>) {
    if items.is_empty() {
        return;
    }
    out.push(heading.to_string());
    out.extend(items);
    out.push(String::new());
}

/// Group items by heading in first-appearance order (`groupItems`).
fn groups<'a, T>(all: impl Iterator<Item = Option<&'a str>>, visible: Vec<T>, group: impl Fn(&T) -> Option<&'a str>, default: &'a str) -> Vec<(&'a str, Vec<T>)> {
    let mut out: Vec<(&str, Vec<T>)> = vec![];
    for g in all {
        let g = g.unwrap_or(default);
        if !out.iter().any(|(h, _)| *h == g) {
            out.push((g, vec![]));
        }
    }
    for item in visible {
        let g = group(&item).unwrap_or(default);
        match out.iter_mut().find(|(h, _)| *h == g) {
            Some((_, v)) => v.push(item),
            None => out.push((g, vec![item])),
        }
    }
    out
}

/// `formatHelp` for the last command of `chain` (its ancestors first).
pub fn format(chain: &[&Cmd], help_width: usize) -> String {
    let cmd = chain[chain.len() - 1];
    let options = visible_options(cmd);
    let commands = visible_commands(cmd);
    let arguments: Vec<_> = if cmd.arguments.iter().any(|a| !a.description.is_empty()) { cmd.arguments.iter().collect() } else { vec![] };
    let term_width = options
        .iter()
        .map(|o| width(&o.flags))
        .chain(commands.iter().map(|c| width(&c.0)))
        .chain(arguments.iter().map(|a| width(&a.name)))
        .max()
        .unwrap_or(0);
    let mut out = vec![format!("Usage: {}", usage(chain)), String::new()];
    if !cmd.description.is_empty() {
        out.push(box_wrap(&cmd.description, help_width));
        out.push(String::new());
    }
    let args: Vec<String> = arguments
        .iter()
        .map(|a| {
            let mut extra: Vec<String> = vec![];
            if let Some(c) = &a.choices {
                extra.push(format!(
                    "choices: {}",
                    c.iter().map(|c| serde_json::to_string(c).unwrap_or_default()).collect::<Vec<_>>().join(", ")
                ));
            }
            if let Some(d) = &a.default_value {
                extra.push(format!("default: {}", a.default_value_description.clone().unwrap_or_else(|| d.json.clone().unwrap_or_default())));
            }
            let desc = if extra.is_empty() {
                a.description.clone()
            } else if a.description.is_empty() {
                format!("({})", extra.join(", "))
            } else {
                format!("{} ({})", a.description, extra.join(", "))
            };
            format_item(&a.name, term_width, &desc, help_width)
        })
        .collect();
    item_list(&mut out, "Arguments:", args);
    for (heading, items) in groups(cmd.options.iter().map(|o| o.help_group.as_deref()), options, |o| o.group, "Options:") {
        let lines = items.iter().map(|o| format_item(&o.flags, term_width, &o.description, help_width)).collect();
        item_list(&mut out, heading, lines);
    }
    for (heading, items) in groups(cmd.commands.iter().map(|c| c.help_group.as_deref()), commands, |c| c.2, "Commands:") {
        let lines = items.iter().map(|c| format_item(&c.0, term_width, &c.1, help_width)).collect();
        item_list(&mut out, heading, lines);
    }
    if let Some(payload) = crate::assets::current() {
        let channel = payload.installation();
        if cmd.name == "repair" {
            out.push(box_wrap(&format!("This command repairs index data. For damaged application files, use your installation channel. {}", channel.repair()), help_width));
            out.push(String::new());
        } else if chain.len() == 1 || matches!(cmd.name.as_str(), "setup" | "doctor" | "plugin") {
            out.push(box_wrap(channel.guidance(), help_width));
            out.push(String::new());
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_as_commander_does() {
        assert_eq!(box_wrap("aaaa bbbb cccc", 40), "aaaa bbbb cccc");
        let long = "word ".repeat(12);
        assert_eq!(box_wrap(long.trim_end(), 40), format!("{}\n{}", "word ".repeat(8).trim_end(), "word ".repeat(4).trim_end()));
        assert!(preformatted("a\n  b"));
        assert!(!preformatted("a\nb"));
    }
}
