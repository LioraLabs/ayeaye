// Replays the status question that once became a 313-call crawl, against a stub
// model and a stub Pi loop: no Pi installation, model, network or shell needed.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';

const source = await readFile(new URL('../src/butler.ts', import.meta.url), 'utf8');
const stub = new Proxy(() => ({}), { get: () => stub });
globalThis.stormTestType = stub;
const commands = [];
globalThis.stormTestExec = async (program, args) => { commands.push([program, ...args]); return { stdout: 'y'.repeat(50_000), stderr: '' }; };
process.env.AYEAYE_BUTLER_APP = 'http://127.0.0.1:1';
process.env.AYEAYE_BUTLER_TOKEN = 'isolated-test-token';
process.env.AYEAYE_HOMELAB = '/isolated/homelab';
const requests = [];
// The board is big, as it was on the night: one read alone overflows a turn.
globalThis.fetch = async (url, options) => {
  requests.push({ url: String(url), method: options.method });
  return new Response(JSON.stringify({ board: 'x'.repeat(120_000), source_host: 'desk' }));
};
const transformed = stripTypeScriptTypes(source
  .replace('import { Type } from "@earendil-works/pi-ai";', 'const Type = globalThis.stormTestType;')
  .replace('const exec = promisify(execFile);', 'const exec = globalThis.stormTestExec;'));
const { default: register } = await import(`data:text/javascript;base64,${Buffer.from(transformed).toString('base64')}`);

const tools = new Map();
const handlers = {};
register({ registerTool(t) { tools.set(t.name, t); }, on(name, handler) { (handlers[name] ??= []).push(handler); } });
const emit = async (name, event) => { let out; for (const h of handlers[name] ?? []) out = (await h(event, {})) ?? out; return out; };
const ctx = { hasUI: true, ui: { confirm: async () => false } };

// Pi's loop as the extension sees it: input, then per call tool_call (can
// block or terminate) and tool_result (can replace content).
async function ask(question, model) {
  await emit('input', { text: question, source: 'rpc' });
  const seen = [];
  let executed = 0;
  for (let turn = 0; turn < 50; turn++) {
    const step = model(seen);
    if (step.answer) return { answer: step.answer, executed, seen };
    const gate = await emit('tool_call', { toolName: step.tool, toolCallId: `call-${turn}`, input: step.args });
    if (gate?.block) {
      seen.push({ blocked: true, text: gate.reason });
      if (gate.terminate) return { terminated: true, executed, seen };
      continue;
    }
    const result = await tools.get(step.tool).execute(`call-${turn}`, step.args, undefined, undefined, ctx);
    const patch = await emit('tool_result', { toolName: step.tool, content: result.content, details: result.details, isError: false });
    executed++;
    seen.push({ text: (patch?.content ?? result.content)[0].text });
  }
  return { runaway: true, executed, seen };
}

const reads = [['app_context', {}], ['app_issue', { key: 'SDF-1' }], ['app_crew', { pane: 'desk:%1' }], ['homelab_status', {}]];
// Never satisfied: keeps reading until it is told the budget is spent.
const curious = seen => seen.at(-1)?.blocked
  ? { answer: 'The SDF kit work: here is what I could check.' }
  : { tool: reads[seen.length % reads.length][0], args: reads[seen.length % reads.length][1] };
const question = 'What is the status on the SDF kit work right now?';

assert.equal(tools.has('bash'), false, 'no generic shell is registered');
for (const name of tools.keys()) assert.doesNotMatch(name, /^(bash|shell|read|write|edit)$/);

const run = await ask(question, curious);
assert.equal(run.answer, 'The SDF kit work: here is what I could check.');
assert.ok(run.executed <= 8, `at most 8 tool calls ran, got ${run.executed}`);
for (const { text } of run.seen.filter(s => !s.blocked)) {
  assert.ok(text.length <= 8000 + 200, `result bounded, got ${text.length}`);
  assert.match(text, /\[truncated: \d+ more characters cut\. Narrow the request/);
}
assert.ok(requests.every(r => r.method === 'GET'), 'no app writes');
assert.ok(commands.every(c => c[0] === 'cook' && c.at(-1) === 'fleet'), `no writes: ${JSON.stringify(commands)}`);

// A model that ignores the refusal is stopped, not indulged.
const stubborn = () => ({ tool: 'app_context', args: {} });
const stopped = await ask(question, stubborn);
assert.equal(stopped.terminated, true);
assert.ok(stopped.executed <= 8);

// The budget is per request, not per process.
const next = await ask('And the board?', curious);
assert.ok(next.answer && next.executed > 0 && next.executed <= 8);
console.log('Butler storm replay passed');
