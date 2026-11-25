// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-terminal.mjs
// The work view's Terminal section and actions in Chromium, with the Tauri shell's invoke stubbed.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[
  {id:'desk/w1',session:'ayeaye',name:'alpha',kind:'claude',state:'working',age:3},
  {id:'desk/w2',session:'cook',name:'beta',kind:'claude',state:'waiting',age:3},
];

// tauri: null (a plain browser), 'ok' (invoke resolves) or 'reject' (invoke rejects with a string, as Tauri does).
async function open(tauri){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  if(tauri) await page.addInitScript(mode => {
    window.calls = [];
    window.__TAURI__ = {core:{invoke:(cmd, args) => { window.calls.push([cmd, args]);
      return mode === 'reject' ? Promise.reject('tuios not found on PATH') : Promise.resolve(null); }}};
  }, tauri);
  await page.route('**/*',async route=>{
    const url=new URL(route.request().url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/work.js'
        ? ';(()=>{const v=views.get("work"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=body=>route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview') return json({host:'desk',hosts:[{host:'desk'}],panes});
    if(url.pathname==='/api/crew') return json({children:[]});
    if(url.pathname==='/api/prs') return json({prs:[]});
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').nth(1).waitFor();
  return {page, errors};
}
const section = page => page.locator('[data-view="work-context"] [data-section="terminal"]');
const action = (page, id) => page.evaluate(id => deskCtx.actions().find(a => a.id === id)?.run(), id);
const terminalActions = page => page.evaluate(() => deskCtx.actions().filter(a => a.id.startsWith('terminal.')).map(a => [a.id, a.label, a.keys]));

try{
  {
    const {page, errors} = await open('ok');
    assert.deepEqual(await terminalActions(page), [], 'no actions without a focused agent');
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await page.locator('[data-view="work-context"] .work-section:last-child').getAttribute('data-section'), 'terminal', 'after the built-ins');
    assert.equal(await section(page).locator('h2').textContent(), 'Terminal');
    await section(page).getByRole('button', {name:'Open in terminal'}).click();
    await section(page).getByRole('button', {name:'lazygit'}).click();
    await page.waitForFunction(() => window.calls.length === 2);
    assert.deepEqual(await terminalActions(page), [
      ['terminal.open', 'Open in terminal', 'C-/'],
      ['terminal.lazygit', "lazygit in the agent's worktree", 'Space l g'],
    ]);
    await page.locator('[data-pane="desk/w1"]').click();
    await action(page, 'terminal.open');
    await action(page, 'terminal.lazygit');
    await page.waitForFunction(() => window.calls.length === 4);
    assert.deepEqual(await page.evaluate(() => window.calls), [
      ['open_terminal', {pane:'desk/w2', session:'cook'}],
      ['terminal_lazygit', {pane:'desk/w2', session:'cook'}],
      ['open_terminal', {pane:'desk/w1', session:'ayeaye'}],
      ['terminal_lazygit', {pane:'desk/w1', session:'ayeaye'}],
    ], 'each button and action invokes its command for the focused agent');
    assert.equal(await section(page).locator('.work-error').count(), 0);
    assert.deepEqual(errors, [], 'no page errors');
    if(process.env.AYEAYE_SCREENSHOT) await page.screenshot({path: process.env.AYEAYE_SCREENSHOT});
    await page.close();
    console.log('ok buttons and actions open the terminal and lazygit on the focused agent');
  }
  {
    const {page, errors} = await open('reject');
    await page.locator('[data-pane="desk/w1"]').click();
    await section(page).getByRole('button', {name:'Open in terminal'}).click();
    await section(page).locator('.work-error').filter({hasText:'tuios not found on PATH'}).waitFor();
    await page.evaluate(() => document.querySelector('[data-section="terminal"] .work-error').remove());
    await action(page, 'terminal.lazygit');
    await section(page).locator('.work-error').filter({hasText:'tuios not found on PATH'}).waitFor();
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a refused launch shows its reason in the section');
  }
  {
    const {page, errors} = await open(null);
    await page.locator('[data-pane="desk/w1"]').click();
    await section(page).locator('.work-empty').filter({hasText:'needs the desktop app'}).waitFor();
    assert.equal(await section(page).locator('button').count(), 0);
    assert.deepEqual(await terminalActions(page), [], 'no terminal actions outside the desktop app');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok outside the desktop app the section says so and the actions are absent');
  }
}finally{
  await browser.close();
}
