//! `isBuiltinCallee` (`src/lib/graph/callsites.ts`): names that read as callees
//! but are JavaScript and TypeScript builtins.

const BUILTIN_CALLEES: &[&str] = &[
    "toString", "valueOf", "hasOwnProperty", "push", "pop", "shift", "unshift", "slice", "splice", "concat",
    "join", "map", "filter", "reduce", "forEach", "find", "findIndex", "some", "every", "includes", "indexOf",
    "lastIndexOf", "sort", "reverse", "flat", "flatMap", "keys", "values", "entries", "fill", "split", "trim",
    "trimStart", "trimEnd", "replace", "replaceAll", "match", "matchAll", "test", "exec", "padStart",
    "padEnd", "repeat", "charAt", "charCodeAt", "codePointAt", "startsWith", "endsWith", "toLowerCase",
    "toUpperCase", "substring", "substr", "localeCompare", "normalize", "get", "set", "has", "add", "delete",
    "clear", "trunc", "floor", "ceil", "round", "abs", "min", "max", "random", "pow", "sqrt", "log2", "log10",
    "sign", "now", "parse", "parseInt", "parseFloat", "isInteger", "isFinite", "isNaN", "toFixed",
    "toISOString", "then", "catch", "finally", "resolve", "reject", "all", "allSettled", "race", "any",
    "call", "apply", "bind", "JSON", "stringify", "Math", "Date", "Promise", "Array", "Object", "String",
    "Number", "Boolean", "Symbol", "RegExp", "Error", "TypeError", "RangeError", "Map", "Set", "WeakMap",
    "WeakSet", "Buffer", "URL", "URLSearchParams", "isArray", "from", "of", "assign", "freeze", "create",
    "getOwnPropertyNames", "fromEntries", "setTimeout", "setInterval", "clearTimeout", "clearInterval",
    "queueMicrotask", "structuredClone", "fetch", "console", "process", "require", "encodeURIComponent",
    "decodeURIComponent", "encodeURI", "decodeURI", "atob", "btoa", "warn", "info", "debug", "trace", "table",
    "dir", "group", "groupEnd", "assert", "time", "timeEnd",
];

pub fn is_builtin_callee(name: &str) -> bool {
    BUILTIN_CALLEES.contains(&name)
}
