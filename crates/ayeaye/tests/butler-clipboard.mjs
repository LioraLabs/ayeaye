// No Pi installation or desktop needed: exercise the registered tool at its I/O boundaries.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';

const source = await readFile(new URL('../src/butler.ts', import.meta.url), 'utf8');
const stub = new Proxy(() => ({}), { get: () => stub });
globalThis.clipboardTestType = stub;
process.env.WAYLAND_DISPLAY = 'wayland-test';
process.env.AYEAYE_BUTLER_BACKEND = 'https://backend.example';
process.env.AYEAYE_HOMELAB = '/isolated/homelab';
process.env.AYEAYE_BUTLER_EXE = '/isolated/ayeaye';
delete process.env.AYEAYE_BUTLER_UNATTENDED;
const commands = [];
let toolIO = false;
let types = 'text/plain';
let value = Buffer.from('a note');
globalThis.clipboardTestExec = async (program, args, options) => {
  commands.push({ program, args, options });
  if(toolIO) return {stdout:'ok',stderr:''};
  assert.equal(options.timeout, 5000);
  assert.equal(options.maxBuffer, 10 * 1024 * 1024);
  return { stdout: args.includes('--list-types') ? Buffer.from(types) : value };
};
const transformed = stripTypeScriptTypes(source
  .replace('import { Type } from "@earendil-works/pi-ai";', 'const Type = globalThis.clipboardTestType;')
  .replace('const exec = promisify(execFile);', 'const exec = globalThis.clipboardTestExec;'));
const { default: register } = await import(`data:text/javascript;base64,${Buffer.from(transformed).toString('base64')}`);
let tool;
const tools=new Map();
register({ registerTool(t) { tools.set(t.name,t); if (t.name === 'clipboard') tool = t; } });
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

// RPC supplies a real UI capability. No OS action occurs before its answer;
// print/headless contexts remain fail-closed, including a forged mode string.
toolIO=true;
const dialogs=[];
let answer;
const rpc={mode:'rpc',hasUI:true,ui:{confirm:(title,message)=>{dialogs.push({title,message});return new Promise(resolve=>answer=resolve);}}};
const headless={mode:'rpc',hasUI:false,ui:{confirm(){throw Error('headless must not request UI');}}};
const execute=(name,args,ctx=rpc)=>tools.get(name).execute('check',args,undefined,undefined,ctx);
let count=commands.length;
const restart=execute('service_restart',{name:'demo.service'});
assert.equal(commands.length,count,'restart cannot run before confirmation');
assert.deepEqual(dialogs.at(-1),{title:'Restart system service?',message:'sudo systemctl restart -- demo.service'});
answer(true);assert.equal((await restart).details.changed,true);
assert.deepEqual(commands.at(-1).args,['/isolated/ayeaye','admin','service-restart','demo.service']);
count=commands.length;
assert.equal((await execute('service_restart',{name:'demo.service'},headless)).details.changed,false);
assert.equal((await execute('bash',{command:'echo harmless'},headless)).details.ran,false);
assert.equal((await execute('bash',{command:'sudo command'},headless)).details.ran,false);
await execute('schedule_add',{after:'1h',prompt:'test'},headless);
await execute('schedule_cancel',{id:4},headless);
assert.equal(commands.length,count,'headless guards must prevent every state-changing OS call');
const privileged=execute('bash',{command:'sudo exact command'});
assert.equal(commands.length,count);assert.equal(dialogs.at(-1).message,'sudo exact command');answer(false);
assert.equal((await privileged).details.ran,false);assert.equal(commands.length,count);
const allowed=execute('bash',{command:'sudo exact command'});answer(true);assert.equal((await allowed).details.ran,true);
assert.deepEqual(commands.at(-1).args,['-lc','sudo exact command']);
const dialogCount=dialogs.length;
assert.equal((await execute('bash',{command:'echo ordinary'})).details.ran,true);
assert.equal(dialogs.length,dialogCount,'ordinary interactive commands preserve their existing direct behavior');
const action=execute('homelab_action',{service:'demo',action:'restart'});
assert.equal(dialogs.at(-1).message,'cook demo restart');answer(false);assert.equal((await action).details.changed,false);
const approved=execute('homelab_action',{service:'demo',action:'restart'});answer(true);assert.equal((await approved).details.changed,true);
assert.equal(commands.at(-1).program,'cook');assert.equal(commands.at(-1).options.cwd,'/isolated/homelab');
count=commands.length;
await execute('schedule_add',{after:'1h',prompt:'test'});await execute('schedule_cancel',{id:4});
assert.equal(commands.length,count+2,'RPC retains interactive scheduling tools');
// The scheduler's own opt-in still permits ordinary commands but never sudo.
process.env.AYEAYE_BUTLER_UNATTENDED='1';
const scheduled=new Map();register({registerTool(t){scheduled.set(t.name,t)}});
assert.equal((await scheduled.get('bash').execute('check',{command:'echo scheduled'},undefined,undefined,headless)).details.ran,true);
count=commands.length;
assert.equal((await scheduled.get('bash').execute('check',{command:'sudo blocked'},undefined,undefined,headless)).details.ran,false);
assert.equal(commands.length,count);
delete process.env.AYEAYE_BUTLER_UNATTENDED;
console.log('Butler RPC confirmation and unattended boundary checks passed');
