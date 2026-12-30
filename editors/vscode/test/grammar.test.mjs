// Tokenizes Gale code with the same TextMate engine that VS Code uses,
// and checks the scope of selected tokens.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import oniguruma from "vscode-oniguruma";
import vsctm from "vscode-textmate";

const here = path.dirname(fileURLToPath(import.meta.url));
const grammarPath = path.join(here, "../syntaxes/gale.tmLanguage.json");
const wasm = fs.readFileSync(path.join(here, "../node_modules/vscode-oniguruma/release/onig.wasm"));
await oniguruma.loadWASM(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength));

const registry = new vsctm.Registry({
  onigLib: Promise.resolve({
    createOnigScanner: (sources) => new oniguruma.OnigScanner(sources),
    createOnigString: (s) => new oniguruma.OnigString(s),
  }),
  loadGrammar: async (scope) =>
    scope === "source.gale" ? vsctm.parseRawGrammar(fs.readFileSync(grammarPath, "utf8"), grammarPath) : null,
});
const grammar = await registry.loadGrammar("source.gale");

function tokenize(text) {
  let state = vsctm.INITIAL;
  const tokens = [];
  for (const line of text.split("\n")) {
    const result = grammar.tokenizeLine(line, state);
    for (const t of result.tokens) {
      tokens.push({ text: line.slice(t.startIndex, t.endIndex), scope: t.scopes.at(-1) });
    }
    state = result.ruleStack;
  }
  return tokens;
}

const cases = [
  ["function scale(inout self, k: float): void {", {
    function: "storage.type.function.gale",
    scale: "entity.name.function.gale",
    inout: "storage.modifier.gale",
    self: "variable.language.self.gale",
    float: "support.type.primitive.gale",
  }],
  ["export type Point = { x: float }", {
    export: "keyword.control.import.gale",
    type: "storage.type.gale",
    Point: "entity.name.type.gale",
  }],
  ["impl<T> Pair<T> {", { impl: "storage.type.gale", Pair: "entity.name.type.gale" }],
  ["if (a === b) return 0x1F", {
    if: "keyword.control.gale",
    "===": "invalid.illegal.gale",
    return: "keyword.control.gale",
    "0x1F": "constant.numeric.hex.gale",
  }],
  ["p.scale(2.5) // done", {
    scale: "entity.name.function.call.gale",
    "2.5": "constant.numeric.decimal.gale",
    "// done": "comment.line.double-slash.gale",
  }],
  ["const n = p.x ?? 0", { const: "storage.type.gale", x: "variable.other.property.gale", "??": "keyword.operator.optional.gale" }],
  ["addTax(&prices, 0.2)", { addTax: "entity.name.function.call.gale", "&": "keyword.operator.reference.gale" }],
  ["const s = `hi ${name}!`", {
    "hi ": "string.template.gale",
    "${": "punctuation.definition.template-expression.begin.gale",
    "!": "string.template.gale",
  }],
  ["var x = undefined", { var: "invalid.illegal.gale", undefined: "invalid.illegal.gale" }],
  ["const t = \"a\\n\"", { "\\n": "constant.character.escape.gale" }],
];

let failures = 0;
for (const [code, expected] of cases) {
  const tokens = tokenize(code);
  for (const [text, scope] of Object.entries(expected)) {
    const token = tokens.find((t) => t.text === text);
    try {
      assert.ok(token, `no token ${JSON.stringify(text)}`);
      assert.equal(token.scope, scope, `${JSON.stringify(text)} in ${JSON.stringify(code)}`);
    } catch (e) {
      failures++;
      console.error(`FAIL ${e.message}\n  tokens: ${JSON.stringify(tokens.map((t) => [t.text, t.scope]))}`);
    }
  }
}

// The examples contain no TypeScript-only syntax, so nothing in them may be marked invalid.
const examples = path.join(here, "../../../docs/examples");
for (const file of fs.readdirSync(examples).filter((f) => f.endsWith(".gl"))) {
  const bad = tokenize(fs.readFileSync(path.join(examples, file), "utf8")).filter((t) => t.scope.startsWith("invalid"));
  if (bad.length) {
    failures++;
    console.error(`FAIL ${file}: marked invalid: ${bad.map((t) => t.text).join(", ")}`);
  }
}

if (failures) {
  console.error(`${failures} grammar check(s) failed`);
  process.exit(1);
}
console.log(`grammar: ${cases.length} cases and all examples passed`);
