// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-drops.mjs
// The shipped desktop page and drops view in Chromium; only the network is replaced.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[
  {id:'desk/w1',session:'ayeaye',name:'alpha',kind:'claude',state:'working',age:3,tree:{project:'AYEAYE',milestone:'desktop',ancestors:[]}},
  {id:'desk/w2',session:'cook',name:'beta',kind:'claude',state:'waiting',age:3,agent_id:'abc',tree:{project:'COOK',ancestors:[]}},
  // No tree: a drop naming it is not claimed by it.
  {id:'desk/w3',session:'notes',name:'gamma',kind:'claude',state:'working',age:3},
];
const now = Math.floor(Date.now()/1000);
const drops=[
  {id:'1',time:now-30,title:'drop: shot.png',message:'',click:'https://paste.test/shot.png',host:'desk',tuios:'w1'},
  {id:'2',time:now-90,title:'drop: demo.mp4',message:'',click:'https://paste.test/demo.mp4',host:'desk',claude:'abc-123'},
  {id:'3',time:now-4000,title:'drop: notes.md',message:'see notes',click:'https://paste.test/notes.md',host:'desk',tuios:'w3'},
  {id:'4',time:now-10,title:'drop: hello',message:'hello from a shell',click:null,host:'desk'},
  // A non-http link never reaches an href or src: it reads as a text drop.
  {id:'5',time:'soon',title:42,message:'evil',click:'javascript:alert(1)',host:'desk'},
  null, 'junk',
];

async function open({dropsStatus=200, list=drops}={}){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  await page.clock.install({time: now*1000}); // the fixture's now, so a displayed age cannot tick past a second boundary
  const errors=[], net={drops:0, thumbs:[], links:[], dropsStatus};
  page.on('pageerror',e=>errors.push(e.message));
  await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url());
    if(url.origin==='https://paste.test'){
      // The full image loads (a 1x1 GIF); everything else there is unreachable.
      if(url.pathname==='/shot.png') return route.fulfill({contentType:'image/gif',body:Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7','base64')});
      return route.fulfill({status:404,body:''});
    }
    if(url.hostname==='x.test'){ net.links.push(url.href); return route.fulfill({status:404,body:''}); }
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    if(url.pathname==='/common.js' || /^\/desktop\/\w+\.js$/.test(url.pathname))
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))+(url.pathname==='/desktop/drops.js'
        ? ';(()=>{const v=views.get("drops"),m=v.mount;v.mount=(s,c)=>{window.deskCtx=c;return m(s,c);};})();' : '')});
    const json=(body,status=200)=>route.fulfill({status,contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/overview') return json({host:'desk',hosts:[{host:'desk'}],panes});
    if(url.pathname==='/api/drops' && url.searchParams.get('limit')==='0') return json({paste:'https://paste.example.com/',drops:[]});
    if(url.pathname==='/api/drops'){
      net.drops++;
      assert.equal(url.searchParams.get('limit'), '200');
      return net.dropsStatus===200 ? json({paste:'https://paste.example.com/',drops:list}) : json({error:'boom'}, net.dropsStatus);
    }
    if(url.pathname==='/api/thumb'){
      // Every thumb fails, so the image falls back to its link and the clip to a dark tile.
      net.thumbs.push(url.searchParams.get('url'));
      return route.fulfill({status:404,body:''});
    }
    if(url.pathname==='/api/settled')return json({settled:[]});
    if(url.pathname==='/api/cliban/keys')return json({keys:[]});
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  return {page, errors, net};
}
const view = page => page.locator('[data-view="drops"]');
const row = (page, id) => page.locator(`.dd-row[data-drop="${id}"]`);
const chips = page => view(page).locator('.dd-chips button').allTextContents();

try{
  {
    const {page, errors, net} = await open();
    await row(page,'1').waitFor();
    assert.deepEqual(await chips(page), ['all 5','images 1','clips 1','text 3','no agent 2'], 'the phone\'s chips and counts');
    assert.deepEqual(await view(page).locator('.dd-row').evaluateAll(rs=>rs.map(r=>r.dataset.drop)), ['1','2','3','4','5'], 'the daemon\'s order, junk entries out');
    assert.deepEqual(await view(page).locator('.dd-group').allTextContents(), ['AYEAYE · desktop','COOK','desk · agent gone','no agent']);
    assert.equal(await row(page,'1').getAttribute('data-owner'), 'desk/w1', 'tuios window id owns the drop');
    assert.equal(await row(page,'2').getAttribute('data-owner'), 'desk/w2', 'claude agent id prefix owns the drop');
    assert.equal(await row(page,'3').getAttribute('data-owner'), null, 'a pane without a tree claims nothing');
    assert.equal(await row(page,'1').locator('b').textContent(), 'alpha');
    assert.equal(await row(page,'1').locator('time').textContent(), '30s');
    assert.equal(await row(page,'3').locator('time').textContent(), '1h');
    assert.equal(await row(page,'1').getAttribute('href'), 'https://paste.test/shot.png');
    assert.equal(await row(page,'1').getAttribute('target'), null, 'no target: the shell sends a top-level http(s) navigation to the browser');
    assert.equal(await row(page,'1').getAttribute('rel'), null);
    assert.ok(net.thumbs.includes('https://paste.test/shot.png') && net.thumbs.includes('https://paste.test/demo.mp4'), 'thumbs come from /api/thumb');
    // The image's thumb 404s, so it falls back to the full link; the clip's img goes, leaving the play mark.
    await page.waitForFunction(()=>document.querySelector('.dd-row[data-drop="1"] img')?.src==='https://paste.test/shot.png', null, {polling:50});
    await row(page,'2').locator('img').waitFor({state:'detached'});
    assert.equal(await row(page,'2').locator('.play').count(), 1);
    assert.equal(await row(page,'4').evaluate(r=>r.tagName), 'DIV', 'a text drop without a link is no link');
    assert.equal(await row(page,'4').locator('.words').textContent(), 'hello from a shell', 'a text drop shows its opening words');
    assert.equal(await row(page,'4').locator('.dd-what').textContent(), '“hello from a shell”');
    assert.equal(await row(page,'5').evaluate(r=>r.tagName), 'DIV', 'a javascript: link is not followed');
    assert.equal(await row(page,'5').locator('img').count(), 0, 'nor loaded');
    assert.equal(await row(page,'5').locator('time').textContent(), '', 'a non-numeric time shows no age');
    assert.equal(await row(page,'5').locator('.dd-what').textContent(), 'drop', 'a non-string title reads as empty');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the feed shows the phone\'s drops, owners, counts and thumbnails, with fallbacks');
  }
  {
    // A drop link navigates the window itself, which the desktop shell's guard hands to the browser.
    const {page, errors} = await open();
    await row(page,'1').waitFor();
    const nav = page.waitForRequest(r => r.isNavigationRequest() && r.frame() === page.mainFrame());
    await row(page,'1').click();
    assert.equal((await nav).url(), 'https://paste.test/shot.png', 'a top-level navigation to the drop');
    assert.equal(page.context().pages().length, 1, 'and no new window');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok clicking a drop link navigates the window, opening no other');
  }
  {
    const {page, errors} = await open();
    await row(page,'1').waitFor();
    await view(page).locator('button[data-f="image"]').click();
    assert.deepEqual(await view(page).locator('.dd-row').evaluateAll(rs=>rs.map(r=>r.dataset.drop)), ['1']);
    await view(page).locator('button[data-f="clip"]').click();
    assert.deepEqual(await view(page).locator('.dd-row').evaluateAll(rs=>rs.map(r=>r.dataset.drop)), ['2']);
    await view(page).locator('button[data-f="text"]').click();
    assert.deepEqual(await view(page).locator('.dd-row').evaluateAll(rs=>rs.map(r=>r.dataset.drop)), ['3','4','5']);
    await view(page).locator('button[data-f="noagent"]').click();
    assert.deepEqual(await view(page).locator('.dd-row').evaluateAll(rs=>rs.map(r=>r.dataset.drop)), ['4','5']);
    assert.equal(await view(page).locator('button[aria-pressed="true"]').textContent(), 'no agent 2');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok each chip filters to its kind');
  }
  {
    const {page, errors} = await open();
    await row(page,'1').waitFor();
    const go = await page.evaluate(()=>deskCtx.actions().find(a=>a.id==='drops.focus'));
    assert.equal(go.label, 'Go to drops'); assert.equal(go.keys, '', 'keys come from the keymap table, which does not bind drops.focus');
    await page.evaluate(()=>deskCtx.actions().find(a=>a.id==='drops.focus').run());
    assert.equal(await page.evaluate(()=>document.activeElement.dataset.drop), '1', 'drops.focus lands on the first row');
    await page.keyboard.press('ArrowDown');
    assert.equal(await page.evaluate(()=>document.activeElement.dataset.drop), '2');
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#focusName').textContent(), 'beta', 'Enter on an owned drop focuses its agent');
    assert.equal(page.context().pages().length, 1, 'and opens no window');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok Enter on an owned drop focuses its agent');
  }
  {
    const {page, errors, net} = await open();
    await row(page,'1').waitFor();
    net.dropsStatus = 500;
    await page.clock.runFor(15000);
    await view(page).locator('.dd-note.err').filter({hasText:'Drops unavailable: Server returned 500. Showing the last list.'}).waitFor();
    assert.equal(await view(page).locator('.dd-row').count(), 5, 'the last list stays');
    assert.ok(net.drops >= 2, 'the 15 s poll ran');
    net.dropsStatus = 200;
    await page.clock.runFor(15000);
    await view(page).locator('.dd-note.err').waitFor({state:'detached'});
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    const fresh = await open({dropsStatus:500});
    await view(fresh.page).locator('.dd-note.err').filter({hasText:'Drops unavailable: Server returned 500.'}).waitFor();
    assert.equal(await view(fresh.page).locator('.dd-row').count(), 0);
    assert.deepEqual(fresh.errors, [], 'no page errors');
    await fresh.page.close();
    console.log('ok a failed load says why and keeps the last list');
  }
  {
    // The phone links only https: an http image is a text drop there, so it is one here.
    // A link the browser rewrites (uppercase host, a space) whose thumb and full image both fail stops after one retry.
    const {page, errors, net} = await open({list:[
      {id:'6',time:now-5,title:'drop: plain.png',message:'plain',click:'http://paste.test/plain.png',host:'desk'},
      {id:'7',time:now-6,title:'drop: a b.png',message:'',click:'https://X.test/a b.png',host:'desk'},
    ]});
    await row(page,'6').waitFor();
    assert.deepEqual(await chips(page), ['all 2','images 1','clips 0','text 1','no agent 2'], 'counts as on the phone');
    assert.equal(await row(page,'6').evaluate(r=>r.tagName), 'DIV', 'an http link is not followed');
    assert.equal(await row(page,'6').locator('img').count(), 0, 'nor thumbnailed');
    assert.ok(!net.thumbs.includes('http://paste.test/plain.png'));
    await new Promise(r=>setTimeout(r, 1000));
    assert.ok(net.links.length >= 1 && net.links.length <= 2, 'the full link is tried a bounded number of times: '+net.links.length);
    assert.ok(net.thumbs.filter(u=>u==='https://X.test/a b.png').length <= 2, 'and so is its thumb');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok an http drop reads as text and a failing image retries once');
  }
}finally{
  await browser.close();
}
