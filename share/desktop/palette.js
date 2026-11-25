// The palette: one input over a fuzzy-matched list of actions, agents and
// issues, opened by palette.open (: or C-k) and scoped by find.*, pin.list and
// palette.keymaps. It runs what views published and owns no view logic. It
// also publishes the pin actions (over /api/pins) and attention.next/prev.
(() => {
  const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
  // Ids the engine leaves to whatever holds focus: listed as available although nobody registers them.
  const MOTION = /^(list|scroll|tree)\./;
  const NEEDS = ['waiting', 'blocked'];

  // A case-insensitive subsequence match: null when q is not one, else a score
  // in which contiguous runs and word starts count for more and every skipped
  // character between the first and last match a little less.
  function score(q, text){
    const t = text.toLowerCase();
    let s = 0, run = 0, j = 0, first = -1, i = 0;
    for(; i < t.length && j < q.length; i++){
      if(t[i] !== q[j]){ run = 0; continue; }
      if(first < 0) first = i;
      run++; j++;
      s += run + (i === 0 || /[^a-z0-9]/.test(t[i-1]) ? 3 : 0);
    }
    return j === q.length ? s - (i - first - q.length) / 10 : null;
  }

  registerView('palette', {mount(slot, ctx){
    const status = document.getElementById('status');
    const head = el('div', {className: 'pl-head'});
    const input = el('input', {type: 'text', className: 'pl-input', autocomplete: 'off', spellcheck: false});
    const note = el('div', {className: 'pl-note'});
    note.setAttribute('role', 'status');
    const list = el('ul', {className: 'pl-list', id: 'pl-list'});
    list.setAttribute('role', 'listbox');
    input.setAttribute('role', 'combobox'); input.setAttribute('aria-controls', 'pl-list'); input.setAttribute('aria-expanded', 'true');
    input.setAttribute('aria-label', 'Command palette');
    const box = el('div', {className: 'pl', hidden: true}, head, input, note, list);
    box.setAttribute('role', 'dialog'); box.setAttribute('aria-label', 'Command palette');
    slot.append(box);

    // One open's state: the actions and focus from before it, its items, the shown matches.
    let actions = [], back = null, items = [], shown = [], sel = 0, opens = 0, issueError = '';
    let pins = [];

    const agents = () => ctx.overview()?.panes || [];
    const nameOf = p => p.name || p.cmd || p.id;
    const agentItem = (p, group, prefix = '') => ({group, text: prefix+nameOf(p)+' '+p.id+' '+(p.session || '')+' '+(p.state || 'no state'),
                                                   run: () => ctx.focus(p.id)});
    // Agents in overview order, gathered under a label each: groups keep the order they first appear in.
    function grouped(labelOf){
      const by = new Map();
      for(const p of agents()){ const g = labelOf(p) || '(none)'; by.set(g, [...(by.get(g) || []), p]); }
      return [...by].flatMap(([g, ps]) => ps.map(p => agentItem(p, g, g+' · ')));
    }
    function keymapItems(){
      const km = views.get('keymap');
      return km.table.map(r => {
        const ids = [r.id].flat(), a = actions.find(x => ids.includes(x.id));
        const id = ids.at(-1), ok = !!a || !!r.local || MOTION.test(id);
        return {group: ok ? 'key' : 'key · not yet available', text: (a?.label || r.label || id), keys: r.keys, off: !ok,
                run: () => runIds(ids, r.keys)};
      });
    }
    // As the engine runs a row: the first registered id, else the generic id as a desk:action.
    function runIds(ids, keys){
      const a = ids.map(id => ctx.actions().find(x => x.id === id)).find(Boolean);
      if(a) return a.run();
      const ev = new CustomEvent('desk:action', {bubbles: true, cancelable: true, detail: {id: ids.at(-1)}});
      (document.activeElement || document.body).dispatchEvent(ev);
      if(!ev.defaultPrevented) status.textContent = keys+': '+ids.at(-1)+' is not available here.';
    }

    const SCOPES = {
      all: ['Command palette', () => [
        ...actions.map(a => ({group: 'action', text: a.label, keys: a.keys, run: a.run})),
        ...agents().map(p => agentItem(p, 'agent'))]],
      agents: ['Find an agent', () => agents().map(p => agentItem(p, 'agent'))],
      projects: ['Agents by project', () => grouped(p => p.session)],
      worktrees: ['Agents by worktree', () => grouped(p => p.tree?.worktree || p.tree?.dir || p.session)],
      keymap: ['Keyboard shortcuts · leader Space (its panel waits for the next key) · other sequences time out after 1 s', keymapItems],
      pins: ['Pinned agents', () => pins.map((id, i) => {
        const p = agents().find(x => x.id === id);
        return p ? {...agentItem(p, 'pin'), keys: i < 9 ? 'C-'+(i+1) : ''}
                 : {group: 'pin', text: id+' (not in the overview)', keys: i < 9 ? 'C-'+(i+1) : '', run: () => ctx.focus(id)};
      })],
    };

    function open(scope){
      if(!box.hidden) close(false);
      const [title, build] = SCOPES[scope];
      // Before focus moves: focus-dependent actions (inbox.settle) are judged against where Alex was.
      actions = ctx.actions(); back = document.activeElement;
      items = build(); issueError = '';
      head.textContent = title; input.value = ''; note.textContent = ''; sel = 0;
      box.hidden = false;
      input.focus();
      draw();
      if(scope === 'all') loadIssues(++opens);
    }
    async function loadIssues(open){
      issueError = 'Loading issues…'; draw();
      try{
        const r = await fetch('/api/cliban/board', {signal: AbortSignal.timeout(60000)});
        const d = await r.json().catch(() => null);
        if(!r.ok || !Array.isArray(d?.issues))
          throw new Error(d?.error || (r.ok ? 'the server returned an unreadable board.' : 'the server returned '+r.status+'.'));
        if(open !== opens || box.hidden) return;
        issueError = '';
        items.push(...d.issues.filter(x => typeof x?.key === 'string' && x.key).map(x => ({group: 'issue', text: x.key+' '+(x.title || '(no title)'),
          run: () => views.get('board').show(x.key)})));
      }catch(e){
        if(open !== opens) return;
        issueError = 'Issues did not load: '+e.message;
      }
      if(!box.hidden) draw();
    }
    function close(restore){
      box.hidden = true; opens++;
      if(restore && back?.isConnected) back.focus();
      back = null;
    }
    function run(item){
      close(true);
      try{ item.run(); }
      catch(e){ status.textContent = item.text+' failed: '+e.message; }
    }

    // A redraw keeps the selected item (issues arriving re-sort the list under the cursor).
    function draw(){
      const was = shown[sel];
      const q = input.value.toLowerCase().replace(/\s+/g, '');
      shown = items.map((it, i) => ({it, i, s: q ? score(q, it.text) : 0})).filter(x => x.s !== null)
        .sort((a, b) => b.s - a.s || a.i - b.i).map(x => x.it);
      sel = shown.includes(was) ? shown.indexOf(was) : Math.min(sel, Math.max(0, shown.length-1));
      note.textContent = issueError;
      list.replaceChildren(...shown.map((it, i) => {
        const li = el('li', {id: 'pl-'+i, className: 'pl-item'+(it.off ? ' off' : '')},
          el('span', {className: 'pl-group', textContent: it.group}), el('span', {className: 'pl-text', textContent: it.text}),
          el('kbd', {textContent: it.keys || ''}));
        li.setAttribute('role', 'option'); li.setAttribute('aria-selected', String(i === sel));
        li.onclick = () => run(it);
        return li;
      }));
      if(!shown.length) list.append(el('li', {className: 'pl-empty', textContent: 'Nothing matches.'}));
      if(shown.length) input.setAttribute('aria-activedescendant', 'pl-'+sel); else input.removeAttribute('aria-activedescendant');
      list.querySelector('[aria-selected="true"]')?.scrollIntoView({block: 'nearest'});
    }
    const move = by => { if(shown.length){ sel = (sel+by+shown.length) % shown.length; draw(); } };

    input.addEventListener('input', () => { shown = []; sel = 0; draw(); });
    // The input is insert mode, so the engine leaves these keys to us.
    box.addEventListener('keydown', ev => {
      if(ev.isComposing) return;
      const k = (ev.ctrlKey ? 'C-' : '')+ev.key;
      if(k === 'Enter'){ if(shown[sel]) run(shown[sel]); }
      else if(k === 'ArrowDown' || k === 'C-n') move(1);
      else if(k === 'ArrowUp' || k === 'C-p') move(-1);
      else if(k === 'Escape') close(true);
      else return;
      ev.preventDefault();
    });
    // A click elsewhere closes it, leaving focus where the click put it; a click on the list keeps the input focused.
    list.addEventListener('mousedown', ev => ev.preventDefault());
    box.addEventListener('focusout', ev => { if(!box.hidden && !box.contains(ev.relatedTarget)) close(false); });

    for(const [id, label, scope] of [['palette.open', 'Command palette', 'all'], ['palette.keymaps', 'Keyboard shortcuts', 'keymap'],
      ['find.agents', 'Find an agent', 'agents'], ['find.projects', 'Agents by project', 'projects'],
      ['find.worktrees', 'Agents by worktree', 'worktrees'], ['pin.list', 'Pinned agents', 'pins']])
      ctx.action({id, label, run: () => open(scope)});

    // Pins: the daemon's list, oldest first.
    async function pinsCall(body){
      const r = await fetch('/api/pins', body ? {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(body),
        signal: AbortSignal.timeout(20000)} : {signal: AbortSignal.timeout(20000)});
      const d = await r.json().catch(() => null);
      if(!r.ok || d?.error) throw new Error(d?.error || 'the server returned '+r.status+'.');
      if(!Array.isArray(d?.pins) || d.pins.some(p => typeof p !== 'string')) throw new Error('the server returned an unreadable pin list.');
      pins = d.pins;
    }
    pinsCall().catch(e => { status.textContent = 'Pins did not load: '+e.message; });
    ctx.action({id: 'pin.toggle', label: 'Pin / unpin the agent', when: () => !!ctx.focused(), run: async () => {
      const id = ctx.focused()?.id;
      if(!id) return;
      const pinned = !pins.includes(id);
      try{ await pinsCall({key: id, pinned}); }
      catch(e){ status.textContent = 'Could not '+(pinned ? 'pin ' : 'unpin ')+id+': '+e.message; }
    }});
    for(let n = 1; n <= 9; n++)
      ctx.action({id: 'pin.goto.'+n, label: 'Go to pin '+n, when: () => pins.length >= n, run: () => ctx.focus(pins[n-1])});

    // The next id after the focused agent in order (wrapping) that passes ok, or undefined.
    function after(order, ok, step){
      const n = order.length, at = order.indexOf(ctx.focused()?.id), start = at < 0 ? (step > 0 ? -1 : 0) : at;
      for(let k = 1; k <= n; k++){ const id = order[((start+step*k) % n + n) % n]; if(ok(id)) return id; }
    }
    const jump = (order, ok, step) => { const id = after(order(), ok, step); if(id) ctx.focus(id); };
    ctx.action({id: 'pin.next', label: 'Next pin', when: () => pins.length > 0, run: () => jump(() => pins, () => true, 1)});
    ctx.action({id: 'pin.prev', label: 'Previous pin', when: () => pins.length > 0, run: () => jump(() => pins, () => true, -1)});
    const needs = id => NEEDS.includes(agents().find(p => p.id === id)?.state);
    const ids = () => agents().map(p => p.id);
    ctx.action({id: 'attention.next', label: 'Next agent that needs you', when: () => ids().some(needs), run: () => jump(ids, needs, 1)});
    ctx.action({id: 'attention.prev', label: 'Previous agent that needs you', when: () => ids().some(needs), run: () => jump(ids, needs, -1)});
  }});
})();
