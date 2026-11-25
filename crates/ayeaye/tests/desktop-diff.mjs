// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-diff.mjs
// The work view's diff panel in Chromium, with /api/diff, /api/stream and /api/send stubbed.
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
const DIFF = [
  'diff --git a/src/a.rs b/src/a.rs', 'index 111..222 100644', '--- a/src/a.rs', '+++ b/src/a.rs',
  '@@ -1,3 +1,3 @@', ' fn a() {', '-    old();', '+    new();', ' }',
  '@@ -10,2 +10,3 @@', ' fn b() {', '+    added();', ' }',
  'diff --git a/README.md b/README.md', 'index 333..444 100644', '--- a/README.md', '+++ b/README.md',
  '@@ -5,1 +5,1 @@', '-Hello', '+Hi', ''].join('\n');

// diff(url) answers each /api/diff request: [status, body].
async function open(diff){
  const page = await browser.newPage({viewport:{width:1280,height:800}, timezoneId:'America/Chicago'});
  page.setDefaultTimeout(4000);
  const errors=[], requests=[], sent=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.route('**/*',async route=>{
    const url=new URL(route.request().url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/work.js'
        ? ';(()=>{const v=views.get("work"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=(body, status=200)=>route.fulfill({status, contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview') return json({host:'desk',hosts:[{host:'desk'}],panes});
    if(url.pathname==='/api/crew') return json({children:[]});
    if(url.pathname==='/api/prs') return json({prs:[]});
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    if(url.pathname==='/api/stream') return route.fulfill({contentType:'text/event-stream', body:
      'event: init\ndata: {"total":1,"shown":1}\n\nevent: row\ndata: {"cls":"user","ts":"00:00:01","label":"you","text":"go"}\n\nevent: ready\ndata: {}\n\n'});
    if(url.pathname==='/api/diff'){ requests.push(Object.fromEntries(url.searchParams)); const [s, b] = diff(url); return json(b, s); }
    if(url.pathname==='/api/send'){ sent.push(route.request().postDataJSON()); return json({sent:true}); }
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('button.agent').nth(1).waitFor();
  await page.locator('[data-pane="desk/w1"]').click();
  return {page, errors, requests, sent};
}
const ok = (scope='branch', extra={}) => () => [200, {pane:'desk/w1', scope, base:'main', diff:DIFF, truncated:false, untracked:[], ...extra}];
const action = (page, id) => page.evaluate(id => deskCtx.actions().find(a => a.id === id).run(), id);
const ids = page => page.evaluate(() => deskCtx.actions().map(a => a.id).filter(id => /^(diff|send)\./.test(id)));
const cursorText = page => page.locator('.work-diff .dl.cursor .code').textContent();

try{
  {
    const {page, errors, requests, sent} = await open(url => ok(url.searchParams.get('scope'))());
    assert.deepEqual(await ids(page), ['diff.uncommitted', 'diff.branch', 'diff.turn'], 'only the open actions while the panel is closed');
    assert.equal(await page.locator('.work-diff').isVisible(), false, 'hidden until opened');
    await action(page, 'diff.branch');
    const panel = page.locator('.work-diff');
    await panel.locator('details').nth(1).waitFor();
    assert.equal(await page.evaluate(() => document.querySelector('.work-diff').nextElementSibling.id), 'transcript', 'panel sits right above the transcript');
    assert.deepEqual(await panel.locator('summary').allTextContents(), ['src/a.rs', 'README.md']);
    assert.equal(await panel.locator('.work-diff-title').textContent(), 'whole branch · vs main');
    assert.deepEqual(await panel.locator('.dl.add .code').allTextContents(), ['+    new();', '+    added();', '+Hi']);
    assert.deepEqual(await panel.locator('.dl.del .code').allTextContents(), ['-    old();', '-Hello']);
    assert.equal(await panel.locator('.dl.hunk').count(), 3);
    assert.deepEqual(await panel.locator('.dl.add').first().locator('.ln').allTextContents(), ['', '2'], 'added line numbered on the new side');
    assert.deepEqual(await ids(page), ['diff.uncommitted', 'diff.branch', 'diff.turn', 'diff.close', 'diff.hunk.next', 'diff.hunk.prev',
      'diff.file.next', 'diff.file.prev', 'diff.comment', 'send.selection'], 'the rest once open');

    // The cursor: starts on the first hunk, j/k walk, ]c/[c and ]f/[f jump.
    assert.equal(await cursorText(page), '@@ -1,3 +1,3 @@');
    assert.equal(await panel.locator('.dl.cursor').getAttribute('aria-current'), 'true');
    await page.keyboard.press('j'); await page.keyboard.press('j');
    assert.equal(await cursorText(page), '-    old();');
    await page.keyboard.press('k');
    assert.equal(await cursorText(page), ' fn a() {');
    await action(page, 'diff.hunk.next'); assert.equal(await cursorText(page), '@@ -10,2 +10,3 @@');
    await action(page, 'diff.hunk.prev'); assert.equal(await cursorText(page), '@@ -1,3 +1,3 @@');
    await action(page, 'diff.file.next'); assert.equal(await cursorText(page), '@@ -5,1 +5,1 @@');
    await action(page, 'diff.file.prev'); assert.equal(await cursorText(page), '@@ -1,3 +1,3 @@');

    // Collapsing a file hides its lines from the cursor.
    await panel.locator('summary', {hasText:'src/a.rs'}).click();
    assert.equal(await panel.locator('details').first().evaluate(d => d.open), false);
    assert.equal(await panel.locator('.dl.add').first().isVisible(), false);
    await panel.locator('.dl.cursor .code', {hasText:'@@ -5,1 +5,1 @@'}).waitFor(); // the cursor leaves a collapsed file
    await panel.locator('summary', {hasText:'src/a.rs'}).click();

    // A comment on a V range quotes file:first-last and the lines, queued.
    await action(page, 'diff.file.prev');
    await page.keyboard.press('j'); await page.keyboard.press('j');
    await page.keyboard.press('V'); await page.keyboard.press('j');
    assert.equal(await panel.locator('.dl.sel').count(), 2);
    await action(page, 'diff.comment');
    const box = panel.locator('textarea.work-diff-comment');
    assert.equal(await box.evaluate(b => b === document.activeElement), true, 'the comment box takes focus');
    await box.fill('why jk here?');
    assert.equal(await cursorText(page), '+    new();', 'typing j/k in the box does not move the cursor');
    await box.press('Control+Enter');
    await panel.locator('.work-diff-msg', {hasText:'sent'}).waitFor();
    assert.deepEqual(sent, [{pane:'desk/w1', enter:true, queue:true,
      text:'src/a.rs:2\n```diff\n-    old();\n+    new();\n```\nwhy jk here?'}]);
    assert.equal(await box.count(), 0, 'the box closes once sent');
    assert.equal(await panel.locator('.dl.sel').count(), 0, 'the selection clears once sent');

    // send.selection sends the quoted cursor line alone; Escape in a box cancels it.
    await action(page, 'send.selection');
    await page.waitForFunction(() => document.querySelector('.work-diff-msg').textContent === 'sent');
    assert.equal(sent.length, 2);
    assert.equal(sent[1].text, 'src/a.rs:2\n```diff\n+    new();\n```');
    await action(page, 'diff.comment');
    await box.press('Escape');
    assert.equal(await box.count(), 0);
    assert.equal(await panel.isVisible(), true, 'Escape in the box leaves the panel open');

    // The comment box is a sending box: C-i hands it to $EDITOR (invoke stubbed), sends wait, Esc cancels the wait.
    await page.evaluate(() => { window.calls = [];
      window.__TAURI__ = {core:{invoke:(cmd, args) => new Promise(resolve => window.calls.push({cmd, args, resolve}))}}; });
    await action(page, 'diff.comment');
    await box.fill('long thought');
    await box.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 1);
    assert.deepEqual(await page.evaluate(() => [window.calls[0].cmd, window.calls[0].args]), ['edit_draft', {agent:'desk/w1', text:'long thought', line:1}]);
    assert.equal(await panel.locator('.work-diff-msg').textContent(), 'editing in $EDITOR… (Esc cancels)');
    await box.press('Control+Enter');
    await box.press('Escape');
    assert.equal(await box.count(), 1, 'Esc while editing cancels the wait, not the comment');
    assert.equal(await box.evaluate(b => b.readOnly), false);
    assert.equal(sent.length, 2, 'Ctrl+Enter while the draft is out sends nothing');
    await box.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 2);
    await page.evaluate(() => window.calls[1].resolve('a longer thought'));
    await page.waitForFunction(() => document.querySelector('textarea.work-diff-comment')?.value === 'a longer thought');
    await box.press('Escape');
    assert.equal(await box.count(), 0);
    // A comment box replaced while its draft is out does not block the next C-i.
    await action(page, 'diff.comment');
    await box.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 3);
    await action(page, 'diff.comment');
    await box.press('Control+i');
    await page.waitForFunction(() => window.calls.length === 4);
    await page.evaluate(() => window.calls[3].resolve(null));
    await page.waitForFunction(() => document.querySelector('textarea.work-diff-comment')?.readOnly === false);
    await box.press('Escape');
    assert.equal(await box.count(), 0);

    // Scope switches re-request; turn sends since from the last user row.
    await panel.getByRole('button', {name:'uncommitted'}).click();
    await panel.locator('.work-diff-title', {hasText:'uncommitted · vs main'}).waitFor();
    assert.equal(await panel.getByRole('button', {name:'uncommitted'}).getAttribute('aria-pressed'), 'true');
    await action(page, 'diff.turn');
    await panel.locator('.work-diff-title', {hasText:'this turn'}).waitFor();
    const since = Number(requests.at(-1).since), midnight = new Date(); midnight.setUTCHours(0, 0, 1, 0);
    assert.deepEqual(requests.map(r => r.scope), ['branch', 'uncommitted', 'turn']);
    assert.equal(since, Math.floor(midnight / 1000), 'since is 00:00:01 UTC today as epoch seconds');

    // Escape closes; refocus closes too.
    await panel.focus(); await page.keyboard.press('Escape');
    assert.equal(await panel.isVisible(), false, 'Escape closes the panel');
    await action(page, 'diff.uncommitted');
    await panel.locator('details').first().waitFor();
    await page.screenshot({path: process.env.AYEAYE_SCREENSHOT || '/dev/null'}).catch(() => {});
    await page.locator('[data-pane="desk/w2"]').click();
    assert.equal(await panel.isVisible(), false, 'focusing another agent closes the panel');
    assert.deepEqual(await ids(page), ['diff.uncommitted', 'diff.branch', 'diff.turn']);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the panel renders files, the cursor walks and jumps, comments and selections queue, scopes re-request, focus closes');
  }
  {
    // C-d/C-u and G/g g act on the focused panel as they do on the transcript, never "not available here".
    const long = ['diff --git a/long.txt b/long.txt', '--- a/long.txt', '+++ b/long.txt', '@@ -0,0 +1,200 @@',
      ...Array.from({length: 200}, (_, i) => '+line ' + (i + 1)), ''].join('\n');
    const {page, errors} = await open(ok('branch', {diff: long}));
    const panel = page.locator('.work-diff'), body = panel.locator('.work-diff-body');
    await action(page, 'diff.branch');
    await panel.locator('.dl.cursor').waitFor();
    await panel.focus();
    const top = () => body.evaluate(b => b.scrollTop);
    assert.ok(await body.evaluate(b => b.scrollHeight > b.clientHeight * 2), 'the diff is long enough to scroll');
    await page.keyboard.press('Control+d');
    const down = await top();
    assert.ok(down > 0, 'C-d scrolls the diff down');
    await page.keyboard.press('Control+u');
    assert.ok(await top() < down, 'C-u scrolls it back up');
    await page.keyboard.press('Shift+G');
    assert.equal(await cursorText(page), '+line 200', 'G puts the cursor on the last line');
    await page.keyboard.press('g'); await page.keyboard.press('g');
    assert.equal(await cursorText(page), '@@ -0,0 +1,200 @@', 'g g puts it on the first');
    assert.equal(await page.locator('.km-hint', {hasText:'not available here'}).count(), 0, 'no key fell through');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok C-d/C-u scroll the diff and G/g g move its cursor to the last/first line');
  }
  {
    let answer = ok('branch', {diff:'', untracked:['notes.txt']});
    const {page, errors} = await open(() => answer());
    const panel = page.locator('.work-diff');
    await action(page, 'diff.branch');
    await panel.locator('.work-empty', {hasText:'no changes'}).waitFor();
    await panel.locator('.work-empty', {hasText:'untracked: notes.txt'}).waitFor();
    answer = ok('branch', {truncated:true});
    await action(page, 'diff.branch');
    await panel.locator('.work-error', {hasText:'diff truncated'}).waitFor();
    answer = () => [422, {error:'not a git repository'}];
    await action(page, 'diff.uncommitted');
    await panel.locator('.work-error', {hasText:'diff unavailable: not a git repository'}).waitFor();
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok no changes, untracked names, truncation and the server error are said in the panel');
  }
}finally{
  await browser.close();
}
