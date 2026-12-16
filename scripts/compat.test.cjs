const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const { mount, refresh } = require("./compat.cjs");

function fixture(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-compat-test-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const [pin, tools, compat, dest] = ["pin", "tools", "compat", "workspace"].map(name => path.join(dir, name));
  for (const layer of [pin, tools, compat]) fs.mkdirSync(layer);
  const write = (layer, name, text) => {
    const file = path.join(layer, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
  };
  const read = name => fs.readFileSync(path.join(dest, name), "utf8");
  const update = name => refresh([pin, tools, compat], dest, name);
  return { pin, tools, compat, dest, write, read, update };
}

test("white-box source uses current edits and keeps the pin intact", t => {
  const { pin, tools, compat, dest, write, read, update } = fixture(t);
  write(pin, "commands/add.ts", "original");
  write(pin, "lib/store.ts", "pin only");
  write(pin, "lib/shared.ts", "old tool");
  write(tools, "lib/shared.ts", "current tool");
  write(compat, "commands/add.ts", "pending edit");
  write(compat, "lib/policy.ts", "pending policy");
  mount(dest, [tools, compat], undefined, pin);
  assert.equal(read("commands/add.ts"), "pending edit");
  assert.equal(read("lib/store.ts"), "pin only");
  assert.equal(read("lib/shared.ts"), "current tool");
  assert.equal(read("lib/policy.ts"), "pending policy");
  assert.equal(fs.readFileSync(path.join(pin, "commands/add.ts"), "utf8"), "original");

  fs.unlinkSync(path.join(compat, "commands/add.ts"));
  update(path.join("commands", "add.ts"));
  assert.equal(read("commands/add.ts"), "original");
  write(tools, "lib/shared.ts", "edited tool");
  fs.unlinkSync(path.join(compat, "lib/policy.ts"));
  update("lib");
  assert.equal(read("lib/store.ts"), "pin only");
  assert.equal(read("lib/shared.ts"), "edited tool");
  assert.equal(fs.existsSync(path.join(dest, "lib/policy.ts")), false);
});

test("refresh ignores local secrets, symlinks and paths outside the workspace", t => {
  const { pin, tools, compat, dest, write, update } = fixture(t);
  write(pin, "keep.ts", "untouched");
  write(tools, ".env", "private");
  write(compat, "node_modules/local.ts", "local");
  fs.symlinkSync(pin, path.join(compat, "linked"), "dir");
  mount(dest, [tools, compat], undefined, pin);
  update(".env");
  update(path.join("node_modules", "local.ts"));
  update(path.join("linked", "keep.ts"));
  update(path.join("..", "pin", "keep.ts"));
  update(path.join(pin, "keep.ts"));
  assert.deepEqual(fs.readdirSync(dest), ["keep.ts"]);
  assert.equal(fs.readFileSync(path.join(pin, "keep.ts"), "utf8"), "untouched");
});
