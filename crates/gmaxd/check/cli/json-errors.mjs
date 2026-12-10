// Records JSON.parse's error message for malformed inputs into
// json-errors.json, which `js_json`'s test compares against:
//   node crates/gmaxd/check/cli/json-errors.mjs
import * as fs from "node:fs";
const inputs = [
  "", " ", "{", "[", "}", "]", "{}x", "[] []", '{"a"}', '{"a":}', '{"a":1,}', '{"a":1 "b":2}', '{a:1}', "{,}",
  "[1,]", "[1 2]", "[,1]", "tru", "trux", "nul", "falsy", "undefined", "NaN", "Infinity", "[object Object]",
  "-", "-a", "01", "1.", "1.e5", "1e", "1e+", "1ex", '"abc', '"a\\x"', '"a\\u12g4"', '"a\\u12', '"a\nb"', '"\\',
  "x", "hello world", "abcdefghijklmnopqrstuvwxyz", '{"projects": [1, 2, 3], "x": y}', '[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, x]',
  '{"aaaaaaaaaaaaaaaaaaaaaaaaaaa": x, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb": 1}', "[\n  1,\n  2\n  3\n]", '{\n"a": 1,\n"b": }',
  "[1]\n\nx", '"é" x', '{"é": ü}', "﻿{}", "[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]]", '{"a": tr}', '{"a": nulll}',
  '{"a":1', "[1", '{"a"', '{"a":1,', '{"a":', '"\\u', "{ ", '{"a" ', "[1, ", "-1.5e", '{"a":1,"b"', " \n ",
];
const out = inputs.map((input) => {
  try {
    JSON.parse(input);
    return { input, error: null };
  } catch (e) {
    return { input, error: e.message };
  }
});
fs.writeFileSync(new URL("./json-errors.json", import.meta.url), `${JSON.stringify(out, null, 1)}\n`);
console.log(`${out.length} inputs, ${process.version}`);
