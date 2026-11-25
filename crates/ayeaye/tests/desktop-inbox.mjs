// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-inbox.mjs
// The shipped desktop page and inbox view in Chromium; only the network is replaced.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[
  {id:'desk/a',session:'ayeaye',name:'alpha',kind:'claude',state:'waiting',age:30,
   prompt:{id:'p1',kind:'choice',risk:'voice',question:'Pick one',options:[{key:'1',label:'Keep'},{key:'2',label:'Drop'}]}},
  {id:'desk/b',session:'cook',name:'beta',kind:'codex',state:'working',age:5},
  {id:'desk/butler',session:'ayeaye-butler',name:'butler',kind:'claude',state:'waiting',age:1},
  {id:'desk/c',session:'ayeaye',name:'gamma',kind:'claude',state:'blocked',age:90,
   prompt:{id:'p2',kind:'permission',risk:'confirm',command:'rm -rf build',
     options:[{key:'1',label:'Yes',effect:'once'},{key:'2',label:'Always',effect:'always'},{key:'3',label:'No',effect:'deny'}]}},
  {id:'laptop/d',session:'notes',name:'delta',kind:'claude',state:'done',age:4000,last:'All tests pass'},
  {id:'desk/e',session:'cook',name:'epsilon',kind:'claude',state:'gone',age:9},
  {id:'desk/f',session:'ayeaye',name:'zeta',kind:'claude',state:'waiting',age:12,
   prompt:{id:'p3',kind:'permission',risk:'desk',command:'git push --force',options:[{key:'1',label:'Yes',effect:'once'},{key:'2',label:'No',effect:'deny'}]}},
];

// net: the daemon's side, kept across page loads so a reload sees what was settled.
function daemon({settled=[], answerStatus=200}={}){
  return {settled:[...settled], answers:[], settles:[], answerStatus, panes:structuredClone(panes), polls:0};
}
// clock: fake timers, so a test can put a poll exactly where it wants it.
async function open(net, {clock=false}={}){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  if(clock) await page.clock.install();
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/inbox.js'
        // Keep the inbox's ctx where a test can ask it for the published actions.
        ? ';(()=>{const v=views.get("inbox"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=(body,status=200)=>route.fulfill({status,contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview'){ net.polls++; return json({host:'desk',hosts:[{host:'desk'},{host:'laptop'}],panes:net.panes}); }
    if(url.pathname==='/api/answer'){
      net.answers.push(JSON.parse(req.postData()));
      return net.answerStatus===200 ? json({ok:true}) : json({error:'the prompt changed: look again'}, net.answerStatus);
    }
    if(url.pathname==='/api/settled'){
      if(req.method()==='POST'){
        const b=JSON.parse(req.postData());
        net.settles.push(b);
        net.settled=net.settled.filter(k=>k!==b.key);
        if(b.settled)net.settled.push(b.key);
      }
      return json({settled:net.settled});
    }
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  await page.locator('.ib-item').nth(2).waitFor();
  return {page, errors};
}
const names = page => page.locator('[data-view="inbox"] .ib-item b').allTextContents();
// Past inbox.js's 400 ms CONFIRM_GAP_MS, so the next gesture counts as deliberate.
const PAST_GAP_MS = 450;
const item = (page, pane) => page.locator(`.ib-item[data-agent="${pane}"]`);
// Advance the fake clock to the next 5 s poll and let its answer land.
async function poll(page, net){
  const before = net.polls;
  await page.clock.runFor(5000);
  for(let i=0;i<80 && net.polls===before;i++) await page.waitForTimeout(25);
  assert.ok(net.polls>before, 'a poll ran');
  await page.waitForTimeout(150);
}

try{
  {
    // A settled key for an agent back at work is unsettled so its next finish surfaces.
    const net = daemon({settled:['inbox:desk/b:waiting']});
    const {page, errors} = await open(net);
    assert.deepEqual(await names(page), ['alpha','gamma','delta','zeta'], 'waiting/blocked/done in overview order, Butler and others out');
    assert.equal(await item(page,'desk/c').locator('.ib-line').textContent(), 'rm -rf build');
    assert.equal(await item(page,'laptop/d').locator('.ib-line').textContent(), 'All tests pass');
    assert.deepEqual(await item(page,'desk/a').locator('.ib-btns button').allTextContents(), ['1Keep','2Drop']);
    for(let i=0;i<40 && !net.settles.length;i++) await page.waitForTimeout(50);
    await page.waitForTimeout(200);
    assert.deepEqual(net.settles, [{key:'inbox:desk/b:waiting',settled:false}], 'one unsettle POST');
    const pure = await page.evaluate(()=>views.get('inbox').needsMe({panes:[
      {id:'x',session:'s',state:'done'},{id:'y',session:'ayeaye-butler',state:'waiting'},
      {id:'z',session:'s',state:'waiting',prompt:{id:'q'}},{id:'w',session:'s',state:'working'}]}, new Set(['inbox:x:done']))
      .map(i=>[i.pane.id,i.key,i.settled]));
    assert.deepEqual(pure, [['z','inbox:z:q',false],['x','inbox:x:done',true]], 'needsMe is pure and orders settled last');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the list is the phone\'s needs-me selection and a resolved settled key is unsettled');
  }
  {
    const net = daemon();
    const {page, errors} = await open(net);
    await item(page,'desk/a').focus();
    await page.keyboard.press('2');
    await item(page,'desk/a').locator('.ib-msg').filter({hasText:'Sent 2'}).waitFor();
    assert.deepEqual(net.answers, [{pane:'desk/a',key:'2',prompt:'p1'}], 'a digit sends the option with the prompt id');
    await item(page,'desk/a').locator('button[data-opt="1"]').click();
    await item(page,'desk/a').locator('.ib-msg').filter({hasText:'Sent 1'}).waitFor();
    assert.deepEqual(net.answers.at(-1), {pane:'desk/a',key:'1',prompt:'p1'}, 'a click sends too');
    // Desk is the highest risk: it arms like confirm, never one gesture.
    const zeta = item(page,'desk/f');
    await zeta.focus();
    await page.keyboard.press('1');
    await zeta.locator('button.armed').filter({hasText:'Confirm 1?'}).waitFor();
    await page.waitForTimeout(PAST_GAP_MS); // past the double-gesture window
    assert.equal(net.answers.length, 2, 'a desk-risk option sends nothing on the first digit');
    await page.keyboard.press('Enter');
    await zeta.locator('.ib-msg').filter({hasText:'Sent 1'}).waitFor();
    assert.deepEqual(net.answers.at(-1), {pane:'desk/f',key:'1',prompt:'p3'}, 'Enter confirms the desk-risk option');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a voice-risk prompt answers on one digit or click; a desk-risk one arms first');
  }
  {
    const net = daemon();
    const {page, errors} = await open(net);
    const gamma = item(page,'desk/c');
    await gamma.focus();
    await page.keyboard.press('1');
    await gamma.locator('button.armed').filter({hasText:'Confirm 1?'}).waitFor();
    await page.waitForTimeout(200);
    assert.deepEqual(net.answers, [], 'a confirm-risk option sends nothing on the first digit');
    await page.keyboard.press('Escape');
    await gamma.locator('button[data-opt="1"]').filter({hasText:'Yes'}).waitFor();
    await page.keyboard.press('1');
    await page.waitForTimeout(PAST_GAP_MS);
    await page.keyboard.press('Enter');
    await gamma.locator('.ib-msg').filter({hasText:'Sent 1'}).waitFor();
    assert.deepEqual(net.answers, [{pane:'desk/c',key:'1',prompt:'p2'}], 'Enter confirms: exactly one answer');
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused', 'confirming Enter does not focus the agent');
    await gamma.locator('button[data-opt="2"]').click();
    await gamma.locator('button.armed').filter({hasText:'Confirm 2?'}).waitFor();
    assert.equal(net.answers.length, 1, 'one click arms only');
    await page.waitForTimeout(PAST_GAP_MS);
    await gamma.locator('button[data-opt="2"]').click();
    await gamma.locator('.ib-msg').filter({hasText:'Sent 2'}).waitFor();
    assert.deepEqual(net.answers, [{pane:'desk/c',key:'1',prompt:'p2'},{pane:'desk/c',key:'2',prompt:'p2'}], 'a second click sends once');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok confirm-class options arm first and send on Enter or a second click; Escape disarms');
  }
  {
    const net = daemon();
    const {page, errors} = await open(net);
    const gamma = item(page,'desk/c');
    await gamma.locator('button[data-opt="2"]').click();
    await gamma.locator('button.armed').filter({hasText:'Confirm 2?'}).waitFor();
    await gamma.locator('button[data-opt="3"]').focus();
    await page.keyboard.press('Enter');
    await gamma.locator('button.armed').filter({hasText:'Confirm 3?'}).waitFor();
    await page.waitForTimeout(PAST_GAP_MS);
    assert.deepEqual(net.answers, [], 'Enter on another option re-arms to it and sends nothing');
    await page.keyboard.press('Enter');
    await gamma.locator('.ib-msg').filter({hasText:'Sent 3'}).waitFor();
    assert.deepEqual(net.answers, [{pane:'desk/c',key:'3',prompt:'p2'}], 'Enter on the armed button sends it once');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok Enter on an option button is its click, never the armed option');
  }
  {
    const net = daemon();
    const {page, errors} = await open(net, {clock:true});
    await poll(page, net);
    // Arm just before the next poll, then let that poll change the prompt under it.
    await page.clock.runFor(4500);
    const gamma = item(page,'desk/c');
    await gamma.focus();
    await page.keyboard.press('1');
    await gamma.locator('button.armed').waitFor();
    net.panes.find(p=>p.id==='desk/c').prompt.id='p9';
    await page.clock.runFor(600);
    for(let i=0;i<80 && net.polls<3;i++) await page.waitForTimeout(25);
    // Well inside the 4 s arm timer (the fake clock still flows), so only the poll can have disarmed it.
    await page.locator('.ib-item[data-key="inbox:desk/c:p9"]').waitFor({timeout:1500});
    assert.equal(await gamma.locator('button.armed').count(), 0, 'the armed option is dropped with its prompt');
    assert.deepEqual(net.answers, [], 'nothing sent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a poll that changes the armed prompt disarms it');
  }
  {
    // One motion is one gesture: a held key or a double-click arms but never also confirms.
    const net = daemon();
    const {page, errors} = await open(net, {clock:true});
    // Freeze page time: every gap below is exactly what runFor says, however loaded the machine.
    await page.clock.pauseAt(await page.evaluate(()=>Date.now()) + 1000);
    const gamma = item(page,'desk/c');
    await gamma.focus();
    // An OS auto-repeat starts ~500 ms after the press, past the double-gesture window.
    await page.keyboard.down('2');
    await page.clock.runFor(500);
    await page.keyboard.down('2'); // Playwright marks this one repeat, as a held key
    await page.keyboard.up('2');
    await page.clock.runFor(200);
    await page.waitForTimeout(200); // real time for any send to reach the mock
    assert.deepEqual(net.answers, [], 'a held digit sends nothing');
    await gamma.locator('button.armed').filter({hasText:'Confirm 2?'}).waitFor();
    await gamma.locator('button[data-opt="1"]').click();
    await page.clock.runFor(50);
    await gamma.locator('button[data-opt="1"]').click();
    await page.clock.runFor(200);
    await page.waitForTimeout(200); // real time for any send to reach the mock
    assert.deepEqual(net.answers, [], 'two clicks 50 ms apart send nothing');
    await gamma.locator('button.armed').filter({hasText:'Confirm 1?'}).waitFor();
    await gamma.locator('button[data-opt="1"]').focus();
    await page.keyboard.press('Escape');
    await gamma.locator('button[data-opt="1"]').filter({hasText:'Yes'}).waitFor();
    await page.keyboard.down('Enter');
    await page.clock.runFor(500);
    await page.keyboard.down('Enter');
    await page.keyboard.up('Enter');
    await page.clock.runFor(200);
    await page.waitForTimeout(200); // real time for any send to reach the mock
    assert.deepEqual(net.answers, [], 'a held Enter on a confirm-class button sends nothing');
    await gamma.locator('button[data-opt="1"]').click();
    await gamma.locator('.ib-msg').filter({hasText:'Sent 1'}).waitFor();
    await page.clock.runFor(200);
    await page.waitForTimeout(200); // real time for any send to reach the mock
    assert.deepEqual(net.answers, [{pane:'desk/c',key:'1',prompt:'p2'}], 'a deliberate second click after the window sends once');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a held key or a double-click on a confirm-class option sends nothing');
  }
  {
    const net = daemon({answerStatus:409});
    const {page, errors} = await open(net);
    await item(page,'desk/a').focus();
    await page.keyboard.press('1');
    const stale = item(page,'desk/a').locator('.ib-msg.err').filter({hasText:'Stale: the prompt changed — look again (the prompt changed: look again)'});
    await stale.waitFor();
    assert.equal(await item(page,'desk/a').locator('button[data-opt="1"]').isDisabled(), false, 'buttons come back after a failure');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a 409 answer shows the stale message on the item');
  }
  {
    const net = daemon({answerStatus:409});
    const {page, errors} = await open(net, {clock:true});
    const alpha = item(page,'desk/a');
    await alpha.focus();
    await page.keyboard.press('1');
    await alpha.locator('.ib-msg.err').filter({hasText:'Stale'}).waitFor();
    await alpha.locator('button[data-opt="2"]').focus();
    // Only ages change, and alpha's shows a new value, so the list is rebuilt.
    for(const p of net.panes) p.age += 1;
    await poll(page, net);
    assert.equal(await alpha.locator('.age').textContent(), '31s', 'the poll redrew the ages');
    assert.equal(await alpha.locator('.ib-msg.err').filter({hasText:'Stale'}).count(), 1, 'the 409 note survives a poll');
    assert.equal(await page.evaluate(()=>document.activeElement.dataset.opt), '2', 'focus stays on the option button');
    // A real 409 means the prompt changed: the next poll brings it under a new id.
    net.panes.find(p=>p.id==='desk/a').prompt.id = 'p9';
    await poll(page, net);
    assert.equal(await alpha.locator('.ib-msg.err').filter({hasText:'Stale'}).count(), 1, 'the 409 note survives the poll that brings the new prompt');
    assert.equal(await page.evaluate(()=>document.activeElement.closest('.ib-item')?.dataset.agent), 'desk/a', 'focus follows the agent to its new prompt');
    // An age change below the displayed grain does not rebuild.
    await page.evaluate(()=>{ document.querySelector('.ib-item[data-agent="laptop/d"]').stamp = 1; });
    net.panes.find(p=>p.id==='laptop/d').age += 1;
    await poll(page, net);
    assert.equal(await page.evaluate(()=>document.querySelector('.ib-item[data-agent="laptop/d"]').stamp), 1, 'no rebuild when nothing shown changed');
    // Focus leaving the inbox leaves no item for inbox.settle.
    assert.ok(await page.evaluate(()=>deskCtx.actions().some(a=>a.id==='inbox.settle')), 'settle offered while an item is focused');
    await page.locator('button.agent').first().focus();
    assert.ok(!(await page.evaluate(()=>deskCtx.actions().some(a=>a.id==='inbox.settle'))), 'settle not offered once focus leaves the inbox');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a 409 note and option focus survive an ages-only poll, and settle needs a focused item');
  }
  {
    const net = daemon();
    let {page, errors} = await open(net);
    await item(page,'desk/a').focus();
    await page.keyboard.press('s');
    await item(page,'desk/a').and(page.locator('.settled')).waitFor();
    assert.deepEqual(net.settles, [{key:'inbox:desk/a:p1',settled:true}], 'one settle POST');
    assert.deepEqual(await names(page), ['gamma','delta','zeta','alpha'], 'the settled item moves below');
    assert.deepEqual(await page.evaluate(()=>document.activeElement.dataset.key), 'inbox:desk/a:p1', 'focus stays on the item');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    ({page, errors} = await open(net));
    await item(page,'desk/a').and(page.locator('.settled')).waitFor();
    assert.deepEqual(await names(page), ['gamma','delta','zeta','alpha'], 'a reload keeps it settled');
    await item(page,'desk/f').focus();
    await page.keyboard.press('ArrowUp');
    assert.equal(await page.evaluate(()=>document.activeElement.dataset.agent), 'laptop/d', 'Up moves to the item above');
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#focusName').textContent(), 'delta', 'Enter focuses the agent');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok s settles once, the item sinks, a reload keeps it, and Enter focuses the agent');
  }
}finally{
  await browser.close();
}
