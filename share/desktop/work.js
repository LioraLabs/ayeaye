// The work view: the focused agent's live transcript, read from /api/stream.
// Published for later tickets:
//   views.get('work').decorators  push fn(row, element) to decorate each row as
//                                 it renders: element is the row's card, or for
//                                 folded tool traffic the call's <details>; a
//                                 result joining its call passes that same
//                                 <details> again, so decorate idempotently
//   #transcript                   the rows container (scrolls itself)
//   views.get('work').sections    the right rail, in order: push {id, title,
//                                 render(pane, element)} to add a section; on
//                                 each focus the rail is rebuilt and render
//                                 fills element (a fresh <div>) for that pane.
//                                 A refocus detaches element, so a late async
//                                 answer draws nowhere: no request counter needed.
//                                 Built in: ticket, prs, crew, terminal
//   views.get('work').send(pane, text, {queue} = {})
//                                 messages that agent: one POST /api/send with
//                                 Enter; resolves to the answer, rejects with
//                                 the server's error message. text may hold
//                                 newlines and tabs (CRLF too): it arrives as
//                                 one pasted message. Any other control
//                                 character the daemon refuses, so send
//                                 rejects it first. Fire-and-forget panels
//                                 (216 line comments, 222 drop messages) pass
//                                 queue: true, so text never types over a
//                                 mid-turn agent or answers a waiting prompt.
//   section.work-diff             the diff panel, before #transcript: GET /api/diff
//                                 for the focused pane, one <details> per file,
//                                 lines .dl.add/.del/.ctx/.hunk, a .cursor line
//                                 that j/k move and V extends into a range;
//                                 hidden until opened, closed on every focus.
//                                 Actions: diff.uncommitted, diff.branch,
//                                 diff.turn (a pane focused); diff.close,
//                                 diff.hunk.next/prev, diff.file.next/prev,
//                                 diff.comment, send.selection (panel open).
//                                 Comments and selections go out through
//                                 send(..., {queue: true}), quoting file:line.
//   views.get('work').spawn(host) opens the New agent form with that host
//                                 selected (the default host if it is not listed)
//   .work-compose                 the composer form (textarea + Send) under the
//                                 transcript; .work-spawn the New agent form;
//                                 .work-drop the staged drop (files + note)
//                                 above it, filled by dragging files onto an
//                                 agent row or #transcript, pasting files, or
//                                 the drop.new action's picker
//   textarea[data-compose=<pane id>]
//                                 a sending text box: one whose text goes to
//                                 that agent. While it has focus, C-i
//                                 (compose.editor) hands its draft to $EDITOR in
//                                 the desktop app; the answer replaces the text
//                                 and nothing is sent. The composer and the drop
//                                 note carry it; 216's line comment box joins by
//                                 setting the attribute. The status shows in the
//                                 [role=status] of the box's form or section
//                                 (else the composer's), and Esc cancels the wait. While
//                                 the editor is open the box is readOnly: a
//                                 box's own send must refuse while it is. If Alex
//                                 switches agents while the composer's draft is
//                                 out, the answer is kept (page memory) for the
//                                 agent it was written for and returns to its
//                                 empty composer, or via compose.restore.
// Rows render like the phone's: user/assistant text as markdown, tool traffic
// folded by txFold (common.js), image URLs on a line of their own as images.
(() => {
  // shortcut: only URLs ending in an image extension (or paste drops) count, so an
  // image served from an extensionless URL stays a plain link.
  const IMAGE_RE = /^https?:\/\/[^\s<>"']+\.(?:png|jpe?g|gif|webp)(?:\?[^\s<>"']*)?$/i;
  // The paste server drops live on, as /api/drops names it (AYEAYE_PASTE_URL); null until known or unset.
  let pasteUrl = null;
  const pasteKnown = fetch('/api/drops?limit=0').then(r => r.ok ? r.json() : null)
    .then(d => { if(typeof d?.paste === 'string') pasteUrl = d.paste; }, () => {});
  const isDropLink = l => !!pasteUrl && l.startsWith(pasteUrl) && /^[\w.~\/-]+$/.test(l.slice(pasteUrl.length));
  const decorators = [];
  const SPAWNABLE = ['claude', 'codex', 'pi'];

  const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids); return e; };
  // A JSON answer, or an Error carrying the server's error field or status.
  async function ask(url, init){
    const r = await fetch(url, init);
    const d = await r.json().catch(() => null);
    if(!r.ok || !d || d.error) throw new Error(d?.error || (r.ok ? 'the server sent an unreadable answer' : 'the server returned ' + r.status));
    return d;
  }
  const failed = (element, what, e) => element.replaceChildren(el('div', {className: 'work-error', textContent: what + ': ' + e.message}));
  // The one way a view messages an agent; a bad pane or empty text is refused before any request.
  async function send(pane, text, {queue} = {}){
    if(typeof pane !== 'string' || !pane) throw new TypeError('send wants a pane id, got ' + JSON.stringify(pane));
    if(typeof text !== 'string' || !text.trim()) throw new TypeError('send wants text to send');
    // CRLF passes (the daemon folds it to LF); a lone \r does not.
    if(/(?!\r\n)[^\P{Cc}\n\t]/u.test(text)) throw new TypeError('send refuses control characters other than newlines and tabs');
    if(queue !== undefined && typeof queue !== 'boolean') throw new TypeError('send wants queue to be true or false, got ' + JSON.stringify(queue));
    return ask('/api/send', {method: 'POST', headers: {'Content-Type': 'application/json'},
      body: JSON.stringify({pane, text, enter: true, ...(queue && {queue})}), signal: AbortSignal.timeout(30000)});
  }
  const empty = (element, text) => element.replaceChildren(el('div', {className: 'work-empty', textContent: text}));

  // The rail's built-in sections; ctx is set at mount, before any render.
  let ctx = null;
  const sections = [
    {id: 'ticket', title: 'Ticket', render(pane, element){
      const t = pane.tree || {};
      if(!t.ticket && !t.task?.title) return empty(element, 'no ticket');
      if(t.ticket){
        // The work view's click handler turns this into the desktop's board, not the phone page.
        element.append(el('a', {className: 'tick', href: '/board#' + encodeURIComponent(t.ticket), textContent: t.ticket}));
      }
      if(t.task?.title) element.append(el('div', {className: 'work-task', textContent: t.task.title}));
    }},
    {id: 'prs', title: 'Pull requests', async render(pane, element){
      empty(element, 'loading…');
      let d;
      try{ d = await ask('/api/prs?pane=' + encodeURIComponent(pane.id), {signal: AbortSignal.timeout(20000)}); }
      catch(e){ return failed(element, 'PRs unavailable', e); }
      const prs = Array.isArray(d.prs) ? d.prs.filter(x => x && typeof x === 'object') : [];
      if(!prs.length) return empty(element, 'no pull requests');
      element.replaceChildren(...prs.map(x => {
        const text = '#' + (x.number ?? x.index ?? '?') + ' ' + (x.title || '') + ' · ' + (x.state || 'unknown state');
        return /^https?:\/\//.test(x.url || '')
          ? el('a', {className: 'work-pr ' + (x.state || ''), href: x.url, textContent: text})
          : el('div', {className: 'work-pr ' + (x.state || ''), textContent: text});
      }));
    }},
    {id: 'crew', title: 'Crew', async render(pane, element){
      empty(element, 'loading…');
      let d;
      try{ d = await ask('/api/crew?pane=' + encodeURIComponent(pane.id), {signal: AbortSignal.timeout(15000)}); }
      catch(e){ return failed(element, 'crew unavailable', e); }
      // A member the overview lists is a button that focuses it; any other is plain text.
      const listed = new Set((ctx.overview()?.panes || []).map(p => p.id));
      const member = (id, text) => listed.has(id)
        ? el('button', {type: 'button', className: 'work-crew', textContent: text, onclick: () => ctx.focus(id)})
        : el('div', {className: 'work-crew', textContent: text});
      const children = Array.isArray(d.children) ? d.children : [];
      element.replaceChildren(d.parent ? member(d.parent, 'parent · ' + d.parent) : el('div', {className: 'work-empty', textContent: 'no parent'}),
        ...children.map(c => member(c.id, (c.kind ? c.kind + ' · ' : '') + c.id + (c.stale ? ' (stale)' : ''))));
      if(!children.length) element.append(el('div', {className: 'work-empty', textContent: 'no children'}));
      if(d.truncated) element.append(el('div', {className: 'work-empty', textContent: 'scan limit reached'}));
    }},
    {id: 'terminal', title: 'Terminal', render(pane, element){
      if(!tauri()) return empty(element, 'needs the desktop app');
      terminalStatus = el('div', {role: 'status'});
      element.className = 'work-terminal';
      element.append(el('button', {type: 'button', textContent: 'Open in terminal', onclick: () => launch('open_terminal', pane)}), ' ',
        el('button', {type: 'button', textContent: 'lazygit', onclick: () => launch('terminal_lazygit', pane)}), terminalStatus);
    }},
  ];

  // The desktop shell opens Alex's terminal attached to the agent's tuios pane; a plain browser cannot.
  const tauri = () => window.__TAURI__?.core?.invoke;
  let terminalStatus = null, launching = false;
  async function launch(command, pane){
    // One launch at a time, so a double click opens one terminal.
    if(launching || !pane || !tauri()) return;
    launching = true;
    const status = terminalStatus;
    status?.replaceChildren();
    try{ await tauri()(command, {pane: pane.id, session: pane.session}); }
    catch(e){ status?.replaceChildren(el('div', {className: 'work-error', textContent: 'could not open: ' + (e?.message ?? e)})); }
    finally{ launching = false; }
  }

  function card(row, pane){
    const el = document.createElement('div');
    el.className = 'm ' + (row.cls || '');
    const head = document.createElement('div'); head.className = 'h';
    head.textContent = (row.label || row.cls || 'entry') + (row.ts ? ' · ' + row.ts : '');
    el.append(head);
    if(row.cls === 'tool' || row.cls === 'result'){
      // An unfolded tool row (an older daemon) still collapses to its first line.
      const d = document.createElement('details'), s = document.createElement('summary'), pre = document.createElement('pre');
      s.textContent = (String(row.text || '').split('\n')[0] || '(empty)').slice(0, 90);
      pre.innerHTML = linkify(String(row.text || ''));
      d.append(s, pre); el.append(d);
    }else{
      const body = document.createElement('div'); body.className = 'md';
      body.innerHTML = markdownHTML(String(row.text || ''));
      el.append(body);
      // The stream clips long rows; the daemon's message page serves the rest.
      if(row.clipped && row.ref){
        el.append(Object.assign(document.createElement('button'), {type: 'button', className: 'full-message', textContent: 'view full message'}));
        el.lastChild.dataset.ref = row.ref;
      }
    }
    return el;
  }

  function images(row){
    const urls = [...new Set(String(row.text || '').split('\n').map(l => l.trim()).filter(l => IMAGE_RE.test(l) || isDropLink(l)))];
    if(!urls.length) return null;
    const strip = document.createElement('div'); strip.className = 'tx-images';
    for(const u of urls){
      const a = document.createElement('a'); a.href = u;
      const img = document.createElement('img'); img.loading = 'lazy'; img.alt = u.split('/').pop(); img.src = u;
      a.append(img); strip.append(a);
    }
    return strip;
  }

  registerView('work', {decorators, sections, send, mount(slot, desk){
    ctx = desk;
    slot.innerHTML = '<div class="work-bar"><span class="work-live" role="status"></span><span class="work-note"></span>'+
      '<button type="button" class="work-new">New agent</button></div>'+
      '<form class="work-spawn" hidden aria-label="New agent"><div class="work-spawn-head"><b>New agent</b>'+
      '<select class="work-spawn-agent" aria-label="Agent">' + SPAWNABLE.map(a => `<option>${a}</option>`).join('') + '</select>'+
      '<select class="work-spawn-host" aria-label="Host"></select>'+
      '<button type="button" class="work-spawn-close" aria-label="Close">×</button></div>'+
      '<input class="work-spawn-q" type="search" placeholder="Search projects" aria-label="Project">'+
      '<div class="work-spawn-msg" role="status"></div><div class="work-spawn-list"></div></form>'+
      '<section class="work-file" hidden aria-label="File"><div class="work-file-head"><span class="work-file-title"></span>'+
      '<button type="button" class="work-file-close" aria-label="Close file">×</button></div><div class="work-file-body"></div></section>'+
      '<div id="transcript" tabindex="0" data-entry aria-label="Transcript"></div>'+
      '<form class="work-drop" hidden aria-label="Drop to the agent"><div class="work-drop-head"><b class="work-drop-to"></b>'+
      '<button type="button" class="work-drop-close" aria-label="Cancel drop">×</button></div><ul class="work-drop-files"></ul>'+
      '<textarea rows="2" aria-label="Note to the agent" placeholder="Optional note (Ctrl+Enter sends, Escape cancels)"></textarea>'+
      '<div><button type="submit">Send</button><span class="work-drop-msg" role="status"></span></div>'+
      '<input type="file" multiple hidden class="work-drop-pick"></form>'+
      '<form class="work-compose" hidden><textarea rows="3" aria-label="Message to the agent" placeholder="Message the agent (Ctrl+Enter sends)"></textarea>'+
      '<div><button type="submit">Send</button><span class="work-compose-msg" role="status"></span></div></form>';
    // The rail is outside this slot, so its terminal buttons get the work view's button look here.
    slot.append(el('style', {textContent: '.work-terminal button{font:inherit;font-size:12.5px;color:var(--fg);background:var(--panel);'+
      'border:1px solid var(--line);border-radius:6px;padding:3px 10px;cursor:pointer}'+
      '.work-drop{display:flex;flex-direction:column;gap:6px;padding:8px 16px;border-top:1px solid var(--line);background:var(--panel2)}'+
      '.work-drop[hidden]{display:none}.work-drop-head,.work-drop div{display:flex;gap:10px;align-items:center}.work-drop-head b{margin-right:auto}'+
      '.work-drop-files{margin:0;padding-left:18px;font-size:12.5px}.work-drop-msg{color:var(--muted);font-size:12.5px}'+
      '.work-drop textarea{width:100%;resize:vertical;font-family:var(--sans)}'+
      '.drop-target{outline:2px dashed var(--blue);outline-offset:-2px}'}));
    const live = slot.querySelector('.work-live'), note = slot.querySelector('.work-note');
    const rows = slot.querySelector('#transcript'), file = slot.querySelector('.work-file');
    let es = null, pane = null, backlog = null;

    const pinned = () => rows.scrollTop + rows.clientHeight >= rows.scrollHeight - 60;

    function stop(){
      if(es){ es.close(); es = null; }
      live.textContent = ''; live.className = 'work-live';
    }

    function start(){
      stop();
      rows.textContent = ''; note.textContent = ''; backlog = document.createDocumentFragment();
      if(!pane || document.hidden) return;
      const id = pane;
      es = new EventSource('/api/stream?pane=' + encodeURIComponent(id));
      // Each (re)connection resends the backlog after init: start over, never duplicate.
      let keep = null;
      es.addEventListener('init', e => {
        // A reconnect keeps a reader's place unless they were at the bottom.
        keep = rows.children.length && !pinned() ? rows.scrollTop : null;
        rows.textContent = ''; backlog = document.createDocumentFragment(); note.textContent = '';
        let d = {};
        try{ d = JSON.parse(e.data); }catch{ note.textContent = 'unreadable init event: ' + e.data; return; }
        if(d.total > d.shown) note.textContent = `showing the last ${d.shown} of ${d.total} entries`;
      });
      es.addEventListener('row', e => {
        let row;
        try{ row = JSON.parse(e.data); }catch{ row = {cls: 'error', label: 'unreadable row', text: e.data}; }
        const into = backlog || rows, stick = !backlog && pinned();
        let el;
        if(row.fold !== undefined) el = txFold(into, row);
        else into.append(el = card(row, id));
        const strip = images(row); if(strip) into.append(strip);
        for(const fn of decorators){
          try{ fn(row, el); }catch(err){ console.error('work row decorator threw', err); }
        }
        if(stick) rows.scrollTop = rows.scrollHeight;
      });
      es.addEventListener('ready', () => {
        // The marker first: it can show the bar above, which shortens the transcript.
        live.textContent = '● live'; live.className = 'work-live on';
        // The backlog lands in one DOM write, not one per row.
        if(backlog){ rows.append(backlog); backlog = null; rows.scrollTop = keep ?? rows.scrollHeight; }
        if(!rows.children.length && !note.textContent) note.textContent = 'No transcript yet';
      });
      es.onerror = () => {
        if(es?.readyState === EventSource.CLOSED){ live.textContent = '○ stream closed; refocus the agent to retry'; live.className = 'work-live off'; }
        else{ live.textContent = '○ reconnecting'; live.className = 'work-live'; }
      };
    }

    const rail = ctx.slot('work-context');
    function drawRail(p){
      rail.replaceChildren();
      if(!p) return;
      for(const s of sections){
        const body = el('div');
        rail.append(el('section', {className: 'work-section'}, el('h2', {textContent: s.title}), body));
        body.parentElement.dataset.section = s.id;
        try{ Promise.resolve(s.render(p, body)).catch(e => failed(body, s.title + ' failed', e)); }
        catch(e){ failed(body, s.title + ' failed', e); }
      }
    }

    ctx.onFocus(p => { const was = text.dataset.compose; pane = p?.id || null; closeFile(); start(); drawRail(p); compose.hidden = !pane;
      // The one composer re-targets: a draft out in $EDITOR for another agent must never come back aimed here.
      // Not stopEditing(): that would pull focus off what Alex just picked.
      if(editing === text && was !== pane){ orphans.add(editRequest++); text.readOnly = false; editing = null; text.value = '';
        composeMsg.textContent = `the draft for ${was} is still open in your editor; it is kept for that agent when the editor closes. Nothing was sent.`; }
      else if(editing !== text) composeMsg.textContent = '';
      if(pane) text.dataset.compose = pane; else delete text.dataset.compose;
      offerPending();
      if(staged && staged.pane !== pane) cancelDrop(); });
    document.addEventListener('visibilitychange', () => { if(document.hidden) stop(); else if(pane) start(); });

    // A file reference resolves on the agent's host and opens above the transcript.
    let fileRequest = 0, returnFocus = null;
    const fileBody = file.querySelector('.work-file-body'), fileTitle = file.querySelector('.work-file-title');
    function closeFile(){
      fileRequest++; file.hidden = true; fileBody.textContent = '';
      if(returnFocus?.isConnected) returnFocus.focus();
      returnFocus = null;
    }
    const say = text => { const d = document.createElement('div'); d.className = 'work-file-msg'; d.textContent = text; fileBody.replaceChildren(d); };
    async function preview(path, line, kind, request){
      fileTitle.textContent = path;
      const q = new URLSearchParams({pane, path}); if(line) q.set('line', line);
      if(kind === 'image' || kind === 'svg'){
        const img = document.createElement('img'); img.alt = path; img.src = '/api/files/preview?' + q;
        return fileBody.replaceChildren(img);
      }
      say('loading ' + path + '…');
      try{
        const r = await fetch('/api/files/preview?' + q);
        if(!r.ok) throw new Error('server returned ' + r.status);
        const d = await r.json();
        if(request !== fileRequest) return;
        const pre = document.createElement('pre');
        for(const l of d.lines || []){
          const s = document.createElement('span'); s.className = 'file-line' + (d.line === l.number ? ' focus' : '');
          s.textContent = String(l.number).padStart(5) + '  ' + l.text + '\n';
          pre.append(s);
        }
        fileBody.replaceChildren(pre);
      }catch(e){ if(request === fileRequest) say('preview unavailable: ' + e.message); }
    }
    async function openFile(reference, trigger){
      const request = ++fileRequest; returnFocus = trigger;
      file.hidden = false; fileTitle.textContent = reference; say('looking for ' + reference + '…');
      file.querySelector('.work-file-close').focus();
      try{
        const r = await fetch('/api/files/resolve', {method: 'POST', headers: {'Content-Type': 'application/json'},
          body: JSON.stringify({pane, reference})});
        const d = await r.json().catch(() => ({}));
        if(request !== fileRequest) return;
        if(!r.ok) return say(d.error || 'could not resolve ' + reference + ': server returned ' + r.status);
        const found = Array.isArray(d.candidates) ? d.candidates.slice(0, 20) : [];
        if(!found.length) return say('no tracked file found for ' + reference);
        if(found.length === 1) return preview(found[0].path, d.line, found[0].kind, request);
        const list = document.createElement('div'); list.className = 'work-file-matches';
        for(const c of found){
          const b = document.createElement('button'); b.type = 'button'; b.textContent = c.path;
          b.onclick = () => preview(c.path, d.line, c.kind, fileRequest);
          list.append(b);
        }
        fileBody.replaceChildren(list);
      }catch(e){ if(request === fileRequest) say('could not resolve ' + reference + ': ' + e.message); }
    }
    // The full text of a clipped row, in the same panel.
    async function openMessage(ref, trigger){
      const request = ++fileRequest; returnFocus = trigger;
      file.hidden = false; fileTitle.textContent = 'full message'; say('loading the full message…');
      file.querySelector('.work-file-close').focus();
      try{
        const d = await ask('/api/message?' + new URLSearchParams({pane, ref}));
        if(request !== fileRequest) return;
        fileTitle.textContent = (d.label || 'message') + (d.ts ? ' · ' + d.ts : '');
        fileBody.replaceChildren(el('div', {className: 'md', innerHTML: markdownHTML(String(d.text ?? ''))}));
      }catch(e){ if(request === fileRequest) say('full message unavailable: ' + e.message); }
    }

    // A ticket link opens the desktop's board; the window never goes to the phone's /board.
    function openTicket(ev){
      const tick = ev.target.closest('a.tick');
      if(!tick) return;
      ev.preventDefault();
      const show = views.get('board')?.show;
      if(show) show(tick.textContent);
      else note.textContent = 'cannot open the board for ' + tick.textContent;
    }
    rail.addEventListener('click', openTicket);
    slot.addEventListener('click', ev => {
      openTicket(ev);
      const ref = ev.target.closest('.file-ref');
      if(ref){ ev.preventDefault(); openFile(ref.dataset.reference, ref); }
      const full = ev.target.closest('button.full-message');
      if(full) openMessage(full.dataset.ref, full);
    });

    // The sending box whose draft is out in $EDITOR (see compose.editor below).
    let editing = null, editRequest = 0;
    // Editor answers that came back after Alex switched agents, by pane: page memory only, a reload loses them.
    // orphans holds the edit_draft requests a refocus cut loose, so only those (not an Esc-cancel) are kept.
    const pending = new Map(), orphans = new Set();
    // Back in the composer only when it is empty; never sent, never over Alex's own text.
    function restorePending(){
      const draft = pending.get(pane);
      if(draft === undefined || editing === text) return;
      pending.delete(pane); text.value = draft; composeMsg.textContent = `your editor draft for ${pane} is back; nothing was sent`;
    }
    function offerPending(){
      if(!pending.has(pane)) return;
      if(editing !== text && !text.value.trim()) return restorePending();
      composeMsg.textContent = `a draft for ${pane} from your editor is kept; run "Restore the editor draft" (compose.restore) to put it in place of the composer's text`;
    }
    // The composer: one Send gesture is one /api/send; a failure keeps the text.
    const compose = slot.querySelector('.work-compose'), text = compose.querySelector('textarea');
    const composeMsg = compose.querySelector('.work-compose-msg'), sendButton = compose.querySelector('button');
    async function submit(){
      if(sendButton.disabled || editing === text) return;
      const id = pane, body = text.value;
      if(!id) return;
      if(!body.trim()){ composeMsg.textContent = 'nothing to send'; return; }
      sendButton.disabled = true; composeMsg.textContent = 'sending…';
      try{
        await send(id, body);
        if(text.value === body) text.value = '';
        composeMsg.textContent = 'sent';
      }catch(e){ composeMsg.textContent = 'not sent: ' + e.message; }
      finally{ sendButton.disabled = false; }
    }
    compose.addEventListener('submit', ev => { ev.preventDefault(); submit(); });
    text.addEventListener('keydown', ev => { if(ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)){ ev.preventDefault(); submit(); } });

    // Drops: files dragged onto an agent row or the transcript, pasted, or picked
    // upload at once; Send makes one queued message to the agent the gesture targeted.
    const dropForm = slot.querySelector('.work-drop'), dropNote = dropForm.querySelector('textarea');
    const dropMsg = dropForm.querySelector('.work-drop-msg'), dropSend = dropForm.querySelector('button[type=submit]');
    const picker = dropForm.querySelector('.work-drop-pick'), MiB = 1024 * 1024;
    let staged = null, marked = null, pickFor = null;
    const tell = text => { (staged ? dropMsg : composeMsg).textContent = text; };
    function drawDrop(){
      dropForm.querySelector('.work-drop-to').textContent = 'Drop to ' + staged.pane;
      dropForm.querySelector('.work-drop-files').replaceChildren(...staged.items.map(i => el('li', {},
        i.name + ' · ', i.url ? el('span', {textContent: 'uploaded'}) : i.error ? el('span', {className: 'work-error', textContent: i.error})
          : el('span', {textContent: 'uploading…'}))));
    }
    function upload(drop, item){
      item.error = '';
      item.upload = ask('/api/drop?name=' + encodeURIComponent(dropFilename(item.file.name)),
        {method: 'POST', body: item.file, signal: AbortSignal.timeout(120000)})
        .then(async d => {
          await pasteKnown;
          if(typeof d.url !== 'string' || !isDropLink(d.url)) throw new Error('the upload answered with an invalid link: ' + JSON.stringify(d.url));
          item.url = d.url;
        })
        .catch(e => { item.error = e.message; })
        .finally(() => { if(staged === drop) drawDrop(); });
    }
    // One gesture: refused whole when any file breaks the cap, so nothing uploads; files with none does nothing.
    function stage(id, list){
      const files = [...(list || [])];
      if(!files.length || !id) return;
      if(staged?.sending) return tell('wait for the drop being sent');
      const bad = files.find(f => !f.size || f.size > 10 * MiB);
      if(bad) return tell(bad.size ? `${bad.name} is ${(bad.size / MiB).toFixed(1)} MiB, over the 10 MiB cap on drops`
        : `${bad.name} is empty; a drop must be a nonempty file up to 10 MiB`);
      if(!staged){ staged = {pane: id, items: []}; dropNote.dataset.compose = id; dropNote.value = ''; dropMsg.textContent = ''; }
      for(const file of files){
        // The message is one line per file, so a control character in a name becomes a space.
        const item = {file, name: file.name.replace(/\p{Cc}/gu, ' ')};
        staged.items.push(item); upload(staged, item);
      }
      dropForm.hidden = false; composeMsg.textContent = ''; drawDrop();
    }
    function cancelDrop(){
      if(editing === dropNote) stopEditing();
      staged = null; dropForm.hidden = true; dropNote.value = ''; dropMsg.textContent = ''; dropSend.disabled = false;
    }
    async function sendDrop(){
      const drop = staged;
      if(!drop || drop.sending || editing === dropNote) return;
      drop.sending = true; dropSend.disabled = true; dropMsg.textContent = 'uploading…';
      try{
        for(const i of drop.items) if(i.error) upload(drop, i);
        await Promise.all(drop.items.map(i => i.upload));
        if(staged !== drop) return;
        const failed = drop.items.filter(i => i.error);
        if(failed.length) return dropMsg.textContent = 'not sent: ' + failed.map(i => i.name + ': ' + i.error).join('; ');
        const note = dropNote.value.trim();
        dropMsg.textContent = 'sending…';
        await send(drop.pane, drop.items.map(i => `Dropped ${i.name}: ${i.url}`).join('\n') + (note ? '\n' + note : ''), {queue: true});
        if(staged === drop) cancelDrop();
        composeMsg.textContent = 'sent';
      }catch(e){ if(staged === drop) dropMsg.textContent = 'not sent: ' + e.message; }
      finally{ drop.sending = false; if(staged === drop) dropSend.disabled = false; }
    }
    dropForm.addEventListener('submit', ev => { ev.preventDefault(); sendDrop(); });
    dropNote.addEventListener('keydown', ev => { if(!ev.defaultPrevented && ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)){ ev.preventDefault(); sendDrop(); } });
    dropForm.addEventListener('keydown', ev => { if(!ev.defaultPrevented && ev.key === 'Escape'){ ev.preventDefault(); cancelDrop(); } });
    dropForm.querySelector('.work-drop-close').onclick = cancelDrop;
    picker.onchange = () => {
      const files = [...picker.files], id = pickFor;
      picker.value = ''; pickFor = null;
      if(!files.length) return;
      if(id !== pane) return tell('the focused agent changed while picking; pick again');
      stage(id, files);
    };

    const hasFiles = ev => !!ev.dataTransfer?.types?.includes('Files');
    const mark = e => { marked?.classList.remove('drop-target'); marked = e; e?.classList.add('drop-target'); };
    // A file let go anywhere else must not navigate the window to it.
    for(const type of ['dragover', 'drop']) document.addEventListener(type, ev => {
      if(!hasFiles(ev)) return;
      ev.preventDefault();
      if(type === 'drop') mark(null);
    });
    const list = document.getElementById('list');
    list.addEventListener('dragover', ev => { const row = ev.target.closest('button.agent'); if(row && hasFiles(ev)) mark(row); });
    rows.addEventListener('dragover', ev => { if(pane && hasFiles(ev)) mark(rows); });
    for(const zone of [list, rows]) zone.addEventListener('dragleave', ev => { if(marked && !marked.contains(ev.relatedTarget)) mark(null); });
    list.addEventListener('drop', ev => {
      const row = ev.target.closest('button.agent');
      if(!row || !hasFiles(ev)) return;
      const id = row.dataset.pane;
      // Focus first: a refocus cancels any drop staged for another agent.
      if(ctx.focused()?.id !== id) ctx.focus(id);
      if(pane === id) stage(id, ev.dataTransfer.files);
    });
    rows.addEventListener('drop', ev => { if(hasFiles(ev)) stage(pane, ev.dataTransfer.files); });
    document.addEventListener('paste', ev => {
      if(!pane || !ev.clipboardData?.files?.length) return;
      ev.preventDefault();
      stage(pane, ev.clipboardData.files);
    });

    // New agent: host, project search, agent; the new pane is focused once the overview lists it.
    const spawnForm = slot.querySelector('.work-spawn'), q = spawnForm.querySelector('.work-spawn-q');
    const hostSelect = spawnForm.querySelector('.work-spawn-host'), agentSelect = spawnForm.querySelector('.work-spawn-agent');
    const spawnMsg = spawnForm.querySelector('.work-spawn-msg'), found = spawnForm.querySelector('.work-spawn-list');
    // hostNote: why the form is not on the host asked for, shown until the first search answers.
    let searches = 0, searchTimer = 0, waitingFor = null, hostNote = '';
    async function search(){
      const seq = ++searches, host = hostSelect.value;
      let d;
      try{ d = await ask('/api/projects?' + new URLSearchParams({q: q.value.trim(), host})); }
      catch(e){ if(seq === searches) spawnMsg.textContent = 'project search failed: ' + e.message; return; }
      if(seq !== searches) return;
      // The server dropped this search for a newer one: ask again, keep what is shown.
      if(d.superseded) return search();
      const projects = Array.isArray(d.projects) ? d.projects : [];
      spawnMsg.textContent = [hostNote, projects.length ? '' : 'nothing matching'].filter(Boolean).join('; ');
      hostNote = '';
      found.replaceChildren(...projects.map(p => el('button', {type: 'button', className: 'work-spawn-project',
        textContent: (p.short || p.dir) + ' · ' + (p.exists ? '↳ ' : '') + (p.session || ''), onclick: () => spawn(p.dir, host)})));
    }
    let spawning = false;
    async function spawn(dir, host){
      // One spawn at a time: the projects stay disabled until it answers.
      if(spawning) return;
      spawning = true;
      const disable = on => found.querySelectorAll('button').forEach(b => b.disabled = on);
      disable(true);
      const agent = agentSelect.value;
      spawnMsg.textContent = 'starting ' + agent + '…';
      let d;
      try{ d = await ask('/api/spawn', {method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify({dir, agent, host})}); }
      catch(e){ spawnMsg.textContent = 'spawn failed: ' + e.message; disable(false); return; }
      finally{ spawning = false; }
      waitingFor = d.pane;
      spawnMsg.textContent = agent + ' started as ' + d.pane + '; waiting for the overview to list it…';
      focusSpawned(ctx.overview());
    }
    // The overview polls every 5 s, so the new pane may show up a poll later.
    function focusSpawned(d){
      if(!waitingFor || !d?.panes?.some(p => p.id === waitingFor)) return;
      const id = waitingFor; waitingFor = null;
      spawnForm.hidden = true; spawnMsg.textContent = '';
      ctx.focus(id);
    }
    ctx.onOverview(focusSpawned);
    // host preselects that host when the overview lists it; otherwise the overview's own host.
    function openSpawn(host){
      const d = ctx.overview(), hosts = (d?.hosts || (d?.host ? [{host: d.host}] : [])).map(h => h.host);
      const chosen = hosts.includes(host) ? host : d?.host;
      hostSelect.replaceChildren(...hosts.map(h => el('option', {value: h, textContent: h, selected: h === chosen})));
      spawnForm.hidden = false; found.replaceChildren();
      hostNote = host && chosen && host !== chosen ? host + ' is not reachable; starting on ' + chosen : '';
      spawnMsg.textContent = hosts.length ? hostNote : 'no overview yet, so no hosts to start on';
      q.value = ''; q.focus();
      if(hosts.length) search();
    }
    slot.querySelector('.work-new').onclick = () => openSpawn();
    views.get('work').spawn = host => openSpawn(host);
    spawnForm.querySelector('.work-spawn-close').onclick = () => { spawnForm.hidden = true; waitingFor = null; };
    spawnForm.addEventListener('submit', ev => ev.preventDefault());
    q.addEventListener('input', () => { clearTimeout(searchTimer); searchTimer = setTimeout(search, 150); });
    hostSelect.addEventListener('change', search);

    // In the transcript, j/k (and the arrows) step through its messages and C-d/C-u scroll half a page (keymap.js).
    // From the transcript itself, the first step lands on the top message in view.
    rows.addEventListener('desk:action', ev => {
      const id = ev.detail.id;
      if(id === 'scroll.half-down' || id === 'scroll.half-up'){
        ev.preventDefault();
        rows.scrollBy({top: (id === 'scroll.half-down' ? 1 : -1) * rows.clientHeight / 2});
        return;
      }
      const by = {'list.down': 1, 'list.up': -1}[id], edge = {'list.first': 0, 'list.last': -1}[id], all = [...rows.children];
      if((!by && edge === undefined) || !all.length) return;
      ev.preventDefault();
      const top = rows.getBoundingClientRect().top;
      const at = edge !== undefined ? (edge < 0 ? all.length - 1 : 0)
        : ev.target === rows ? all.findIndex(c => c.getBoundingClientRect().bottom > top)
        : Math.max(0, Math.min(all.length - 1, all.indexOf(ev.target.closest('#transcript > *')) + by));
      const to = all[at < 0 ? all.length - 1 : at];
      // Messages take focus only once walked to; the stream never has to set it.
      to.tabIndex = -1;
      to.focus({preventScroll: true});
      to.scrollIntoView({block: 'nearest'});
    });

    // Not under an open overlay (the board, the palette): the composer would take the typing out of sight.
    ctx.action({id: 'work.compose', label: 'Message the agent', run: () => text.focus(),
      when: () => !!pane && ![...document.querySelectorAll('[role=dialog]')].some(d => d.getClientRects().length)});
    ctx.action({id: 'agent.ticket', label: "Open the agent's ticket on the board", when: () => !!ctx.focused()?.tree?.ticket,
      run: () => views.get('board').show(ctx.focused().tree.ticket)});
    // The rail's PR links; a navigation leaves the window for the system browser (212's on_navigation).
    const prLink = () => rail.querySelector('a.work-pr');
    ctx.action({id: 'pr.view', label: "Show the agent's PR", when: () => !!prLink(), run: () => prLink().focus()});
    ctx.action({id: 'pr.browser', label: "Open the agent's PR in the browser", when: () => !!prLink(), run: () => location.assign(prLink().href)});
    ctx.action({id: 'work.spawn', label: 'New agent', run: () => openSpawn()});
    ctx.action({id: 'drop.new', label: 'Drop a file to the agent', run: () => { pickFor = pane; picker.click(); }, when: () => !!pane});
    const inShell = () => !!pane && !!tauri();
    ctx.action({id: 'terminal.open', label: 'Open in terminal', run: () => launch('open_terminal', ctx.focused()), when: inShell});
    ctx.action({id: 'terminal.lazygit', label: "lazygit in the agent's worktree", run: () => launch('terminal_lazygit', ctx.focused()), when: inShell});
    // $EDITOR for a sending box: one C-i is one edit_draft; a cancelled or superseded answer is dropped,
    // except the composer's answer cut loose by a refocus, which is kept in pending for its agent.
    const editStatus = box => (box.form || box.closest('section'))?.querySelector('[role=status]') ?? composeMsg;
    function stopEditing(){
      editRequest++; editing.readOnly = false; editing.focus(); editing = null;
    }
    async function editDraft(box){
      // A box removed while its draft was out (the diff closed) must not block every later C-i.
      if(editing && !editing.isConnected) stopEditing();
      if(editing || !tauri()) return;
      const request = ++editRequest, status = editStatus(box), agent = box.dataset.compose;
      editing = box; box.readOnly = true; status.textContent = 'editing in $EDITOR… (Esc cancels)';
      let answer, refused;
      try{ answer = await tauri()('edit_draft', {agent, text: box.value,
        line: box.value.slice(0, box.selectionStart).split('\n').length}); }
      catch(e){ refused = e; }
      if(request !== editRequest){
        if(!orphans.delete(request)) return;
        if(refused !== undefined){ composeMsg.textContent = `editor for ${agent} failed: ${refused?.message ?? refused}; nothing was kept`; return; }
        if(typeof answer !== 'string'){ composeMsg.textContent = `the editor for ${agent} closed with nothing new; nothing was kept`; return; }
        // A second kept draft joins the first (blank line between, the first's trailing newlines folded in); neither is dropped.
        const kept = pending.get(agent);
        pending.set(agent, kept === undefined ? answer : kept.replace(/\n+$/, '') + '\n\n' + answer);
        if(agent === pane) offerPending();
        else composeMsg.textContent = `draft for ${agent} ${kept === undefined ? 'kept' : 'added to the draft already kept for that agent'}; it's back when you return to that agent (a page reload loses it)`;
        return;
      }
      stopEditing();
      if(refused !== undefined) status.textContent = 'editor failed: ' + (refused?.message ?? refused);
      else if(typeof answer === 'string'){ box.value = answer; status.textContent = ''; }
      else status.textContent = answer === null ? '' : 'the editor sent an unreadable answer; the draft is kept';
    }
    // Capture runs before keymap.js's listener: Esc in any box being edited cancels the wait instead of leaving the box.
    document.addEventListener('keydown', ev => {
      const box = editing;
      if(!box || ev.target !== box || ev.defaultPrevented || ev.key !== 'Escape') return;
      ev.preventDefault(); stopEditing(); editStatus(box).textContent = 'editor cancelled; the draft is kept';
    }, true);
    const sendingBox = () => document.activeElement?.matches('textarea[data-compose]') ? document.activeElement : null;
    ctx.action({id: 'compose.restore', label: 'Restore the editor draft', run: restorePending,
      when: () => pending.has(pane) && editing !== text});
    ctx.action({id: 'compose.editor', label: 'Write the message in $EDITOR', run: () => editDraft(sendingBox()),
      when: () => !!sendingBox() && !!tauri()});
    file.querySelector('.work-file-close').onclick = closeFile;
    // Scoped to the panel (focus moves into it on open) so other overlays keep their own Escape.
    file.addEventListener('keydown', ev => { if(!ev.defaultPrevented && ev.key === 'Escape'){ ev.preventDefault(); closeFile(); } });

    // The diff panel: GET /api/diff for the focused pane's worktree, drawn above the transcript.
    {
      const SCOPES = [['turn', 'this turn'], ['uncommitted', 'uncommitted'], ['branch', 'whole branch']];
      const panel = el('section', {className: 'work-diff', hidden: true, tabIndex: -1, ariaLabel: 'Diff'});
      const title = el('span', {className: 'work-diff-title'}), status = el('span', {className: 'work-diff-msg', role: 'status'});
      const scopeButtons = SCOPES.map(([scope, label]) => el('button', {type: 'button', textContent: label, onclick: () => openDiff(scope)}));
      const body = el('div', {className: 'work-diff-body'});
      panel.append(el('div', {className: 'work-diff-head'}, title, ...scopeButtons, status,
        el('button', {type: 'button', className: 'work-file-close', ariaLabel: 'Close diff', textContent: '×', onclick: closeDiff})), body);
      rows.before(panel);
      slot.append(el('style', {textContent: '.work-diff{max-height:60%;display:flex;flex-direction:column;border-bottom:1px solid var(--line);background:var(--panel2);outline:0}'+
        '.work-diff[hidden]{display:none}.work-diff-head{display:flex;gap:8px;align-items:center;padding:6px 16px;font:12px/1.5 var(--mono)}'+
        '.work-diff-title{margin-right:auto}.work-diff-head button[aria-pressed=true]{border-color:var(--blue)}.work-diff-msg{color:var(--muted)}'+
        '.work-diff-body{overflow:auto;padding:0 16px 10px;font:12px/1.5 var(--mono)}.work-diff-body summary{cursor:pointer;color:var(--blue)}'+
        '.work-diff-body .dl{white-space:pre}.work-diff-body .ln{display:inline-block;width:4em;color:var(--muted);text-align:right;margin-right:1em}'+
        '.dl.add{background:rgba(135,169,135,.15)}.dl.del{background:rgba(196,116,110,.15)}.dl.hunk,.dl.meta{color:var(--muted)}'+
        '.dl.sel{background:rgba(139,164,176,.18)}.dl.cursor{outline:1px solid var(--yellow)}.work-diff-body textarea{width:100%;font-family:var(--sans)}'}));

      // shortcut: the turn starts at the last user row's HH:MM:SS, which transcripts stamp in UTC
      // (today UTC, or yesterday if that is in the future); a turn past UTC midnight or an older
      // transcript row can misdate it.
      let lastUserTs = null;
      decorators.push(row => { if(row.cls === 'user' && /^\d\d:\d\d:\d\d$/.test(row.ts || '')) lastUserTs = row.ts; });
      const since = () => {
        if(!lastUserTs) return null;
        const [h, m, s] = lastUserTs.split(':').map(Number), d = new Date();
        d.setUTCHours(h, m, s, 0);
        if(d > Date.now()) d.setUTCDate(d.getUTCDate() - 1);
        return Math.floor(d / 1000);
      };

      let request = 0, cursor = null, anchor = null, sending = false;
      const say = (text, cls = 'work-empty') => body.replaceChildren(el('div', {className: cls, textContent: text}));
      function closeDiff(){
        const had = !panel.hidden;
        request++; panel.hidden = true; body.textContent = ''; status.textContent = ''; cursor = anchor = null;
        if(had && panel.contains(document.activeElement)) document.activeElement.blur();
      }
      ctx.onFocus(() => { lastUserTs = null; closeDiff(); });

      // One <details> per `diff --git` block; lines numbered from each @@ header.
      const line = (cls, old, now, text) => {
        const d = el('div', {className: 'dl ' + cls}, el('span', {className: 'ln', textContent: old ?? ''}),
          el('span', {className: 'ln', textContent: now ?? ''}), el('span', {className: 'code', textContent: text}));
        if(old != null) d.dataset.old = old;
        if(now != null) d.dataset.new = now;
        return d;
      };
      function render(d){
        const files = String(d.diff || '').split(/^(?=diff --git )/m).filter(f => f.startsWith('diff --git '));
        const out = files.map(f => {
          const lines = f.replace(/\n$/, '').split('\n');
          const path = (lines.find(l => l.startsWith('+++ b/')) || lines.find(l => l.startsWith('--- a/')) || '').slice(6)
            || (lines[0].match(/ b\/(.*)$/)?.[1] ?? lines[0]);
          const details = el('details', {open: true}, el('summary', {textContent: path}));
          details.dataset.file = path;
          let old = 0, now = 0, inHunk = false;
          for(const l of lines.slice(1)){
            const h = l.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)/);
            if(h){ old = +h[1]; now = +h[2]; inHunk = true; details.append(line('hunk', null, now, l)); }
            else if(!inHunk){ if(!/^(---|\+\+\+|index) /.test(l)) details.append(line('meta', null, null, l)); }
            else if(l[0] === '+') details.append(line('add', null, now++, l));
            else if(l[0] === '-') details.append(line('del', old++, null, l));
            else if(l[0] === ' ') details.append(line('ctx', old++, now++, l));
            else details.append(line('meta', null, null, l));
          }
          return details;
        });
        if(!out.length) out.push(el('div', {className: 'work-empty', textContent: 'no changes'}));
        if(d.truncated) out.push(el('div', {className: 'work-error', textContent: 'diff truncated: it is too large to show in full'}));
        const untracked = Array.isArray(d.untracked) ? d.untracked.map(String) : [];
        if(untracked.length) out.push(el('div', {className: 'work-empty', textContent: 'untracked: ' + untracked.join(', ')}));
        body.replaceChildren(...out);
        cursor = null; move(0);
      }
      async function openDiff(scope){
        const id = pane;
        if(!id) return;
        const r = ++request;
        panel.hidden = false; cursor = anchor = null; status.textContent = '';
        title.textContent = SCOPES.find(s => s[0] === scope)[1];
        scopeButtons.forEach((b, i) => b.ariaPressed = String(SCOPES[i][0] === scope));
        panel.focus();
        const q = new URLSearchParams({pane: id, scope});
        if(scope === 'turn'){
          const t = since();
          if(t === null) return say('no message from you in this transcript yet, so no turn to diff');
          q.set('since', t);
        }
        say('loading the diff…');
        let d;
        try{ d = await ask('/api/diff?' + q, {signal: AbortSignal.timeout(20000)}); }
        catch(e){ if(r === request) say('diff unavailable: ' + e.message, 'work-error'); return; }
        if(r !== request) return;
        title.textContent += ' · vs ' + (d.base || '?');
        render(d);
      }

      // The cursor walks the lines of open files; V marks a range from it.
      const visible = () => [...body.querySelectorAll('.dl:not(.meta)')].filter(l => l.closest('details').open);
      function move(to){
        const all = visible();
        if(!all.length) return;
        cursor?.classList.remove('cursor'); cursor?.removeAttribute('aria-current');
        cursor = all[Math.max(0, Math.min(all.length - 1, to))];
        cursor.classList.add('cursor'); cursor.ariaCurrent = 'true';
        cursor.scrollIntoView?.({block: 'nearest'});
        mark();
      }
      const at = () => visible().indexOf(cursor);
      // A range never leaves the cursor's file: file:line names one file.
      function selected(){
        if(!cursor) return [];
        const all = visible(), a = anchor?.isConnected ? all.indexOf(anchor) : -1, c = all.indexOf(cursor);
        const range = a < 0 ? [cursor] : all.slice(Math.min(a, c), Math.max(a, c) + 1);
        return range.filter(l => l.closest('details') === cursor.closest('details'));
      }
      function mark(){
        body.querySelectorAll('.dl.sel').forEach(l => l.classList.remove('sel'));
        if(anchor) selected().forEach(l => l.classList.add('sel'));
      }
      function jump(selector, step){
        const all = visible(), i = at();
        for(let j = i + step; j >= 0 && j < all.length; j += step)
          if(all[j].matches(selector)) return move(j);
      }
      function jumpFile(step){
        const files = [...body.querySelectorAll('details')], f = files.indexOf(cursor?.closest('details')) + step;
        if(!files[f]) return;
        files[f].open = true;
        move(visible().indexOf(files[f].querySelector('.dl:not(.meta)')));
      }
      body.addEventListener('click', ev => { const l = ev.target.closest('.dl:not(.meta)'); if(l) move(visible().indexOf(l)); });
      panel.addEventListener('toggle', () => { if(cursor && !cursor.closest('details').open) move(0); }, true);
      panel.addEventListener('keydown', ev => {
        if(ev.defaultPrevented || ev.ctrlKey || ev.metaKey || ev.altKey || ev.target.matches('textarea, input')) return;
        const keys = {j: () => move(at() + 1), k: () => move(at() - 1), V: () => { anchor = anchor ? null : cursor; mark(); }, Escape: closeDiff};
        if(!keys[ev.key]) return;
        ev.preventDefault(); keys[ev.key]();
      });
      // C-d/C-u and G/g g (keymap.js) as in the transcript: half a page of the body, the last/first line.
      panel.addEventListener('desk:action', ev => {
        const id = ev.detail.id, half = {'scroll.half-down': 1, 'scroll.half-up': -1}[id];
        if(half){ ev.preventDefault(); body.scrollBy({top: half * body.clientHeight / 2}); return; }
        if(id === 'list.first' || id === 'list.last'){ ev.preventDefault(); move(id === 'list.first' ? 0 : visible().length - 1); }
      });

      // file:first[-last] then the lines fenced; a deleted line counts by its old number.
      function quote(){
        const lines = selected();
        if(!lines.length) return null;
        const n = l => l.dataset.new ?? l.dataset.old, nums = lines.map(n).filter(Boolean);
        const first = nums[0], last = nums[nums.length - 1];
        return cursor.closest('details').dataset.file + ':' + first + (last !== first ? '-' + last : '') +
          '\n```diff\n' + lines.map(l => l.querySelector('.code').textContent).join('\n') + '\n```';
      }
      // One gesture is one send; the status says how it went.
      async function deliver(text, done){
        if(sending || !pane) return;
        sending = true; status.textContent = 'sending…';
        try{ await send(pane, text, {queue: true}); status.textContent = 'sent'; anchor = null; mark(); done?.(); }
        catch(e){ status.textContent = 'not sent: ' + e.message; }
        finally{ sending = false; }
      }
      function comment(){
        const quoted = quote();
        if(!quoted) return;
        body.querySelector('.work-diff-comment')?.remove();
        const box = el('textarea', {className: 'work-diff-comment', rows: 3, ariaLabel: 'Comment on ' + quoted.split('\n')[0],
          placeholder: 'Comment on ' + quoted.split('\n')[0] + ' (Ctrl+Enter sends, Escape cancels)'});
        box.dataset.compose = pane; // a sending box: C-i edits it in $EDITOR
        // The quote is fixed when the box opens, so moving the cursor while typing changes nothing.
        box.addEventListener('keydown', ev => {
          if(ev.defaultPrevented) return;
          if(ev.key === 'Escape'){ ev.preventDefault(); box.remove(); panel.focus(); }
          else if(ev.key === 'Enter' && (ev.ctrlKey || ev.metaKey)){
            ev.preventDefault();
            if(box.readOnly) return; // the draft is out in $EDITOR
            if(!box.value.trim()){ status.textContent = 'nothing to send'; return; }
            deliver(quoted + '\n' + box.value, () => { box.remove(); panel.focus(); });
          }
        });
        selected().pop().after(box);
        box.focus();
      }

      const opened = () => !panel.hidden;
      // No keys here: AYEAYE-218's keymap.js is the one key table and binds these ids.
      for(const [scope, label] of [['uncommitted', 'Diff: uncommitted changes'], ['branch', 'Diff: the whole branch'], ['turn', 'Diff: this turn']])
        ctx.action({id: 'diff.' + scope, label, run: () => openDiff(scope), when: () => !!pane});
      for(const [id, label, run] of [
        ['diff.close', 'Close the diff', closeDiff],
        ['diff.hunk.next', 'Next hunk', () => jump('.hunk', 1)], ['diff.hunk.prev', 'Previous hunk', () => jump('.hunk', -1)],
        ['diff.file.next', 'Next file in the diff', () => jumpFile(1)], ['diff.file.prev', 'Previous file in the diff', () => jumpFile(-1)],
        ['diff.comment', 'Comment on the diff line', comment],
        ['send.selection', 'Send the selected diff lines to the agent', () => { const q = quote(); if(q) deliver(q); }]])
        ctx.action({id, label, run, when: opened});
    }
  }});
})();
