// The board view: the cliban kanban, read-only (the endpoints have no move).
// The rail slot shows a summary and an "Open board" button; opening turns the
// view into a fixed overlay over the focus and context columns. It fetches on
// open and on refresh only.
(() => {
  const STATUSES = [['backlog', 'backlog'], ['in-progress', 'in progress'], ['blocked', 'blocked'],
                    ['in-review', 'in review'], ['done', 'done']];
  const DONE_SHOWN = 15;
  // The keymap's ids the board walks by: [column step, card step]; Infinity is the end of the column.
  const NAV = {'tree.collapse-or-parent': [-1, 0], 'tree.expand-or-child': [1, 0], 'list.up': [0, -1], 'list.down': [0, 1],
               'list.first': [0, -Infinity], 'list.last': [0, Infinity]};
  const CSS_TEXT = `
  [data-view="board"] .rail{padding:12px 16px;border-top:1px solid var(--line)}
  [data-view="board"] .rail h2{font-size:12px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin-bottom:6px}
  [data-view="board"] .summary{font-size:12.5px;color:var(--sub);margin-bottom:8px}
  [data-view="board"] button{font:inherit;color:var(--fg);background:var(--panel);border:1px solid var(--line);
    border-radius:6px;padding:3px 10px;cursor:pointer}
  [data-view="board"] select{font:inherit;color:var(--fg);background:var(--panel);border:1px solid var(--line);border-radius:6px;padding:2px 6px}
  [data-view="board"] .overlay{position:fixed;left:280px;top:0;right:0;bottom:0;z-index:1;background:var(--bg0);
    display:flex;flex-direction:column;border-left:1px solid var(--line)}
  [data-view="board"] .overlay[hidden]{display:none}
  [data-view="board"] .bar{display:flex;gap:8px;align-items:center;padding:10px 16px;border-bottom:1px solid var(--line)}
  [data-view="board"] .bar h2{font-size:15px;margin-right:auto}
  [data-view="board"] .error{color:var(--danger-text);padding:6px 16px;font-size:12.5px}
  [data-view="board"] .error:empty{display:none}
  [data-view="board"] .body{flex:1;display:flex;min-height:0}
  [data-view="board"] .cols{flex:1;display:flex;gap:10px;padding:12px 16px;overflow:auto}
  [data-view="board"] .col{flex:0 0 220px;display:flex;flex-direction:column;gap:6px}
  [data-view="board"] .col h3{font-size:12px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin:0 0 4px;
    display:flex;justify-content:space-between}
  [data-view="board"] .card{text-align:left;padding:7px 9px;background:var(--panel2)}
  [data-view="board"] .card[aria-pressed="true"]{border-color:var(--blue)}
  [data-view="board"] .card .key{display:block;font:11.5px var(--mono);color:var(--muted)}
  [data-view="board"] .note{color:var(--muted);font-size:12.5px}
  [data-view="board"] .detail{flex:0 0 420px;overflow-y:auto;border-left:1px solid var(--line);padding:12px 16px;background:var(--bg1)}
  [data-view="board"] .detail[hidden]{display:none}
  [data-view="board"] .detail .head{display:flex;gap:8px;align-items:center;font:12px var(--mono);color:var(--muted)}
  [data-view="board"] .detail .head .close{margin-left:auto}
  [data-view="board"] .detail h3{font-size:16px;margin:6px 0}
  [data-view="board"] .detail h4{font-size:12px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin:14px 0 4px}
  [data-view="board"] .detail a{color:var(--blue)}`;

  const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
  const arr = v => Array.isArray(v) ? v : [];
  // A section of an issue's markdown body: the text under "## <name>" up to the next "## ".
  const section = (text, name) => {
    const m = text.match(new RegExp('^## '+name+'[ \\t]*\\n([\\s\\S]*?)(?=^## |(?![\\s\\S]))', 'm'));
    return m ? m[1].trim() : null;
  };
  // The last "- " entry of the activity log, with any lines that continue it.
  const latestEntry = log => {
    const entries = log.split(/\n(?=- )/).map(s => s.trim()).filter(s => s.startsWith('- '));
    return entries.length ? entries[entries.length - 1] : null;
  };

  const view = {mount(slot, ctx){
    slot.append(el('style', {textContent: CSS_TEXT}));
    let data = null, project = 'all', milestone = 'all', showAllDone = false, selected = null, loads = 0, asks = 0;

    const summary = el('div', {className: 'summary', textContent: 'Not loaded yet.'});
    const openButton = el('button', {type: 'button', className: 'open', textContent: 'Open board'});
    slot.append(el('section', {className: 'rail'}, el('h2', {textContent: 'Board'}), summary, openButton));

    const projectSelect = el('select', {className: 'project'}), milestoneSelect = el('select', {className: 'milestone'});
    projectSelect.setAttribute('aria-label', 'Project'); milestoneSelect.setAttribute('aria-label', 'Milestone');
    const refreshButton = el('button', {type: 'button', className: 'refresh', textContent: 'Refresh'});
    const closeButton = el('button', {type: 'button', className: 'close', textContent: 'Close'});
    const error = el('div', {className: 'error'});
    error.setAttribute('role', 'status');
    const cols = el('div', {className: 'cols'});
    const detail = el('aside', {className: 'detail', hidden: true});
    detail.setAttribute('aria-label', 'Issue');
    const overlay = el('div', {className: 'overlay', hidden: true, tabIndex: -1},
      el('div', {className: 'bar'}, el('h2', {textContent: 'Board'}), projectSelect, milestoneSelect, refreshButton, closeButton),
      error, el('div', {className: 'body'}, cols, detail));
    overlay.setAttribute('role', 'dialog'); overlay.setAttribute('aria-label', 'Board');
    slot.append(overlay);

    const isOpen = () => !overlay.hidden;
    // Redrawing can remove the focused element; focus falling to <body> would leave the overlay deaf to keys.
    // Only from <body>: focus elsewhere (the palette's input) was put there on purpose.
    const keepFocus = () => { if(isOpen() && document.activeElement === document.body) overlay.focus(); };
    function open(){
      views.get('machines')?.close?.();   // same spot on screen: never stack
      overlay.hidden = false;
      overlay.focus();
      load();
    }
    function close(){
      overlay.hidden = true;
      openButton.focus();
    }
    function closeDetail(){
      detail.hidden = true;
      asks++;   // an answer still in flight must not reopen it
      const card = selected && cols.querySelector(`button.card[data-key="${CSS.escape(selected)}"]`);
      selected = null;
      cols.querySelectorAll('button.card').forEach(c => c.setAttribute('aria-pressed', 'false'));
      (card || overlay).focus();
    }

    async function load(){
      const request = ++loads;
      error.textContent = 'Loading…';
      let d;
      try{
        const r = await fetch('/api/cliban/board', {signal: AbortSignal.timeout(60000)});
        d = await r.json().catch(() => null);
        if(!r.ok || !d || !Array.isArray(d.issues))
          throw new Error(d?.error || (r.ok ? 'the server returned an unreadable board.' : 'the server returned '+r.status+'.'));
      }catch(e){
        if(request !== loads) return;
        // The last board stays on screen under the message.
        error.textContent = 'The board did not load: '+e.message;
        return;
      }
      if(request !== loads) return;
      data = {projects: arr(d.projects), milestones: arr(d.milestones), issues: d.issues.filter(x => x && typeof x === 'object')};
      error.textContent = [d.error && 'Part of the board did not load: '+d.error,
                           d.truncated && 'The board is truncated: some projects or issues are not shown.'].filter(Boolean).join(' ');
      draw();
    }

    function shown(){
      return data.issues.filter(x => (project === 'all' || x.project === project) &&
        (milestone === 'all' || x.project+'/'+x.milestone === milestone));
    }

    function fillSelects(){
      const keys = data.projects.map(p => p.key).filter(k => typeof k === 'string');
      if(project !== 'all' && !keys.includes(project)) project = 'all';
      projectSelect.replaceChildren(el('option', {value: 'all', textContent: 'All projects'}),
        ...keys.map(k => el('option', {value: k, textContent: k})));
      projectSelect.value = project;
      const ms = data.milestones.filter(m => m.status === 'open' && typeof m.name === 'string' &&
                                             (project === 'all' || m.project === project));
      const values = ms.map(m => m.project+'/'+m.name);
      if(!values.includes(milestone)) milestone = 'all';
      milestoneSelect.replaceChildren(el('option', {value: 'all', textContent: 'All milestones'}),
        ...ms.map((m, i) => el('option', {value: values[i], textContent: project === 'all' ? values[i] : m.name})));
      milestoneSelect.value = milestone;
    }

    function card(x){
      const b = el('button', {type: 'button', className: 'card'},
        el('span', {className: 'key', textContent: x.key || '(no key)'}),
        el('span', {className: 'title', textContent: x.title || '(no title)'}));
      if(x.key) b.dataset.key = x.key;
      b.setAttribute('aria-pressed', String(!!x.key && x.key === selected));
      b.onclick = () => show(x.key);
      return b;
    }

    function draw(){
      fillSelects();
      const issues = shown();
      // A status the board does not know still gets a column, named as cliban said it.
      const extra = [...new Set(issues.map(x => x.status).filter(s => !STATUSES.some(([k]) => k === s)))]
        .map(s => [s, typeof s === 'string' && s ? 'unknown status: '+s : 'no status']);
      cols.replaceChildren(...[...STATUSES, ...extra].map(([status, label]) => {
        let group = issues.filter(x => x.status === status);
        const total = group.length;
        if(status === 'done' && !showAllDone && total > DONE_SHOWN)
          group = group.slice().sort((a, b) => String(b.completed_at || '').localeCompare(String(a.completed_at || ''))).slice(0, DONE_SHOWN);
        const col = el('div', {className: 'col'},
          el('h3', {}, el('span', {textContent: label}), el('span', {className: 'n', textContent: String(total)})),
          ...group.map(card));
        col.dataset.status = status ?? '';
        if(group.length < total) col.append(el('button', {type: 'button', className: 'more',
          textContent: 'Show all '+total+' done', onclick: () => { showAllDone = true; draw(); }}));
        if(!total) col.append(el('div', {className: 'note', textContent: 'none'}));
        return col;
      }));
      summary.textContent = (milestone !== 'all' ? milestone : project === 'all' ? 'All projects' : project)+': '+
        STATUSES.filter(([s]) => s !== 'done').map(([s, label]) => issues.filter(x => x.status === s).length+' '+label).join(' · ');
      keepFocus();
    }

    async function show(key){
      const ask = ++asks;
      selected = key || null;
      cols.querySelectorAll('button.card').forEach(c => c.setAttribute('aria-pressed', String(!!key && c.dataset.key === key)));
      detail.hidden = false;
      const closeDetailButton = el('button', {type: 'button', className: 'close', textContent: '×', onclick: closeDetail});
      closeDetailButton.setAttribute('aria-label', 'Close issue');
      if(!key){ detail.replaceChildren(el('div', {className: 'note', textContent: 'This issue has no key, so it cannot be opened.'})); keepFocus(); return; }
      detail.replaceChildren(el('div', {className: 'note', textContent: 'Loading '+key+'…'}));
      keepFocus();
      let d;
      try{
        const r = await fetch('/api/cliban/issue?key='+encodeURIComponent(key), {signal: AbortSignal.timeout(30000)});
        d = await r.json().catch(() => null);
        if(!r.ok || !d || typeof d !== 'object' || d.error)
          throw new Error(d?.error || (r.ok ? 'the server returned an unreadable issue.' : 'the server returned '+r.status+'.'));
      }catch(e){
        if(ask !== asks) return;
        detail.replaceChildren(el('div', {className: 'head'}, el('span', {textContent: key}), closeDetailButton),
          el('div', {className: 'error', textContent: key+' did not load: '+e.message}));
        return;
      }
      if(ask !== asks) return;
      const body = typeof d.description === 'string' ? d.description : '';
      const spec = section(body, 'Spec'), log = section(body, 'Activity Log');
      const latest = log && latestEntry(log);
      const md = text => { const div = el('div', {className: 'md'}); div.innerHTML = markdownHTML(text); return div; };
      const pr = d.pr && typeof d.pr === 'object' ? d.pr : null;
      const prText = pr && ('#'+(pr.number ?? '?')+' '+(pr.state || 'no state')+(pr.target ? ' → '+pr.target : ''));
      detail.replaceChildren(
        el('div', {className: 'head'}, el('span', {className: 'key', textContent: d.key || key}),
          el('span', {className: 'status', textContent: d.status || 'no status'}), closeDetailButton),
        el('h3', {textContent: d.title || '(no title)'}),
        el('div', {className: 'pr'}, pr
          ? (/^https?:\/\//.test(pr.url || '') ? el('a', {href: pr.url, textContent: prText}) : prText)
          : 'No PR'),
        el('h4', {textContent: 'Spec'}),
        spec ? md(spec) : el('div', {className: 'note', textContent: body ? 'This issue has no ## Spec section.' : 'This issue has no description.'}),
        el('h4', {textContent: 'Latest log'}),
        latest ? md(latest) : el('div', {className: 'note', textContent: 'Nothing logged yet.'}));
      detail.scrollTop = 0;
    }

    // Ticket links in the detail open that issue here instead of navigating to /board.
    detail.addEventListener('click', ev => {
      const link = ev.target.closest('a.tick');
      if(!link) return;
      ev.preventDefault();
      show(link.textContent);
    });

    // Keys only while the overlay is open, and only from inside it. Escape is the board's own (keymap.js lists it as local).
    overlay.addEventListener('keydown', ev => {
      if(ev.defaultPrevented || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      if(ev.key === 'Escape'){
        ev.preventDefault();
        if(!detail.hidden) closeDetail(); else close();
      }
    });
    // h/j/k/l, the arrows, g g and G from the keymap; a text field never sends them.
    overlay.addEventListener('desk:action', ev => {
      const move = NAV[ev.detail.id];
      if(!move) return;
      const grid = [...cols.querySelectorAll('.col')].map(c => [...c.querySelectorAll('button.card')]).filter(g => g.length);
      if(!grid.length) return;
      ev.preventDefault();
      let ci = grid.findIndex(g => g.includes(document.activeElement)), ri = 0;
      if(ci < 0) ci = 0;
      else {
        ri = grid[ci].indexOf(document.activeElement);
        ci = Math.max(0, Math.min(grid.length - 1, ci + move[0]));
        ri = Math.max(0, Math.min(grid[ci].length - 1, ri + move[1]));
      }
      grid[ci][ri].focus();
      grid[ci][ri].scrollIntoView({block: 'nearest', inline: 'nearest'});
    });

    projectSelect.onchange = () => { project = projectSelect.value; milestone = 'all'; showAllDone = false; draw(); };
    milestoneSelect.onchange = () => { milestone = milestoneSelect.value; draw(); };
    openButton.onclick = open;
    closeButton.onclick = close;
    refreshButton.onclick = load;

    ctx.action({id: 'board.open', label: 'Open board', run: open, when: () => !isOpen()});
    ctx.action({id: 'board.close', label: 'Close board', run: close, when: isOpen});
    ctx.action({id: 'board.refresh', label: 'Refresh board', run: () => { if(isOpen()) load(); else open(); }});
    // Others (the palette, ticket links) open the board at one issue, open or not.
    view.close = () => { if(isOpen()) close(); };
    view.show = key => { if(!isOpen()) open(); show(key); };
  }};
  registerView('board', view);
})();
