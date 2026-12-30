// node tools/lsp/tests/editor.mjs SERVER [REFERENCE]
// Drive the executable with the same protocol library as the VS Code client.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createRequire } from 'node:module';
import { test } from 'node:test';

const require = createRequire(new URL('../../../editors/vscode/package.json', import.meta.url));
const lsp = require('vscode-languageserver-protocol/node');

async function session(executable) {
  const child = spawn(executable, ['--stdio'], { stdio: ['pipe', 'pipe', 'inherit'], timeout: 10000 });
  const exited = once(child, 'exit');
  const client = lsp.createProtocolConnection(child.stdout, child.stdin);
  const transcript = [];
  const request = async (method, params) => {
    const result = await client.sendRequest(method.type, params);
    transcript.push(result);
    return result;
  };
  const update = async (method, params) => {
    const handlers = [];
    const publication = new Promise((resolve, reject) => {
      handlers.push(client.onNotification(lsp.PublishDiagnosticsNotification.type, resolve));
      handlers.push(client.onNotification(lsp.ShowMessageNotification.type, ({ message }) => reject(new Error(message))));
      handlers.push(client.onClose(() => reject(new Error('disconnected waiting for diagnostics'))));
    });
    await client.sendNotification(method.type, params);
    const data = await publication.finally(() => handlers.forEach(h => h.dispose()));
    assert.equal(data.uri, params.textDocument.uri);
    transcript.push(data);
    return data.diagnostics;
  };
  const textDocument = { uri: 'file:///tmp/gale%20editor/main.gl' };
  const at = (line, character) => ({ textDocument, position: { line, character } });
  const change = (version, ...texts) => update(lsp.DidChangeTextDocumentNotification, {
    textDocument: { ...textDocument, version }, contentChanges: texts.map(text => ({ text })),
  });
  client.listen();
  try {
    const init = await request(lsp.InitializeRequest, { processId: process.pid, rootUri: null, capabilities: {} });
    assert.equal(init.capabilities.textDocumentSync, lsp.TextDocumentSyncKind.Full);
    assert.deepEqual(init.capabilities.completionProvider.triggerCharacters, ['.']);
    await client.sendNotification(lsp.InitializedNotification.type, {});
    const text = 'type Point = { x: float, y: float }\nfunction f(p: Point): float {\n  return p.x\n}\n';
    assert.deepEqual(await update(lsp.DidOpenTextDocumentNotification, {
      textDocument: { ...textDocument, languageId: 'gale', version: 1, text },
    }), []);
    const items = await request(lsp.CompletionRequest, at(2, 11));
    assert.deepEqual(items.map(i => i.label), ['x', 'y']);
    const hover = await request(lsp.HoverRequest, at(2, 9));
    assert.match(hover.contents.value, /\(parameter\) p: Point/);
    const def = await request(lsp.DefinitionRequest, at(2, 11));
    assert.deepEqual(def.range.start, { line: 0, character: 15 });
    const symbols = await request(lsp.DocumentSymbolRequest, { textDocument });
    assert.equal(symbols[0].name, 'Point');
    assert.equal(symbols[0].children.length, 2);

    const syntax = await change(2, 'function f(): bool {\n  return 1 === 2\n}\n');
    assert.equal(syntax.length, 1);
    assert.deepEqual(syntax[0].range.start, { line: 1, character: 11 });
    assert.match(syntax[0].message, /help:/);
    const type = await change(3, text, 'function f(): int {\n  return "x"\n}\n');
    assert.equal(type.length, 1);
    assert.match(type[0].message, /expected `int`, found `string`/);

    const prefix = 'function u(n: int): int { const label = "é\u{10400}"; return ';
    await change(4, prefix + 'n }');
    const unicode = await request(lsp.HoverRequest, at(0, prefix.length));
    assert.deepEqual(unicode.range.start, { line: 0, character: prefix.length });
    // Resolve a percent-escaped import from another buffer, then invalidate
    // that overlay by editing it before rechecking the original document.
    const lib = { uri: 'file:///tmp/gale%20editor/math%20lib.gl' };
    assert.deepEqual(await update(lsp.DidOpenTextDocumentNotification, {
      textDocument: { ...lib, languageId: 'gale', version: 1, text: 'export function one(): int { return 1 }' },
    }), []);
    const importing = 'import { one } from "./math lib"\nfunction f(): int { return one() }';
    assert.deepEqual(await change(5, importing), []);
    assert.deepEqual(await update(lsp.DidChangeTextDocumentNotification, {
      textDocument: { ...lib, version: 2 }, contentChanges: [{ text: 'export function one(): bool { return true }' }],
    }), []);
    assert.match((await change(6, importing))[0].message, /expected `int`, found `bool`/);
    assert.deepEqual(await update(lsp.DidCloseTextDocumentNotification, { textDocument: lib }), []);
    assert.deepEqual(await update(lsp.DidCloseTextDocumentNotification, { textDocument }), []);
    assert.equal(await request(lsp.HoverRequest, at(0, prefix.length)), null);
    await request(lsp.ShutdownRequest);
    await client.sendNotification(lsp.ExitNotification.type);
    assert.deepEqual(await exited, [0, null]);
    return transcript;
  } finally {
    client.dispose();
    if (child.exitCode === null) child.kill();
  }
}

test('full editor session over stdio', { timeout: 15000 }, async () => {
  const transcript = await session(process.argv[2]);
  if (process.argv[3]) assert.deepEqual(transcript, await session(process.argv[3]));
});
