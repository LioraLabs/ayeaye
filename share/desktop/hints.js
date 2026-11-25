// Hint mode: f puts a home-row label on every visible, reachable thing you can
// act on; typing a label clicks it, or focuses it if it is a text field.
// While open it is a closed modal: no key reaches any other handler.
(() => {
  const CHARS = 'asdfghjkl';
  // Native controls, plus the views' own clickable rows: palette rows, diff lines, file headers (summary).
  // A bare [tabindex] is only a keyboard stop (the transcript scroller, an inbox card Enter opens) that a
  // click does nothing to; a role is what declares it a widget.
  const TARGETS = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[contenteditable]:not([contenteditable=false]),' +
    '[tabindex][role]:not([tabindex="-1"]),[role=option],.pl-item,.dl:not(.meta)';
  const NOT_TEXT_INPUT = /^(button|checkbox|radio|submit|reset|range|color|file)$/;
  // keymap.js's typing(): these take focus (insert mode); everything else is clicked.
  const typing = el => el.isContentEditable || el.matches('textarea,select') || (el.matches('input') && !NOT_TEXT_INPUT.test(el.type));
  const clamp = (v, lo, hi) => Math.min(Math.max(v, lo), Math.max(lo, hi));

  // Labels of one length L, the smallest with 9^L >= n, so no label is a prefix of another.
  function labels(n){
    let len = 1;
    while(CHARS.length ** len < n) len++;
    return Array.from({length: n}, (_, i) => {
      let s = '';
      for(let k = 0; k < len; k++, i = Math.floor(i / CHARS.length)) s = CHARS[i % CHARS.length] + s;
      return s;
    });
  }

  const inView = r => r.width > 0 && r.height > 0 && r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth;

  // Enabled, not inert, visible, in the viewport, on top at its centre, and inside the open dialog if there is one.
  function reachable(){
    const dialogs = [...document.querySelectorAll('[role=dialog]')].filter(d => d.checkVisibility());
    const W = innerWidth, H = innerHeight;
    return [...document.querySelectorAll(TARGETS)].filter(el => {
      if(el.disabled || el.closest('[inert]') || !el.checkVisibility({visibilityProperty: true})) return false;
      if(dialogs.length && !dialogs.some(d => d.contains(el))) return false;
      const r = el.getBoundingClientRect();
      if(!inView(r)) return false;
      const x = clamp((r.left + r.right) / 2, 0, W - 1), y = clamp((r.top + r.bottom) / 2, 0, H - 1);
      const top = document.elementFromPoint(x, y);
      return !!top && (top === el || el.contains(top));
    });
  }

  registerView('hints', {labels, mount(slot, ctx){
    let open = null; // {targets: [[label, el, span]], typed}
    let frame = 0, sayTimer = 0;

    function close(){
      if(!open) return;
      open = null;
      cancelAnimationFrame(frame); frame = 0;
      document.body.classList.remove('hinting');
      slot.replaceChildren();
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('mousedown', close, true);
      window.removeEventListener('scroll', onMove, true);
      window.removeEventListener('resize', onMove);
      window.removeEventListener('blur', close);
    }

    // A label sits on its target's top-left, kept inside the viewport; a target scrolled out of view hides its label.
    function place(){
      frame = 0;
      for(const [, el, span] of open.targets){
        const r = el.getBoundingClientRect();
        const own = span.getBoundingClientRect(); // not offsetWidth: it rounds, and a fraction spills
        span.style.visibility = inView(r) ? '' : 'hidden';
        span.style.left = clamp(r.left, 0, innerWidth - own.width) + 'px';
        span.style.top = clamp(r.top, 0, innerHeight - own.height) + 'px';
      }
    }
    // A streaming transcript scrolls on every event: follow it rather than end hint mode.
    function onMove(){ if(open && !frame) frame = requestAnimationFrame(place); }

    function narrow(){
      for(const [label, , span] of open.targets){
        span.hidden = !label.startsWith(open.typed);
        span.firstChild.textContent = label.slice(0, open.typed.length);
        span.lastChild.textContent = label.slice(open.typed.length);
      }
    }

    function say(text){
      clearTimeout(sayTimer);
      slot.replaceChildren(Object.assign(document.createElement('div'), {className: 'hint-msg', textContent: text}));
      sayTimer = setTimeout(() => { if(!open) slot.replaceChildren(); }, 1500);
    }

    function onKey(ev){
      ev.preventDefault(); ev.stopImmediatePropagation();
      if(ev.isComposing || ev.repeat || ev.ctrlKey || ev.altKey || ev.metaKey) return;
      if(ev.key === 'Escape') return close();
      if(ev.key === 'Backspace'){ open.typed = open.typed.slice(0, -1); return narrow(); }
      // Labels are drawn uppercase, so Shift and Caps Lock letters count.
      const key = ev.key.toLowerCase();
      if(key.length !== 1 || !CHARS.includes(key) || !open.targets.some(([l]) => l.startsWith(open.typed + key))) return;
      open.typed += key;
      const hit = open.targets.find(([l]) => l === open.typed);
      if(!hit) return narrow();
      close();
      // A re-render (a poll hints did not hold back) replaced it: never act on a detached node.
      if(!hit[1].isConnected) return say('That label went stale; press f again');
      // One hint is one gesture: one native focus or one click.
      if(typing(hit[1])) hit[1].focus(); else hit[1].click();
    }

    function start(){
      close();
      clearTimeout(sayTimer);
      const els = reachable();
      if(!els.length) return;
      open = {typed: '', targets: labels(els.length).map((label, i) => {
        const span = document.createElement('span');
        span.className = 'hint'; span.setAttribute('aria-hidden', 'true');
        span.append(document.createElement('b'), document.createTextNode(label));
        return [label, els[i], span];
      })};
      slot.replaceChildren(...open.targets.map(t => t[2]));
      place();
      // The page holds back its overview repaint while this is set, so labelled rows stay attached.
      document.body.classList.add('hinting');
      window.addEventListener('keydown', onKey, true);
      window.addEventListener('mousedown', close, true);
      window.addEventListener('scroll', onMove, true);
      window.addEventListener('resize', onMove);
      window.addEventListener('blur', close);
    }

    ctx.action({id: 'hint.open', label: 'Label every clickable thing', run: start});
  }});
})();
