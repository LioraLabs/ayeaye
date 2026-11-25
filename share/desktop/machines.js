// The machines view: every host the daemon knows (GET /api/machines), with its
// tuios sessions, daemon health and llama-swap state. A fixed overlay like the
// board's; each row opens Alex's terminal on that host through the desktop
// shell (a plain shell, a tuios session, a new session) or starts an agent
// there through the work view's spawn form. the keymap's list motions move, Enter opens, Esc closes.
(() => {
  const CSS_TEXT = `
  [data-view="machines"] .rail{padding:12px 16px;border-top:1px solid var(--line)}
  [data-view="machines"] .rail h2,[data-view="machines"] h3{font-size:12px;text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin:0 0 6px}
  [data-view="machines"] button{font:inherit;color:var(--fg);background:var(--panel);border:1px solid var(--line);
    border-radius:6px;padding:3px 10px;cursor:pointer}
  [data-view="machines"] button:disabled{opacity:.5;cursor:default}
  [data-view="machines"] input{font:inherit;color:var(--fg);background:var(--well);border:1px solid var(--line);border-radius:6px;padding:2px 6px}
  [data-view="machines"] .overlay{position:fixed;left:280px;top:0;right:0;bottom:0;z-index:1;background:var(--bg0);
    display:flex;flex-direction:column;border-left:1px solid var(--line)}
  [data-view="machines"] .overlay[hidden]{display:none}
  [data-view="machines"] .bar{display:flex;gap:8px;align-items:center;padding:10px 16px;border-bottom:1px solid var(--line)}
  [data-view="machines"] .bar h2{font-size:15px;margin-right:auto}
  [data-view="machines"] .status{padding:6px 16px;font-size:12.5px;color:var(--danger-text)}
  [data-view="machines"] .status:empty{display:none}
  [data-view="machines"] .list{flex:1;overflow-y:auto;padding:12px 16px;display:flex;flex-direction:column;gap:14px}
  [data-view="machines"] .machine{background:var(--bg1);border:1px solid var(--line);border-radius:8px;padding:10px 12px}
  [data-view="machines"] .machine h3{font-size:14px;text-transform:none;letter-spacing:0;color:var(--fg)}
  [data-view="machines"] .facts{font-size:12.5px;color:var(--sub)}
  [data-view="machines"] .up{color:var(--green)} [data-view="machines"] .down{color:var(--red)}
  [data-view="machines"] .error{font-size:12.5px;color:var(--danger-text)}
  [data-view="machines"] .rows{display:flex;flex-direction:column;align-items:flex-start;gap:4px;margin-top:8px}
  [data-view="machines"] .note{color:var(--muted);font-size:12.5px}`;
  // The names the desktop shell accepts; it checks again.
  const SESSION_RE = /^[A-Za-z0-9._][A-Za-z0-9._-]*$/;
  // A list.* id from the keymap: the row index it moves to from i of n.
  const STEP = {'list.down': i => i+1, 'list.up': i => i-1, 'list.first': () => 0, 'list.last': (i, n) => n-1};

  const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
  const ago = s => {
    const d = Math.max(0, Date.now() / 1000 - s);
    return d < 60 ? 'just now' : d < 3600 ? Math.floor(d / 60)+' min ago' : d < 86400 ? Math.floor(d / 3600)+' h ago' : Math.floor(d / 86400)+' days ago';
  };
  function llamaLine(l){
    if(!l || typeof l !== 'object') return 'no llama-swap';
    const ready = [l.speech_ready, l.cleanup_ready];
    const state = ready.every(r => r === true) ? 'ready' : ready.some(r => r === false) ? 'not ready' : 'state unknown';
    return 'llama-swap '+state+(l.why ? ': '+l.why : '');
  }

  registerView('machines', {mount(slot, ctx){
    const invoke = window.__TAURI__?.core?.invoke;
    slot.append(el('style', {textContent: CSS_TEXT}));
    let loads = 0, launching = false, returnTo = null;

    const openButton = el('button', {type: 'button', className: 'open', textContent: 'Open machines'});
    slot.append(el('section', {className: 'rail'}, el('h2', {textContent: 'Machines'}), openButton));
    const refreshButton = el('button', {type: 'button', className: 'refresh', textContent: 'Refresh'});
    const closeButton = el('button', {type: 'button', className: 'close', textContent: 'Close'});
    const status = el('div', {className: 'status'});
    status.setAttribute('role', 'status');
    const list = el('div', {className: 'list'});
    const overlay = el('div', {className: 'overlay', hidden: true, tabIndex: -1},
      el('div', {className: 'bar'}, el('h2', {textContent: 'Machines'}), refreshButton, closeButton), status, list);
    overlay.setAttribute('role', 'dialog'); overlay.setAttribute('aria-label', 'Machines');
    slot.append(overlay);

    const isOpen = () => !overlay.hidden;
    function open(){
      views.get('board')?.close?.();   // same spot on screen: never stack
      returnTo = document.activeElement;
      overlay.hidden = false;
      overlay.focus();
      load();
    }
    function close(restore = true){
      overlay.hidden = true;
      if(restore) (returnTo?.isConnected ? returnTo : openButton).focus();
    }

    async function load(){
      const request = ++loads;
      status.textContent = 'Loading…';
      let d;
      try{
        const r = await fetch('/api/machines', {signal: AbortSignal.timeout(60000)});
        d = await r.json().catch(() => null);
        if(!r.ok || !d || !Array.isArray(d.machines))
          throw new Error(d?.error || (r.ok ? 'the server returned an unreadable list.' : 'the server returned '+r.status+'.'));
      }catch(e){
        if(request === loads) status.textContent = 'The machines did not load: '+e.message;
        return;
      }
      if(request !== loads) return;
      status.textContent = invoke ? '' : 'Opening a terminal needs the desktop app.';
      list.replaceChildren(...d.machines.filter(m => m && typeof m === 'object').map(machine));
      if(!d.machines.length) list.append(el('div', {className: 'note', textContent: 'No machines known.'}));
      // Only from nowhere: a palette opened mid-load keeps its input.
      if(!document.activeElement || document.activeElement === document.body) overlay.focus();
    }

    // One launch at a time: a second Enter while the first is in flight opens nothing.
    function launch(cmd, args, what){
      if(!invoke || launching) return;
      launching = true;
      status.textContent = 'Opening '+what+'…';
      invoke(cmd, args).then(() => { status.textContent = ''; },
        e => { status.textContent = 'Could not open '+what+': '+(e?.message ?? e); })
        .finally(() => { launching = false; });
    }

    function machine(m){
      const host = typeof m.host === 'string' ? m.host : '';
      const sessions = Array.isArray(m.sessions) ? m.sessions.filter(s => s && typeof s.name === 'string') : [];
      const state = m.up === true ? el('span', {className: 'up', textContent: 'up'})
        : m.up === false ? el('span', {className: 'down', textContent: 'unreachable, '+(typeof m.last_seen === 'number' ? 'last seen '+ago(m.last_seen) : 'never seen')})
        : el('span', {textContent: 'state unknown'});
      const row = (text, run, needsShell = true) => {
        const b = el('button', {type: 'button', className: 'row', textContent: text, disabled: needsShell && !invoke, onclick: run});
        b.dataset.host = host;
        return b;
      };
      const name = el('input', {className: 'new-name', hidden: true, placeholder: 'session name'});
      name.setAttribute('aria-label', 'New session name on '+host);
      name.addEventListener('keydown', ev => {
        if(ev.key !== 'Enter') return;
        ev.preventDefault();
        const session = name.value.trim();
        if(!session){ status.textContent = 'Type a name for the new session.'; return; }
        if(!SESSION_RE.test(session)){ status.textContent = 'Not a session name: '+session+" (letters, digits, '.', '_' and '-' only, not starting with '-')."; return; }
        launch('machine_session', {host, session, create: true}, 'new session '+session+' on '+host);
      });
      const rows = el('div', {className: 'rows'},
        row('Shell', () => launch('machine_shell', {host}, 'a shell on '+host)),
        ...sessions.map(s => {
          const b = row(s.name+' · '+(Number.isFinite(s.windows) ? s.windows+(s.windows === 1 ? ' window' : ' windows') : 'windows unknown')+(s.attached === true ? ' · attached' : ''),
            () => launch('machine_session', {host, session: s.name, create: false}, 'session '+s.name+' on '+host));
          b.dataset.session = s.name;
          return b;
        }),
        row('New session…', () => { name.hidden = false; name.focus(); }), name,
        row('New agent', () => {
          const spawn = views.get('work')?.spawn;
          if(typeof spawn !== 'function'){ status.textContent = 'The work view cannot start agents here.'; return; }
          close(false);
          spawn(host);
        }, false));
      return el('section', {className: 'machine'},
        el('h3', {textContent: (host || '(no host name)')+(m.here === true ? ' · this machine' : '')}),
        el('div', {className: 'facts'}, state, ' · ', typeof m.version === 'string' ? 'ayeaye '+m.version : 'version unknown', ' · ', llamaLine(m.llama)),
        ...(m.error ? [el('div', {className: 'error', textContent: String(m.error)})] : []),
        rows);
    }

    // Escape is the view's own (keymap.js lists it as local); a button's own Enter is its click.
    overlay.addEventListener('keydown', ev => {
      if(ev.defaultPrevented || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      if(ev.key === 'Escape'){ ev.preventDefault(); close(); }
    });
    // j/k, the arrows, g g and G from the keymap; a text field never sends them.
    overlay.addEventListener('desk:action', ev => {
      const step = STEP[ev.detail.id];
      const rows = [...list.querySelectorAll('button.row:not(:disabled)')];
      if(!step || !rows.length) return;
      ev.preventDefault();
      const at = rows.indexOf(document.activeElement);
      const next = rows[at < 0 ? 0 : Math.max(0, Math.min(rows.length - 1, step(at, rows.length)))];
      next.focus();
      next.scrollIntoView({block: 'nearest'});
    });

    views.get('machines').close = () => { if(isOpen()) close(); };
    openButton.onclick = open;
    closeButton.onclick = () => close();
    refreshButton.onclick = load;
    ctx.action({id: 'machines.open', label: 'Open machines', run: open, when: () => !isOpen()});
    ctx.action({id: 'machines.close', label: 'Close machines', run: () => close(), when: isOpen});
    ctx.action({id: 'machines.refresh', label: 'Refresh machines', run: () => { if(isOpen()) load(); else open(); }});
  }});
})();
