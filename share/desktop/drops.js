// The drops view: the phone's drops feed (app.html renderDropsFeed), newest first,
// with its filter chips and thumbnails. A row opens the drop's link in a new
// window; Enter on a row whose drop names a live agent focuses that agent.
(() => {
  const POLL_MS = 15000;
  // Only https reaches an href or src, as on the phone: the link comes from whoever ran `drop`.
  const webUrl = url => /^https:\/\//i.test(url || '') ? url : '';
  const ago = s => s < 60 ? s+'s' : s < 3600 ? Math.floor(s/60)+'m' : Math.floor(s/3600)+'h';
  const dropName = d => d.title.replace(/^drop: /, '').replace(/\s+/g, ' ').trim() || 'drop';
  const dropAge = d => Number.isFinite(d.time) ? ago(Math.max(0, Math.floor(Date.now()/1000 - d.time))) : '';
  // A list.* id from the keymap: the index it moves to from i in a list of n.
  const STEP = {'list.down': (i, n) => Math.min(i+1, n-1), 'list.up': i => Math.max(i-1, 0), 'list.first': () => 0, 'list.last': (i, n) => n-1};
  const noAgent = d => !(d.tuios || d.claude);
  function dropKind(d){
    if(!webUrl(d.click)) return 'text';
    const ext = d.click.split(/[?#]/)[0].split('.').pop().toLowerCase();
    return /^(png|jpe?g|gif|webp|avif|svg)$/.test(ext) ? 'image' : /^(mp4|webm|mov|m4v)$/.test(ext) ? 'clip' : 'text';
  }
  // The phone's rule: TuiOS window id first, then Claude session; only cards with a tree,
  // so a forged tag cannot claim a pane that is not a TuiOS agent.
  function dropOwner(d, overview){
    const cards = (overview?.panes || []).filter(p => p.tree);
    return (d.tuios && cards.find(c => d.tuios === c.id.split('/').pop()))
      || (d.claude && cards.find(c => c.agent_id && d.claude.startsWith(c.agent_id))) || null;
  }
  // Unrecognised entries are dropped and fields that are not strings read as empty, as on the phone.
  function parse(d){
    if(!d || !Array.isArray(d.drops)) throw new Error('Server returned an invalid drop list.');
    const text = v => typeof v === 'string' ? v : '';
    return d.drops.filter(x => x && typeof x === 'object').map(x => ({id: String(x.id), time: x.time, title: text(x.title),
      message: text(x.message), click: text(x.click) || null, host: text(x.host), tuios: text(x.tuios), claude: text(x.claude)}));
  }

  const STYLE = `
  .dd-note{padding:6px 16px;color:var(--muted);font-size:12.5px}
  .dd-note.err{color:var(--danger-text)}
  .dd-chips{display:flex;flex-wrap:wrap;gap:5px;padding:6px 16px}
  .dd-chips button{padding:2px 8px;border:1px solid var(--line2);border-radius:999px;background:var(--panel2);
                   color:var(--fg);font:12px/1.4 var(--sans);cursor:pointer}
  .dd-chips button[aria-pressed="true"]{border-color:var(--blue);color:var(--blue)}
  .dd-group{padding:8px 16px 2px;font-size:11.5px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted)}
  .dd-row{display:grid;grid-template-columns:48px minmax(0,1fr);gap:8px;padding:6px 16px;color:inherit;
          text-decoration:none;border-left:3px solid transparent;border-bottom:1px solid var(--line)}
  .dd-row:hover{background:var(--panel)}
  .dd-row:focus{outline:none;background:var(--panel);border-left-color:var(--blue)}
  .dd-thumb{position:relative;width:48px;height:48px;border-radius:6px;overflow:hidden;background:var(--well);
            display:flex;align-items:center;justify-content:center;font:10px/1.2 var(--mono);color:var(--muted)}
  .dd-thumb img{width:100%;height:100%;object-fit:cover}
  .dd-thumb .play{position:absolute;color:var(--fg);font-size:16px}
  .dd-thumb .words{padding:3px;overflow:hidden;max-height:100%;word-break:break-word}
  .dd-who{display:flex;gap:6px;font-size:12.5px}
  .dd-who b{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .dd-who time{margin-left:auto;color:var(--muted);font-size:12px}
  .dd-what{font-size:12.5px;color:var(--sub);overflow:hidden;display:-webkit-box;-webkit-line-clamp:2;
           -webkit-box-orient:vertical;word-break:break-word}`;

  registerView('drops', {mount(slot, ctx){
    const style = document.createElement('style');
    style.textContent = STYLE;
    document.head.append(style);

    let feed = [], filter = 'all', error = '', shown = '', loaded = false, latest = 0;
    function el(tag, cls, text){
      const e = document.createElement(tag);
      if(cls) e.className = cls;
      if(text != null) e.textContent = text;
      return e;
    }
    function thumb(d){
      const t = el('span', 'dd-thumb'), kind = dropKind(d), url = webUrl(d.click);
      if(kind === 'text'){ t.append(el('span', 'words', d.message.slice(0, 60) || 'Aa')); return t; }
      // A small server-made WebP; if it cannot be made, an image falls back to itself and a clip to a dark tile.
      const img = el('img'); img.alt = ''; img.loading = 'lazy';
      img.src = '/api/thumb?url='+encodeURIComponent(url);
      // Once per img: the browser may rewrite the link, so img.src cannot tell the retry apart.
      img.addEventListener('error', () => { if(kind === 'image') img.src = url; else img.remove(); }, {once: true});
      t.append(img);
      if(kind === 'clip') t.append(el('span', 'play', '▶'));
      return t;
    }
    function row(d, owner){
      const url = webUrl(d.click);
      const r = el(url ? 'a' : 'div', 'dd-row');
      if(url){ r.href = url; } else r.tabIndex = 0;
      r.dataset.drop = d.id;
      if(owner) r.dataset.owner = owner.id;
      const who = el('div', 'dd-who');
      who.append(el('b', '', owner ? (owner.name || owner.id) : noAgent(d) ? 'drop from a shell' : (d.host || '?')+' · agent gone'),
        el('time', '', dropAge(d)));
      const body = el('div');
      body.append(who, el('div', 'dd-what', dropKind(d) === 'text' && !d.click ? '“'+d.message.slice(0, 120)+'”' : dropName(d)));
      r.append(thumb(d), body);
      return r;
    }
    function render(){
      const overview = ctx.overview();
      const counts = {all: feed.length, image: 0, clip: 0, text: 0, noagent: feed.filter(noAgent).length};
      feed.forEach(d => counts[dropKind(d)]++);
      const list = feed.filter(d => filter === 'all' || (filter === 'noagent' ? noAgent(d) : dropKind(d) === filter));
      const groups = new Map();
      for(const d of list){
        const c = dropOwner(d, overview);
        const label = c ? [c.tree.project, c.tree.milestone].filter(Boolean).join(' · ') || c.session || '' : noAgent(d) ? 'no agent' : (d.host || '?')+' · agent gone';
        if(!groups.has(label)) groups.set(label, []);
        groups.get(label).push([d, c]);
      }
      const key = JSON.stringify([filter, error, loaded, counts, [...groups].map(([g, r]) => [g, r.map(([d, c]) => [d, dropAge(d), c?.id, c?.name])])]);
      if(key === shown) return;
      shown = key;
      const out = [el('h1', '', 'Drops')];
      if(error) out.push(el('div', 'dd-note err', 'Drops unavailable: '+error+(feed.length ? ' Showing the last list.' : '')));
      const chips = el('div', 'dd-chips');
      for(const [k, l] of [['all', 'all'], ['image', 'images'], ['clip', 'clips'], ['text', 'text'], ['noagent', 'no agent']]){
        const b = el('button', '', l+' '+counts[k]); b.type = 'button'; b.dataset.f = k;
        b.setAttribute('aria-pressed', String(filter === k));
        b.onclick = () => { filter = k; render(); };
        chips.append(b);
      }
      out.push(chips);
      if(!loaded && !error) out.push(el('div', 'dd-note', 'Loading…'));
      else if(!feed.length) out.push(el('div', 'dd-note', 'No drops yet.'));
      else if(!list.length) out.push(el('div', 'dd-note', 'Nothing under this filter.'));
      for(const [g, rows] of groups){
        if(g) out.push(el('div', 'dd-group', g));
        for(const [d, c] of rows) out.push(row(d, c));
      }
      // A poll rebuilds the list; keep keyboard focus on the same drop or chip.
      const a = slot.contains(document.activeElement) ? document.activeElement : null;
      const keep = a?.dataset.drop != null ? `.dd-row[data-drop="${CSS.escape(a.dataset.drop)}"]` : a?.dataset.f ? `button[data-f="${a.dataset.f}"]` : '';
      slot.replaceChildren(...out);
      if(keep) slot.querySelector(keep)?.focus({preventScroll: true});
    }
    async function load(){
      // A slow older reply must not overwrite a newer one.
      const request = ++latest;
      try{
        const r = await fetch('/api/drops?limit=200', {signal: AbortSignal.timeout(15000)});
        if(!r.ok) throw new Error('Server returned '+r.status+'.');
        const d = await r.json().catch(() => { throw new Error('Server returned a non-JSON drop list.'); });
        if(request !== latest) return;
        feed = parse(d); loaded = true; error = '';
      }catch(e){ if(request !== latest) return; error = e.message; }
      render();
    }

    slot.addEventListener('keydown', ev => {
      if(ev.defaultPrevented || ev.metaKey || ev.ctrlKey || ev.altKey) return;
      const r = ev.target.closest('.dd-row');
      if(r && ev.key === 'Enter' && r.dataset.owner){ ev.preventDefault(); ctx.focus(r.dataset.owner); }
    });
    // j/k, the arrows, g g and G walk the rows (keymap.js).
    slot.addEventListener('desk:action', ev => {
      const all = [...slot.querySelectorAll('.dd-row')], i = all.indexOf(ev.target.closest('.dd-row')), to = STEP[ev.detail.id];
      if(i < 0 || !to) return;
      ev.preventDefault();
      all[to(i, all.length)].focus();
    });
    ctx.action({id: 'drops.focus', label: 'Go to drops', run: () => (slot.querySelector('.dd-row') || slot.querySelector('.dd-chips button'))?.focus()});
    ctx.onOverview(render);
    render();
    load();
    setInterval(() => { if(!document.hidden) load(); }, POLL_MS);
  }});
})();
