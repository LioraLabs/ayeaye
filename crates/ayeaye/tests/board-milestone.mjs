// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/board-milestone.mjs
// The shipped board page against a stubbed board: a milestone opens, suggests
// the flow skill its state is waiting for, and spawns an agent told to use it.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const html = fs.readFileSync(process.env.AYEAYE_BOARD_HTML || root+'/share/board.html', 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});
const page = await browser.newPage({viewport:{width:375,height:812},isMobile:true,hasTouch:true,reducedMotion:'reduce'});
page.setDefaultTimeout(4000);
const errors=[], spawns=[];
page.on('pageerror',e=>errors.push(e.message));

const ms = (name, status='open') => ({name, project:'AA', status, issue_count:0});
const iss = (n, milestone, status, extra={}) =>
  ({key:'AA-'+n, title:'ticket '+n, milestone, status, priority:'none', ...extra});
const board = {
  projects:[{key:'AA', name:'Aye'}],
  milestones:[ms('Empty'), ms('Sliced'), ms('In "flight"'), ms('All done'), ms('Has a PR'), ms('Shipped','completed')],
  issues:[
    iss(1,'Sliced','backlog'), iss(2,'Sliced','backlog'),
    iss(3,'In "flight"','in-progress'), iss(4,'In "flight"','backlog'),
    iss(5,'All done','done'), iss(6,'All done','done'),
    // A backlog ticket that already has a PR was started, whatever its column says.
    iss(7,'Has a PR','backlog',{pr:{number:9,state:'draft',target:'main',url:'https://git.test/a/b/pulls/9'}}),
  ],
};
await page.route('**/*', async route=>{
  const req=route.request(), path=new URL(req.url()).pathname;
  const json=data=>route.fulfill({contentType:'application/json',body:JSON.stringify(data)});
  if(path==='/board') return route.fulfill({contentType:'text/html',body:html});
  if(path==='/api/cliban/board') return json(board);
  if(path==='/api/projects') return json({projects:[{dir:'/src/aye',short:'aye',session:'aye',exists:true}]});
  if(path==='/api/spawn'){ spawns.push(JSON.parse(req.postData())); return json({created:'pane',session:'aye',pane:'p1'}); }
  return route.fulfill({status:404,body:''});
});

const open = async name=>{
  await page.goto('http://ayeaye.test/board#ms=AA/'+encodeURIComponent(name));
  await page.waitForSelector('#tbody h1.title');
  assert.equal(await page.textContent('#tbody h1.title'), name);
};
const suggested = ()=> page.textContent('#acts button.hint');

// Each state suggests the skill it is waiting for.
for(const [name, act] of [['Empty','scope'],['Sliced','complete'],['In "flight"','recover'],['All done','complete'],['Has a PR','recover']]){
  await open(name);
  assert.equal(await suggested(), act, name+' suggests '+act);
  assert.equal(await page.isVisible('#trun'), true);
}

// A closed milestone offers nothing to run.
await open('Shipped');
assert.equal(await page.isVisible('#trun'), false, 'closed: no run button');
assert.equal(await page.locator('#acts').count(), 0, 'closed: no actions');

// Running the suggestion names the skill and the milestone, quoted safely.
await open('In "flight"');
await page.click('#trun');
await page.click('#rlist .proj');
await page.waitForSelector('#tmsg a');
assert.equal(spawns.length, 1);
assert.equal(spawns[0].dir, '/src/aye');
assert.match(spawns[0].prompt, /cliban-flow:recover-milestone skill on milestone "In \\"flight\\"" of cliban project AA/);
assert.match(await page.textContent('#tmsg'), /claude is on In "flight"/);

// The suggestion is only a default: another skill is one tap away.
await open('Sliced');
await page.click('#acts button[data-act=scope]');
await page.click('#trun');
await page.click('#rlist .proj');
await page.waitForFunction(()=> document.querySelector('#tmsg a'));
assert.match(spawns[1].prompt, /cliban-flow:scope-milestone skill on milestone "Sliced"/);

// Its tickets are listed and open like any other.
await open('Sliced');
assert.equal(await page.locator('#mstickets .iss').count(), 2);

// From the board: tapping a milestone narrows the board, and the narrowed
// header is the way in.
await page.goto('http://ayeaye.test/board');
await page.locator('.ms').filter({hasText:'Sliced'}).click();
assert.equal(await page.locator('#board .iss').count(), 2, 'board narrowed to the milestone');
await page.click('#msopen');
await page.waitForSelector('#ticket.show #acts');
assert.equal(await page.textContent('#tbody h1.title'), 'Sliced');

assert.deepEqual(errors, []);
await browser.close();
console.log('board-milestone: ok');
