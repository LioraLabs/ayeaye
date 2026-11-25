// The inbox view: every agent waiting on Alex, newest overview order, with the
// prompt's options answerable in place. Settled items sink below the rest; the
// settled set lives on the daemon (/api/settled) so it survives an app restart.
(() => {
  const BUTLER_SESSION = 'ayeaye-butler';
  const ARM_MS = 4000;
  // A confirm this soon after arming is the same motion (a double-click, a repeated click), not a second gesture.
  const CONFIRM_GAP_MS = 400;
  // The phone's rule (app.html ibSel/renderHome).
  const needs = p => p.session !== BUTLER_SESSION && (p.state === 'waiting' || p.state === 'done' || p.state === 'blocked');
  // A list.* id from the keymap: the index it moves to from i in a list of n.
  const STEP = {'list.down': (i, n) => Math.min(i+1, n-1), 'list.up': i => Math.max(i-1, 0), 'list.first': () => 0, 'list.last': (i, n) => n-1};
  const keyOf = p => 'inbox:'+p.id+':'+(p.prompt && p.prompt.id != null ? p.prompt.id : p.state);

  // Pure, for the tray (AYEAYE-217): the ordered items, unsettled first.
  function needsMe(overview, settled){
    const items = (overview?.panes || []).filter(needs).map(p => ({pane: p, key: keyOf(p), settled: settled.has(keyOf(p))}));
    return [...items.filter(i => !i.settled), ...items.filter(i => i.settled)];
  }

  const STYLE = `
  [data-view="inbox"] h1{display:flex;justify-content:space-between}
  .ib-note{padding:6px 16px;color:var(--muted);font-size:12.5px}
  .ib-note.err{color:var(--danger-text)}
  .ib-item{padding:8px 16px;border-left:3px solid transparent;border-bottom:1px solid var(--line)}
  .ib-item:focus{outline:none;background:var(--panel);border-left-color:var(--blue)}
  .ib-item.settled{opacity:.55}
  .ib-who{display:flex;gap:6px;align-items:baseline;font-size:13px}
  .ib-who b{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .ib-who .kind{color:var(--muted);font:12px/1.4 var(--mono)}
  .ib-who .age{margin-left:auto;color:var(--muted);font-size:12px}
  .ib-line{margin-top:3px;font:12px/1.45 var(--mono);color:var(--fg);overflow:hidden;
           display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;word-break:break-word}
  .ib-btns{display:flex;flex-wrap:wrap;gap:5px;margin-top:6px}
  .ib-btns button{padding:3px 8px;border:1px solid var(--line2);border-radius:6px;background:var(--panel2);
                  color:var(--fg);font:12.5px/1.3 var(--sans);cursor:pointer;text-align:left}
  .ib-btns button:hover:not(:disabled){border-color:var(--blue)}
  .ib-btns button:disabled{opacity:.5;cursor:default}
  .ib-btns button.armed{border-color:var(--yellow);color:var(--yellow)}
  .ib-btns .k{font-family:var(--mono);color:var(--yellow);margin-right:5px}
  .ib-msg{margin-top:4px;font-size:12px;color:var(--muted)}
  .ib-msg.err{color:var(--danger-text)}`;

  registerView('inbox', {needsMe, mount(slot, ctx){
    const style = document.createElement('style');
    style.textContent = STYLE;
    document.head.append(style);

    let settled = new Set(), settledLoaded = false, settledError = '';
    let items = [], current = null, armed = null, shown = '', rendering = false;
    const sending = new Set(), unsettling = new Set(), notes = new Map();

    function el(tag, cls, text){
      const e = document.createElement(tag);
      if(cls) e.className = cls;
      if(text != null) e.textContent = text;
      return e;
    }
    const ago = s => s == null ? '' : s < 60 ? s+'s' : s < 3600 ? Math.floor(s/60)+'m' : Math.floor(s/3600)+'h';
    // Unrecognised option entries are counted and said, not dropped silently.
    const optionsOf = prompt => {
      const all = Array.isArray(prompt.options) ? prompt.options : [];
      return {opts: all.filter(o => o && o.key != null && String(o.key) !== ''), bad: !Array.isArray(prompt.options) || all.some(o => !o || o.key == null || String(o.key) === '')};
    };
    // Only voice risk answers on one gesture; confirm, desk (the highest) and any risk the desk does not know arm first.
    const needsConfirm = (prompt, o) => o.effect === 'always' || prompt.risk !== 'voice';

    // The daemon's reply as JSON, or an error that says what came back instead.
    async function post(url, body){
      const r = await fetch(url, {method:'POST', headers:{'Content-Type':'application/json'},
        body: JSON.stringify(body), signal: AbortSignal.timeout(20000)});
      let d;
      try { d = await r.json(); } catch { throw Object.assign(new Error('Server returned '+r.status+' without a JSON answer.'), {status: r.status}); }
      if(!r.ok || d?.error) throw Object.assign(new Error(d?.error || 'Server returned '+r.status+'.'), {status: r.status});
      return d;
    }
    function takeSettled(d){
      if(!Array.isArray(d?.settled)) throw new Error('Server returned an invalid settled list.');
      settled = new Set(d.settled); settledLoaded = true; settledError = '';
    }

    // What a poll would change on screen: ages at their displayed grain, as the phone does.
    const viewKey = (overview, list) => JSON.stringify([!!overview, list.map(i => [{...i.pane, age: ago(i.pane.age)}, i.settled])]);

    function render(){
      const overview = ctx.overview();
      items = needsMe(overview, settled);
      shown = viewKey(overview, items);
      const head = el('h1', '', 'Inbox ');
      head.append(el('span', 'ib-count', overview ? String(items.filter(i => !i.settled).length) : ''));
      const out = [head];
      if(settledError) out.push(el('div', 'ib-note err', 'Settled state unavailable: '+settledError));
      if(!overview) out.push(el('div', 'ib-note', 'Loading…'));
      else if(!items.length) out.push(el('div', 'ib-note', 'Nothing waiting'));
      for(const item of items) out.push(card(item));
      // Rebuilding drops focus; put it back on the same option button or item so the keyboard keeps its place.
      const had = slot.contains(document.activeElement), opt = had ? document.activeElement.dataset.opt : undefined;
      rendering = true;
      slot.replaceChildren(...out);
      rendering = false;
      const it = had && current ? slot.querySelector(`.ib-item[data-key="${CSS.escape(current)}"]`) : null;
      const btn = it && opt != null ? it.querySelector(`button[data-opt="${CSS.escape(opt)}"]:not(:disabled)`) : null;
      (btn || it)?.focus({preventScroll: true});
    }

    function card({pane: p, key, settled: isSettled}){
      const c = el('div', 'ib-item'+(isSettled ? ' settled' : ''));
      c.tabIndex = 0; c.dataset.key = key; c.dataset.agent = p.id;
      const who = el('div', 'ib-who');
      who.append(el('b', '', p.name || p.cmd || p.id), el('span', 'kind', p.model || p.kind || p.cmd || 'agent'),
        el('span', 'state '+(p.state || ''), p.state || 'no state'), el('span', 'age', ago(p.age)));
      c.append(who);
      const line = (p.prompt && (p.prompt.command || p.prompt.question)) || p.last || p.summary;
      if(line) c.append(el('div', 'ib-line', String(line).replace(/\s+/g, ' ')));
      if(p.prompt){
        const {opts, bad} = optionsOf(p.prompt);
        if(p.prompt.id == null) c.append(el('div', 'ib-msg err', 'This prompt has no id, so it cannot be answered here: Enter opens the agent.'));
        else if(opts.length){
          const row = el('div', 'ib-btns');
          for(const o of opts){
            const b = el('button'); b.type = 'button'; b.dataset.opt = String(o.key);
            b.disabled = sending.has(key);
            const label = o.label != null && o.label !== '' ? String(o.label) : String(o.key);
            if(armed?.key === key && armed.opt === String(o.key)){ b.classList.add('armed'); b.textContent = 'Confirm '+o.key+'?'; }
            else b.append(el('span', 'k', String(o.key)), label+(o.recommended ? ' ★' : ''));
            b.onclick = () => pick(p, key, String(o.key));
            row.append(b);
          }
          c.append(row);
        }
        if(p.prompt.id != null && (bad || !opts.length))
          c.append(el('div', 'ib-msg err', opts.length ? 'Some options could not be read: Enter opens the agent.' : 'No options to answer here: Enter opens the agent.'));
      }
      if(notes.has(key)){ const n = notes.get(key); c.append(el('div', 'ib-msg'+(n.err ? ' err' : ''), n.text)); }
      return c;
    }

    function disarm(){
      if(!armed) return;
      clearTimeout(armed.timer); armed = null; render();
    }
    // One gesture picks; a confirm-class option needs a second (same key, click or Enter).
    function pick(p, key, opt){
      if(sending.has(key)) return;
      const o = optionsOf(p.prompt).opts.find(x => String(x.key) === opt);
      if(!o) return;
      if(needsConfirm(p.prompt, o) && !(armed?.key === key && armed.opt === opt)){
        if(armed) clearTimeout(armed.timer);
        armed = {key, opt, at: Date.now(), timer: setTimeout(() => { armed = null; render(); }, ARM_MS)};
        render();
        return;
      }
      if(armed?.key === key && armed.opt === opt && Date.now() - armed.at < CONFIRM_GAP_MS) return;
      if(armed){ clearTimeout(armed.timer); armed = null; }
      send(p, key, o);
    }
    async function send(p, key, o){
      sending.add(key); notes.delete(key); render();
      try{
        await post('/api/answer', {pane: p.id, key: String(o.key), prompt: p.prompt.id});
        notes.set(key, {text: 'Sent '+o.key, pane: p.id});
      }catch(e){
        notes.set(key, {err: true, pane: p.id, text: e.status === 409 ? 'Stale: the prompt changed — look again ('+e.message+')' : 'Not sent: '+e.message});
      }finally{
        sending.delete(key); render();
      }
    }
    async function toggleSettled(key){
      const want = !settled.has(key);
      try{ takeSettled(await post('/api/settled', {key, settled: want})); notes.delete(key); }
      catch(e){ notes.set(key, {err: true, text: 'Could not '+(want ? 'settle' : 'unsettle')+': '+e.message}); }
      render();
    }
    // A settled item whose agent is back at work is unsettled, so its next finish surfaces.
    function unsettleResolved(overview){
      if(!settledLoaded) return;
      for(const p of overview.panes){
        if(needs(p)) continue;
        for(const k of settled) if(k.startsWith('inbox:'+p.id+':') && !unsettling.has(k)){
          unsettling.add(k);
          post('/api/settled', {key: k, settled: false}).then(takeSettled, e => console.warn('unsettle '+k+': '+e.message))
            .finally(() => { unsettling.delete(k); if(!armed) render(); });
        }
      }
    }

    slot.addEventListener('focusin', ev => { const it = ev.target.closest('.ib-item'); if(it) current = it.dataset.key; });
    // Focus leaving the inbox leaves no focused item for inbox.settle; a rebuild's own blur does not count.
    slot.addEventListener('focusout', ev => { if(!rendering && !slot.contains(ev.relatedTarget)) current = null; });
    // The inbox's own keys (keymap.js lists them as local): digits, s, Enter, and Escape while armed.
    slot.addEventListener('keydown', ev => {
      if(ev.defaultPrevented) return;
      // A held key is one gesture; a repeated Enter would also click the focused option again.
      if(ev.repeat){ if(ev.key === 'Enter') ev.preventDefault(); return; }
      if(ev.metaKey || ev.ctrlKey || ev.altKey) return;
      const it = ev.target.closest('.ib-item');
      if(!it) return;
      const item = items.find(i => i.key === it.dataset.key);
      if(!item) return;
      const key = item.key, isArmed = armed?.key === key;
      if(/^[0-9]$/.test(ev.key) && item.pane.prompt && item.pane.prompt.id != null){
        ev.preventDefault(); pick(item.pane, key, ev.key);
      }else if(ev.key === 'Enter' && ev.target === it){
        // Enter on an option button is that button's click, so it never sends a different, armed option.
        ev.preventDefault();
        if(isArmed) pick(item.pane, key, armed.opt); else ctx.focus(item.pane.id);
      }else if(ev.key === 'Escape' && isArmed){ ev.preventDefault(); disarm(); }
      else if(ev.key === 's' && !ev.shiftKey){ ev.preventDefault(); toggleSettled(key); }
    });
    // j/k, the arrows, g g and G walk the items (keymap.js); a held arrow keeps walking.
    slot.addEventListener('desk:action', ev => {
      const all = [...slot.querySelectorAll('.ib-item')], i = all.indexOf(ev.target.closest('.ib-item')), to = STEP[ev.detail.id];
      if(i < 0 || !to) return;
      ev.preventDefault();
      all[to(i, all.length)].focus();
    });

    const focusedItem = () => items.find(i => i.key === current) || null;
    ctx.action({id: 'inbox.open', label: 'Go to inbox',
      run: () => (slot.querySelector(`.ib-item[data-key="${CSS.escape(current || '')}"]`) || slot.querySelector('.ib-item'))?.focus()});
    ctx.action({id: 'inbox.settle', label: 'Settle the focused inbox item',
      when: () => !!focusedItem(), run: () => { const i = focusedItem(); if(i) toggleSettled(i.key); }});
    // One POST per item, each reported on its own card as toggleSettled does.
    ctx.action({id: 'inbox.settle-all-done', label: 'Settle every done inbox item',
      when: () => items.some(i => !i.settled && i.pane.state === 'done'),
      run: () => { for(const i of items) if(!i.settled && i.pane.state === 'done') toggleSettled(i.key); }});
    // The digit keys as actions, for the palette: the same pick(), so arm-then-confirm holds.
    const optionN = n => { const i = focusedItem(), pr = i?.pane.prompt;
      return pr && pr.id != null ? {i, o: optionsOf(pr).opts.find(x => String(x.key) === String(n))} : {}; };
    for(let n = 1; n <= 9; n++)
      ctx.action({id: 'inbox.answer.'+n, when: () => !!optionN(n).o, run: () => { const {i, o} = optionN(n); if(o) pick(i.pane, i.key, String(n)); },
        // A getter: actions() copies it when listed, so the label names the focused item's option.
        get label(){ const o = optionN(n).o; return 'Answer '+n+(o ? ': '+(o.label != null && o.label !== '' ? o.label : o.key) : ''); }});

    ctx.onOverview(d => {
      const next = needsMe(d, settled), live = new Set(next.map(i => i.key));
      // An answer's note follows its agent to the prompt that replaced the one it answered
      // (a 409 means exactly that); it goes when the agent stops needing Alex.
      const byPane = new Map(next.map(i => [i.pane.id, i.key]));
      for(const [k, n] of [...notes]) if(!live.has(k)){
        notes.delete(k);
        const to = byPane.get(n.pane);
        if(to && !notes.has(to)) notes.set(to, n);
      }
      // Keyboard focus follows its agent to a new prompt the same way.
      if(current && !live.has(current)){
        const to = byPane.get(items.find(i => i.key === current)?.pane.id);
        if(to) current = to;
      }
      // An armed option whose item left is dropped.
      if(armed && !live.has(armed.key)){ clearTimeout(armed.timer); armed = null; }
      // An armed option outlives the poll; the list catches up when it disarms.
      if(armed) items = next;
      else if(viewKey(d, next) !== shown) render();
      unsettleResolved(d);
    });
    // The desktop shell's notification click (AYEAYE-217): focus that agent. One the page
    // has not listed yet (it stops polling while hidden) is focused when an overview lists
    // it; only the latest click waits, for 30 s, then focus() says it is not there.
    let pending = null;
    const listed = (d, id) => !!d?.panes?.some?.(p => p.id === id);
    ctx.onOverview(d => {
      if(!pending || !listed(d, pending.id)) return;
      const id = pending.id;
      clearTimeout(pending.timer); pending = null;
      ctx.focus(id);
    });
    window.__TAURI__?.event?.listen?.('focus-agent', e => {
      const id = e.payload;
      if(typeof id !== 'string') return console.warn('focus-agent: not a pane id', id);
      if(pending){ clearTimeout(pending.timer); pending = null; }
      if(listed(ctx.overview(), id)) return ctx.focus(id);
      pending = {id, timer: setTimeout(() => { pending = null; ctx.focus(id); }, 30000)};
    }).catch(e => console.warn('focus-agent: cannot listen: '+(e?.message || e)));
    render();
    fetch('/api/settled', {signal: AbortSignal.timeout(15000)})
      .then(async r => { if(!r.ok) throw new Error('Server returned '+r.status+'.'); return r.json().catch(() => { throw new Error('Server returned a non-JSON settled list.'); }); })
      .then(d => { takeSettled(d); render(); const o = ctx.overview(); if(o) unsettleResolved(o); },
            e => { settledError = e.message; render(); });
  }});
})();
