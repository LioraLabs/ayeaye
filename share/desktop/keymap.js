// The keymap: one table of key sequences → action ids, and the modal engine
// that dispatches it (the contract is in desktop.html's header comment).
// Normal mode everywhere; insert mode while a text field has focus, where only
// Escape (leave the field) and C-i (compose.editor) are the engine's.
(() => {
  // keys: space-separated tokens as token() writes them. id: an action id, or
  // an ordered array of them: the first one actions() lists runs, else the
  // last (the generic one) goes out as desk:action. local: shown in the
  // which-key panel and the palette's list, but a view's own handler owns it.
  // label: only the fallback the panel shows for an id nobody has registered;
  // a registered action's own label wins, so ids desktop.html registers
  // (pane.*, view.*) carry none here.
  const table = [
    {keys: 'j', id: ['tree.down', 'list.down'], label: 'Next item'},
    {keys: 'ArrowDown', id: ['tree.down', 'list.down'], label: 'Next item'},
    {keys: 'k', id: ['tree.up', 'list.up'], label: 'Previous item'},
    {keys: 'ArrowUp', id: ['tree.up', 'list.up'], label: 'Previous item'},
    {keys: 'h', id: 'tree.collapse-or-parent', label: 'Collapse, or go to the parent / column left'},
    {keys: 'ArrowLeft', id: 'tree.collapse-or-parent', label: 'Collapse, or go to the parent / column left'},
    {keys: 'l', id: 'tree.expand-or-child', label: 'Expand, or go to the child / column right'},
    {keys: 'ArrowRight', id: 'tree.expand-or-child', label: 'Expand, or go to the child / column right'},
    {keys: 'g g', id: ['tree.first', 'list.first'], label: 'First item'},
    {keys: 'G', id: ['tree.last', 'list.last'], label: 'Last item'},
    {keys: 'C-d', id: 'scroll.half-down', label: 'Scroll half a page down'},
    {keys: 'C-u', id: 'scroll.half-up', label: 'Scroll half a page up'},
    {keys: 'C-h', id: 'pane.left'},
    {keys: 'C-j', id: 'pane.down'},
    // shortcut: C-k is palette.open (the ticket's headline key), so pane.up has no key; the palette runs it.
    {keys: 'C-l', id: 'pane.right'},
    {keys: '/', id: 'search.open', label: 'Search this view'},
    {keys: 'n', id: 'search.next', label: 'Next match'},
    {keys: 'N', id: 'search.prev', label: 'Previous match'},
    {keys: 'Enter', id: 'row.open', label: 'Open / focus the row', local: true},
    {keys: 'Escape', id: 'overlay.close', label: 'Close the board, issue or file panel, disarm an inbox answer, leave the field, clear pending keys', local: true},
    {keys: 'i', id: 'work.compose', label: 'Message the agent'},
    {keys: 'a', id: 'work.compose', label: 'Message the agent'},
    {keys: 'f', id: 'hint.open', label: 'Label every clickable thing'},
    {keys: ':', id: 'palette.open', label: 'Command palette'},
    {keys: 'C-k', id: 'palette.open', label: 'Command palette'},
    {keys: 'K', id: 'agent.peek', label: 'Peek at the agent'},
    {keys: 'g d', id: 'agent.ticket', label: "The agent's ticket"},
    {keys: 'g D', id: 'agent.parent', label: 'Parent agent'},
    {keys: 'g r', id: 'agent.children', label: "The agent's children and crew"},
    {keys: '] a', id: 'attention.next', label: 'Next agent that needs you'},
    {keys: '[ a', id: 'attention.prev', label: 'Previous agent that needs you'},
    {keys: '] c', id: 'diff.hunk.next', label: 'Next hunk'},
    {keys: '[ c', id: 'diff.hunk.prev', label: 'Previous hunk'},
    {keys: '] f', id: 'diff.file.next', label: 'Next file'},
    {keys: '[ f', id: 'diff.file.prev', label: 'Previous file'},
    {keys: 'C-/', id: 'terminal.open', label: 'Open in terminal'},
    {keys: 'Space a', id: 'pin.toggle', label: 'Pin / unpin the agent'},
    {keys: 'Space e', id: 'pin.list', label: 'Pinned agents'},
    ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map(n => ({keys: 'C-'+n, id: 'pin.goto.'+n, label: 'Pin '+n})),
    {keys: 'C-S-H', id: 'pin.prev', label: 'Previous pin'},
    {keys: 'C-S-L', id: 'pin.next', label: 'Next pin'},
    {keys: 'Space z', id: 'view.zen'},
    {keys: 'Space Z', id: 'view.zoom'},
    {keys: 'Space l g', id: 'terminal.lazygit', label: "lazygit in the agent's worktree"},
    {keys: 'Space f p', id: 'find.projects', label: 'Agents by project'},
    {keys: 'Space f w', id: 'find.worktrees', label: 'Agents by worktree'},
    {keys: 'Space p b', id: 'find.agents', label: 'Find an agent'},
    {keys: 'Space p k', id: 'board.open', label: 'Open board'},
    {keys: 'Space p v', id: 'machines.open', label: 'Machines'},
    {keys: 'Space p s k', id: 'palette.keymaps', label: 'Keyboard shortcuts'},
    {keys: 'Space Space d', id: 'inbox.open', label: 'What needs me'},
    {keys: 'Space Space x', id: 'panel.close', label: 'Close the panel'},
    {keys: 'Space u n', id: 'inbox.settle-all-done', label: 'Settle every done item'},
    {keys: 'Space g d d', id: 'diff.uncommitted', label: 'Uncommitted diff'},
    {keys: 'Space g d b', id: 'diff.branch', label: 'Branch diff'},
    {keys: 'Space g d t', id: 'diff.turn', label: "This turn's diff"},
    {keys: 'Space g d q', id: 'diff.close', label: 'Close the diff'},
    {keys: 'Space g p v', id: 'pr.view', label: 'Show the PR'},
    {keys: 'Space g p b', id: 'pr.browser', label: 'PR in the browser'},
    {keys: 'Space g p s', id: 'pr.checks', label: 'PR checks'},
    {keys: 'Space g p l', id: 'pr.list', label: 'PR list'},
    {keys: 'Space g r c', id: 'diff.comment', label: 'Comment on the lines'},
    {keys: 'g o o', id: 'send.selection', label: 'Send the selection to the agent'},
    {keys: 'V g o o', id: 'send.selection', label: 'Select lines, then send them', local: true},
    {keys: 'Space i g', id: 'agent.ask-review', label: 'Ask the agent to review its diff'},
    {keys: 'Space .', id: 'drop.new', label: 'Drop a file or paste to the agent'},
    {keys: 'Space b d', id: 'agent.close', label: 'Close the agent'},
    ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map(n => ({keys: String(n), id: 'inbox.answer.'+n, label: 'Answer option '+n+' (inbox)', local: true})),
    {keys: 's', id: 'inbox.settle', label: 'Settle the item (inbox)', local: true},
    {keys: 'C-i', id: 'compose.editor', label: 'Write the message in $EDITOR'},
  ];
  const bound = table.filter(r => !r.local);
  const ids = r => [r.id].flat();
  // Only motions repeat while held; any other held key is one gesture.
  const MOTION = /^(list|tree|scroll|pane)\./;
  const motion = r => ids(r).every(id => MOTION.test(id));
  const keysFor = id => table.filter(r => ids(r).includes(id)).map(r => r.keys).join(' / ');

  const NOT_TEXT_INPUT = /^(button|checkbox|radio|submit|reset|range|color|file)$/;
  const typing = el => !!el && (el.isContentEditable || el.matches('textarea,select') || (el.matches('input') && !NOT_TEXT_INPUT.test(el.type)));
  const token = ev =>
    // shortcut: meta counts as ctrl, so ⌘ works on macOS; split them if a binding ever needs both.
    (ev.ctrlKey || ev.metaKey ? 'C-' : '') + (ev.altKey ? 'A-' : '') +
    (ev.ctrlKey && ev.shiftKey && /^[a-z]$/i.test(ev.key) ? 'S-'+ev.key.toUpperCase() : ev.key === ' ' ? 'Space' : ev.key);

  registerView('keymap', {table, keysFor, mount(slot, ctx){
    slot.setAttribute('role', 'status');
    let pending = [], timer = 0, hintTimer = 0;
    // The code of the key whose press the engine consumed, until its keyup: in a
    // text field its press moved focus to (a held a), its repeats are dropped too.
    let held = null;

    const clear = () => { pending = []; clearTimeout(timer); if(!hintTimer) slot.replaceChildren(); };
    const hint = text => {
      clearTimeout(hintTimer);
      slot.replaceChildren(Object.assign(document.createElement('div'), {className: 'km-hint', textContent: text}));
      hintTimer = setTimeout(() => { hintTimer = 0; if(!pending.length) slot.replaceChildren(); }, 1500);
    };
    const labelOf = (row, actions) => actions.find(a => ids(row).includes(a.id))?.label || (row.label || ids(row).at(-1))+' (not yet available)';

    // The which-key panel: the keys so far and every next key, a group (+ its next keys) or an action.
    function panel(){
      clearTimeout(hintTimer); hintTimer = 0;
      const at = pending.length, actions = ctx.actions(), next = new Map();
      for(const r of table){
        const k = r.keys.split(' ');
        if(k.length <= at || pending.some((t, i) => k[i] !== t)) continue;
        const t = k[at], group = next.get(t) || {rows: [], subs: new Set()};
        if(k.length === at+1) group.rows.push(r); else group.subs.add(k[at+1]);
        next.set(t, group);
      }
      const line = (t, text) => {
        const div = document.createElement('div'), kbd = document.createElement('kbd');
        kbd.textContent = t; div.append(kbd, ' '+text);
        return div;
      };
      slot.replaceChildren(
        Object.assign(document.createElement('div'), {className: 'km-pending', textContent: pending.join(' ')}),
        ...[...next].map(([t, g]) => line(t, g.rows.length ? g.rows.map(r => labelOf(r, actions)).join(' / ') : '+'+[...g.subs].join(' '))));
    }

    // Returns false when nothing handled the id, so its key keeps its native
    // default (an arrow still scrolls the scroller Alex clicked).
    function dispatch(want, keys){
      const actions = ctx.actions(), action = [want].flat().map(id => actions.find(a => a.id === id)).find(Boolean);
      const id = [want].flat().at(-1);
      if(action){
        try { action.run(); }
        catch(e){ hint(keys+': '+action.id+' failed: '+e.message); }
        return true;
      }
      const ev = new CustomEvent('desk:action', {bubbles: true, cancelable: true, detail: {id}});
      (document.activeElement || document.body).dispatchEvent(ev);
      if(ev.defaultPrevented) return true;
      if(!keys.startsWith('Arrow')) hint(keys+': '+id+' is not available here');
      return false;
    }

    // Returns true when the key was consumed.
    function feed(t, repeat){
      const seq = [...pending, t].join(' ');
      const exact = bound.find(r => r.keys === seq);
      if(exact && repeat && !motion(exact)) return true;
      if(exact){ clear(); return dispatch(exact.id, seq); }
      if(bound.some(r => r.keys.startsWith(seq+' '))){
        if(repeat) return true;
        pending.push(t);
        clearTimeout(timer);
        if(pending[0] === 'Space') panel();
        else timer = setTimeout(clear, 1000);
        return true;
      }
      if(!pending.length) return false;
      clear();
      return feed(t, repeat);
    }

    // A pending sequence must not outlive a click or a trip into a text field:
    // the next normal-mode key would complete it unasked.
    document.addEventListener('mousedown', clear, true);
    document.addEventListener('focusin', ev => { if(typing(ev.target)) clear(); });
    document.addEventListener('keydown', ev => {
      if(ev.defaultPrevented || ev.isComposing || /^(Control|Shift|Alt|Meta|AltGraph|CapsLock)$/.test(ev.key)) return;
      const t = token(ev);
      if(typing(document.activeElement)){
        if(ev.repeat && ev.code === held){ ev.preventDefault(); return; }
        if(t === 'Escape'){ ev.preventDefault(); clear(); document.activeElement.blur(); }
        else if(t === 'C-i'){ ev.preventDefault(); dispatch('compose.editor', t); }
        return;
      }
      if(t === 'Escape'){
        if(pending.length){ ev.preventDefault(); clear(); }
        return;
      }
      if(feed(t, ev.repeat)){ ev.preventDefault(); if(!ev.repeat) held = ev.code; }
    });
    document.addEventListener('keyup', ev => { if(ev.code === held) held = null; });
  }});
})();
