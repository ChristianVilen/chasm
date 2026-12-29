// ---------- prefix hints ----------
// What ⌃F shows while it waits for its key, as the app does. The status bar's line turns into a strip at once, so a
// fast ⌃F x sees nothing else; ? opens a card of every key over the panes and leaves the prefix armed. Nothing covers
// the composer.
const HINT = { all: false };

// Each row: the commands it stands for, the keys to draw while those commands keep their built-in keys, its text,
// whether it does anything where the keyboard is (X is what prefixCtx returns; the card dims it when not), and
// whether it destroys something.
const HINT_GROUPS = [
  ['Panes', [
    [['split-right', 'split-down'], ['v', 's'], 'split right / down'],
    [['focus-left', 'focus-down', 'focus-up', 'focus-right'], ['h', 'j', 'k', 'l'], 'focus pane', X => X.multi],
    [['swap-left', 'swap-down', 'swap-up', 'swap-right', 'swap-prev', 'swap-next'], ['m'], 'move pane…', X => X.multi],
    [['next-pane'], ['o'], 'next pane', X => X.multi],
    [['toggle-zoom'], ['z'], 'zoom', X => X.multi],
    [['resize-left', 'resize-right', 'resize-up', 'resize-down'], ['r'], 'resize…', X => X.multi],
    [['close-pane'], ['x'], X => X && !X.term ? 'discard the draft' : 'close pane', X => X.term || X.draft, true],
  ]],
  ['Windows', [
    [['new-shell-tab'], ['c'], 'shell window'],
    [['new-shell-in'], ['⌃I'], 'shell in…'],
    [['next-tab', 'prev-tab'], ['n', 'b'], 'next / previous window', X => X.wins > 1],
    [[], ['1–9'], 'window by number', X => X.wins > 1],
    [['last-tab'], ['⇥'], 'last window', X => X.wins > 1],
    [['choose-window'], ['w'], 'choose a window…'],
    [['rename-tab'], [','], 'rename window'],
    [['close-tab'], ['q'], 'close window', null, true],
  ]],
  ['Agents: a, then', [
    [['new-agent-tab'], ['a c'], 'agent window'],
    [['split-agent-right', 'split-agent-down'], ['a v', 'a s'], 'agent split right / down'],
    [['new-agent-in'], ['a i'], 'agent in…'],
    [['new-worktree'], ['a n'], 'agent in a new worktree'],
  ]],
  ['Project', [
    [['next-attention'], ['Space'], 'next agent that needs you'],
    [['toggle-changes'], ['d'], 'show changes'],
    [['open-in-editor'], ['e'], 'open in editor'],
    [['rename-session'], ['$'], 'rename session'],
    [['archive-session'], ['⌃A'], 'archive session'],
    [['toggle-sidebar'], ['⌃S'], 'show/hide sidebar'],
    [['maximise-changes'], ['⌃E'], 'maximise changes'],
    [['switch-project'], ['⌃J'], 'switch project…'],
    [['last-project'], ['⌃L'], 'last project'],
    [['move-project-up', 'move-project-down'], ['m u', 'm d'], 'move project up / down'],
    [['switch-profile'], ['⌃P'], 'switch profile'],
    [['toggle-focus'], ['⌃O'], 'focus on this project'],
    [['remove-worktree'], ['⌃X'], 'remove worktree…', null, true],
    [['clean-up-worktrees'], ['⌃W'], 'clean up worktrees…'],
    [['select-theme'], ['t'], 'select theme…'],
  ]],
  ['Scripts', [
    [['script:test'], [''], 'Run tests'],
    [['script:dev'], [''], 'Start dev server'],
    [['script:lint'], [''], 'Run lint & format'],
  ]],
];
// the keys a row shows: its own grouping while the commands have their built-in keys, else the keys now bound
function hintKeys(cmds, labels) {
  if (!cmds.length) return labels;
  const set = a => [...new Set(a.map(keyCanon))].sort().join(' ');
  const bound = keysBound('prefix').filter(b => cmds.includes(b.n)).map(b => b.k);
  const builtin = KEYS_PREFIX.filter(([, n]) => cmds.includes(n)).map(([k]) => k);
  if (set(bound) === set(builtin)) return labels;
  return [...new Set(bound.map(keyShow))];
}
// The popup shell, then the keys bound to popups: one row per distinct call, sorted by popup then arguments so
// variants sit together. A popup reads as its title when the config gives one, else its name; its arguments follow
// in mono, since they are what tells two bindings of one popup apart.
function hintPopups() {
  const calls = new Map();
  for (const b of keysBound('prefix')) {
    if (!b.n.startsWith('popup ')) continue;
    const call = b.n.slice(6).trim().replace(/\s+/g, ' ');
    if (!calls.has(call)) calls.set(call, []);
    calls.get(call).push(keyShow(b.k));
  }
  const shell = hintKeys(['toggle-popup'], ['p']);
  return (shell.length ? [{ keys: shell, title: 'shell', args: '' }] : []).concat([...calls].map(([call, keys]) => {
    const [name, ...args] = call.split(' ');
    return { keys, name, args: args.join(' '), title: KEYS.popups[name]?.title || name };
  }).sort((a, b) => a.name.localeCompare(b.name) || a.args.localeCompare(b.args)));
}

// Where the keyboard is, for the card's heading and which of its keys it dims.
function prefixCtx() {
  const L = curLayout(), w = curWt(), s = current();
  const panes = L ? leavesOf(L.root).length : 1, term = !!L && L.focus !== 'chat';
  return {
    multi: panes > 1, panes, term, wins: w ? winsOf(w).list.length : 0, win: w ? winsOf(w).cur + 1 : 0,
    draft: !term && !!s && unsent(s), title: !term ? 'this chat' : TERMS[L.focus]?.run ? TERMS[L.focus].run.cmd : 'zsh',
  };
}

const hk = k => `<kbd>${esc(k)}</kbd>`;
const hintRow = (keys, text, cls = '') => `<div class="hr ${cls}"><span class="hk">${keys.map(hk).join('')}</span><span class="ht">${text}</span></div>`;
function hintGroups(X) {
  const groups = HINT_GROUPS.map(([g, rows]) => [g, rows
    .map(([cmds, labels, text, here, dz]) => {
      const ks = g === 'Scripts' ? [] : hintKeys(cmds, labels);
      if (g !== 'Scripts' && !ks.length) return '';
      return hintRow(ks, esc(typeof text === 'function' ? text(X) : text), (dz ? 'dz ' : '') + (here && !here(X) ? 'dim' : ''));
    })
    .filter(Boolean)]);
  groups.push(['Popups', hintPopups().map(p => hintRow(p.keys, `${esc(p.title)}${p.args ? ` <code>${esc(p.args)}</code>` : ''}`, 'pop'))]);
  return groups.filter(([, rows]) => rows.length).map(([g, rows]) => `<div class="hcol"><div class="hg">${g}</div>${rows.join('')}</div>`).join('');
}
// The strip in the status bar's place: the prefix, then the keys that leave it.
function hintStrip(full) {
  const pre = esc(keyShow(KEYS.prefixKey)), pal = hintKeys(['command-palette'], [':']);
  // over a popup only p and a do anything
  if (POP) return `<b>${pre}</b><span class="sp"></span>${POP.kind === 'term' ? `<span>${hk('p')}hide the popup</span>` : ''}<span>${hk(pre)}send ${pre} to the popup</span><span>${hk('esc')}cancel</span>`;
  return `<b>${pre}</b><span class="sp"></span>${full ? '' : `<span>${hk('?')}all keys</span>`}${pal.length ? `<span>${pal.map(hk).join('')}commands</span>` : ''}<span>${hk(pre)}send ${pre} to the pane</span><span>${hk('esc')}cancel</span>`;
}

function hintShow(on) {
  const bar = $('prefix'), card = $('hintCard');
  bar.classList.toggle('on', on);
  card.className = 'hcard'; card.removeAttribute('style');
  if (!on) { HINT.all = false; return; }
  bar.innerHTML = hintStrip(HINT.all);
  if (!HINT.all || POP) return;
  const X = prefixCtx();
  card.innerHTML = `<div class="hhead">${esc(keyShow(KEYS.prefixKey))} in ${esc(X.title)}${X.multi ? ` · ${X.panes} panes` : ''}${X.wins > 1 ? ` · window ${X.win} of ${X.wins}` : ''}</div>`
    + `<div class="hcols">${hintGroups(X)}</div>`;
  card.className = 'hcard on'; hintPlace(card);
}
// The card sits over the panes, stops above the composer and scrolls if it must.
function hintPlace(card) {
  const host = card.offsetParent.getBoundingClientRect(), r = $('paneArea').getBoundingClientRect(), top = r.top + 8 - host.top;
  card.style.top = `${top}px`;
  card.style.left = `${r.left - host.left + 12}px`;
  card.style.width = `${r.width - 24}px`;
  const c = $('cbox').getBoundingClientRect(), under = c.height && c.left < r.right && c.right > r.left;
  card.style.maxHeight = `${(under ? Math.min(c.top, r.bottom) : r.bottom) - host.top - top - 8}px`;
}
// ? keeps the prefix armed and opens every key
function hintAll() { HINT.all = true; hintShow(true); }

// ---------- ⌘/ Show Keys: 2-band multi-column overlay card (Shortcuts + Prefix keys) ----------
const DIRECT_HINT_GROUPS = [
  ['Navigation', [
    [['command-palette'], ['⇧⌘P'], 'command palette'],
    [['search'], ['⌘K'], 'search past sessions'],
    [['choose-window'], ['⌘P'], 'choose a window'],
    [['switch-project'], ['⇧⌘J'], 'switch project'],
    [['next-attention'], ['⇧⌘A'], 'next agent that needs you'],
    [['navigate-back', 'navigate-forward'], ['⌘[', '⌘]'], 'back / forward'],
  ]],
  ['Windows & Panes', [
    [['new-agent-tab'], ['⌘T'], 'new agent window'],
    [['new-shell-tab'], ['⌥⌘T'], 'new shell window'],
    [['split-right', 'split-down'], ['⌘D', '⇧⌘D'], 'split right / down'],
    [['split-agent-right', 'split-agent-down'], ['⌘\\', '⇧⌘\\'], 'agent split right / down'],
    [['toggle-zoom'], ['⌃⌘Z'], 'zoom pane', X => X.multi],
    [['close-tab'], ['⇧⌘W'], 'close window', null, true],
  ]],
  ['View & Tools', [
    [['toggle-sidebar'], ['⌃⌘S'], 'show / hide sidebar'],
    [['toggle-changes'], ['⌘B'], 'show / hide changes'],
    [['maximise-changes'], ['⇧⌘B'], 'maximise changes'],
    [['find'], ['⌘F'], 'find in session'],
    [['open-in-editor'], ['⌘O'], 'open in editor'],
    [['show-settings'], ['⌘,'], 'settings'],
  ]],
];

function hintDirectGroups(X) {
  return DIRECT_HINT_GROUPS.map(([g, rows]) => {
    const html = rows.map(([, labels, text, here, dz]) =>
      hintRow(labels, esc(text), (dz ? 'dz ' : '') + (here && !here(X) ? 'dim' : ''))
    ).join('');
    return `<div class="hcol"><div class="hg">${g}</div>${html}</div>`;
  }).join('');
}

function openHintCard() {
  const card = $('hintCard');
  if (!card) return;
  if (HINT.cardOpen) return closeHintCard();
  HINT.cardOpen = true;
  const X = prefixCtx();
  const pre = esc(keyShow(KEYS.prefixKey || 'ctrl-f'));
  const directHtml = hintDirectGroups(X);
  const prefixHtml = hintGroups(X);
  const anyDim = (directHtml + prefixHtml).includes('class="hr dim"') || (directHtml + prefixHtml).includes(' dim"');
  card.innerHTML = `<div class="hcard-top"><h2>Keyboard shortcuts</h2><span class="sp"></span><button class="hcard-x" data-hintclose="1" title="Close (esc)"><kbd>esc</kbd>close</button></div>`
    + `<div class="hcard-scroll">`
    + `<div class="hband"><div class="hband-h"><b>Shortcuts</b><span>Direct keys that work from anywhere</span></div><div class="hcols">${directHtml}</div></div>`
    + `<div class="hband"><div class="hband-h"><b>Prefix keys</b><span>tmux style: press ${hk(pre)}, release it, then a key</span></div><div class="hcols">${prefixHtml}</div></div>`
    + `</div>`
    + (anyDim ? `<div class="hcard-foot">Dimmed keys don't apply in ${esc(X.title)} right now (for example, pane navigation needs a split).</div>` : '');
  card.className = 'hcard full on';
  hintPlace(card);
}
function closeHintCard() {
  if (!HINT.cardOpen) return;
  HINT.cardOpen = false;
  const card = $('hintCard');
  if (card) { card.className = 'hcard'; card.removeAttribute('style'); }
}
document.addEventListener('click', e => {
  if (!HINT.cardOpen) return;
  if (e.target.closest('[data-hintclose]') || !e.target.closest('#hintCard')) closeHintCard();
});
document.addEventListener('keydown', e => {
  if (e.metaKey && !e.ctrlKey && !e.altKey && e.key === '/') {
    e.preventDefault(); e.stopPropagation(); openHintCard(); return;
  }
  if (HINT.cardOpen && e.key === 'Escape') {
    e.preventDefault(); e.stopPropagation(); closeHintCard();
  }
}, true);
