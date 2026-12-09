// ---------- prefix hints ----------
// What ⌃F shows while it waits for its key, in three designs to compare; the toggle at the top right picks one and
// ?hints=card|bar|pane in the address does too. In each, the status bar's line turns into a strip at once, so a fast
// ⌃F x sees nothing else, and nothing covers the composer.
//   card  after a pause, every key in a grouped card over the panes
//   bar   the strip lists each group's keys, keycaps only; ? opens the card
//   pane  after a pause, a card on the focused pane with the keys that do something there; ? opens the full card
const HINT_MODES = [['card', 'Card'], ['bar', 'Bar'], ['pane', 'Pane']];
const HINT = {
  mode: [new URLSearchParams(location.search).get('hints'), localStorage.getItem('proto-hints')].find(m => HINT_MODES.some(([x]) => x === m)) || 'pane',
  all: false, timer: 0,
};
const HINT_DELAY = 300;
// rows the pane card leaves to ? all keys
const RARE = () => false;

// Each row: the commands it stands for, the keys to draw while those commands keep their built-in keys, its text,
// whether the pane card shows it (X is what prefixCtx returns), and whether it destroys something.
const HINT_GROUPS = [
  ['Panes', [
    [['split-right', 'split-down'], ['v', 's'], 'split right / down'],
    [['split-agent-right', 'split-agent-down'], ['V', 'S'], 'agent split right / down'],
    [['focus-left', 'focus-down', 'focus-up', 'focus-right'], ['h', 'j', 'k', 'l'], 'focus pane', X => X.multi],
    [['swap-left', 'swap-down', 'swap-up', 'swap-right'], ['H', 'J', 'K', 'L'], 'move pane', X => X.multi],
    [['swap-prev', 'swap-next'], ['{', '}'], 'swap with previous / next', X => X.multi],
    [['next-pane'], ['o'], 'next pane', X => X.multi],
    [['toggle-zoom'], ['z'], 'zoom', X => X.multi],
    [['resize-left', 'resize-right', 'resize-up', 'resize-down'], ['<', '>', '-', '+'], 'resize', X => X.multi],
    [['close-pane'], ['x'], X => X && !X.term ? 'discard the draft' : 'close pane', X => X.term || X.draft, true],
  ]],
  ['Windows', [
    [['new-shell-tab'], ['c'], 'new shell window'],
    [['new-agent-tab'], ['t'], 'new agent window'],
    [['new-shell-in'], ['⌃O'], 'new window elsewhere…'],
    [['next-tab', 'prev-tab'], ['n', 'N'], 'next / previous window', X => X.wins > 1],
    [[], ['1–9'], 'window by number', X => X.wins > 1],
    [['last-tab'], ['⇥'], 'last window', RARE],
    [['choose-window'], ['w'], 'choose a window…'],
    [['rename-tab'], [','], 'rename window', RARE],
    [['close-tab'], ['&'], 'close window', null, true],
  ]],
  ['Project', [
    [['next-attention'], ['Space'], 'next agent that needs you'],
    [['prev-line', 'next-line'], ['(', ')'], 'sidebar up / down'],
    [['toggle-focus'], ['F'], 'show only this project', RARE],
    [['toggle-changes'], ['d'], 'show changes'],
    [['maximise-changes'], ['D'], 'maximise changes', RARE],
    [['open-in-editor'], ['e'], 'open in editor'],
    [['automations'], ['A'], 'automations', RARE],
    [['remove-worktree'], ['X'], 'remove worktree…', RARE, true],
    [['clean-up-worktrees'], ['W'], 'clean up worktrees…', RARE],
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

// Where the keyboard is, for the pane card.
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
  const groups = HINT_GROUPS.map(([g, rows]) => [g, rows.filter(r => !X || !r[3] || r[3](X))
    .map(([cmds, labels, text, , dz]) => hintRow(hintKeys(cmds, labels), esc(typeof text === 'function' ? text(X) : text), dz ? 'dz' : ''))
    .filter(h => !h.includes('<span class="hk"></span>'))]);
  groups.push(['Popups', hintPopups().map(p => hintRow(p.keys, `${esc(p.title)}${p.args ? ` <code>${esc(p.args)}</code>` : ''}`, 'pop'))]);
  return groups.filter(([, rows]) => rows.length).map(([g, rows]) => `<div class="hcol"><div class="hg">${g}</div>${rows.join('')}</div>`).join('');
}
// The bar design: each group's keys after its name.
function hintBar() {
  const groups = HINT_GROUPS.map(([g, rows]) => [g, rows.flatMap(([cmds, labels]) => hintKeys(cmds, labels))]);
  groups.push(['Popups', hintPopups().flatMap(p => p.keys)]);
  return groups.filter(([, k]) => k.length).map(([g, k]) => `<span class="bg"><i>${g}</i>${k.map(hk).join('')}</span>`).join('');
}
// The strip in the status bar's place: the prefix, then the keys that leave it.
function hintStrip(full) {
  const pre = esc(keyShow(KEYS.prefixKey)), pal = hintKeys(['command-palette'], [':']);
  // over a popup only p and a do anything
  if (POP) return `<b>${pre}</b><span class="sp"></span>${POP.kind === 'term' ? `<span>${hk('p')}hide the popup</span>` : ''}<span>${hk('a')}send ${pre} to the popup</span><span>${hk('esc')}cancel</span>`;
  const mid = HINT.mode === 'bar' && !full ? `<span class="bgs">${hintBar()}</span>` : '<span class="sp"></span>';
  return `<b>${pre}</b>${mid}${full ? '' : `<span>${hk('?')}all keys</span>`}${pal.length ? `<span>${pal.map(hk).join('')}commands</span>` : ''}<span>${hk('a')}send ${pre} to the pane</span><span>${hk('esc')}cancel</span>`;
}

function hintShow(on) {
  clearTimeout(HINT.timer);
  const bar = $('prefix'), card = $('hintCard');
  bar.classList.toggle('on', on);
  card.className = 'hcard'; card.removeAttribute('style');
  if (!on) { HINT.all = false; return; }
  bar.innerHTML = hintStrip(HINT.all);
  const open = () => {
    const X = HINT.all || HINT.mode === 'card' ? null : prefixCtx();
    card.innerHTML = (X ? `<div class="hhead">${esc(keyShow(KEYS.prefixKey))} in ${esc(X.title)}${X.multi ? ` · ${X.panes} panes` : ''}${X.wins > 1 ? ` · window ${X.win} of ${X.wins}` : ''}</div>` : '')
      + `<div class="hcols">${hintGroups(X)}</div>`;
    card.className = 'hcard on'; hintPlace(card, !!X);
    if (!X) bar.innerHTML = hintStrip(true);
  };
  if (POP) return;
  if (HINT.all) open();
  else if (HINT.mode !== 'bar') HINT.timer = setTimeout(() => S.prefix && open(), HINT_DELAY);
}
// The full card centres on the panes; the pane card sits inside the focused pane, under its header, so it shows
// which pane x and z will act on. Both stop above the composer and scroll if they must.
function hintPlace(card, inPane) {
  const host = card.offsetParent.getBoundingClientRect(), L = curLayout();
  const slot = (inPane && L && document.querySelector(`.pane-slot[data-leaf="${L.focus}"]`)) || $('paneArea');
  const r = slot.getBoundingClientRect(), head = inPane && slot.querySelector('#mhead, .pane-head');
  const top = (head ? head.getBoundingClientRect().bottom : r.top) + 8 - host.top;
  card.style.top = `${top}px`;
  card.style.left = `${r.left - host.left + 12}px`;
  card.style.width = `${r.width - 24}px`;
  const c = $('cbox').getBoundingClientRect(), under = c.height && c.left < r.right && c.right > r.left;
  card.style.maxHeight = `${(under ? Math.min(c.top, r.bottom) : r.bottom) - host.top - top - 8}px`;
}
// ? keeps the prefix armed and opens every key
function hintAll() { HINT.all = true; hintShow(true); }

function renderHintToggle() {
  $('hintToggle').innerHTML = `<b>⌃F hints</b><div class="seg">${HINT_MODES.map(([m, t]) => `<button class="${m === HINT.mode ? 'on' : ''}" data-hm="${m}">${t}</button>`).join('')}</div>`;
}
$('hintToggle').addEventListener('mousedown', e => {
  e.stopPropagation(); e.preventDefault();
  const m = e.target.closest('[data-hm]')?.dataset.hm; if (!m) return;
  HINT.mode = m; HINT.all = false; localStorage.setItem('proto-hints', m); renderHintToggle();
  if (S.prefix) hintShow(true);
});
renderHintToggle();
