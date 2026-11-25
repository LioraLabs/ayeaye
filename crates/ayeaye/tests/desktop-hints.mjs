// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-hints.mjs
// Hint mode on the shipped desktop page in Chromium, driven by real key presses.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[
  {id:'desk/one',session:'ayeaye',name:'reviewer',cmd:'claude',kind:'claude',state:'working',age:3},
  {id:'desk/two',session:'cook',name:'tests',cmd:'codex',kind:'codex',state:'working',age:20},
  {id:'desk/c',session:'ayeaye',name:'gamma',kind:'claude',state:'blocked',age:90,
   prompt:{id:'p2',kind:'permission',risk:'confirm',command:'rm -rf build',
     options:[{key:'1',label:'Yes',effect:'once'},{key:'2',label:'No',effect:'deny'}]}},
];

async function open(){
  const posts=[];
  let polls=0;
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.addInitScript(()=>{ window.deskLog=[]; document.addEventListener('desk:action', e=>window.deskLog.push(e.detail.id), true); });
  await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))});
    if(req.method()==='POST')posts.push(url.pathname);
    const json=body=>route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview'){ // age grows on every answer, as the real daemon's does, so each poll redraws the rows
      polls++; return json({host:'desk',hosts:[{host:'desk'}],panes:panes.map(p=>({...p,age:p.age+polls}))}); }
    if(url.pathname==='/api/stream')return route.fulfill({contentType:'text/event-stream',body:'retry: 600000\n\n'});
    if(url.pathname==='/api/cliban/board')return json({projects:[],milestones:[],issues:[{key:'X-1',title:'a card',status:'backlog'}],errors:[]});
    if(url.pathname==='/api/settled')return json({settled:[]});
    if(url.pathname.startsWith('/api/'))return json({});
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').nth(2).waitFor();
  await page.locator('.ib-item').first().waitFor();
  return {page, errors, posts};
}
const hints = page => page.locator('[data-view="hints"] .hint');
// Every labelled element as {label, sel}: the target whose top-left the label sits on.
const labelled = page => page.evaluate(()=>[...document.querySelectorAll('[data-view="hints"] .hint')].filter(s=>!s.hidden).map(s=>{
  const x=parseFloat(s.style.left), y=parseFloat(s.style.top);
  const near=(a,b)=>Math.abs(a-b)<0.01;
  const el=[...document.querySelectorAll('a,button,input,select,textarea,summary,[tabindex],[role=option],.pl-item,.dl')].reverse().find(e=>{ const r=e.getBoundingClientRect(); return near(Math.max(0,r.left),x) && near(Math.max(0,r.top),y) && r.width>0; });
  return {label:s.textContent, tag:el?.tagName, pane:el?.dataset.pane, cls:el?.className, inDialog:!!el?.closest('[role=dialog]'), id:el && (el.id || '')};
}));
// The label sitting on locator's element.
async function labelOf(page, locator){
  const box = await locator.evaluate(e=>{ const r=e.getBoundingClientRect(); return [Math.max(0,r.left), Math.max(0,r.top)]; });
  const found = await page.evaluate(([x,y])=>[...document.querySelectorAll('[data-view="hints"] .hint')]
    .filter(s=>Math.abs(parseFloat(s.style.left)-x)<0.01 && Math.abs(parseFloat(s.style.top)-y)<0.01).map(s=>s.textContent), box);
  assert.equal(found.length, 1, 'one label on the element: '+found);
  return found[0];
}
const type = async (page, s) => { for(const c of s) await page.keyboard.press(c); };

try{
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').click(); // the work view shows its compose box
    await page.locator('#focusName').click(); // normal mode: no field has focus
    // A tiny target in the bottom-right corner: its label must stay inside the viewport.
    await page.evaluate(()=>document.body.append(Object.assign(document.createElement('button'),{id:'corner',style:'position:fixed;right:0;bottom:0;width:4px;height:4px;padding:0;border:0;z-index:5'})));
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    const all = await labelled(page);
    const lens = new Set(all.map(l=>l.label.length));
    assert.equal(lens.size, 1, 'every label the same length');
    assert.ok(all.every(l=>/^[asdfghjkl]+$/.test(l.label)), 'home-row letters');
    assert.equal(new Set(all.map(l=>l.label)).size, all.length, 'labels unique');
    for(const p of panes) assert.ok(all.some(l=>l.pane===p.id), 'agent row '+p.id+' labelled: '+JSON.stringify(all));
    assert.ok(all.some(l=>l.tag==='BUTTON' && !l.pane), 'a button labelled');
    assert.ok(all.some(l=>/^(INPUT|TEXTAREA|SELECT)$/.test(l.tag)), 'an input labelled: '+JSON.stringify(all.map(l=>l.tag)));
    assert.ok(await hints(page).evaluateAll(s=>s.every(h=>{ const r=h.getBoundingClientRect(); return r.left>=0 && r.top>=0 && r.right<=innerWidth && r.bottom<=innerHeight; })), 'every label inside the viewport');
    const t = await page.locator('#transcript').evaluate(e=>{ const r=e.getBoundingClientRect(); return [r.left, r.top]; });
    assert.equal(await hints(page).evaluateAll((s,[x,y])=>s.filter(h=>Math.abs(parseFloat(h.style.left)-x)<0.01 && Math.abs(parseFloat(h.style.top)-y)<0.01).length, t), 0, 'the transcript scroller is not a target');
    assert.ok(await hints(page).evaluateAll(s=>s.every(h=>h.getAttribute('aria-hidden')==='true' && !h.hasAttribute('tabindex'))), 'aria-hidden, no tabindex');
    assert.equal(await page.evaluate(()=>document.activeElement.closest('[data-view="hints"]')), null, 'labels take no focus');
    // Esc clears them, and is not the overlay's Escape.
    await page.keyboard.press('Escape');
    assert.equal(await hints(page).count(), 0, 'Esc clears the labels');
    assert.deepEqual(await page.evaluate(()=>window.deskLog), [], 'no desk:action (overlay.close) fired');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok f labels agent rows, a button and an input, all one length; Esc clears them');
  }
  {
    const {page, errors} = await open();
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    const label = await labelOf(page, page.locator('[data-pane="desk/two"]'));
    const before = await hints(page).count();
    await page.keyboard.press(label[0]);
    const shown = await hints(page).evaluateAll(s=>s.filter(h=>!h.hidden).length);
    assert.ok(shown < before && shown > 0, 'a letter narrows the labels');
    await page.keyboard.press('Backspace');
    assert.equal(await hints(page).evaluateAll(s=>s.filter(h=>!h.hidden).length), before, 'Backspace undoes the letter');
    await page.keyboard.press('z');
    assert.equal(await hints(page).evaluateAll(s=>s.filter(h=>!h.hidden).length), before, 'a non-hint key does nothing');
    await page.keyboard.press('j');
    assert.equal(await page.evaluate(()=>document.activeElement.dataset.pane || null), null, 'j is swallowed, not a tree move');
    await page.keyboard.press('Backspace');
    await type(page, label);
    assert.equal(await hints(page).count(), 0, 'a full label ends hint mode');
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'the row label focused that agent');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok typing narrows, Backspace undoes, other keys are swallowed, a row label focuses the agent');
  }
  {
    const {page, errors} = await open();
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    await type(page, await labelOf(page, page.locator('[data-view="board"] button').first()));
    await page.locator('[data-view="board"] button.card').waitFor();
    assert.equal(await hints(page).count(), 0);
    // Board open: only what is in the overlay gets a label.
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    const inside = await labelled(page);
    assert.ok(inside.length && inside.every(l=>l.inDialog), 'nothing outside the open overlay: '+JSON.stringify(inside.filter(l=>!l.inDialog)));
    assert.ok(inside.some(l=>/\bcard\b/.test(l.cls)), 'a board card labelled');
    await type(page, await labelOf(page, page.locator('[data-view="board"] .overlay select').first()));
    assert.equal(await page.evaluate(()=>document.activeElement.tagName), 'SELECT', 'a field label focuses it');
    await page.keyboard.press('Escape'); // leave the field
    await page.keyboard.press('Escape'); // close the board
    await page.locator('[data-view="board"] .overlay').waitFor({state:'hidden'});
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    assert.ok((await labelled(page)).every(l=>!l.inDialog), 'nothing inside the closed overlay');
    await page.mouse.down(); await page.mouse.up();
    assert.equal(await hints(page).count(), 0, 'a mousedown ends hint mode');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a button label clicks it; with the board open only it is labelled, closed none of it; a click ends hints');
  }
  {
    const {page, errors} = await open();
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    const label = await labelOf(page, page.locator('[data-pane="desk/two"]'));
    const row = await page.locator('[data-pane="desk/two"]').elementHandle();
    await page.waitForTimeout(5600); // past one overview poll, whose age changed
    assert.ok(await row.evaluate(e=>e.isConnected), 'the overview repaint waits while hints are open');
    for(const c of label) await page.keyboard.press('Shift+'+c.toUpperCase()); // labels show uppercase: Shift letters count
    assert.equal(await hints(page).count(), 0);
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'the label typed across a poll focused that agent');
    await page.waitForFunction(e=>!e.isConnected, row, {timeout:6000}); // the first poll after it closes repaints
    // A re-render hint mode does not hold back detaches a target: its label acts on nothing and says so.
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    const one = await labelOf(page, page.locator('[data-pane="desk/one"]'));
    await page.evaluate(()=>{ const b=document.querySelector('[data-pane="desk/one"]'); b.replaceWith(b.cloneNode(true)); });
    await type(page, one);
    assert.equal(await hints(page).count(), 0, 'hint mode ended');
    assert.match(await page.locator('[data-view="hints"]').textContent(), /went stale; press f again/);
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'nothing was activated');
    await page.waitForFunction(()=>!document.querySelector('[data-view="hints"]').textContent, null, {timeout:3000});
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a label typed across an overview poll still focuses its agent; a detached target says stale');
  }
  {
    const {page, errors} = await open();
    // Ctrl/Alt/Meta letters are swallowed and do not narrow.
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    const before = await hints(page).evaluateAll(s=>s.filter(h=>!h.hidden).length);
    const label = await labelOf(page, page.locator('[data-pane="desk/two"]'));
    for(const m of ['Control','Alt','Meta']) await page.keyboard.press(m+'+'+label[0]);
    assert.equal(await hints(page).evaluateAll(s=>s.filter(h=>!h.hidden).length), before, 'modified letters do not narrow');
    // A scroll under hint mode re-places the labels and keeps them working.
    const box = page.locator('[data-pane="desk/two"]');
    await page.evaluate(()=>{ const a=document.getElementById('agents'); a.append(Object.assign(document.createElement('div'),{style:'height:3000px'})); a.scrollTop=30; });
    await page.waitForFunction(([x,y])=>[...document.querySelectorAll('[data-view="hints"] .hint')].some(h=>Math.abs(parseFloat(h.style.left)-x)<0.01 && Math.abs(parseFloat(h.style.top)-y)<0.01),
      await box.evaluate(e=>{ const r=e.getBoundingClientRect(); return [Math.max(0,r.left), Math.max(0,r.top)]; }));
    assert.equal(await hints(page).count(), before, 'a scroll keeps hint mode open');
    await type(page, label);
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'a label still activates after a scroll');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok modified letters do not narrow; a scroll re-places the labels and they still activate');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').click();
    const text = page.locator('.work-compose textarea');
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    await type(page, await labelOf(page, text));
    assert.equal(await page.evaluate(()=>document.activeElement.tagName), 'TEXTAREA', 'the textarea label focuses it (insert mode)');
    assert.equal(await text.inputValue(), '', 'its letters typed nothing into it');
    await page.keyboard.press('f');
    assert.equal(await text.inputValue(), 'f', 'f in a textarea types f');
    assert.equal(await hints(page).count(), 0, 'and labels nothing');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a textarea label focuses it; f in a textarea types f');
  }
  {
    const {page, errors, posts} = await open();
    const yes = page.locator('.ib-item[data-agent="desk/c"] button[data-opt="1"]');
    await page.keyboard.press('f');
    await hints(page).first().waitFor();
    await type(page, await labelOf(page, yes));
    await page.locator('.ib-item[data-agent="desk/c"] button.armed').waitFor();
    await page.waitForTimeout(500);
    assert.deepEqual(posts.filter(p=>p==='/api/answer'), [], 'a hint on a confirm option only arms it');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a hint on a confirm-class inbox option arms it and posts nothing');
  }
} finally {
  await browser.close();
}
