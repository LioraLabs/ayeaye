// Shared by the daemon's pages (the phone app now, the desktop page next):
// API calls and transcript rendering. A plain classic script with top-level
// declarations only and no side effects, loaded before each page's inline
// script so its names are globals there.
//
// A page that loads it must supply: CSS for `a.tick`, `.file-ref` and
// `.md-table`; a delegated click handler for `.file-ref` buttons (fileButton
// output is inert without one); and a `loadKeys()` call, or KEYS_RE stays null
// and linkify makes no ticket links. It must not redeclare any name declared
// here -- board.html declares its own `KEYS_RE`, so it cannot load this as-is.

// ---- ticket links ---------------------------------------------------------
// Agents talk about tickets constantly; a ticket key anywhere in their
// output becomes a link into /board. Only real project keys are matched --
// a generic [A-Z]+-\d+ would turn SHA-256 and UTF-8 into tickets.
let KEYS_RE = null;
async function loadKeys(){
  try{
    const d = await (await fetch('/api/cliban/projects')).json();
    if(d.keys && d.keys.length)
      KEYS_RE = new RegExp('\\b(?:'+d.keys.join('|')+')-\\d+\\b', 'g');
  }catch(e){ /* no cliban, no links */ }
}
const esc = s => s.replace(/&/g,'&amp;').replace(/</g,'&lt;')
                  .replace(/>/g,'&gt;').replace(/"/g,'&quot;');
function linkify(s){
  const e = esc(s);
  return KEYS_RE
    ? e.replace(KEYS_RE, m=>'<a class="tick" href="/board#'+m+'">'+m+'</a>')
    : e;
}

// ---- ansi -----------------------------------------------------------------
// A capture reproduces the pane's styling as SGR sequences and nothing
// else, so a full terminal emulator is overkill: track colour and attribute
// state through one pass and wrap each run in a styled span. The 16-colour
// palette is the app's own, so the terminal sits in the theme instead of
// fighting it.
const PAL = ['#1d1c19','#c4746e','#87a987','#c4b28a','#8ba4b0','#a292a3',
             '#8ea4a2','#c5c9c5','#9e9b93','#c4746e','#87a987','#c4b28a',
             '#8ba4b0','#a292a3','#8ea4a2','#dcd7ba'];
function color256(n){
  if(n<16) return PAL[n];
  if(n<232){ n-=16; const v=[0,95,135,175,215,255];
    return `rgb(${v[Math.floor(n/36)]},${v[Math.floor(n/6)%6]},${v[n%6]})`; }
  const g=8+(n-232)*10; return `rgb(${g},${g},${g})`;
}
function sgrApply(st, params){
  const p = params.length ? params.split(/[;:]/).map(x=>x?parseInt(x,10):0) : [0];
  for(let i=0;i<p.length;i++){
    const n=p[i];
    if(n===0) Object.assign(st,{fg:null,bg:null,b:0,d:0,i:0,u:0,r:0});
    else if(n===1) st.b=1;
    else if(n===2) st.d=1;
    else if(n===3) st.i=1;
    else if(n===4) st.u=1;
    else if(n===7) st.r=1;
    else if(n===22) st.b=st.d=0;
    else if(n===23) st.i=0;
    else if(n===24) st.u=0;
    else if(n===27) st.r=0;
    else if(n>=30&&n<=37) st.fg=PAL[n-30];
    else if(n===39) st.fg=null;
    else if(n>=40&&n<=47) st.bg=PAL[n-40];
    else if(n===49) st.bg=null;
    else if(n>=90&&n<=97) st.fg=PAL[n-82];
    else if(n>=100&&n<=107) st.bg=PAL[n-92];
    else if(n===38||n===48){
      let c=null;
      if(p[i+1]===5){ c=color256(p[i+2]||0); i+=2; }
      else if(p[i+1]===2){ c=`rgb(${p[i+2]||0},${p[i+3]||0},${p[i+4]||0})`; i+=4; }
      if(n===38) st.fg=c; else st.bg=c;
    }
  }
}
function sgrCSS(st){
  // Reverse swaps the roles; the fallbacks are the pane's default colours.
  const fg = st.r ? (st.bg||'#12120f') : st.fg;
  const bg = st.r ? (st.fg||'#c5c9c5') : st.bg;
  let css='';
  if(fg) css+='color:'+fg+';';
  if(bg) css+='background:'+bg+';';
  if(st.b) css+='font-weight:700;';
  if(st.d) css+='opacity:.55;';
  if(st.i) css+='font-style:italic;';
  if(st.u) css+='text-decoration:underline;';
  return css;
}
function ansiHTML(text){
  // Defensive: drop anything that is not SGR before parsing, so a stray
  // OSC title or cursor code degrades to nothing rather than to garbage.
  text = text.replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?/g,'')
             .replace(/\x1b\[[0-9;:?]*[A-LN-Za-ln-z]/g,'')
             .replace(/\x1b[()#][0-9A-Za-z]/g,'');
  const st={fg:null,bg:null,b:0,d:0,i:0,u:0,r:0};
  const re=/\x1b\[([0-9;:]*)m/g;
  let out='', last=0, m;
  const emit = t=>{
    if(!t) return;
    const css=sgrCSS(st), body=linkify(t);
    out += css ? '<span style="'+css+'">'+body+'</span>' : body;
  };
  while((m=re.exec(text))){
    emit(text.slice(last, m.index));
    sgrApply(st, m[1]);
    last = re.lastIndex;
  }
  emit(text.slice(last));
  return out;
}

const FILE_EXT_RE = /\.(?:c|cc|cpp|css|csv|gif|go|h|hpp|html?|ico|java|jpeg|jpg|js|json|jsx|lua|md|mjs|pdf|php|png|py|rb|rs|sh|svg|toml|ts|tsx|txt|webp|xml|ya?ml)(?::[1-9]\d*)?$/i;
function fileReference(value, allowExtensionless){
  if(!value || /^(?:[a-z]+:)?\/\//i.test(value) || /[<>"']/.test(value)) return false;
  const path = value.replace(/:[1-9]\d*$/, '');
  if(FILE_EXT_RE.test(value)) return true;
  return !!allowExtensionless && /^[\w@+.,=()\/-]+$/.test(path);
}
function fileButton(label, reference, code){
  return '<button type="button" class="file-ref" data-reference="'+esc(reference)+'">'+
         (code ? '<code>'+esc(label)+'</code>' : esc(label))+'</button>';
}
function fileLinkify(text){
  const token = /(?:\.{0,2}\/)?[\w@+.,=()-]+(?:\/[\w@+.,=()-]+)+(?::[1-9]\d*)?|[\w@+-]+\.[\w.+-]+(?::[1-9]\d*)?/g;
  let out='', at=0, m;
  while((m=token.exec(text))){
    let value=m[0], trailing='';
    while(/[),.;!?]$/.test(value)){ trailing=value.slice(-1)+trailing; value=value.slice(0,-1); }
    out += linkify(text.slice(at,m.index));
    // Slash-separated prose is often a label (HTML/CSS, read/write, TCP/IP),
    // not a path. Extensionless paths need explicit backticks or Markdown.
    out += fileReference(value, false) ? fileButton(value,value,false) : linkify(value);
    out += linkify(trailing); at=m.index+m[0].length;
  }
  return out+linkify(text.slice(at));
}

function markdownInline(text){
  let out = '', at = 0;
  const token = /\[([^\]\n]+)\]\(([^)\n]+)\)|(`+)([\s\S]*?)\3|\*\*([^\n*]+)\*\*|__([^\n_]+)__/g;
  let m;
  while((m=token.exec(text))){
    out += fileLinkify(text.slice(at, m.index));
    if(m[1]) out += fileReference(m[2],true) ? fileButton(m[1],m[2],false) :
      esc(m[1])+' ('+fileLinkify(m[2])+')';
    else if(m[3]) out += fileReference(m[4],true) ? fileButton(m[4],m[4],true) :
      '<code>'+esc(m[4])+'</code>';
    else out += '<strong>'+markdownInline(m[5] || m[6])+'</strong>';
    at = token.lastIndex;
  }
  out += fileLinkify(text.slice(at));
  return out.replace(/(^|[\s(])\*([^*\n]+)\*(?=$|[\s).,!?])/g,
                     '$1<em>$2</em>');
}

function markdownHTML(text){
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const out = [];
  const cells = line => line.trim().replace(/^\||\|$/g, '')
    .split('|').map(s=>s.trim());
  const divider = line => cells(line).length > 0 &&
    cells(line).every(s=>/^:?-{3,}:?$/.test(s));
  let i = 0;
  while(i < lines.length){
    if(!lines[i].trim()){ i++; continue; }
    if(/^\s*```/.test(lines[i])){
      const code = [];
      for(i++; i < lines.length && !/^\s*```/.test(lines[i]); i++) code.push(lines[i]);
      if(i < lines.length) i++;
      out.push('<pre><code>'+esc(code.join('\n'))+'</code></pre>');
      continue;
    }
    if(i+1 < lines.length && lines[i].includes('|') && divider(lines[i+1])){
      const head = cells(lines[i]); i += 2;
      const body = [];
      while(i < lines.length && lines[i].includes('|') && lines[i].trim())
        body.push(cells(lines[i++]));
      out.push('<div class="md-table"><table><thead><tr>'+
        head.map(c=>'<th>'+markdownInline(c)+'</th>').join('')+
        '</tr></thead><tbody>'+body.map(row=>'<tr>'+row.map(c=>
          '<td>'+markdownInline(c)+'</td>').join('')+'</tr>').join('')+
        '</tbody></table></div>');
      continue;
    }
    const heading = lines[i].match(/^(#{1,3})\s+(.+)$/);
    if(heading){
      const level = heading[1].length + 2;
      out.push('<h'+level+'>'+markdownInline(heading[2])+'</h'+level+'>'); i++; continue;
    }
    const item = lines[i].match(/^\s*(?:([-*+])|(\d+)[.)])\s+(.+)$/);
    if(item){
      const tag = item[2] ? 'ol' : 'ul', rows = [];
      while(i < lines.length){
        const next = lines[i].match(/^\s*(?:([-*+])|(\d+)[.)])\s+(.+)$/);
        if(!next || (next[2] ? 'ol' : 'ul') !== tag) break;
        rows.push('<li>'+markdownInline(next[3])+'</li>'); i++;
      }
      out.push('<'+tag+'>'+rows.join('')+'</'+tag+'>'); continue;
    }
    if(/^\s*>/.test(lines[i])){
      const quote = [];
      while(i < lines.length && /^\s*>/.test(lines[i]))
        quote.push(lines[i++].replace(/^\s*>\s?/, ''));
      out.push('<blockquote>'+markdownInline(quote.join(' '))+'</blockquote>'); continue;
    }
    const para = [];
    while(i < lines.length && lines[i].trim() &&
          !/^\s*```|^#{1,3}\s|^\s*(?:[-*+] |\d+[.)] |>) /.test(lines[i]))
      para.push(lines[i++].trim());
    out.push('<p>'+markdownInline(para.join(' '))+'</p>');
  }
  return out.join('');
}

// Tool traffic arrives folded: consecutive tool rows share one fold line (the
// server's running summary), a call opens a line, and its result joins it.
// rows is the transcript container; the run is its last child when that is a fold.
// Returns the call's <details> the row went into.
function txFold(rows, row){
  let f = rows.lastElementChild;
  if(!f || !f.classList.contains('fold')){
    f = document.createElement('details'); f.className = 'fold';
    f.append(document.createElement('summary'), document.createElement('div'));
    f.lastElementChild.className = 'calls';
    rows.appendChild(f);
  }
  f.firstElementChild.textContent = row.fold;
  const calls = f.lastElementChild;
  // Parallel calls arrive as tool, tool, result, result: a result joins the
  // oldest call still waiting for one.
  let c = row.cls==='tool' ? null : calls.querySelector('.call:not([data-done])') || calls.lastElementChild;
  if(!c){
    c = document.createElement('details'); c.className = 'call';
    c.appendChild(document.createElement('summary'));
    calls.appendChild(c);
  }
  if(row.cls!=='tool') c.dataset.done = '1';
  const s = c.firstElementChild;
  if(row.call) s.textContent = s.textContent ? s.textContent+'  '+row.call : row.call;
  if(!s.textContent) s.textContent = row.label;
  const pre = document.createElement('pre');
  pre.innerHTML = linkify(row.text);
  c.appendChild(pre);
  return c;
}

// ---- drops ----------------------------------------------------------------
// The name a file is uploaded under to /api/drop: ASCII, at most 200 characters, extension kept.
function dropFilename(name){
  const extension = name.match(/\.[A-Za-z0-9]{1,12}$/)?.[0] || '';
  const stem = (extension ? name.slice(0,-extension.length) : name).normalize('NFKD')
    .replace(/[\u0300-\u036f]/g,'').replace(/[^A-Za-z0-9_. -]/g,'_').replace(/^\.+/,'_');
  return (/[A-Za-z0-9]/.test(stem) ? stem.slice(0,200-extension.length) : 'attachment') + extension;
}

// ---- overview -------------------------------------------------------------
async function fetchOverview(){
  const r = await fetch('/api/overview', {signal:AbortSignal.timeout(15000)});
  if(!r.ok){ const e = new Error(r.status===401?'Open your login link to reconnect.':'Server returned '+r.status+'.'); e.status = r.status; throw e; }
  const d = await r.json(); if(!d || !Array.isArray(d.panes)) throw new Error('Server returned an invalid overview.'); return d;
}
// ---- end overview ---------------------------------------------------------
