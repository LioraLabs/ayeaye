// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-keymap.mjs
// The keymap engine on the shipped desktop page in Chromium, driven by real key presses.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[
  {id:'desk/one',session:'ayeaye',name:'reviewer',cmd:'claude',kind:'claude',state:'blocked',age:3},
  {id:'desk/two',session:'cook',name:'tests',cmd:'codex',kind:'codex',state:'working',age:20},
  {id:'laptop/three',session:'notes',name:'writer',cmd:'claude',kind:'claude',state:'done',age:40},
];

// views: {name: source} replaces that /desktop/<name>.js. api: {path: body} answers that /api path.
// Every other /api path answers an empty object. /api/pins keeps a list per page; posts logs each POST body by path.
async function open({views={}, api={}, list=panes}={}){
  let pinned=[]; const posts=[];
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  // Every desk:action the engine dispatches, by id.
  await page.addInitScript(()=>{ window.deskLog=[]; document.addEventListener('desk:action', e=>window.deskLog.push(e.detail.id), true); });
  await page.route('**/*',async route=>{
    const url=new URL(route.request().url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    const view=url.pathname.match(/^\/desktop\/(\w+)\.js$/)?.[1];
    if(view in views)return route.fulfill({contentType:'text/javascript',body:views[view]});
    if(url.pathname==='/common.js' || view)
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))});
    const sent=route.request().method()==='POST' ? route.request().postDataJSON() : null;
    if(sent)posts.push([url.pathname, sent]);
    if(url.pathname==='/api/pins'){
      if(sent)pinned=sent.pinned ? [...pinned.filter(k=>k!==sent.key), sent.key] : pinned.filter(k=>k!==sent.key);
      return route.fulfill({contentType:'application/json',body:JSON.stringify({pins:pinned})});
    }
    if(url.pathname in api)return route.fulfill({contentType:'application/json',body:JSON.stringify(api[url.pathname])});
    if(url.pathname==='/api/overview')
      return route.fulfill({contentType:'application/json',body:JSON.stringify({host:'desk',hosts:[{host:'desk'},{host:'laptop'}],panes:typeof list==='function' ? list() : list})});
    if(url.pathname==='/api/stream')return route.fulfill({contentType:'text/event-stream',body:'retry: 600000\n\n'});
    if(url.pathname==='/api/cliban/board')return route.fulfill({contentType:'application/json',body:JSON.stringify({projects:[],milestones:[],issues:[],errors:[]})});
    if(url.pathname==='/api/settled')return route.fulfill({contentType:'application/json',body:'{"settled":[]}'});
    if(url.pathname.startsWith('/api/'))return route.fulfill({contentType:'application/json',body:'{}'});
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').nth(2).waitFor();
  return {page, errors, posts};
}
const focusedPane = page => page.evaluate(()=>document.activeElement.dataset.pane || document.activeElement.tagName);
const panel = page => page.locator('[data-view="keymap"]');

try{
  {
    const {page, errors} = await open();
    const table = await page.evaluate(()=>views.get('keymap').table);
    const seqs = table.map(r=>r.keys);
    assert.equal(new Set(seqs).size, seqs.length, 'every sequence once: '+seqs.filter((s,i)=>seqs.indexOf(s)!==i));
    const clash = seqs.flatMap(a=>seqs.filter(b=>b.startsWith(a+' ')).map(b=>a+' < '+b));
    assert.deepEqual(clash, [], 'no sequence is a strict prefix of another');
    assert.ok(table.every(r=>r.keys && r.id), 'every row has keys and id');
    const unlabelled = table.filter(r=>!r.label).map(r=>r.id);
    assert.deepEqual([...new Set(unlabelled)].sort(), ['pane.down','pane.left','pane.right','view.zen','view.zoom'], 'only the page\'s own ids take their label from desk.action');
    assert.equal(await page.evaluate(()=>views.get('keymap').keysFor('palette.open')), ': / C-k');
    assert.equal(await page.evaluate(()=>views.get('keymap').keysFor('tree.down')), 'j / ArrowDown', 'keysFor finds an id anywhere in a row\'s array');
    assert.equal(await page.evaluate(()=>views.get('keymap').keysFor('list.down')), 'j / ArrowDown');
    assert.equal(await page.evaluate(()=>views.get('keymap').keysFor('nope')), '');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok the table has unique sequences and no strict prefixes');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('j');
    assert.equal(await focusedPane(page), 'desk/two', 'j walks down');
    await page.keyboard.press('j');
    assert.equal(await focusedPane(page), 'laptop/three', 'j crosses hosts');
    await page.keyboard.press('k');
    assert.equal(await focusedPane(page), 'desk/two', 'k walks up');
    await page.keyboard.press('Shift+G');
    assert.equal(await focusedPane(page), 'laptop/three', 'G goes to the last row');
    await page.keyboard.press('g'); await page.keyboard.press('g');
    assert.equal(await focusedPane(page), 'desk/one', 'g g goes to the first row');
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused', 'walking does not click');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok j / k / G / g g walk the agent rows');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Shift+G');
    await page.keyboard.press('g');
    await page.waitForTimeout(1100);
    await page.keyboard.press('g');
    assert.equal(await focusedPane(page), 'laptop/three', 'a g after the timeout starts over');
    await page.waitForTimeout(1100);
    await page.keyboard.press('g'); await page.keyboard.press('g');
    assert.equal(await focusedPane(page), 'desk/one', 'g g within a second still works');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a pending sequence times out after a second');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Space');
    await panel(page).locator('kbd').first().waitFor();
    assert.equal(await panel(page).getAttribute('role'), 'status');
    const keys = await panel(page).locator('kbd').allTextContents();
    assert.ok(keys.includes('p') && keys.includes('Space'), 'which-key lists the next keys: '+keys);
    assert.match(await panel(page).textContent(), /\+b k v s/, 'a group shows its next keys');
    assert.equal(await focusedPane(page), 'desk/one', 'the panel takes no focus');
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused', 'Space does not click the row');
    await page.keyboard.press('p');
    assert.match(await panel(page).textContent(), /Open board/, 'a registered action shows its label');
    assert.match(await panel(page).textContent(), /Open machines/, 'the machines view registers its open action');
    await page.keyboard.press('k');
    await page.locator('[data-view="board"] .overlay').waitFor();
    assert.equal(await panel(page).textContent(), '', 'the panel hides once the sequence completes');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok Space shows which-key; Space p k opens the board; Space never clicks a row');
  }
  {
    // A view that consumes j itself: the engine leaves that key alone.
    const {page, errors} = await open({views:{machines:`registerView('machines', {mount(slot){
      slot.innerHTML = '<button id="own">own</button>'; window.ownJ = 0;
      slot.addEventListener('keydown', ev => { if(ev.key === 'j'){ ev.preventDefault(); window.ownJ++; } });
    }});`}});
    await page.locator('#own').focus();
    await page.keyboard.press('j');
    assert.equal(await page.evaluate(()=>window.ownJ), 1);
    assert.deepEqual(await page.evaluate(()=>window.deskLog), [], 'the engine dispatched nothing');
    assert.equal(await panel(page).textContent(), '', 'and hinted nothing');
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('j');
    assert.equal(await focusedPane(page), 'desk/two', 'the same key elsewhere is the engine\'s');
    assert.deepEqual(errors, []);
    await page.close();
    console.log("ok a key a view preventDefaulted is the view's alone");
  }
  {
    const {page, errors} = await open({views:{machines:`registerView('machines', {mount(slot, ctx){
      window.ctx = ctx; window.editor = 0;
      ctx.action({id: 'compose.editor', label: 'Editor', run: () => window.editor++});
    }});`}});
    await page.locator('[data-pane="desk/one"]').click();
    const text = page.locator('.work-compose textarea');
    await text.focus();
    await page.keyboard.type('jk G');
    assert.equal(await text.inputValue(), 'jk G', 'insert mode keeps typed characters');
    assert.deepEqual(await page.evaluate(()=>window.deskLog), []);
    await page.keyboard.press('Control+i');
    assert.equal(await page.evaluate(()=>window.editor), 1, 'C-i runs compose.editor in insert mode');
    assert.equal(await text.inputValue(), 'jk G');
    await page.keyboard.press('Escape');
    assert.equal(await page.evaluate(()=>document.activeElement.tagName), 'BODY', 'Esc leaves the field');
    assert.equal(await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='board.open').keys), 'Space p k', 'actions() keys come from the table');
    assert.equal(await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='compose.editor').keys), 'C-i');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok insert mode types, Esc leaves, C-i runs compose.editor; actions() keys from the table');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/two"]').focus();
    await page.keyboard.press(']'); await page.keyboard.press('c');
    await panel(page).filter({hasText:'] c: diff.hunk.next is not available here'}).waitFor();
    assert.deepEqual(await page.evaluate(()=>window.deskLog), ['diff.hunk.next']);
    assert.equal(await focusedPane(page), 'desk/two', 'focus stays put');
    await page.keyboard.press('Control+l');
    assert.ok(await page.evaluate(()=>document.getElementById('focus').contains(document.activeElement)), 'C-l moves into the centre column');
    await page.keyboard.press('Control+h');
    assert.equal(await focusedPane(page), 'desk/two', 'C-h comes back to the same row');
    await page.keyboard.press('Space'); await page.keyboard.press('z');
    assert.ok(await page.evaluate(()=>document.body.classList.contains('zen')), 'Space z is zen');
    assert.equal(await page.locator('#agents').evaluate(e=>e.getBoundingClientRect().width), 0, 'zen hides the agent column');
    await page.keyboard.press('Space'); await page.keyboard.press('z');
    assert.ok(!await page.evaluate(()=>document.body.classList.contains('zen')), 'Space z again leaves zen');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok an unregistered id says not available; C-h / C-l move between columns; Space z toggles zen');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').click();
    await page.evaluate(()=>{
      const t = document.getElementById('transcript');
      t.replaceChildren(...Array.from({length:200}, (_, i)=>Object.assign(document.createElement('div'), {textContent:'row '+i})));
      document.activeElement.blur();
      window.arrowPrevented = [];
      window.addEventListener('keydown', ev=>{ if(ev.key==='ArrowDown') window.arrowPrevented.push(ev.defaultPrevented); });
    });
    assert.ok(await page.evaluate(()=>{ const t = document.getElementById('transcript'); return t.scrollHeight > t.clientHeight; }), 'the transcript scrolls');
    assert.equal(await page.evaluate(()=>document.activeElement.tagName), 'BODY');
    await page.keyboard.press('ArrowDown');
    assert.deepEqual(await page.evaluate(()=>window.arrowPrevented), [false], 'an unhandled ArrowDown keeps its native scroll');
    assert.deepEqual(await page.evaluate(()=>window.deskLog), ['list.down']);
    assert.equal(await panel(page).textContent(), '', 'and the arrows hint nothing');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok an unhandled arrow is not prevented and hints nothing');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Space'); await page.keyboard.press('z');
    assert.ok(await page.evaluate(()=>!document.getElementById('agents').contains(document.activeElement)), 'zen moves focus out of the hidden column');
    await page.keyboard.press('Control+h');
    assert.ok(await page.evaluate(()=>!document.getElementById('agents').contains(document.activeElement)), 'C-h cannot enter a column zen hides');
    assert.equal(await page.locator('#agents').getAttribute('inert'), '', '#agents is inert in zen');
    await page.keyboard.press('Space'); await page.keyboard.press('p'); await page.keyboard.press('k');
    await page.locator('[data-view="board"] .overlay').waitFor();
    assert.ok(await page.evaluate(()=>document.querySelector('[data-view="board"] .overlay').contains(document.activeElement)), 'the board overlay still takes focus in zen');
    await page.keyboard.press('Escape');
    await page.keyboard.press('Space'); await page.keyboard.press('z');
    assert.equal(await page.locator('#agents').getAttribute('inert'), null, 'leaving zen lifts inert');
    await page.keyboard.press('Control+h');
    assert.ok(await page.evaluate(()=>document.getElementById('agents').contains(document.activeElement)), 'C-h reaches the agents again');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok zen makes the hidden columns inert but leaves the board overlay usable');
  }
  {
    const {page, errors} = await open({views:{machines:`registerView('machines', {mount(slot, ctx){
      window.pins = 0;
      ctx.action({id: 'pin.toggle', label: 'Pin', run: () => window.pins++});
    }});`}});
    await page.locator('[data-pane="desk/one"]').click();
    await page.keyboard.press('Escape');
    await page.keyboard.press('Space');
    await panel(page).locator('kbd').first().waitFor();
    await page.locator('.work-compose textarea').click();
    assert.equal(await panel(page).textContent(), '', 'the panel clears on the click');
    await page.keyboard.type('a');
    await page.keyboard.press('Escape');
    await page.locator('[data-pane="desk/two"]').focus();
    await page.keyboard.press('a');
    assert.equal(await page.evaluate(()=>window.pins), 0, 'a pending Space does not survive a trip into the composer');
    // Keyboard-only: focus into a field with no mousedown clears it too.
    await page.locator('[data-pane="desk/two"]').focus();
    await page.keyboard.press('Space');
    await page.locator('.work-compose textarea').focus();
    await page.keyboard.press('Escape');
    await page.locator('[data-pane="desk/two"]').focus();
    await page.keyboard.press('a');
    assert.equal(await page.evaluate(()=>window.pins), 0, 'focus into a text field clears the pending Space');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a pending Space clears on a mousedown or focus into a text field');
  }
  {
    // Inbox: j/k walk like the arrows did, g g / G go to the ends, and a held ArrowDown keeps walking.
    const waiting = ['a','b','c','d','e'].map((n, i)=>({id:'desk/'+n, session:'s', name:n, kind:'claude', state:'waiting', age:i}));
    const {page, errors} = await open({list:waiting});
    const item = n => page.locator(`.ib-item[data-agent="desk/${n}"]`);
    const at = () => page.evaluate(()=>document.activeElement.dataset.agent);
    await item('e').waitFor();
    await item('a').focus();
    await page.keyboard.press('j'); assert.equal(await at(), 'desk/b', 'j is the next item');
    await page.keyboard.press('k'); assert.equal(await at(), 'desk/a', 'k is the previous item');
    await page.keyboard.press('Shift+G'); assert.equal(await at(), 'desk/e', 'G is the last item');
    await page.keyboard.press('g'); await page.keyboard.press('g'); assert.equal(await at(), 'desk/a', 'g g is the first item');
    await page.keyboard.press('ArrowDown'); assert.equal(await at(), 'desk/b', 'ArrowDown still walks');
    await page.keyboard.press('ArrowUp'); assert.equal(await at(), 'desk/a', 'ArrowUp still walks');
    await page.keyboard.down('ArrowDown'); await page.keyboard.down('ArrowDown'); await page.keyboard.down('ArrowDown');
    await page.keyboard.up('ArrowDown');
    assert.equal(await at(), 'desk/d', 'a held ArrowDown (two repeats) moves three items');
    await page.keyboard.press('Shift+G');
    await page.keyboard.press('j'); assert.equal(await at(), 'desk/e', 'j stops at the end');
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused', 'walking does not open');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok the inbox walks with j / k / g g / G and the arrows, and a held arrow keeps going');
  }
  {
    const drops = [1, 2, 3].map(n=>({id:String(n), time:Math.floor(Date.now()/1000)-n, title:'drop: note '+n, message:'note '+n}));
    const {page, errors} = await open({api:{'/api/drops':{drops}}});
    const at = () => page.evaluate(()=>document.activeElement.dataset.drop);
    await page.locator('.dd-row').nth(2).waitFor();
    await page.locator('.dd-row').first().focus();
    await page.keyboard.press('j'); assert.equal(await at(), '2', 'j is the next drop');
    await page.keyboard.press('j'); await page.keyboard.press('j'); assert.equal(await at(), '3', 'and stops at the last');
    await page.keyboard.press('k'); assert.equal(await at(), '2', 'k is the previous drop');
    await page.keyboard.press('ArrowUp'); assert.equal(await at(), '1', 'ArrowUp still walks');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok drops walk with j / k and the arrows');
  }
  {
    const issues = [{project:'P',key:'P-1',title:'one',status:'backlog'},{project:'P',key:'P-2',title:'two',status:'backlog'},
                    {project:'P',key:'P-3',title:'three',status:'in-progress'}];
    const {page, errors} = await open({api:{'/api/cliban/board':{projects:[{key:'P'}],milestones:[],issues,errors:[]}}});
    const at = () => page.evaluate(()=>document.activeElement.dataset.key || document.activeElement.className);
    await page.locator('[data-view="board"] button.open').focus();
    await page.keyboard.press('Space'); await page.keyboard.press('p'); await page.keyboard.press('k');
    await page.locator('[data-view="board"] button.card').nth(2).waitFor();
    await page.keyboard.press('j'); assert.equal(await at(), 'P-1', 'the first key lands on the first card');
    await page.keyboard.press('j'); assert.equal(await at(), 'P-2', 'j moves down the column');
    await page.keyboard.press('l'); assert.equal(await at(), 'P-3', 'l moves a column right');
    await page.keyboard.press('h'); assert.equal(await at(), 'P-1', 'h moves a column left, onto the same row');
    await page.keyboard.press('Shift+G'); assert.equal(await at(), 'P-2', 'G is the bottom of the column');
    await page.keyboard.press('ArrowRight'); assert.equal(await at(), 'P-3', 'ArrowRight still moves a column');
    await page.keyboard.press('ArrowLeft'); assert.equal(await at(), 'P-1');
    assert.equal(await panel(page).textContent(), '', 'no key hinted not available');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('[data-view="board"] .overlay').isVisible(), false, 'Escape is still the board\'s');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok the board walks cards with j / k and columns with h / l');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').click();
    await page.evaluate(()=>document.getElementById('transcript').replaceChildren(...Array.from({length:60}, (_, i)=>
      Object.assign(document.createElement('div'), {className:'m', textContent:'message '+i, style:'height:40px'}))));
    await page.keyboard.press('Control+l');
    assert.equal(await page.evaluate(()=>document.activeElement.id), 'transcript', 'C-l from the agents lands on the transcript');
    const msg = () => page.evaluate(()=>document.activeElement.textContent);
    await page.keyboard.press('j'); assert.equal(await msg(), 'message 0', 'j from the transcript lands on the top message in view');
    await page.keyboard.press('j'); assert.equal(await msg(), 'message 1', 'j is the next message');
    await page.keyboard.press('j'); await page.keyboard.press('k'); assert.equal(await msg(), 'message 1', 'k is the previous one');
    const top = () => page.locator('#transcript').evaluate(t=>t.scrollTop);
    const half = await page.locator('#transcript').evaluate(t=>t.clientHeight/2);
    const before = await top();
    await page.keyboard.press('Control+d');
    assert.ok(Math.abs(await top() - before - half) < 2, 'C-d scrolls half a page down');
    await page.keyboard.press('Control+u');
    assert.ok(Math.abs(await top() - before) < 2, 'C-u scrolls it back');
    assert.equal(await page.evaluate(()=>document.getElementById('transcript').childElementCount), 60, 'the transcript keeps its messages');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok in the transcript j / k step through messages and C-d / C-u scroll half a page');
  }
  {
    // A row's ordered ids: on a tree row the tree's registered id runs; elsewhere the generic id goes out.
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('j');
    assert.equal(await focusedPane(page), 'desk/two');
    assert.deepEqual(await page.evaluate(()=>window.deskLog), [], 'tree.down ran; no desk:action went out');
    await page.evaluate(()=>document.activeElement.blur());
    await page.keyboard.press('j'); await page.keyboard.press('ArrowLeft');
    assert.deepEqual(await page.evaluate(()=>window.deskLog), ['list.down', 'tree.collapse-or-parent'], 'off a row the generic id is dispatched');
    assert.equal(await panel(page).textContent(), 'j: list.down is not available here', 'only j hints, not the arrow');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a row\'s ordered ids run the tree\'s action on a row and dispatch the generic id elsewhere');
  }
  // The palette (Task 4).
  const pal = page => page.locator('[data-view="palette"] .pl');
  const palInput = page => page.locator('[data-view="palette"] .pl-input');
  const issues = [{project:'T',key:'T-7',title:'palette work',status:'backlog'}];
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Control+k');
    await pal(page).waitFor();
    assert.equal(await page.evaluate(()=>document.activeElement.className), 'pl-input', 'the input has focus');
    await page.keyboard.type('tst');
    assert.match(await page.locator('.pl-item[aria-selected="true"]').textContent(), /^agenttests desk\/two/, 'the tests agent ranks first');
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'Enter focuses it');
    assert.equal(await pal(page).isVisible(), false, 'and closes the palette');
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press(':');
    await pal(page).waitFor();
    assert.equal(await palInput(page).inputValue(), '', ': opens it too, and the : is not typed');
    await page.keyboard.press('Escape');
    assert.equal(await pal(page).isVisible(), false, 'Esc closes it');
    assert.equal(await focusedPane(page), 'desk/one', 'and focus is back on the agent row');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok C-k and : open the palette; "tst" ranks the tests agent first; Enter focuses it; Esc restores focus');
  }
  {
    const {page, errors} = await open({api:{'/api/cliban/board':{projects:[{key:'T'}],milestones:[],issues,errors:[]}}});
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Control+k');
    await page.locator('.pl-item', {hasText:'T-7 palette work'}).waitFor();
    await page.keyboard.type('T-7');
    await page.keyboard.press('Enter');
    await page.locator('[data-view="board"] .detail', {hasText:'T-7'}).waitFor();
    assert.equal(await page.locator('[data-view="board"] .overlay').isVisible(), true, 'the board opens at the issue');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok an issue key in the palette opens the board at that issue');
  }
  {
    const {page, errors} = await open({api:{'/api/cliban/board':{error:'cliban is not installed'}}});
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Control+k');
    await page.locator('[data-view="palette"] .pl-note', {hasText:'Issues did not load: cliban is not installed'}).waitFor();
    await page.keyboard.type('tst');
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'the other groups still work');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a failed issue fetch is one line and leaves the palette usable');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    for(const k of ['Space','p','s','k']) await page.keyboard.press(k);
    await pal(page).waitFor();
    assert.match(await page.locator('[data-view="palette"] .pl-head').textContent(), /leader Space.*1 s/);
    const rows = await page.locator('.pl-item').allTextContents();
    assert.ok(rows.some(r=>/^key · not yet availableBranch diffSpace g d b$/.test(r)), 'an unregistered row is marked: '+rows.slice(0,3));
    assert.ok(rows.some(r=>/^keyOpen boardSpace p k$/.test(r)), 'a registered row is available');
    assert.ok(rows.some(r=>/^keyScroll half a page downC-d$/.test(r)), 'a motion row nobody registers is available');
    assert.ok(rows.some(r=>/^keyNext agent in the listj$/.test(r)), 'a row whose tree id is registered shows that label');
    await page.keyboard.type('open board');
    await page.keyboard.press('Enter');
    await page.locator('[data-view="board"] .overlay').waitFor();
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok Space p s k lists the keymap, marking rows not yet available, and runs a row');
  }
  {
    const {page, errors, posts} = await open();
    await page.locator('[data-pane="desk/one"]').click();
    await page.keyboard.press('Space'); await page.keyboard.press('a');
    for(let i=0; i<20 && !posts.length; i++) await page.waitForTimeout(50);
    assert.deepEqual(posts.filter(p=>p[0]==='/api/pins'), [['/api/pins', {key:'desk/one', pinned:true}]], 'Space a POSTs the pin');
    await page.locator('[data-pane="desk/two"]').click();
    assert.equal(await page.locator('#focusName').textContent(), 'tests');
    await page.keyboard.press('Control+1');
    assert.equal(await page.locator('#focusName').textContent(), 'reviewer', 'C-1 focuses the first pin');
    await page.keyboard.press('Space'); await page.keyboard.press('e');
    assert.match(await page.locator('.pl-item').first().textContent(), /^pinreviewer desk\/one.*C-1$/, 'Space e lists the pins with their C-N');
    await page.keyboard.press('Escape');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok Space a pins the agent on the daemon, C-1 goes to it, Space e lists it');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/two"]').click();
    await page.keyboard.press(']'); await page.keyboard.press('a');
    assert.equal(await page.locator('#focusName').textContent(), 'reviewer', '] a wraps to the blocked agent');
    await page.keyboard.press('['); await page.keyboard.press('a');
    assert.equal(await page.locator('#focusName').textContent(), 'reviewer', 'it is the only one, so [ a stays');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok ] a / [ a jump to the agent that needs you');
  }
  {
    // A child inside a collapsed parent: ] a uncollapses it so the row is visible.
    const kids = [
      {id:'desk/p',session:'s',name:'parent',kind:'claude',state:'working',tree:null},
      {id:'desk/c',session:'s',name:'child',kind:'claude',state:'blocked',tree:{parent:{id:'desk/p'},root:{id:'desk/p'}}},
    ];
    const {page, errors} = await open({list:[...kids, panes[1], panes[2]]});
    await page.locator('[data-node="desk/p"] .twisty').click();
    assert.equal(await page.locator('[data-pane="desk/c"]').count(), 0, 'collapsed: the child row is gone');
    await page.locator('[data-pane="desk/p"]').click();
    await page.keyboard.press(']'); await page.keyboard.press('a');
    assert.equal(await page.locator('#focusName').textContent(), 'child');
    assert.equal(await page.locator('[data-pane="desk/c"]').isVisible(), true, 'the child row is shown');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a jump into a collapsed node reveals the row');
  }
  {
    const waiting = [{id:'desk/w', session:'s', name:'waiter', kind:'claude', state:'waiting', age:1}];
    const {page, errors, posts} = await open({list:[...waiting, ...panes]});
    await page.locator('.ib-item[data-agent="desk/w"]').focus();
    await page.keyboard.press('Control+k');
    await page.keyboard.type('settle');
    await page.keyboard.press('Enter');
    for(let i=0; i<20 && !posts.some(p=>p[0]==='/api/settled'); i++) await page.waitForTimeout(50);
    assert.deepEqual(posts.filter(p=>p[0]==='/api/settled').map(p=>p[1].settled), [true], 'inbox.settle ran against the focused item');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok inbox.settle runs from the palette against the inbox item focused before it opened');
  }
  {
    const withTree = panes.map(p=>p.id==='desk/one' ? {...p, tree:{ticket:'T-7'}} : p);
    const {page, errors} = await open({list:withTree, api:{'/api/cliban/board':{projects:[{key:'T'}],milestones:[],issues,errors:[]},
      '/api/cliban/issue':{key:'T-7',title:'palette work',status:'backlog'}}});
    await page.locator('[data-view="board"] button.open').click();
    await page.locator('[data-view="board"] button.card').waitFor();
    await page.locator('[data-pane="desk/one"]').click();
    // The overlay covers the rail, so the link is reached from the keyboard.
    await page.locator('[data-view="work-context"] a.tick').focus();
    await page.keyboard.press('Enter');
    await page.locator('[data-view="board"] .detail h3', {hasText:'palette work'}).waitFor();
    assert.equal(await page.locator('[data-view="board"] .overlay').isVisible(), true);
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a ticket link with the board already open shows that issue');
  }
  // Fix 2: the rows the final review found unowned, and its Important/Minors.
  {
    const withTree = panes.map(p=>p.id==='desk/one' ? {...p, tree:{ticket:'T-7'}} : p);
    const {page, errors} = await open({list:withTree, api:{'/api/cliban/board':{projects:[{key:'T'}],milestones:[],issues,errors:[]},
      '/api/cliban/issue':{key:'T-7',title:'palette work',status:'backlog'}}});
    await page.locator('[data-pane="desk/one"]').click();
    await page.keyboard.press('g'); await page.keyboard.press('d');
    await page.locator('[data-view="board"] .detail h3', {hasText:'palette work'}).waitFor();
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok g d opens the board at the focused agent\'s ticket');
  }
  {
    const url = 'https://gitea.test/o/r/pulls/5';
    const {page, errors} = await open({api:{'/api/prs':{prs:[{number:5, title:'the pr', state:'open', url}]}}});
    await page.locator('[data-pane="desk/one"]').click();
    await page.locator('[data-view="work-context"] a.work-pr').waitFor();
    for(const k of ['Space','g','p','v']) await page.keyboard.press(k);
    assert.equal(await page.evaluate(()=>document.activeElement.className), 'work-pr open', 'Space g p v focuses the PR link');
    await page.locator('[data-pane="desk/one"]').focus();
    const went = page.waitForRequest(url);
    for(const k of ['Space','g','p','b']) await page.keyboard.press(k);
    assert.equal((await went).isNavigationRequest(), true, 'Space g p b navigates to the PR');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok Space g p v focuses the rail\'s PR and Space g p b navigates to it');
  }
  {
    const extra = {id:'desk/d2', session:'s', name:'finisher', kind:'claude', state:'done', age:2};
    const {page, errors, posts} = await open({list:[...panes, extra]});
    await page.locator('[data-pane="desk/one"]').focus();
    for(const k of ['Space','u','n']) await page.keyboard.press(k);
    for(let i=0; i<20 && posts.filter(p=>p[0]==='/api/settled').length<2; i++) await page.waitForTimeout(50);
    assert.deepEqual(posts.filter(p=>p[0]==='/api/settled').map(p=>p[1]).sort((a,b)=>a.key.localeCompare(b.key)),
      [{key:'inbox:desk/d2:done', settled:true}, {key:'inbox:laptop/three:done', settled:true}], 'one settle POST per done item');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok Space u n settles every done inbox item');
  }
  for(const risk of ['voice', 'confirm']){
    const asking = {id:'desk/w', session:'s', name:'waiter', kind:'claude', state:'waiting', age:1,
      prompt:{id:'p1', risk, question:'go?', options:[{key:'1', label:'yes'}, {key:'2', label:'no'}]}};
    const {page, errors, posts} = await open({list:[asking, ...panes]});
    await page.locator('.ib-item[data-agent="desk/w"]').focus();
    await page.keyboard.press('Control+k');
    await page.keyboard.type('answer 1');
    assert.match(await page.locator('.pl-item[aria-selected="true"]').textContent(), /Answer 1: yes/);
    await page.keyboard.press('Enter');
    if(risk === 'voice'){
      for(let i=0; i<20 && !posts.some(p=>p[0]==='/api/answer'); i++) await page.waitForTimeout(50);
      assert.deepEqual(posts.filter(p=>p[0]==='/api/answer').map(p=>p[1]), [{pane:'desk/w', key:'1', prompt:'p1'}], 'a voice prompt answers at once');
    }else{
      await page.locator('.ib-item[data-agent="desk/w"] button.armed').waitFor();
      assert.deepEqual(posts.filter(p=>p[0]==='/api/answer'), [], 'a confirm prompt arms instead');
    }
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok the palette answers a '+risk+' prompt through the inbox\'s own rules');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Control+k'); await pal(page).waitFor();
    await page.keyboard.press('ArrowDown'); await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Escape');
    await page.keyboard.press('Control+k'); await pal(page).waitFor();
    assert.equal(await page.locator('.pl-item').first().getAttribute('aria-selected'), 'true', 'a fresh open selects the top item');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok the palette opens on its top item');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').click();
    await page.evaluate(()=>document.getElementById('transcript').replaceChildren(...Array.from({length:30}, (_, i)=>
      Object.assign(document.createElement('div'), {className:'m', textContent:'message '+i, style:'height:40px'}))));
    await page.keyboard.press('Control+l');
    const msg = () => page.evaluate(()=>document.activeElement.textContent);
    await page.keyboard.press('Shift+G'); assert.equal(await msg(), 'message 29', 'G is the last message');
    await page.keyboard.press('g'); await page.keyboard.press('g'); assert.equal(await msg(), 'message 0', 'g g is the first');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok g g / G go to the first / last transcript message');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').click();
    await page.keyboard.down('a'); await page.keyboard.down('a'); await page.keyboard.down('a'); await page.keyboard.up('a');
    assert.equal(await page.evaluate(()=>document.activeElement.tagName), 'TEXTAREA', 'a opened the composer');
    assert.equal(await page.locator('.work-compose textarea').inputValue(), '', 'the held a typed nothing');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok a held a runs work.compose once and types nothing');
  }
  {
    const {page, errors} = await open();
    await page.locator('[data-pane="desk/one"]').focus();
    await page.keyboard.press('Space'); await page.keyboard.press('Shift+Z');
    await page.keyboard.press('Space'); await page.keyboard.press('z');
    assert.equal(await page.locator('#agents').getAttribute('inert'), null, 'zoom wins: its column stays usable');
    assert.ok(await page.evaluate(()=>document.getElementById('agents').contains(document.activeElement)), 'focus stays in it');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('ok zoom then zen leaves the zoomed column usable');
  }
}finally{
  await browser.close();
}
