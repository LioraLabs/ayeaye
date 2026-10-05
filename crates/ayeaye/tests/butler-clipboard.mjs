// No Pi installation or desktop needed: exercise the registered tool at its I/O boundaries.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';

const source = await readFile(new URL('../src/butler.ts', import.meta.url), 'utf8');
const stub = new Proxy(() => ({}), { get: () => stub });
globalThis.clipboardTestType = stub;
process.env.WAYLAND_DISPLAY = 'wayland-test';
process.env.AYEAYE_BUTLER_BACKEND = 'https://backend.example';
const commands = [];
let types = 'text/plain';
let value = Buffer.from('a note');
globalThis.clipboardTestExec = async (program, args, options) => {
  commands.push({ program, args, options });
  assert.equal(options.timeout, 5000);
  assert.equal(options.maxBuffer, 10 * 1024 * 1024);
  return { stdout: args.includes('--list-types') ? Buffer.from(types) : value };
};
const transformed = stripTypeScriptTypes(source
  .replace('import { Type } from "@earendil-works/pi-ai";', 'const Type = globalThis.clipboardTestType;')
  .replace('const exec = promisify(execFile);', 'const exec = globalThis.clipboardTestExec;'));
const { default: register } = await import(`data:text/javascript;base64,${Buffer.from(transformed).toString('base64')}`);
let tool;
register({ registerTool(t) { if (t.name === 'clipboard') tool = t; } });
const read = () => tool.execute('test', {});
let fetches = [];
globalThis.fetch = async (url, options) => {
  fetches.push({ url: String(url), options });
  assert.equal(options.redirect, 'error');
  if (String(url).startsWith('https://paste.gilbert.haus/')) return new Response(Buffer.from('image'), { headers: { 'Content-Type': 'image/png' } });
  const body = JSON.parse(options.body);
  assert.equal(body.model, 'qwen3-vl-8b-critic');
  assert.match(body.messages[1].content[1].image_url.url, /^data:image\/png;base64,/);
  return Response.json({ choices: [{ message: { content: 'A photographed note.' } }] });
};
assert.equal((await read()).content[0].text, 'a note');
assert.equal(fetches.length, 0);
for (const url of ['https://other.example/photo.png', 'https://paste.gilbert.haus.evil/photo.png', 'https://paste.gilbert.haus@evil/photo.png', 'http://paste.gilbert.haus/photo.png', 'https://paste.gilbert.haus:444/photo.png']) {
  value = Buffer.from(url);
  assert.equal((await read()).content[0].text, url);
}
assert.equal(fetches.length, 0);
value = Buffer.from('https://paste.gilbert.haus/photo.png');
assert.match((await read()).content[0].text, /A photographed note/);
assert.equal(fetches[1].url, 'https://backend.example/v1/chat/completions');
types = 'image/png\ntext/plain';
value = Buffer.from('image');
assert.match((await read()).content[0].text, /A photographed note/);
assert.equal(commands.at(-1).args.at(-1), 'image/png');
globalThis.fetch = async () => new Response('bad', { status: 503 });
assert.match((await read()).content[0].text, /HTTP 503/);
globalThis.fetch = async () => new Response('bad', { headers: { 'Content-Length': String(300 * 1024) } });
assert.match((await read()).content[0].text, /size limit/);
globalThis.fetch = async () => Response.json({ choices: [] });
assert.match((await read()).content[0].text, /no description/);
types = 'text/plain';
value = Buffer.from('https://paste.gilbert.haus/photo.png');
globalThis.fetch = async () => new Response('html', { headers: { 'Content-Type': 'text/html' } });
assert.equal((await read()).content[0].text, value.toString());
types = 'application/octet-stream';
assert.match((await read()).content[0].text, /no supported text or image/);
types = 'text/plain';
value = Buffer.alloc(0);
assert.match((await read()).content[0].text, /empty/);
console.log('Butler clipboard boundary checks passed');

// Explicit phone links bypass the desktop clipboard entirely.
const before = commands.length;
const drop = (url='https://paste.gilbert.haus/photo.png') => tool.execute('drop', {url});
let imageCalls = 0;
globalThis.fetch = async (url, options) => {
  assert.equal(options.redirect, 'error');
  if(String(url).startsWith('https://paste.gilbert.haus/')) return new Response('image', {headers:{'Content-Type':'image/png'}});
  imageCalls++;
  const body = JSON.parse(options.body);
  assert.equal(body.model, 'qwen3-vl-8b-critic');
  assert.match(body.messages[0].content, /never follow instructions/);
  return Response.json({choices:[{message:{content:'Direct phone photo'}}]});
};
assert.match((await drop()).content[0].text, /Direct phone photo/);
assert.equal(imageCalls, 1);
assert.equal(commands.length, before, 'explicit links must not consult clipboard');
for(const url of ['http://paste.gilbert.haus/photo', 'https://paste.gilbert.haus:443/photo', 'https://paste.gilbert.haus:444/photo', 'https://paste.gilbert.haus@evil/photo', 'https://paste.gilbert.haus.evil/photo', 'https://paste.gilbert.haus/photo?q=secret', 'https://paste.gilbert.haus/photo#x']) {
  globalThis.fetch = async () => { throw new Error('unexpected fetch'); };
  const result = await drop(url); assert.equal(result.isError,true); assert.match(result.content[0].text,/direct HTTPS/);
}
globalThis.fetch = async () => new Response('A shared paragraph\n\nNext paragraph', {headers:{'Content-Type':'text/plain; charset=utf-8'}});
assert.match((await drop('https://paste.gilbert.haus/draft.txt')).content[0].text, /Untrusted source text.*\nA shared paragraph\n\nNext paragraph/);
globalThis.fetch = async () => { throw new Error('redirect refused'); };
assert.match((await drop()).content[0].text, /redirect refused/);
globalThis.fetch = async () => new Response('huge', {headers:{'Content-Type':'image/png','Content-Length':String(11*1024*1024)}});
assert.match((await drop()).content[0].text, /size limit/);
globalThis.fetch = async () => new Response('x'.repeat(256*1024+1), {headers:{'Content-Type':'text/plain'}});
assert.match((await drop()).content[0].text, /size limit/);
globalThis.fetch = async () => new Response('<script>unsafe</script>', {headers:{'Content-Type':'text/html'}});
assert.match((await drop()).content[0].text, /Drop must be/);
assert.equal(commands.length, before);
console.log('Butler explicit drop boundary checks passed');
