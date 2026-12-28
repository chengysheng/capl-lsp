// End-to-end smoke test for capl-lsp over LSP stdio.
// Usage: node scripts/smoke-test.mjs [path-to-capl-lsp-exe]
import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const exe = process.argv[2] ?? resolve('target/release/capl-lsp.exe');
const dir = mkdtempSync(join(tmpdir(), 'capl-lsp-smoke-'));

const mainSource = [
  'includes',
  '{',
  '    #include "lib.cin"',
  '}',
  '',
  'void MainTest()',
  '{',
  '    int local_value = g_shared + g_workspace_var;',
  '    helper_from_lib(local_value);',
  '    helper_from_workspace();',
  '    missing_function();',
  '}',
  '',
].join('\n');
writeFileSync(join(dir, 'main.can'), mainSource);
writeFileSync(
  join(dir, 'lib.cin'),
  [
    'variables',
    '{',
    '    int g_shared;',
    '}',
    '',
    'void helper_from_lib(int value)',
    '{',
    '    g_shared = value;',
    '}',
    '',
  ].join('\n'),
);
writeFileSync(
  join(dir, 'other.cin'),
  ['variables', '{', '    int g_workspace_var;', '}', '', 'void helper_from_workspace()', '{', '    g_workspace_var++;', '}', ''].join('\n'),
);

const mainUri = pathToFileURL(join(dir, 'main.can')).href;
const proc = spawn(exe, [], { stdio: ['pipe', 'pipe', 'pipe'] });

let buffer = Buffer.alloc(0);
const pending = new Map();
let nextId = 1;

proc.stdout.on('data', (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  while (true) {
    const headerEnd = buffer.indexOf('\r\n\r\n');
    if (headerEnd < 0) break;
    const header = buffer.subarray(0, headerEnd).toString('ascii');
    const match = /content-length:\s*(\d+)/i.exec(header);
    if (!match) throw new Error(`missing Content-Length header: ${header}`);
    const length = Number(match[1]);
    if (buffer.length < headerEnd + 4 + length) break;
    const body = buffer.subarray(headerEnd + 4, headerEnd + 4 + length).toString('utf8');
    buffer = buffer.subarray(headerEnd + 4 + length);
    const message = JSON.parse(body);
    if (message.id !== undefined && pending.has(message.id)) {
      pending.get(message.id)(message);
      pending.delete(message.id);
    }
  }
});
proc.stderr.on('data', (data) => process.stderr.write(data));

function send(message) {
  const text = JSON.stringify(message);
  proc.stdin.write(`Content-Length: ${Buffer.byteLength(text, 'utf8')}\r\n\r\n${text}`);
}
function request(method, params) {
  const id = nextId++;
  return new Promise((resolveResponse) => {
    pending.set(id, resolveResponse);
    send({ jsonrpc: '2.0', id, method, params });
  });
}
function notify(method, params) {
  send({ jsonrpc: '2.0', method, params });
}
function fail(message) {
  console.error(`FAIL: ${message}`);
  proc.kill();
  rmSync(dir, { recursive: true, force: true });
  process.exit(1);
}
function check(condition, message) {
  if (!condition) fail(message);
}

const rootUri = pathToFileURL(dir).href;
const init = await request('initialize', {
  processId: process.pid,
  rootUri,
  capabilities: {},
  workspaceFolders: [{ uri: rootUri, name: 'smoke' }],
});
check(init.result?.capabilities?.definitionProvider === true, 'definitionProvider capability');
notify('initialized', {});
notify('textDocument/didOpen', {
  textDocument: { uri: mainUri, languageId: 'capl', version: 1, text: mainSource },
});

const lines = mainSource.split('\n');
const positionOf = (needle) => {
  const line = lines.findIndex((text) => text.includes(needle));
  const character = lines[line].indexOf(needle) + 1;
  return { line, character };
};
const positionIn = (lineNeedle, word) => {
  const line = lines.findIndex((text) => text.includes(lineNeedle));
  return { line, character: lines[line].indexOf(word) + 1 };
};
const definition = (position) =>
  request('textDocument/definition', { textDocument: { uri: mainUri }, position });
const baseName = (uri) => decodeURIComponent(uri).split('/').pop();

let response = await definition(positionOf('helper_from_lib('));
check(
  Array.isArray(response.result) && response.result.length === 1,
  `included function should return 1 location, got ${JSON.stringify(response)}`,
);
check(baseName(response.result[0].uri) === 'lib.cin', `included function should point to lib.cin, got ${response.result[0].uri}`);

response = await definition(positionOf('helper_from_workspace('));
check(
  Array.isArray(response.result) && baseName(response.result[0].uri) === 'other.cin',
  `workspace function should point to other.cin, got ${JSON.stringify(response)}`,
);

response = await definition(positionOf('missing_function('));
check(response.result === null, `missing function should return null, got ${JSON.stringify(response)}`);

// Variables: global from included file, global from workspace, local variable.
response = await definition(positionIn('int local_value', 'g_shared'));
check(
  Array.isArray(response.result) && baseName(response.result[0].uri) === 'lib.cin',
  `included variable should point to lib.cin, got ${JSON.stringify(response)}`,
);

response = await definition(positionIn('int local_value', 'g_workspace_var'));
check(
  Array.isArray(response.result) && baseName(response.result[0].uri) === 'other.cin',
  `workspace variable should point to other.cin, got ${JSON.stringify(response)}`,
);

response = await definition(positionIn('helper_from_lib(local_value)', 'local_value'));
check(
  Array.isArray(response.result) && baseName(response.result[0].uri) === 'main.can',
  `local variable should point to main.can, got ${JSON.stringify(response)}`,
);
check(
  response.result[0].range.start.line === lines.findIndex((text) => text.includes('int local_value')),
  `local variable should point to its declaration line, got ${JSON.stringify(response.result[0].range)}`,
);

await request('shutdown', null);
notify('exit', null);
proc.kill();
rmSync(dir, { recursive: true, force: true });
console.log('smoke test passed');
process.exit(0);
