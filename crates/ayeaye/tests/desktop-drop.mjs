// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-drop.mjs
// Dropping, pasting or picking files in the desktop work view: what /api/drop and /api/send receive.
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
const LINK = 'https://paste.example.com/';

// server.drop: 'ok' (links to the uploaded name) or 'bad' (a link off the paste server); names in server.fail get the daemon's 413.
async function open(){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[], drops=[], sends=[], server={drop:'ok', fail:new Set()};
  page.on('pageerror',e=>errors.push(e.message));
  await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/work.js'
        ? ';(()=>{const v=views.get("work"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=(body,status=200)=>route.fulfill({status,contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview') return json({host:'desk',hosts:[{host:'desk'}],panes});
    if(url.pathname==='/api/crew') return json({children:[]});
    if(url.pathname==='/api/drops') return json({paste:'https://paste.example.com/',drops:[]});
    if(url.pathname==='/api/prs') return json({prs:[]});
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    if(url.pathname==='/api/drop'){
      const name=url.searchParams.get('name');
      drops.push({method:req.method(), name, body:req.postDataBuffer()?.toString() ?? ''});
      if(server.fail.has(name)) return json({error:'Files must be at most 10 MiB'},413);
      return json({url:server.drop==='bad' ? 'https://evil.example/'+name : LINK+name});
    }
    if(url.pathname==='/api/send'){ sends.push(req.postDataJSON()); return json({ok:true}); }
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').nth(1).waitFor();
  return {page, errors, drops, sends, server};
}

// Fires a drag or paste event carrying files ({name, text} or {name, size}) or, with files null, only text.
// Answers whether the event's default action was prevented.
const fire = (page, selector, type, files) => page.evaluate(([selector, type, files]) => {
  const dt = new DataTransfer();
  if(!files) dt.setData('text/plain', 'just words');
  else for(const f of files) dt.items.add(new File([f.text ?? new Uint8Array(f.size)], f.name, {type: 'image/png'}));
  const ev = type === 'paste' ? new ClipboardEvent('paste', {clipboardData: dt, bubbles: true, cancelable: true})
    : new DragEvent(type, {dataTransfer: dt, bubbles: true, cancelable: true});
  return !document.querySelector(selector).dispatchEvent(ev);
}, [selector, type, files]);
const form = page => page.locator('form.work-drop');
const composeMsg = page => page.locator('.work-compose-msg');
const dropAction = page => page.evaluate(() => deskCtx.actions().filter(a => a.id === 'drop.new').map(a => [a.label, a.keys]));
const settle = page => page.evaluate(() => new Promise(r => setTimeout(r, 150)));

try{
  {
    const {page, errors, drops, sends} = await open();
    const row = '#list button.agent[data-pane="desk/w2"]';
    assert.equal(await fire(page, row, 'dragover', [{name:'photo.png', text:'PNGBYTES'}]), true, 'a file dragover is accepted');
    assert.equal(await page.locator(row).evaluate(e => e.classList.contains('drop-target')), true, 'the hovered row is marked');
    await fire(page, row, 'drop', [{name:'photo.png', text:'PNGBYTES'}]);
    assert.equal(await page.locator(row).getAttribute('aria-pressed'), 'true', 'the row drop focuses its agent');
    assert.equal(await page.locator('#list .drop-target').count(), 0, 'the mark goes with the drop');
    await form(page).waitFor();
    await form(page).getByText('photo.png').waitFor();
    await form(page).locator('textarea').fill('look at this');
    await form(page).getByRole('button', {name:'Send'}).click();
    await page.waitForFunction(() => !document.querySelector('form.work-drop:not([hidden])'));
    assert.deepEqual(drops, [{method:'POST', name:'photo.png', body:'PNGBYTES'}], 'one upload with the file bytes');
    assert.deepEqual(sends, [{pane:'desk/w2', text:'Dropped photo.png: '+LINK+'photo.png\nlook at this', enter:true, queue:true}]);
    assert.equal(await composeMsg(page).textContent(), 'sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a drop on an agent row focuses it, uploads once and sends one queued message with the note');
  }
  {
    const {page, errors, drops, sends} = await open();
    await page.locator('[data-pane="desk/w1"]').click();
    assert.equal(await fire(page, 'body', 'drop', [{name:'stray.png', text:'x'}]), true, 'a stray file drop never navigates the window');
    assert.equal(await form(page).isVisible(), false, 'a stray drop stages nothing');
    await fire(page, '#transcript', 'dragover', [{name:'shot.png', text:'SHOT'}]);
    assert.equal(await page.locator('#transcript').evaluate(e => e.classList.contains('drop-target')), true);
    await fire(page, '#transcript', 'dragleave', [{name:'shot.png', text:'SHOT'}]);
    assert.equal(await page.locator('#transcript').evaluate(e => e.classList.contains('drop-target')), false, 'dragleave unmarks');
    await fire(page, '#transcript', 'drop', [{name:'shot.png', text:'SHOT'}]);
    await form(page).getByText('shot.png').waitFor();
    await form(page).locator('textarea').press('Control+Enter');
    await page.waitForFunction(() => !document.querySelector('form.work-drop:not([hidden])'));
    assert.deepEqual(sends, [{pane:'desk/w1', text:'Dropped shot.png: '+LINK+'shot.png', enter:true, queue:true}], 'no note, just the link line');
    // Paste, then two files in one drop: each gesture is one message.
    await fire(page, '#transcript', 'paste', [{name:'image.png', text:'CLIP'}]);
    await form(page).getByText('image.png').waitFor();
    await form(page).getByRole('button', {name:'Send'}).click();
    await page.waitForFunction(() => !document.querySelector('form.work-drop:not([hidden])'));
    await fire(page, '#transcript', 'drop', [{name:'a.png', text:'A'}, {name:'b.png', text:'B'}]);
    await form(page).getByText('b.png').waitFor();
    await form(page).getByRole('button', {name:'Send'}).click();
    await page.waitForFunction(() => !document.querySelector('form.work-drop:not([hidden])'));
    assert.deepEqual(drops.map(d => [d.name, d.body]), [['shot.png','SHOT'], ['image.png','CLIP'], ['a.png','A'], ['b.png','B']]);
    assert.deepEqual(sends.slice(1).map(s => s.text), ['Dropped image.png: '+LINK+'image.png',
      'Dropped a.png: '+LINK+'a.png\nDropped b.png: '+LINK+'b.png']);
    // A drag carrying no files does nothing.
    assert.equal(await fire(page, '#transcript', 'drop', null), false);
    await settle(page);
    assert.equal(await form(page).isVisible(), false, 'a text drag stages nothing');
    assert.equal(drops.length, 4);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok transcript drops, pastes and multi-file drops each send one message; text drags and stray drops do nothing');
  }
  {
    const {page, errors, drops, sends, server} = await open();
    await page.locator('[data-pane="desk/w1"]').click();
    await fire(page, '#transcript', 'drop', [{name:'huge.mov', size:10*1024*1024+1}]);
    await page.getByText(/huge\.mov.*10 MiB/).waitFor();
    await fire(page, '#transcript', 'drop', [{name:'ok.png', text:'OK'}, {name:'empty.png', text:''}]);
    await page.getByText(/empty\.png.*empty/).waitFor();
    await settle(page);
    assert.equal(drops.length, 0, 'a refused file makes no request, nor do the files dropped with it');
    // The daemon's 413: its error is shown, the form and note stay, Send retries the failed upload only.
    server.fail.add('one.png');
    await fire(page, '#transcript', 'drop', [{name:'one.png', text:'1'}, {name:'fine.png', text:'F'}]);
    await form(page).getByText('Files must be at most 10 MiB').waitFor();
    await form(page).locator('textarea').fill('keep me');
    await form(page).getByRole('button', {name:'Send'}).click();
    // Wait for that Send to finish: a click while it is in flight is ignored.
    await form(page).getByText('not sent: one.png').waitFor();
    await page.waitForFunction(() => !document.querySelector('form.work-drop button[type=submit]').disabled);
    assert.equal(await form(page).isVisible(), true, 'a failed upload keeps the form');
    assert.equal(await form(page).locator('textarea').inputValue(), 'keep me');
    assert.equal(sends.length, 0, 'nothing sent with a failed upload');
    server.fail.clear();
    await form(page).getByRole('button', {name:'Send'}).click();
    await page.waitForFunction(() => !document.querySelector('form.work-drop:not([hidden])'));
    assert.deepEqual(sends, [{pane:'desk/w1', text:'Dropped one.png: '+LINK+'one.png\nDropped fine.png: '+LINK+'fine.png\nkeep me', enter:true, queue:true}]);
    assert.deepEqual(['one.png', 'fine.png'].map(n => drops.filter(d => d.name === n).length), [3, 1], 'each Send retries the failed upload only');
    // A link off the paste server is an error, not a message.
    server.drop = 'bad';
    await fire(page, '#transcript', 'drop', [{name:'two.png', text:'2'}]);
    await form(page).getByText(/invalid link/).waitFor();
    await form(page).getByRole('button', {name:'Send'}).click();
    await settle(page);
    assert.equal(sends.length, 1, 'an invalid link is never sent');
    // Refocusing cancels the staged drop; Escape cancels too.
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await form(page).isVisible(), false, 'refocus cancels the drop');
    server.drop = 'ok';
    await fire(page, '#transcript', 'drop', [{name:'three.png', text:'3'}]);
    await form(page).getByText('three.png').waitFor();
    await form(page).locator('textarea').press('Escape');
    assert.equal(await form(page).isVisible(), false, 'Escape cancels the drop');
    assert.equal(sends.length, 1);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok oversized and empty files are refused before upload; server errors and bad links keep the form');
  }
  {
    const {page, errors, drops, sends} = await open();
    assert.deepEqual(await dropAction(page), [], 'drop.new needs a focused agent');
    await page.locator('[data-pane="desk/w2"]').click();
    assert.deepEqual(await dropAction(page), [['Drop a file to the agent', 'Space .']], 'Space . comes from the key table');
    const chooser = page.waitForEvent('filechooser');
    await page.evaluate(() => deskCtx.actions().find(a => a.id === 'drop.new').run());
    await (await chooser).setFiles({name:'picked.txt', mimeType:'text/plain', buffer:Buffer.from('PICKED')});
    await form(page).getByText('picked.txt').waitFor();
    await form(page).getByRole('button', {name:'Send'}).click();
    await page.waitForFunction(() => !document.querySelector('form.work-drop:not([hidden])'));
    assert.deepEqual(drops.map(d => [d.name, d.body]), [['picked.txt', 'PICKED']]);
    assert.deepEqual(sends, [{pane:'desk/w2', text:'Dropped picked.txt: '+LINK+'picked.txt', enter:true, queue:true}]);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok drop.new is offered with an agent focused and its picker stages the file');
  }
}finally{
  await browser.close();
}
