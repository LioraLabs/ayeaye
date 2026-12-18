// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-editor.mjs
// Ctrl-I in a sending text box (the composer, a drop's note) hands the draft to $EDITOR through the
// Tauri shell's edit_draft, stubbed here; each call waits until the test settles it.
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

async function open(tauri){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[], sends=[];
  page.on('pageerror',e=>errors.push(e.message));
  if(tauri) await page.addInitScript(() => {
    window.calls = [];
    window.__TAURI__ = {core:{invoke:(cmd, args) => new Promise((resolve, reject) => window.calls.push({cmd, args, resolve, reject}))}};
  });
  await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/work.js'
        ? ';(()=>{const v=views.get("work"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=body=>route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview') return json({host:'desk',hosts:[{host:'desk'}],panes});
    if(url.pathname==='/api/crew') return json({children:[]});
    if(url.pathname==='/api/drops') return json({paste:'https://paste.example.com/',drops:[]});
    if(url.pathname==='/api/prs') return json({prs:[]});
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    if(url.pathname==='/api/drop') return json({url:'https://paste.example.com/'+url.searchParams.get('name')});
    if(url.pathname==='/api/send'){ sends.push(req.postDataJSON()); return json({ok:true}); }
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').nth(1).waitFor();
  return {page, errors, sends};
}
const box = page => page.locator('form.work-compose textarea');
const msg = page => page.locator('.work-compose-msg');
const calls = page => page.evaluate(() => window.calls.map(c => [c.cmd, c.args]));
// Settles the nth edit_draft call: ['resolve', value] or ['reject', reason].
const settle = (page, n, how, value) => page.evaluate(([n, how, value]) => window.calls[n][how](value), [n, how, value]);
const idle = page => page.evaluate(() => new Promise(r => setTimeout(r, 100)));
const editorListed = page => page.evaluate(() => deskCtx.actions().filter(a => a.id === 'compose.editor').map(a => [a.label, a.keys]));
// Types a two-line draft and leaves the caret on line 2.
async function draft(page){
  await page.locator('[data-pane="desk/w2"]').click();
  await box(page).click();
  await box(page).fill('first line\nsecond');
  await box(page).press('End');
}

try{
  {
    const {page, errors, sends} = await open(true);
    assert.deepEqual(await editorListed(page), [], 'not listed while no sending box has focus');
    await draft(page);
    assert.deepEqual(await editorListed(page), [['Write the message in $EDITOR', 'C-i']], 'listed while the composer has focus');
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    assert.deepEqual(await calls(page), [['edit_draft', {agent:'desk/w2', text:'first line\nsecond', line:2}]]);
    assert.equal(await box(page).evaluate(e => e.readOnly), true, 'read-only while the editor is open');
    assert.equal(await msg(page).textContent(), 'editing in $EDITOR… (Esc cancels)');
    await page.keyboard.press('Control+i');
    await idle(page);
    assert.equal((await calls(page)).length, 1, 'a second C-i while waiting does nothing');
    await settle(page, 0, 'resolve', 'from the editor\n');
    await page.waitForFunction(() => !document.querySelector('form.work-compose textarea').readOnly);
    assert.equal(await box(page).inputValue(), 'from the editor\n', 'the answer replaces the draft');
    assert.equal(await box(page).evaluate(e => e === document.activeElement), true, 'focus is back in the box');
    await idle(page);
    assert.deepEqual(sends, [], 'nothing is sent');

    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await settle(page, 1, 'resolve', null);
    await page.waitForFunction(() => !document.querySelector('form.work-compose textarea').readOnly);
    assert.equal(await box(page).inputValue(), 'from the editor\n', 'null keeps the draft');

    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 3);
    await settle(page, 2, 'resolve', 42);
    await page.waitForFunction(() => !document.querySelector('form.work-compose textarea').readOnly);
    assert.equal(await box(page).inputValue(), 'from the editor\n', 'an answer that is neither text nor null keeps the draft');
    assert.match(await msg(page).textContent(), /draft is kept/);

    await page.locator('body').click({position:{x:5,y:5}});
    assert.deepEqual(await editorListed(page), [], 'not listed once the box loses focus');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok Ctrl-I hands the draft to the editor, waits read-only, and takes its answer without sending');
  }
  {
    const {page, errors, sends} = await open(true);
    await draft(page);
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    await page.keyboard.press('Escape');
    assert.equal(await box(page).evaluate(e => e.readOnly), false, 'Esc clears read-only');
    assert.equal(await box(page).evaluate(e => e === document.activeElement), true, 'Esc keeps focus in the box');
    assert.notEqual(await msg(page).textContent(), 'editing in $EDITOR… (Esc cancels)');
    await settle(page, 0, 'resolve', 'too late');
    await idle(page);
    assert.equal(await box(page).inputValue(), 'first line\nsecond', 'a late answer is ignored');

    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await settle(page, 1, 'reject', 'no terminal to open the editor in');
    await msg(page).filter({hasText:'no terminal to open the editor in'}).waitFor();
    assert.equal(await box(page).evaluate(e => e.readOnly), false, 'a refusal clears read-only');
    assert.equal(await box(page).inputValue(), 'first line\nsecond', 'a refusal keeps the draft');
    assert.deepEqual(sends, [], 'nothing is sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok Esc cancels the wait and a refused edit shows its reason');
  }
  {
    const {page, errors, sends} = await open(true);
    await page.locator('[data-pane="desk/w1"]').click();
    await page.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File(['PNG'], 'photo.png', {type:'image/png'}));
      document.querySelector('#list button.agent[data-pane="desk/w1"]').dispatchEvent(new DragEvent('drop', {dataTransfer:dt, bubbles:true, cancelable:true}));
    });
    const note = page.locator('form.work-drop textarea');
    await note.waitFor();
    assert.equal(await note.getAttribute('data-compose'), 'desk/w1', 'the drop note names its agent');
    await note.click();
    await note.fill('see this');
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    assert.deepEqual(await calls(page), [['edit_draft', {agent:'desk/w1', text:'see this', line:1}]]);
    await page.locator('.work-drop-msg').filter({hasText:'editing in $EDITOR… (Esc cancels)'}).waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('form.work-drop').isVisible(), true, 'Esc cancels the edit, not the drop');
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await settle(page, 1, 'resolve', 'edited note');
    await page.waitForFunction(() => document.querySelector('form.work-drop textarea').value === 'edited note');
    assert.equal(await note.evaluate(e => e.readOnly), false);
    await idle(page);
    assert.deepEqual(sends, [], 'nothing is sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the drop note edits in $EDITOR too');
  }
  {
    // A sending box another view adds, with no status element of its own: it falls back to the
    // composer's status line, Esc cancels, and a pane switch keeps the composer's status.
    const {page, errors, sends} = await open(true);
    await page.locator('[data-pane="desk/w2"]').click();
    await page.evaluate(() => {
      const f = document.createElement('form'), t = document.createElement('textarea');
      t.className = 'other-box'; t.dataset.compose = 'desk/w2'; t.value = 'a comment';
      f.append(t); document.body.append(f);
    });
    await page.locator('.other-box').click();
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    assert.deepEqual((await calls(page))[0], ['edit_draft', {agent:'desk/w2', text:'a comment', line:1}]);
    assert.equal(await msg(page).textContent(), 'editing in $EDITOR… (Esc cancels)', 'falls back to the composer status');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('.other-box').evaluate(e => e.readOnly), false, 'Esc cancels on any sending box');
    assert.equal(await msg(page).textContent(), 'editor cancelled; the draft is kept');
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await settle(page, 1, 'resolve', 'edited');
    await page.waitForFunction(() => document.querySelector('.other-box').value === 'edited');

    await draft(page);
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 3);
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await msg(page).textContent(), 'editing in $EDITOR… (Esc cancels)', 'refocusing the same agent keeps the wait');
    await settle(page, 2, 'resolve', null);
    assert.deepEqual(sends, [], 'nothing is sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok any sending box edits, falls back to the composer status, and Esc cancels it');
  }
  {
    const {page, errors} = await open(false);
    await draft(page);
    assert.deepEqual(await editorListed(page), [], 'not listed outside the desktop app');
    await page.keyboard.press('Control+i');
    await idle(page);
    assert.equal(await box(page).inputValue(), 'first line\nsecond');
    assert.equal(await box(page).evaluate(e => e.readOnly), false);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok outside the desktop app Ctrl-I does nothing');
  }
  {
    // The composer re-targets on refocus: a draft out in $EDITOR for one agent is kept for that agent, never aimed at another.
    const {page, errors, sends} = await open(true);
    await draft(page);
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    await page.locator('[data-pane="desk/w1"]').click();
    assert.equal(await msg(page).textContent(), 'the draft for desk/w2 is still open in your editor; it is kept for that agent when the editor closes. Nothing was sent.');
    assert.equal(await box(page).evaluate(e => e.readOnly), false, 'the composer is free for the new agent');
    assert.equal(await box(page).inputValue(), '', 'the old draft is not aimed at the new agent');
    await settle(page, 0, 'resolve', 'meant for beta');
    await msg(page).filter({hasText:"draft for desk/w2 kept; it's back when you return to that agent (a page reload loses it)"}).waitFor();
    assert.equal(await box(page).inputValue(), '', "the late answer leaves A's composer untouched");
    await box(page).press('Control+Enter');
    // The kept draft survives an overview refresh.
    await page.waitForRequest(r => new URL(r.url()).pathname === '/api/overview', {timeout: 15000});
    await idle(page);
    assert.deepEqual(sends, [], 'nothing is posted to A');
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await box(page).inputValue(), 'meant for beta', "B's composer holds the text");
    assert.equal(await msg(page).textContent(), 'your editor draft for desk/w2 is back; nothing was sent');
    await page.locator('[data-pane="desk/w1"]').click();
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await box(page).inputValue(), 'meant for beta', 'restored once, not again');
    await idle(page);
    assert.deepEqual(sends, [], 'nothing is posted to B');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a draft cut loose by a refocus is kept for its agent and comes back unsent');
  }
  {
    // :cq or an unchanged draft (null) keeps nothing; a non-empty composer on return is not overwritten.
    const {page, errors, sends} = await open(true);
    const restoreListed = () => page.evaluate(() => deskCtx.actions().some(a => a.id === 'compose.restore'));
    await draft(page);
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    await page.locator('[data-pane="desk/w1"]').click();
    await settle(page, 0, 'resolve', null);
    await msg(page).filter({hasText:'the editor for desk/w2 closed with nothing new; nothing was kept'}).waitFor();
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await box(page).inputValue(), '', 'a null answer keeps nothing');
    assert.equal(await restoreListed(), false, 'no restore offered for nothing');

    await box(page).click();
    await box(page).fill('again');
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await page.locator('[data-pane="desk/w1"]').click();
    await settle(page, 1, 'resolve', 'kept text');
    await msg(page).filter({hasText:'draft for desk/w2 kept'}).waitFor();
    await box(page).fill('typed since'); // the one composer carries this text across the switch
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await box(page).inputValue(), 'typed since', 'a non-empty composer is not overwritten');
    assert.match(await msg(page).textContent(), /compose\.restore/, 'the status offers the restore');
    assert.equal(await restoreListed(), true, 'compose.restore is offered');
    await page.evaluate(() => deskCtx.actions().find(a => a.id === 'compose.restore').run());
    assert.equal(await box(page).inputValue(), 'kept text', 'restore puts the kept draft in');
    assert.equal(await restoreListed(), false, 'and is gone after');
    await idle(page);
    assert.deepEqual(sends, [], 'nothing is sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a null answer keeps nothing and a busy composer is offered a restore, not overwritten');
  }
  {
    // A refused orphan keeps nothing; a second kept draft for the same agent joins the first, never replaces it.
    const {page, errors, sends} = await open(true);
    await draft(page);
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    await page.locator('[data-pane="desk/w1"]').click();
    await settle(page, 0, 'reject', 'no terminal to open the editor in');
    await msg(page).filter({hasText:'editor for desk/w2 failed: no terminal to open the editor in; nothing was kept'}).waitFor();
    assert.equal(await page.evaluate(() => deskCtx.actions().some(a => a.id === 'compose.restore')), false, 'a refusal keeps nothing');

    await page.locator('[data-pane="desk/w2"]').click();
    await box(page).click();
    await box(page).fill('one');
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await page.locator('[data-pane="desk/w1"]').click();
    await settle(page, 1, 'resolve', 'first kept\n');
    await msg(page).filter({hasText:'draft for desk/w2 kept'}).waitFor();
    await box(page).fill('typed since');
    await page.locator('[data-pane="desk/w2"]').click();
    assert.match(await msg(page).textContent(), /compose\.restore/, 'the first is only offered');
    await box(page).click();
    await page.keyboard.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 3);
    await page.locator('[data-pane="desk/w1"]').click();
    await settle(page, 2, 'resolve', 'second kept\n');
    await msg(page).filter({hasText:'draft for desk/w2 added to the draft already kept for that agent'}).waitFor();
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await box(page).inputValue(), 'first kept\n\nsecond kept\n', 'both kept drafts come back');
    await idle(page);
    assert.deepEqual(sends, [], 'nothing is sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a refused orphan keeps nothing and a second kept draft joins the first');
  }
}finally{
  await browser.close();
}
