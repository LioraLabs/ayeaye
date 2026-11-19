import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';

const worker = readFileSync(new URL('../../../share/service-worker.js', import.meta.url), 'utf8');
const page = readFileSync(new URL('../../../share/app.html', import.meta.url), 'utf8');
const events = {};
let shown, opened, navigated, focused, windows = [];
vm.runInNewContext(worker, {
  URL,
  self: {
    addEventListener: (name, handler)=>{ events[name] = handler; },
    registration: {showNotification: async (title, options)=>{ shown = {title, ...options}; }}
  },
  clients: {matchAll: async ()=>windows, openWindow: async url=>{ opened = url; }}
});
async function dispatch(name, data){
  let work;
  events[name]({...data, waitUntil: p=>{ work = p; }});
  await work;
}
const pane = 'workmac/%12';
await dispatch('push', {data: {json: ()=>({title: 'Done', body: 'Ready', pane})}});
assert.equal(shown.data.pane, pane);
let closed = false;
const notification = {data: shown.data, close: ()=>{ closed = true; }};
await dispatch('notificationclick', {notification});
assert(closed);
assert.equal(opened, '/#pane=workmac%2F%2512');
const client = {
  url: 'https://app.example/?keep=1',
  navigate: async url=>{ navigated = url; return client; },
  focus: async ()=>{ focused = true; }
};
windows = [{url: 'https://app.example/board', focus: ()=>assert.fail('focused board')}, client];
opened = null;
await dispatch('notificationclick', {notification});
assert.equal(navigated, 'https://app.example/?keep=1#pane=workmac%2F%2512');
assert(focused);
assert.equal(opened, null);
client.navigate = async ()=>null;
await dispatch('notificationclick', {notification});
assert.equal(opened, '/#pane=workmac%2F%2512');
windows = [];
await dispatch('notificationclick', {notification: {close(){}}});
assert.equal(opened, '/');

console.log('Notification navigation checks passed');
