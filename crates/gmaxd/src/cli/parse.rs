//! commander 15's parse for the features gmax uses (`command.js`
//! `parseOptions`, `_parseCommand`, `_dispatchSubcommand`, `addOption`'s
//! option handler, `_processArguments`): the same values, help and errors
//! from the same argv.

use super::help;
use super::out;
use super::table::{Cmd, Opt, root, version};
use serde_json::{Map, Value, json};

/// A parsed command line: the leaf command, its options and arguments.
#[allow(dead_code)]
pub struct Invocation {
    /// Command names below `gmax`, e.g. `["llm", "start"]`.
    pub path: Vec<&'static str>,
    pub cmd: &'static Cmd,
    /// `opts()` of the leaf, after the root's `--store` to `--root` hook.
    pub opts: Map<String, Value>,
    /// `opts()` of `gmax` itself (`store`).
    pub globals: Map<String, Value>,
    /// `processedArgs`: 1 value per declared argument, `null` for undefined.
    pub args: Vec<Value>,
    /// `this.args`: operands then unknown, as given.
    pub raw: Vec<String>,
}

/// Parse `argv` (after `gmax`). `Err` carries the exit code once help, the
/// version or an error has been written.
pub fn parse(argv: &[String], positional_root: bool) -> Result<Invocation, i32> {
    let mut p = Parser { positional_root, levels: vec![Level::new(root(), vec![])] };
    p.parse_command(0, vec![], argv.to_vec())
}

struct Level {
    cmd: &'static Cmd,
    path: Vec<&'static str>,
    values: Map<String, Value>,
}

impl Level {
    fn new(cmd: &'static Cmd, path: Vec<&'static str>) -> Level {
        let mut values = Map::new();
        for o in &cmd.options {
            if let Some(d) = effective_default(cmd, o) {
                values.insert(o.attribute_name.clone(), d);
            }
        }
        // `_prepareForParse`: a lone `--no-foo` defaults `foo` to true.
        for o in cmd.options.iter().filter(|o| o.negate) {
            let positive = o.long.as_deref().map(|l| l.replacen("--no-", "--", 1));
            let lone = positive.is_none_or(|p| cmd.find_option(&p).is_none());
            if lone && !values.contains_key(&o.attribute_name) {
                values.insert(o.attribute_name.clone(), Value::Bool(true));
            }
        }
        Level { cmd, path, values }
    }
}

/// The option's default as Node computes it at definition time; the root's
/// `--store` reads `GMAX_STORE`, and `serve --port` reads `GMAX_PORT`.
pub fn effective_default(cmd: &Cmd, o: &Opt) -> Option<Value> {
    if std::ptr::eq(cmd, root()) && o.long.as_deref() == Some("--store") {
        return std::env::var("GMAX_STORE").ok().filter(|v| !v.is_empty()).map(Value::String);
    }
    if root().find("serve").is_some_and(|s| std::ptr::eq(cmd, s)) && o.long.as_deref() == Some("--port") {
        return Some(Value::String(std::env::var("GMAX_PORT").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "4444".into())));
    }
    o.default_value.as_ref().map(|d| d.value.clone())
}

fn maybe_option(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-')
}

/// `/^-(\d+|\d*\.\d+)([eE][+-]?\d+)?$/`, with no `-<digit>` short option on
/// the command or its ancestors.
fn negative_number(levels: &[Level], arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else { return false };
    let (mantissa, exp) = match rest.find(['e', 'E']) {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = digits(mantissa)
        || mantissa.split_once('.').is_some_and(|(a, b)| (a.is_empty() || digits(a)) && digits(b));
    let exp_ok = exp.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !(mantissa_ok && exp_ok) {
        return false;
    }
    !levels.iter().any(|l| {
        l.cmd.options.iter().any(|o| o.short.as_deref().is_some_and(|s| s.len() == 2 && s.as_bytes()[1].is_ascii_digit()))
    })
}

struct Parser {
    positional_root: bool,
    levels: Vec<Level>,
}

impl Parser {
    fn positional(&self, level: usize) -> bool {
        level == 0 && self.positional_root
    }

    /// `parseOptions`.
    fn parse_options(&mut self, level: usize, args: &[String]) -> Result<(Vec<String>, Vec<String>), i32> {
        let mut operands: Vec<String> = vec![];
        let mut unknown: Vec<String> = vec![];
        let mut to_unknown = false;
        let mut active_variadic: Option<&'static Opt> = None;
        let mut active_group: Option<String> = None;
        let mut i = 0;
        let cmd = self.levels[level].cmd;
        while i < args.len() || active_group.is_some() {
            let arg = match active_group.take() {
                Some(g) => g,
                None => {
                    i += 1;
                    args[i - 1].clone()
                }
            };
            if arg == "--" {
                let dest = if to_unknown { &mut unknown } else { &mut operands };
                if to_unknown {
                    dest.push(arg);
                }
                dest.extend(args[i..].iter().cloned());
                break;
            }
            if let Some(o) = active_variadic
                && (!maybe_option(&arg) || negative_number(&self.levels[..=level], &arg))
            {
                self.option_value(level, o, Some(arg))?;
                continue;
            }
            active_variadic = None;

            if maybe_option(&arg)
                && let Some(o) = cmd.find_option(&arg)
            {
                if o.required {
                    let value = args.get(i).cloned();
                    i += 1;
                    if value.is_none() {
                        return Err(self.error(level, &format!("error: option '{}' argument missing", o.flags)));
                    }
                    self.option_value(level, o, value)?;
                } else if o.optional {
                    let mut value = None;
                    if i < args.len() && (!maybe_option(&args[i]) || negative_number(&self.levels[..=level], &args[i])) {
                        value = Some(args[i].clone());
                        i += 1;
                    }
                    self.option_value(level, o, value)?;
                } else {
                    self.option_value(level, o, None)?;
                }
                active_variadic = o.variadic.then_some(o);
                continue;
            }

            if arg.len() > 2 && arg.starts_with('-') && !arg[1..].starts_with('-') {
                let first: String = arg.chars().take(2).collect();
                if let Some(o) = cmd.find_option(&first) {
                    let rest = arg[first.len()..].to_string();
                    // `_combineFlagAndOptionalValue` is commander's default, true.
                    if o.required || o.optional {
                        self.option_value(level, o, Some(rest))?;
                    } else {
                        self.option_value(level, o, None)?;
                        active_group = Some(format!("-{rest}"));
                    }
                    continue;
                }
            }

            if let Some(rest) = arg.strip_prefix("--")
                && let Some(eq) = rest.find('=')
                && eq > 0
            {
                let flag = &arg[..eq + 2];
                if let Some(o) = cmd.find_option(flag)
                    && (o.required || o.optional)
                {
                    self.option_value(level, o, Some(arg[eq + 3..].to_string()))?;
                    continue;
                }
            }

            if !to_unknown
                && maybe_option(&arg)
                && !(cmd.commands.is_empty() && negative_number(&self.levels[..=level], &arg))
            {
                to_unknown = true;
            }

            if self.positional(level) && operands.is_empty() && unknown.is_empty() {
                if cmd.find(&arg).is_some() {
                    operands.push(arg);
                    unknown.extend(args[i..].iter().cloned());
                    break;
                } else if cmd.has_help_command() && arg == "help" {
                    operands.push(arg);
                    operands.extend(args[i..].iter().cloned());
                    break;
                } else if cmd.default_command.is_some() {
                    unknown.push(arg);
                    unknown.extend(args[i..].iter().cloned());
                    break;
                }
            }

            if to_unknown { unknown.push(arg) } else { operands.push(arg) }
        }
        Ok((operands, unknown))
    }

    /// The `option:<name>` listener `addOption` registers, and the root's
    /// version listener.
    fn option_value(&mut self, level: usize, o: &'static Opt, val: Option<String>) -> Result<(), i32> {
        if level == 0 && o.name == "version" && !o.required && !o.optional {
            out::stdout(&format!("{}\n", version()));
            return Err(0);
        }
        let values = &mut self.levels[level].values;
        let mut val = val;
        if val.is_none()
            && let Some(p) = &o.preset_arg
        {
            val = serde_json::from_str::<Value>(p).ok().and_then(|v| v.as_str().map(str::to_string));
        }
        let old = values.get(&o.attribute_name).cloned();
        let value = match (val, o.parser.as_deref()) {
            // `Number`: kept as given; `Opts::number` converts it as `Number()` does.
            (Some(v), Some("Number")) => Value::String(v),
            // Every other parser in gmax collects repeated values.
            (Some(v), Some(_)) => match old {
                Some(Value::Array(mut prev)) => {
                    prev.push(Value::String(v));
                    Value::Array(prev)
                }
                _ => json!([v]),
            },
            (Some(v), None) if o.variadic => {
                let default = o.default_value.as_ref().map(|d| &d.value);
                match old {
                    Some(Value::Array(mut prev)) if default != Some(&Value::Array(prev.clone())) => {
                        prev.push(Value::String(v));
                        Value::Array(prev)
                    }
                    _ => json!([v]),
                }
            }
            (Some(v), None) => Value::String(v),
            (None, _) if o.negate => Value::Bool(false),
            (None, _) if o.is_boolean() || o.optional => Value::Bool(true),
            (None, _) => Value::String(String::new()),
        };
        values.insert(o.attribute_name.clone(), value);
        Ok(())
    }

    /// `_parseCommand`.
    fn parse_command(&mut self, level: usize, operands: Vec<String>, unknown: Vec<String>) -> Result<Invocation, i32> {
        let (more, unknown) = self.parse_options(level, &unknown)?;
        let mut operands = operands;
        operands.extend(more);
        let cmd = self.levels[level].cmd;
        let args: Vec<String> = operands.iter().chain(unknown.iter()).cloned().collect();

        if let Some(first) = operands.first()
            && cmd.find(first).is_some()
        {
            let name = first.clone();
            return self.dispatch(level, &name, operands[1..].to_vec(), unknown);
        }
        if cmd.has_help_command() && operands.first().map(String::as_str) == Some("help") {
            return self.dispatch_help(level, operands.get(1).cloned());
        }
        if let Some(default) = &cmd.default_command {
            self.help_if_requested(level, &unknown)?;
            return self.dispatch(level, default, operands, unknown);
        }
        if !cmd.commands.is_empty() && args.is_empty() && !cmd.has_action {
            return Err(self.help(level, true));
        }
        self.help_if_requested(level, &unknown)?;
        for o in cmd.options.iter().filter(|o| o.mandatory) {
            if self.levels[level].values.get(&o.attribute_name).is_none_or(Value::is_null) {
                return Err(self.error(level, &format!("error: required option '{}' not specified", o.flags)));
            }
        }
        if cmd.has_action {
            self.check_unknown(level, &unknown)?;
            let processed = self.process_arguments(level, &args)?;
            return Ok(self.invocation(level, processed, args));
        }
        if !operands.is_empty() {
            if !cmd.commands.is_empty() {
                return Err(self.unknown_command(level, &args[0]));
            }
            self.check_unknown(level, &unknown)?;
            let processed = self.process_arguments(level, &args)?;
            return Ok(self.invocation(level, processed, args));
        }
        if !cmd.commands.is_empty() {
            self.check_unknown(level, &unknown)?;
            return Err(self.help(level, true));
        }
        self.check_unknown(level, &unknown)?;
        let processed = self.process_arguments(level, &args)?;
        Ok(self.invocation(level, processed, args))
    }

    fn dispatch(&mut self, level: usize, name: &str, operands: Vec<String>, unknown: Vec<String>) -> Result<Invocation, i32> {
        let parent = self.levels[level].cmd;
        let Some(sub) = parent.find(name) else { return Err(self.help(level, true)) };
        let mut path = self.levels[level].path.clone();
        path.push(sub.name.as_str());
        self.levels.truncate(level + 1);
        self.levels.push(Level::new(sub, path));
        self.parse_command(level + 1, operands, unknown)
    }

    /// `_dispatchHelpCommand`.
    fn dispatch_help(&mut self, level: usize, name: Option<String>) -> Result<Invocation, i32> {
        let Some(name) = name else { return Err(self.help(level, false)) };
        let parent = self.levels[level].cmd;
        if let Some(sub) = parent.find(&name) {
            let mut path = self.levels[level].path.clone();
            path.push(sub.name.as_str());
            self.levels.truncate(level + 1);
            self.levels.push(Level::new(sub, path));
            return Err(self.help(level + 1, false));
        }
        self.dispatch(level, &name, vec![], vec!["--help".into()])
    }

    fn help_if_requested(&self, level: usize, args: &[String]) -> Result<(), i32> {
        if args.iter().any(|a| a == "-h" || a == "--help") {
            self.output_help(level, false);
            return Err(0);
        }
        Ok(())
    }

    /// `outputHelp` with its help-text events, then the exit `help()` makes.
    fn help(&self, level: usize, error: bool) -> i32 {
        self.output_help(level, error);
        i32::from(error)
    }

    fn output_help(&self, level: usize, error: bool) {
        let chain: Vec<&Cmd> = self.levels[..=level].iter().map(|l| l.cmd).collect();
        let write = |s: &str| if error { out::stderr(s) } else { out::stdout(s) };
        // Each help text is what `addHelpText`'s listener writes, its
        // newline included.
        for c in &chain {
            if let Some(t) = &c.help_text.before_all {
                write(t);
            }
        }
        let cmd = chain[level];
        if let Some(t) = &cmd.help_text.before {
            write(t);
        }
        let width = out::help_width(error);
        write(&help::format(&chain, width));
        if let Some(t) = &cmd.help_text.after {
            write(t);
        }
        for c in chain.iter().rev() {
            if let Some(t) = &c.help_text.after_all {
                write(t);
            }
        }
    }

    /// `error()`: the message on stderr and exit 1.
    fn error(&self, _level: usize, message: &str) -> i32 {
        out::stderr(&format!("{message}\n"));
        1
    }

    fn check_unknown(&self, level: usize, unknown: &[String]) -> Result<(), i32> {
        let cmd = self.levels[level].cmd;
        let Some(flag) = unknown.first() else { return Ok(()) };
        if cmd.allow_unknown_option {
            return Ok(());
        }
        let mut suggestion = String::new();
        if flag.starts_with("--") {
            let mut candidates: Vec<String> = vec![];
            let mut l = level as isize;
            while l >= 0 {
                let c = self.levels[l as usize].cmd;
                candidates.extend(help::visible_options(c).iter().filter_map(|o| o.long.clone()));
                l -= 1;
                if l >= 0 && self.positional(l as usize) {
                    break;
                }
            }
            suggestion = suggest_similar(flag, &candidates);
        }
        Err(self.error(level, &format!("error: unknown option '{flag}'{suggestion}")))
    }

    fn unknown_command(&self, level: usize, name: &str) -> i32 {
        let cmd = self.levels[level].cmd;
        let mut candidates = vec![];
        for c in cmd.commands.iter().filter(|c| !c.hidden) {
            candidates.push(c.name.clone());
            if let Some(a) = c.aliases.first() {
                candidates.push(a.clone());
            }
        }
        if cmd.has_help_command() {
            candidates.push("help".into());
        }
        let suggestion = suggest_similar(name, &candidates);
        self.error(level, &format!("error: unknown command '{name}'{suggestion}"))
    }

    /// `_processArguments`.
    fn process_arguments(&self, level: usize, args: &[String]) -> Result<Vec<Value>, i32> {
        let cmd = self.levels[level].cmd;
        for (i, a) in cmd.arguments.iter().enumerate() {
            if a.required && args.get(i).is_none() {
                return Err(self.error(level, &format!("error: missing required argument '{}'", a.name)));
            }
        }
        let variadic_last = cmd.arguments.last().is_some_and(|a| a.variadic);
        if !variadic_last && args.len() > cmd.arguments.len() && !cmd.allow_excess_arguments {
            let expected = cmd.arguments.len();
            let s = if expected == 1 { "" } else { "s" };
            let for_sub = if level > 0 { format!(" for '{}'", cmd.name) } else { String::new() };
            return Err(self.error(
                level,
                &format!(
                    "error: too many arguments{for_sub}. Expected {expected} argument{s} but got {}: {}.",
                    args.len(),
                    args.join(", ")
                ),
            ));
        }
        Ok(cmd
            .arguments
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let default = a.default_value.as_ref().map(|d| d.value.clone());
                if a.variadic {
                    if i < args.len() {
                        json!(args[i..])
                    } else {
                        default.unwrap_or_else(|| json!([]))
                    }
                } else {
                    args.get(i).map(|v| Value::String(v.clone())).or(default).unwrap_or(Value::Null)
                }
            })
            .collect())
    }

    fn invocation(&self, level: usize, args: Vec<Value>, raw: Vec<String>) -> Invocation {
        let globals = self.levels[0].values.clone();
        let mut opts = self.levels[level].values.clone();
        // The root's preAction hook: `--store` stands in for an unset `root`.
        if let Some(store) = globals.get("store").filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            && opts.get("root").is_none_or(Value::is_null)
        {
            opts.insert("root".into(), store.clone());
        }
        Invocation { path: self.levels[level].path.clone(), cmd: self.levels[level].cmd, opts, globals, args, raw }
    }
}

/// `editDistance` (Damerau-Levenshtein, capped at 3), over UTF-16 units.
fn edit_distance(a: &[u16], b: &[u16]) -> usize {
    const MAX: usize = 3;
    if a.len().abs_diff(b.len()) > MAX {
        return a.len().max(b.len());
    }
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for j in 1..=b.len() {
        for i in 1..=a.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// `suggestSimilar`.
pub fn suggest_similar(word: &str, candidates: &[String]) -> String {
    if candidates.is_empty() {
        return String::new();
    }
    let mut unique: Vec<String> = vec![];
    for c in candidates {
        if !unique.contains(c) {
            unique.push(c.clone());
        }
    }
    let options = word.starts_with("--");
    let word = if options { &word[2..] } else { word };
    let unique: Vec<String> = if options { unique.iter().map(|c| c.get(2..).unwrap_or("").to_string()).collect() } else { unique };
    let w: Vec<u16> = word.encode_utf16().collect();
    let mut similar: Vec<String> = vec![];
    let mut best = 3usize;
    for c in &unique {
        let cu: Vec<u16> = c.encode_utf16().collect();
        if cu.len() <= 1 {
            continue;
        }
        let distance = edit_distance(&w, &cu);
        let length = w.len().max(cu.len()) as f64;
        if (length - distance as f64) / length > 0.4 {
            if distance < best {
                best = distance;
                similar = vec![c.clone()];
            } else if distance == best {
                similar.push(c.clone());
            }
        }
    }
    similar.sort_by(|a, b| out::locale_compare(a, b));
    if options {
        similar = similar.iter().map(|c| format!("--{c}")).collect();
    }
    match similar.len() {
        0 => String::new(),
        1 => format!("\n(Did you mean {}?)", similar[0]),
        _ => format!("\n(Did you mean one of {}?)", similar.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_match_commanders() {
        let c = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(suggest_similar("--agnt", &c(&["--agent", "--root", "--help"])), "\n(Did you mean --agent?)");
        assert_eq!(suggest_similar("--x", &c(&["--agent"])), "");
        assert_eq!(suggest_similar("lst", &c(&["list", "last"])), "\n(Did you mean one of last, list?)");
    }

    #[test]
    fn negative_numbers() {
        let levels = vec![Level::new(root(), vec![])];
        assert!(negative_number(&levels, "-5"));
        assert!(negative_number(&levels, "-.5e+3"));
        assert!(!negative_number(&levels, "-x"));
        assert!(!negative_number(&levels, "-5."));
    }
}
