//! Node's command tree, dumped from commander by `check/cli/table.ts` into
//! `table.json`: every command, argument, option, default and help text in
//! commander's order. Regenerate it whenever `src/commands/` changes.

use serde::Deserialize;
use serde_json::Value;
use std::sync::OnceLock;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Default {
    /// `JSON.stringify(defaultValue)`, as help prints it.
    pub json: Option<String>,
    pub value: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opt {
    pub flags: String,
    pub description: String,
    pub short: Option<String>,
    pub long: Option<String>,
    pub name: String,
    pub attribute_name: String,
    pub required: bool,
    pub optional: bool,
    pub variadic: bool,
    pub negate: bool,
    pub mandatory: bool,
    pub hidden: bool,
    pub parser: Option<String>,
    pub default_value: Option<Default>,
    pub default_value_description: Option<String>,
    pub preset_arg: Option<String>,
    pub env_var: Option<String>,
    pub choices: Option<Vec<String>>,
    pub help_group: Option<String>,
}

impl Opt {
    /// `option.is(arg)`.
    pub fn is(&self, arg: &str) -> bool {
        self.short.as_deref() == Some(arg) || self.long.as_deref() == Some(arg)
    }

    pub fn is_boolean(&self) -> bool {
        !self.required && !self.optional && !self.negate
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Arg {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub variadic: bool,
    pub default_value: Option<Default>,
    pub default_value_description: Option<String>,
    pub choices: Option<Vec<String>>,
}

impl Arg {
    /// `humanReadableArgName`.
    pub fn human(&self) -> String {
        let name = format!("{}{}", self.name, if self.variadic { "..." } else { "" });
        if self.required { format!("<{name}>") } else { format!("[{name}]") }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpText {
    pub before_all: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub after_all: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cmd {
    pub name: String,
    pub description: String,
    pub summary: Option<String>,
    pub usage: Option<String>,
    pub hidden: bool,
    pub aliases: Vec<String>,
    pub help_group: Option<String>,
    pub has_action: bool,
    pub allow_unknown_option: bool,
    pub allow_excess_arguments: bool,
    pub default_command: Option<String>,
    pub arguments: Vec<Arg>,
    pub options: Vec<Opt>,
    pub help_text: HelpText,
    pub commands: Vec<Cmd>,
}

impl Cmd {
    /// `_findCommand`.
    pub fn find(&self, name: &str) -> Option<&Cmd> {
        if name.is_empty() {
            return None;
        }
        self.commands.iter().find(|c| c.name == name || c.aliases.iter().any(|a| a == name))
    }

    /// `_findOption`.
    pub fn find_option(&self, arg: &str) -> Option<&Opt> {
        self.options.iter().find(|o| o.is(arg))
    }

    /// `_getHelpCommand()`: the implicit `help [command]`.
    pub fn has_help_command(&self) -> bool {
        !self.commands.is_empty() && !self.has_action && self.find("help").is_none()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    #[serde(flatten)]
    root: Cmd,
    agent_cheatsheet: String,
}

static TABLE: OnceLock<Table> = OnceLock::new();

fn table() -> &'static Table {
    TABLE.get_or_init(|| serde_json::from_str(include_str!("table.json")).expect("the command table parses"))
}

/// The root command, `gmax`.
pub fn root() -> &'static Cmd {
    &table().root
}

/// `AGENT_CHEATSHEET` (`src/lib/help/agent-cheatsheet.ts`).
pub fn agent_cheatsheet() -> &'static str {
    &table().agent_cheatsheet
}

/// The package version, as `program.version()` reads it from `package.json`.
pub fn version() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        let pkg: Value = serde_json::from_str(include_str!("../../../../package.json")).expect("package.json parses");
        pkg["version"].as_str().unwrap_or_default().to_string()
    })
}
