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
  '    helper_from_lib();',
  '    helper_from_workspace();',
  '    missing_function();',
  '}',
  '',
].join('\n');
writeFileSync(join(dir, 'main.can'), mainSource);
writeFileSync(join(dir, 'lib.cin'), 'void helper_from_lib()\n{\n}\n');
writeFileSync(join(dir, 'other.cin'), 'void helper_from_workspace()\n{\n}\n');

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

let response = await request('textDocument/definition', {
  textDocument: { uri: mainUri },
  position: positionOf('helper_from_lib('),
});
check(
  Array.isArray(response.result) && response.result.length === 1,
  `included definition should return 1 location, got ${JSON.stringify(response)}`,
);
check(
  decodeURIComponent(response.result[0].uri).endsWith('/lib.cin'),
  `included definition should point to lib.cin, got ${response.result[0].uri}`,
);

response = await request('textDocument/definition', {
  textDocument: { uri: mainUri },
  position: positionOf('helper_from_workspace('),
});
check(
  Array.isArray(response.result) && decodeURIComponent(response.result[0].uri).endsWith('/other.cin'),
  `workspace definition should point to other.cin, got ${JSON.stringify(response)}`,
);

response = await request('textDocument/definition', {
  textDocument: { uri: mainUri },
  position: positionOf('missing_function('),
});
check(response.result === null, `missing function should return null, got ${JSON.stringify(response)}`);

await request('shutdown', null);
notify('exit', null);
proc.kill();
rmSync(dir, { recursive: true, force: true });
console.log('smoke test passed');
process.exit(0);
