// Historical exporter only. Maintain Rust table.json directly.
import type { Argument, Command, Option } from "commander";
const { root } = require("../../../../scripts/reference.cjs").reference();
const { program } = require(root + "/dist/cli-program.js") as { program: Command };
const { AGENT_CHEATSHEET } = require(root + "/dist/lib/help/agent-cheatsheet.js");

type Any = Record<string, any>;

function option(o: Option): Any {
  const x = o as Any;
  return {
    flags: o.flags,
    description: o.description,
    short: o.short ?? null,
    long: o.long ?? null,
    name: o.name(),
    attributeName: o.attributeName(),
    required: o.required,
    optional: o.optional,
    variadic: o.variadic,
    negate: o.negate,
    mandatory: o.mandatory,
    hidden: o.hidden,
    hasParser: typeof x.parseArg === "function",
    parser: typeof x.parseArg === "function" ? (x.parseArg.name || "anonymous") : null,
    defaultValue: o.defaultValue === undefined ? null : { json: JSON.stringify(o.defaultValue) ?? null, value: o.defaultValue },
    defaultValueDescription: o.defaultValueDescription ?? null,
    presetArg: o.presetArg === undefined ? null : JSON.stringify(o.presetArg),
    envVar: o.envVar ?? null,
    choices: o.argChoices ?? null,
    helpGroup: x.helpGroupHeading ?? null,
  };
}

function argument(a: Argument): Any {
  const x = a as Any;
  return {
    name: a.name(),
    description: a.description,
    required: a.required,
    variadic: a.variadic,
    hasParser: typeof x.parseArg === "function",
    defaultValue: a.defaultValue === undefined ? null : { json: JSON.stringify(a.defaultValue) ?? null, value: a.defaultValue },
    defaultValueDescription: a.defaultValueDescription ?? null,
    choices: x.argChoices ?? null,
  };
}

function helpText(c: Command): Any {
  const out: Any = {};
  for (const position of ["beforeAll", "before", "after", "afterAll"]) {
    let text = "";
    (c as Any).emit(`${position}Help`, { error: false, command: c, write: (s: string) => (text += s) });
    out[position] = text || null;
  }
  return out;
}

function command(c: Command): Any {
  const x = c as Any;
  return {
    name: c.name(),
    description: c.description(),
    summary: c.summary() || null,
    usage: x._usage ?? null,
    hidden: !!x._hidden,
    aliases: c.aliases(),
    helpGroup: x._helpGroupHeading ?? null,
    hasAction: typeof x._actionHandler === "function",
    allowUnknownOption: !!x._allowUnknownOption,
    allowExcessArguments: !!x._allowExcessArguments,
    defaultCommand: x._defaultCommandName ?? null,
    // The root version comes from Cargo, independent of the Node snapshot.
    version: c === program ? null : x._version ?? null,
    arguments: c.registeredArguments.map(argument),
    options: c.options.map(option),
    helpText: helpText(c),
    commands: c.commands.map(command),
  };
}

process.stdout.write(
  `${JSON.stringify({ ...command(program), agentCheatsheet: AGENT_CHEATSHEET }, null, 1)}\n`,
);
