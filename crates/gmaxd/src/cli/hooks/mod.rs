//! R6-4b, the plugin hooks as `gmaxd hook <name>`, each reading the hook's
//! JSON on stdin as `plugins/grepmax/hooks/<name>.js` does. They are not
//! `gmax hook ...`: Node reads that as a search for "hook".

pub fn run(argv: &[String]) -> i32 {
    super::out::error(&format!("gmaxd hook: not yet ported: {}", argv.join(" ")));
    2
}
