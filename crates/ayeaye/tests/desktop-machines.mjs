// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-machines.mjs
// The machines view in Chromium against a fixture /api/machines, with the Tauri shell's invoke stubbed.
// AYEAYE_SCREENSHOT=<path> saves the open overlay.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[{id:'desk/w1',session:'ayeaye',name:'alpha',kind:'claude',state:'working',age:3},
  {id:'desk/w2',session:'ayeaye',name:'beta',kind:'claude',state:'working',age:3}];
const machines=()=>({machines:[
  {host:'desk',here:true,up:true,error:null,last_seen:null,version:'1.4.0',
   sessions:[{name:'ayeaye',windows:2,attached:true},{name:'cook',windows:1,attached:false}],
   llama:{voice:true,speech:'parakeet',speech_ready:true,cleanup:'qwen',cleanup_ready:true,why:null}},
  {host:'laptop',here:false,up:true,error:null,last_seen:null,version:'1.3.0',sessions:[],llama:null},
  {host:'mini',here:false,up:false,error:'connection refused',last_seen:Math.floor(Date.now()/1000)-180,version:null,sessions:[],llama:null},
]});

// tauri: null (a plain browser), 'ok', 'reject' (invoke rejects with a string, as Tauri does) or 'hold' (resolves on window.release()).
async function open(tauri){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  if(tauri) await page.addInitScript(mode => {
    window.calls = [];
    window.__TAURI__ = {core:{invoke:(cmd, args) => { window.calls.push([cmd, args]);
      return mode === 'reject' ? Promise.reject('ssh: connect to host mini: Connection refused')
        : mode === 'hold' ? new Promise(r => { window.release = r; }) : Promise.resolve(null); }}};
  }, tauri);
  await page.route('**/*',async route=>{
    const url=new URL(route.request().url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/machines.js'
        ? ';(()=>{const v=views.get("machines"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=body=>route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview') return json({host:'desk',hosts:[{host:'desk'},{host:'laptop'}],panes});
    if(url.pathname==='/api/machines') return json(machines());
    if(url.pathname==='/api/projects') return json({projects:[]});
    if(url.pathname==='/api/crew') return json({children:[]});
    if(url.pathname==='/api/prs') return json({prs:[]});
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').first().waitFor();
  return {page, errors};
}
const view = page => page.locator('[data-view="machines"]');
const status = page => view(page).locator('.overlay .status');
const action = (page, id) => page.evaluate(id => deskCtx.actions().find(a => a.id === id)?.run(), id);
const listed = page => page.evaluate(() => deskCtx.actions().filter(a => a.id.startsWith('machines.')).map(a => [a.id, a.label]));
const machine = (page, host) => view(page).locator('.machine').filter({has: page.locator(`[data-host="${host}"]`)});
async function show(page){
  await action(page, 'machines.open');
  await view(page).locator('.machine').nth(2).waitFor();
}
const calls = page => page.evaluate(() => window.calls);

try{
  {
    const {page, errors} = await open('ok');
    assert.deepEqual(await listed(page), [['machines.open', 'Open machines'], ['machines.refresh', 'Refresh machines']]);
    assert.equal(await view(page).locator('.overlay').isVisible(), false, 'closed until opened');
    // Space p v from an agent row opens it, as Alex would.
    await page.locator('[data-pane="desk/w1"]').focus();
    for(const k of ['Space', 'p', 'v']) await page.keyboard.press(k);
    await view(page).locator('.machine').nth(2).waitFor();
    assert.deepEqual(await listed(page), [['machines.close', 'Close machines'], ['machines.refresh', 'Refresh machines']]);
    const facts = await view(page).locator('.machine').evaluateAll(ms => ms.map(m => [m.querySelector('h3').textContent, m.querySelector('.facts').textContent, m.querySelector('.error')?.textContent ?? null]));
    assert.deepEqual(facts, [
      ['desk · this machine', 'up · ayeaye 1.4.0 · llama-swap ready', null],
      ['laptop', 'up · ayeaye 1.3.0 · no llama-swap', null],
      ['mini', 'unreachable, last seen 3 min ago · version unknown · no llama-swap', 'connection refused'],
    ]);
    assert.deepEqual(await machine(page, 'desk').locator('button.row').allTextContents(),
      ['Shell', 'ayeaye · 2 windows · attached', 'cook · 1 window', 'New session…', 'New agent']);
    if(process.env.AYEAYE_SCREENSHOT) await page.screenshot({path: process.env.AYEAYE_SCREENSHOT});

    // The keymap's list motions walk the rows across machines, not the agent tree; Enter opens the focused one.
    const focused = () => page.evaluate(() => { const a = document.activeElement; return [a.dataset.host ?? a.dataset.pane, a.textContent]; });
    for(const k of ['ArrowDown', 'j']) await page.keyboard.press(k);
    assert.deepEqual(await focused(), ['desk', 'ayeaye · 2 windows · attached'], 'ArrowDown and j move the rows');
    await page.keyboard.press('Shift+G');
    assert.deepEqual(await focused(), ['mini', 'New agent'], 'G goes to the last row');
    await page.keyboard.press('g'); await page.keyboard.press('g');
    assert.deepEqual(await focused(), ['desk', 'Shell'], 'g g goes to the first row');
    for(const k of ['j', 'j', 'k']) await page.keyboard.press(k);
    assert.equal(await page.evaluate(() => document.activeElement.dataset.session), 'ayeaye');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => window.calls.length === 1);
    await machine(page, 'laptop').getByRole('button', {name: 'Shell'}).click();
    await page.waitForFunction(() => window.calls.length === 2);
    assert.deepEqual(await calls(page), [
      ['machine_session', {host: 'desk', session: 'ayeaye', create: false}],
      ['machine_shell', {host: 'laptop'}],
    ]);

    // New session: an empty or bad name sends nothing and says why; a good one creates.
    await machine(page, 'desk').getByRole('button', {name: 'New session…'}).click();
    const name = machine(page, 'desk').locator('input.new-name');
    assert.equal(await page.evaluate(() => document.activeElement.className), 'new-name');
    await name.press('Enter');
    await status(page).filter({hasText: 'Type a name for the new session.'}).waitFor();
    await name.fill('-x');
    await name.press('Enter');
    await status(page).filter({hasText: 'Not a session name: -x'}).waitFor();
    await name.press('j');
    assert.equal(await name.inputValue(), '-xj', 'j types in the name field');
    assert.equal((await calls(page)).length, 2, 'refused names invoke nothing');
    await name.fill('fresh');
    await name.press('Enter');
    await page.waitForFunction(() => window.calls.length === 3);
    assert.deepEqual((await calls(page))[2], ['machine_session', {host: 'desk', session: 'fresh', create: true}]);

    // Esc closes and gives focus back to where it was.
    await page.keyboard.press('Escape');
    assert.equal(await view(page).locator('.overlay').isVisible(), false);
    assert.equal(await page.evaluate(() => document.activeElement.dataset.pane), 'desk/w1');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok machines list with state, last seen and llama-swap; Space p v opens; list motions/Enter, Shell and New session launch; Esc closes');
  }
  {
    const {page, errors} = await open('reject');
    await show(page);
    await machine(page, 'mini').getByRole('button', {name: 'Shell'}).click();
    await status(page).filter({hasText: 'ssh: connect to host mini: Connection refused'}).waitFor();
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a refused launch shows its reason');
  }
  {
    const {page, errors} = await open('hold');
    await show(page);
    await machine(page, 'laptop').getByRole('button', {name: 'Shell'}).focus();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Enter');
    await page.waitForTimeout(100);
    assert.equal((await calls(page)).length, 1, 'a double Enter in flight opens one terminal');
    await page.evaluate(() => window.release());
    await page.waitForFunction(() => document.querySelector('[data-view="machines"] .overlay .status').textContent === '');
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => window.calls.length === 2);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok one launch in flight at a time; the next opens once it settles');
  }
  {
    const {page, errors} = await open('ok');
    await show(page);
    await machine(page, 'laptop').getByRole('button', {name: 'New agent'}).click();
    await page.locator('.work-spawn').waitFor();
    assert.equal(await page.locator('.work-spawn-host').inputValue(), 'laptop', 'the spawn form opens on that host');
    assert.equal(await view(page).locator('.overlay').isVisible(), false, 'the overlay closes');
    assert.equal(await page.evaluate(() => document.activeElement.className), 'work-spawn-q', 'focus stays in the spawn form');
    assert.deepEqual(await calls(page), [], 'New agent spawns through the web form, not the shell');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok New agent opens the work spawn form with that host selected');
  }
  {
    const {page, errors} = await open('ok');
    await show(page);
    await machine(page, 'mini').getByRole('button', {name: 'New agent'}).click();
    await page.locator('.work-spawn-msg').filter({hasText: 'mini is not reachable; starting on desk'}).waitFor();
    assert.equal(await page.locator('.work-spawn-host').inputValue(), 'desk');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok New agent on a host the overview does not list says where it starts instead');
  }
  {
    const {page, errors} = await open(null);
    await show(page);
    await status(page).filter({hasText: 'needs the desktop app'}).waitFor();
    const rows = await machine(page, 'desk').locator('button.row').evaluateAll(bs => bs.map(b => [b.textContent, b.disabled]));
    assert.deepEqual(rows, [['Shell', true], ['ayeaye · 2 windows · attached', true], ['cook · 1 window', true],
      ['New session…', true], ['New agent', false]], 'only New agent works outside the desktop app');
    await page.keyboard.press('j');
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'New agent', 'j skips what cannot open');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok outside the desktop app launches are disabled and the view says so');
  }
  {
    // Board and machines share one spot on screen: opening either closes the other, and focus lands in the one shown.
    const {page, errors} = await open('ok');
    const shown = () => page.evaluate(() => {
      const open = [...document.querySelectorAll('[data-view=board] .overlay, [data-view=machines] .overlay')]
        .filter(o => o.getClientRects().length);
      return open.map(o => o.closest('[data-view]').dataset.view + (o.contains(document.activeElement) ? ' focused' : ''));
    });
    await show(page);
    await action(page, 'board.open');
    assert.deepEqual(await shown(), ['board focused'], 'board over machines');
    await action(page, 'machines.open');
    assert.deepEqual(await shown(), ['machines focused'], 'machines over board');
    await page.evaluate(() => views.get('board').show('X-1'));
    assert.deepEqual(await shown(), ['board focused'], 'a ticket link over machines');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok board and machines never stack');
  }
}finally{
  await browser.close();
}
