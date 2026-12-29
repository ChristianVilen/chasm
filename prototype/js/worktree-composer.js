// ---------- where a new session runs, chosen in its composer ----------
// A blank session's composer carries the agent tabs and, at its right, where the agent runs: the main checkout, an
// existing worktree, a new worktree or a pull request's branch. A new worktree adds no dialog: the chip turns into the
// branch field, with the base beside it, and the model names the branch from the prompt when you send. Send creates the
// worktree and the session opens at once on the setup card (name → create → copy files → hook → start the agent) with
// the prompt held. The one field also takes a worktree name, a branch name, #123 or a PR link.
const LOCDATA = {
  bases: { billing: ['main', 'release/2026-12', 'staging'], console: ['main', 'next'] },
  // branches that exist without a worktree, beside the names of the project's worktrees
  loose: { billing: ['feat/tax-ids', 'spike/ledger-v2', 'chore/sqlx-upgrade'] },
  prs: {
    billing: [
      { n: 491, t: 'Backfill tax ids for EU customers', b: 'feat/tax-id-backfill', by: 'mira' },
      { n: 490, t: 'Bump axum to 0.8', b: 'chore/axum-0-8', by: 'dependabot' },
      { n: 488, t: 'Show cents in invoice totals', b: 'fix/cents-display', by: 'you' },
      { n: 487, t: 'Prorate mid-cycle downgrades', b: 'fix/proration-downgrade', by: 'jlee', fork: 'jlee' },
      { n: 485, t: 'Retry webhooks with backoff', b: 'feat/webhook-retries', by: 'you', draft: true },
      { n: 482, t: 'Fix invoice rounding on 3-way splits', b: 'fix/invoice-rounding', by: 'you' },
      { n: 479, t: 'Export usage as CSV', b: 'feat/usage-export', by: 'you', draft: true },
    ],
  },
  anyPrs: [{ n: 1204, t: 'Fix chart tooltip overflow', b: 'fix/chart-tooltip-overflow', by: 'you' }, { n: 1201, t: 'Dark theme tokens', b: 'try/dark-theme-tokens', by: 'sam' }],
};
const locProj = s => projOf(wtOf(s));
const locRemote = p => p.id === 'blog' ? 'the project has no GitHub remote' : '';
// every branch can be a base: the project's usual ones first, then the branches of its worktrees and loose branches
const locBases = p => [...new Set([...(LOCDATA.bases[p.id] || ['main']), ...WORKTREES.filter(w => w.project === p.id && !w.main).map(w => w.name), ...(LOCDATA.loose[p.id] || [])])];
const locPrs = p => LOCDATA.prs[p.id] || LOCDATA.anyPrs;
const locPrWt = (p, n) => WORKTREES.find(w => w.project === p.id && !w.deleted && w.pr && w.pr.n === n);
const locMain = p => WORKTREES.find(w => w.project === p.id && w.main);
const locMine = p => WORKTREES.filter(w => w.project === p.id && !w.main && !w.deleted);
function locOf(s) { return s.loc || (s.loc = { mode: 'at', base: null, branch: '', auto: '', prev: null, edited: false, reuse: false, pr: null, open: false, view: 'main', q: '', i: 0, baseOpen: false, agentOpen: false }); }
const locUnsent = s => !!s && unsent(s) && !s.setup && !wtOf(s).deleted;
const locNew = s => { const l = locOf(s); return l.mode === 'new' || l.mode === 'pr'; };

// a branch name from the prompt: a type prefix from its first verb, then up to four words
function locSuggest(text) {
  const stop = new Set('a an the to of in on for and or with that this it is are be from into when so can you please'.split(' '));
  const words = text.toLowerCase().replace(/`[^`]*`/g, ' ').split(/[^a-z0-9]+/).filter(w => w && !stop.has(w));
  if (!words.length) return '';
  const kind = /^(fix|repair|resolve|crash|bug)/.test(words[0]) || /\b(fails?|broken|crash|bug)\b/.test(text.toLowerCase()) ? 'fix/' : /^(add|support|implement|build|create|introduce|export)/.test(words[0]) ? 'feat/' : '';
  const rest = /^(fix|add|implement|build|create|introduce)$/.test(words[0]) ? words.slice(1) : words;
  return kind + rest.slice(0, 4).join('-');
}
// A model names the branch only when you send, as the first setup step; nothing is called while typing. The prototype stands in for the
// model with canned names for a few prompts and the word heuristic otherwise.
function locLlm(text) {
  if (/retry.*jitter|jitter/i.test(text)) return 'fix/retry-burst-jitter';
  if (/csv/i.test(text)) return 'feat/csv-export';
  if (/round/i.test(text)) return 'fix/half-even-rounding';
  return locSuggest(text) || 'task';
}
const locBranch = s => { const l = locOf(s); return l.mode === 'pr' ? l.pr.b : l.edited ? l.branch : l.auto || ''; };
const locShown = s => { const l = locOf(s); return l.edited ? l.branch : l.auto; };
// what is wrong with the branch name, if anything: { why, fix } with the fixes the row offers
function locProblem(s) {
  const l = locOf(s), p = locProj(s); if (l.mode !== 'new') return null;
  const b = locBranch(s); if (!b) return null;
  if (/\s/.test(b) || /[~^:?*\[\\]/.test(b) || /\.\.|\/\/|^[-\/]|[\/.]$|\.lock$/.test(b)) return { why: `<code>${esc(b)}</code> isn't a valid branch name.` };
  const w = WORKTREES.find(x => x.project === p.id && !x.deleted && x.name === b && !x.main);
  if (w) return { why: `<code>${esc(b)}</code> already has a worktree.`, fix: [['Open it', 'open', w.id]] };
  if ((LOCDATA.loose[p.id] || []).includes(b) || WORKTREES.some(x => x.project === p.id && x.deleted && x.name === b)) return { why: `<code>${esc(b)}</code> exists as a branch with no worktree.`, fix: [['Use that branch', 'reuse']] };
  return null;
}
function locBase(s) { const l = locOf(s), p = locProj(s); return l.base || locBases(p)[0]; }

// ---- mutations ----
function locMode(s, mode) {
  const l = locOf(s), p = locProj(s);
  if (mode === 'new' && noGit(wtOf(s))) return toast('No worktrees here', npNoWt(wtOf(s)));
  if (mode === 'pr' && locRemote(p)) return toast('No pull requests to pick', locRemote(p));
  if (mode !== 'at' && l.mode === 'at') l.prev = s.wt;
  Object.assign(l, { mode, open: false, view: 'main', q: '', i: 0, baseOpen: false, agentOpen: false, reuse: false });
  if (mode === 'at') { s.wt = (l.prev && WORKTREES.some(w => w.id === l.prev && !w.deleted) ? l.prev : locMain(p).id); l.prev = null; }
  if (mode === 'pr') { l.pr = null; l.open = true; l.view = 'pr'; }
  renderList(); locRender();
  if (!l.open) $('input').focus();
}
// ⌘N, the palette's New worktree and the prefix's `a n`: the composer's location flips, nothing opens over it
function newWorktreeDraft() {
  let s = current();
  if (!locUnsent(s)) { const w = s && !wtOf(s).deleted ? wtOf(s) : null; newAdhoc(w ? locMain(projOf(w)).id : undefined); s = current(); }
  const l = locOf(s);
  if (l.mode === 'new' || l.mode === 'pr') return locMode(s, 'at'); // ⌘N again goes back
  locMode(s, 'new');
}
function locOpen(view) { const s = current(), l = locOf(s); Object.assign(l, { open: true, view: view || 'main', q: '', i: 0, baseOpen: false, agentOpen: false }); locRender(); const q = $('lpq'); if (q) q.focus(); }
function locClose(refocus = true) { const s = current(); if (!s || !s.loc || !(s.loc.open || s.loc.baseOpen || s.loc.agentOpen)) return false; Object.assign(s.loc, { open: false, baseOpen: false, agentOpen: false, view: 'main', q: '' }); locRender(); if (refocus) $('input').focus(); return true; }

// ---- the popover's rows ----
function locRows(s) {
  const l = locOf(s), p = locProj(s), q = l.q.trim(), rows = [], f = t => !q || fz(t, q);
  if (l.view === 'pr') {
    if (p.prErr) return [{ err: p.prErr }];
    const n = (q.match(/(?:pull\/|^#?)(\d+)\/?$/) || [])[1];
    locPrs(p).filter(x => !q || fz(`${x.n} ${x.t} ${x.b} ${x.by}`, q) || String(x.n) === n).forEach(x => rows.push({ pr: x }));
    if (!rows.length) rows.push({ none: q ? `No open pull request matches “${q}”` : 'No open pull requests' });
    return rows;
  }
  if (l.view === 'base') {
    const bs = locBases(p); bs.filter(f).forEach(b => rows.push({ base: b })); if (!rows.length) rows.push({ none: 'No branch matches' }); return rows;
  }
  const main = locMain(p), smart = !!q;
  const mine = locMine(p).filter(w => f(w.name)), here = f(`main checkout ${main.name}`) || f(p.name);
  const hits = [...(here ? [{ at: main }] : []), ...mine.map(w => ({ at: w }))];
  if (!q) { rows.push({ at: main }, { newWt: true }, { fromPr: true }); if (mine.length) rows.push({ head: 'Worktrees' }); mine.forEach(w => rows.push({ at: w })); return rows; }
  // with something typed, what it finds comes first so ↵ opens it; making a branch or a PR comes after
  const act = [];
  {
    const num = (q.match(/(?:pull\/|^#)(\d+)\/?$/) || q.match(/^(\d+)$/) || [])[1], pr = num && locPrs(p).find(x => String(x.n) === num);
    if (num) act.push(locRemote(p) ? { none: locRemote(p) } : pr ? { pr } : { none: `No open pull request #${num}` });
    else act.push({ create: q.includes(' ') ? locSuggest(q) || q : q, raw: q });
  }
  const exact = hits.some(r => r.at.name === q);
  if (exact) act.length = 0; // an existing name needs no way to make one
  rows.push(...(exact || hits.length && !act.some(r => r.create) ? hits : []));
  if (!(exact || hits.length && !act.some(r => r.create))) rows.push(...act, ...hits);
  else rows.push(...act);
  return rows;
}
const locSelectable = r => !r.head && !r.err && !r.none;
function locPick(s, r) {
  const l = locOf(s), p = locProj(s);
  if (r.at) { s.wt = r.at.id; Object.assign(l, { prev: null, mode: 'at', open: false, q: '' }); renderList(); locRender(); return $('input').focus(); }
  if (r.newWt) return locMode(s, 'new');
  if (r.fromPr) return locMode(s, 'pr');
  if (r.create) { Object.assign(l, { mode: 'new', branch: r.create, edited: true, open: false, q: '', reuse: false }); locRender(); return $('input').focus(); }
  if (r.base) { Object.assign(l, { base: r.base, baseOpen: false, open: false, view: 'main', q: '' }); locRender(); return $('input').focus(); }
  if (r.pr) {
    const w = locPrWt(p, r.pr.n);
    if (w) { s.wt = w.id; Object.assign(l, { mode: 'at', open: false, q: '' }); renderList(); locRender(); toast(`#${r.pr.n} already has a worktree`, `Opened ${w.name} instead`); return $('input').focus(); }
    Object.assign(l, { mode: 'pr', pr: r.pr, open: false, q: '' }); locRender(); return $('input').focus();
  }
}
function locRowHtml(r, on) {
  const h = locRowHtml1(r, on);
  return on && !/<kbd>/.test(h) ? h.replace(/<\/button>$/, '<span class="sp"></span><kbd>↵</kbd></button>') : h;
}
function locRowHtml1(r, on) {
  if (r.head) return `<div class="lph">${r.head}</div>`;
  if (r.err) return `<div class="lpe">${mi(MI.info, 13)}<span>${esc(r.err)}</span></div>`;
  if (r.none) return `<div class="lpe n">${esc(r.none)}</div>`;
  const cls = `lpr ${on ? 'hi' : ''}`;
  if (r.at) { const cur = current().wt === r.at.id && locOf(current()).mode === 'at'; return `<button role="option" aria-selected="${!!on}" class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.branch, 13)}<span class="mono">${esc(r.at.name)}</span>${r.at.main ? '<span class="d">main checkout</span>' : ''}${r.at.pr ? `<span class="d">#${r.at.pr.n}</span>` : ''}<span class="sp"></span>${cur ? mi(MI.check, 12) : ''}</button>`; }
  if (r.newWt) return `<button role="option" aria-selected="${!!on}" class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.plus, 13)}<span>New worktree</span><span class="d">named from your prompt</span><span class="sp"></span><kbd>⌘N</kbd></button>`;
  if (r.fromPr) { const why = locRemote(locProj(current())); return `<button role="option" aria-selected="${!!on}" class="${cls} ${why ? 'off' : ''}" data-lc="pick" data-r="${r.k}">${mi(MI.pr, 13)}<span>From pull request…</span>${why ? `<span class="d">${esc(why)}</span>` : '<span class="d">a branch of a PR, forks too</span>'}</button>`; }
  if (r.create) return `<button role="option" aria-selected="${!!on}" class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.plus, 13)}<span>New worktree</span><span class="mono acc">${esc(r.create)}</span></button>`;
  if (r.base) return `<button role="option" aria-selected="${!!on}" class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.branch, 13)}<span class="mono">${esc(r.base)}</span>${r.base === locBase(current()) ? `<span class="sp"></span>${mi(MI.check, 12)}` : ''}</button>`;
  if (r.pr) { const x = r.pr, w = locPrWt(locProj(current()), x.n); return `<button role="option" aria-selected="${!!on}" class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.pr, 13)}<span class="n">#${x.n}</span><span class="t">${esc(x.t)}</span><span class="sp"></span>${x.draft ? '<span class="d">draft</span>' : ''}${x.fork ? `<span class="d">fork · ${esc(x.fork)}</span>` : ''}${w ? '<span class="d o">has a worktree · opens it</span>' : `<span class="d mono">${esc(x.b)}</span>`}</button>`; }
  return '';
}
let LROWS = [];
function locPopHtml(s) {
  const l = locOf(s), p = locProj(s);
  LROWS = locRows(s); LROWS.forEach((r, k) => r.k = k);
  const sel = LROWS.filter(locSelectable); l.i = Math.max(0, Math.min(l.i, sel.length - 1));
  const ph = l.view === 'pr' ? 'Filter, or paste a number or URL' : l.view === 'base' ? 'Filter branches' : 'Find a worktree, or type a branch name, #123 or a PR link';
  const title = l.view === 'pr' ? `<div class="lpt"><button class="ib" data-lc="back" title="Back">${mi(MI.chev, 11, 'bk')}</button>Pull requests in <b>${esc(p.name)}</b></div>` : l.view === 'base' ? '<div class="lpt">Start from</div>' : '';
  const foot = l.view === 'main' ? `<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>use</span><span class="kh"><kbd>⌘N</kbd>new worktree</span><span class="kh end"><kbd>esc</kbd>close</span>` : `<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>use</span><span class="kh end"><kbd>esc</kbd>back</span>`;
  return `<div class="lpop">${title}<div class="lpi">${mi(MI.search, 13)}<input id="lpq" aria-label="Filter" autocomplete="off" spellcheck="false" placeholder="${ph}" value="${esc(l.q)}"></div>
    <div class="lpl" role="listbox" aria-label="Where the agent runs">${LROWS.map(r => locRowHtml(r, locSelectable(r) && sel.indexOf(r) === l.i)).join('')}</div><div class="lpf">${foot}</div></div>`;
}

// ---- the trigger and the strip under it ----
const locLabel = s => { const l = locOf(s), p = locProj(s), w = wtOf(s); return l.mode === 'new' ? `${p.name}<i>›</i><span class="acc">new worktree</span>` : l.mode === 'pr' ? `${p.name}<i>›</i><span class="acc">PR${l.pr ? ' #' + l.pr.n : ''}</span>` : `${p.name}<i>›</i><span class="mono">${esc(w.name)}</span>${w.main ? '<span class="d">· main checkout</span>' : '<span class="d">· worktree</span>'}`; };
function locChipHtml(s) {
  const l = locOf(s), w = wtOf(s), ic = noGit(w) ? MI.folder : l.mode === 'pr' ? MI.pr : l.mode === 'new' ? MI.plus : MI.branch;
  if ((l.mode === 'new' || l.mode === 'pr') && !l.open) return locSmartHtml(s);
  return `<button class="lchip ${l.open ? 'on' : ''}" data-lc="toggle" aria-haspopup="listbox" aria-expanded="${!!l.open}" title="Where the agent runs (⌥L)">${mi(ic, 13)}<span class="lt">${locLabel(s)}</span>${mi(MI.down, 10)}</button>`;
}
// C: the chip turns into the branch field itself, so a new worktree takes one line
function locSmartHtml(s) {
  const l = locOf(s), p = locProj(s), pb = locProblem(s), base = locBase(s);
  const pre = `<button class="lpre" data-lc="toggle" aria-haspopup="listbox" aria-expanded="false" title="Change where it runs (⌥L)">${mi(l.mode === 'pr' ? MI.pr : MI.plus, 13)}<span class="lt">${esc(p.name)}<i>›</i></span></button>`;
  if (l.mode === 'pr') {
    const x = l.pr;
    return `<span class="lchip nw smart">${pre}${x ? `<span class="n acc">#${x.n}</span><span class="t">${esc(x.t)}</span><span class="d mono">${esc(x.b)}</span>${x.fork ? `<span class="d">fork · ${esc(x.fork)}</span>` : ''}<button class="lbase" data-lc="chpr">Change</button>` : '<button class="lbase" data-lc="chpr">Choose a pull request…</button>'}</span>`;
  }
  const w = locShown(s);
  const bm = `<span class="lbwrap"><button class="lbase" data-lc="base" aria-haspopup="listbox" aria-expanded="${!!l.baseOpen}" title="Start from another branch (⌥B)">from <span class="mono">${esc(base)}</span></button>${l.baseOpen ? locBasePop(s) : ''}</span>`;
  return `<span class="lchip nw smart ${pb ? 'bad' : ''}">${pre}<input id="lbr" class="mono" aria-label="Branch name" autocomplete="off" spellcheck="false" value="${esc(w)}" placeholder="named on send" size="${locSize(w)}">${l.reuse ? '<span class="d">existing branch, checked out as it is</span>' : bm}</span>`;
}
const locSize = w => Math.max(w ? 16 : 12, Math.min(40, w.length + 2));
// only on the main checkout while not choosing: with a new worktree or non-main worktree no hint is shown
function locHintHtml(s) {
  const l = locOf(s), w = wtOf(s);
  if (l.mode !== 'at' || l.open || !w.main) return '';
  return `The agent works in the main checkout. <kbd>⌘N</kbd> starts in a new worktree instead.`;
}
function hPopHtml(s, list) {
  const l = locOf(s), p = locProj(s), def = defHarness(wtOf(s)), q = (l.agentQ || '').trim();
  const filtered = list.filter(k => !q || fz(`${hname(k)} ${k}`, q));
  const rows = filtered.length ? filtered.map((k, idx) => {
    const ready = harnOk(k), on = k === s.harness;
    const sub = !ready ? harnWhy(k) : k === def ? (p.lastHarness === k ? `last used in ${p.name}` : 'the default') : '';
    return `<button role="option" aria-selected="${on}" class="hrow ${on ? 'on' : ''} ${ready ? '' : 'off'} ${idx === (l.agentI || 0) ? 'kb' : ''}" ${ready ? `data-lc="agentPick" data-h="${k}"` : 'disabled'}>`
      + `<span class="hmk">${hbHtml(k)}</span>`
      + `<span class="hbd"><span class="hnm">${esc(hname(k))}</span>${sub ? `<span class="hsub">${esc(sub)}</span>` : ''}</span>`
      + `${on ? `<span class="hck">${mi(MI.check, 12)}</span>` : ''}</button>`;
  }).join('') : '<div class="mfilter-empty">No agents match</div>';
  return `<div id="agent-menu" class="hpop" role="listbox" aria-label="Choose the agent"><div class="mfilter">${mi(MI.search, 12)}<input id="agentQ" class="mfilter-in" type="text" placeholder="Filter agents" autocomplete="off" spellcheck="false" value="${esc(l.agentQ || '')}"></div><div class="hpop-list">${rows}</div></div>`;
}
function hChipHtml(s) {
  const l = locOf(s), list = availHarnesses(s.harness), off = !harnOk(s.harness);
  if (list.length <= 1) {
    return `<div class="hwrap"><span id="blank-harness" class="hchip static${off ? ' off' : ''}">${hbHtml(s.harness)}<span>${esc(hname(s.harness))}</span></span></div>`;
  }
  return `<div class="hwrap"><button id="blank-harness" class="hchip${off ? ' off' : ''}${l.agentOpen ? ' on' : ''}" data-lc="agentToggle" aria-haspopup="listbox" aria-expanded="${!!l.agentOpen}" title="Choose the agent. ⇧⇥ steps to the next.">${hbHtml(s.harness)}<span>${esc(hname(s.harness))}</span>${mi(MI.down, 10)}</button>${l.agentOpen ? hPopHtml(s, list) : ''}</div>`;
}
let LOCSEEN = null;
function locRender() {
  const s = current(), h = $('chead'); if (!h) return;
  const on = locUnsent(s);
  const hint = on ? locHintHtml(s) : ''; $('chint').innerHTML = hint; $('chint').style.display = hint ? '' : 'none';
  h.style.display = $('lstrip').style.display = on ? '' : 'none';
  if (!on) { h.innerHTML = $('lstrip').innerHTML = ''; return; }
  if (LOCSEEN !== s.id) { LOCSEEN = s.id; if (s.loc) Object.assign(s.loc, { open: false, baseOpen: false, agentOpen: false, view: 'main', q: '' }); }
  const l = locOf(s), keep = document.activeElement && document.activeElement.id === 'lbr' ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null;
  h.innerHTML = `${hChipHtml(s)}<span class="sp"></span><div class="lwrap">${locChipHtml(s)}${l.open ? locPopHtml(s) : ''}</div>`;
  $('lstrip').innerHTML = locErrHtml(s);
  const q = $('lpq'); if ((l.open || l.baseOpen) && q && document.activeElement !== q) q.focus();
  const b = $('lbr'); if (keep && b) { b.focus(); b.setSelectionRange(...keep); }
  $('cact').querySelector('.sendb') && $('cact').querySelector('.sendb').classList.toggle('pri', !!$('input').value.trim() && !locBlocked(s));
}
const locBasePop = s => locPopHtml(s).replace('class="lpop', 'class="lpop base');
function locBlocked(s) { const l = locOf(s); return l.mode === 'pr' ? !l.pr : l.mode === 'new' ? !!locProblem(s) : false; }
function locErrHtml(s) {
  const l = locOf(s), pb = locProblem(s), e = l.err;
  if (pb) return `<div class="lerr" role="status">${mi(MI.info, 13)}<span>${pb.why}</span>${(pb.fix || []).map(([t, k, id]) => `<button class="link" data-lc="fix" data-k="${k}" data-id="${id || ''}">${t}</button>`).join('')}<button class="link" data-lc="rename">Choose another name</button></div>`;
  return e ? `<div class="lerr" role="status">${mi(MI.info, 13)}<span>${e}</span></div>` : '';
}

// ---- send ----
function locStart(s, text) {
  const l = locOf(s), p = locProj(s);
  if (l.mode === 'pr' && !l.pr) { locOpen('pr'); return; }
  if (locBlocked(s)) { locRender(); const b = $('lbr'); if (b) { b.focus(); b.select(); } return; }
  const named = l.mode === 'new' && !locBranch(s); let br = locBranch(s); const base = locBase(s);
  if (named) { br = locLlm(text); const taken = n => WORKTREES.some(x => x.project === p.id && !x.deleted && x.name === n) || (LOCDATA.loose[p.id] || []).includes(n); for (let k = 2; taken(br); k++) br = locLlm(text).replace(/-\d+$/, '') + '-' + k; }
  const w = { id: 'n' + Date.now(), project: p.id, name: br };
  if (l.mode === 'pr') w.pr = { n: l.pr.n, state: l.pr.draft ? 'draft' : 'open', checks: 'pending' };
  WORKTREES.push(w);
  const o = { mode: l.mode, br, base, pr: l.pr, reuse: l.reuse, named };
  s.wt = w.id; s.draft = false; s.title = text.slice(0, 60); s.loc = null; p.temp = false;
  s.queue.push({ user: text }); startSetup(s, o);
  S.paste = null; $('input').value = ''; S.drafts[s.id] = ''; document.body.classList.remove('composing', 'cmdheld');
  render();
}

// ---- events ----
document.addEventListener('click', e => {
  const t = e.target.closest('[data-lc]'), s = current();
  if (!t) {
    if (s && s.loc) {
      if ((s.loc.open || s.loc.baseOpen) && !e.target.closest('.lpop')) locClose(false);
      if (s.loc.agentOpen && !e.target.closest('.hwrap')) { s.loc.agentOpen = false; locRender(); }
    }
    return;
  }
  e.stopPropagation();
  const d = t.dataset.lc;
  if (d === 'demo') return locDemo(t.dataset.k);
  const l = locOf(s);
  if (d === 'agentToggle') { const on = !l.agentOpen; Object.assign(l, { agentOpen: on, agentQ: '', agentI: 0, open: false, baseOpen: false }); locRender(); if (on) $('agentQ')?.focus(); return; }
  if (d === 'agentPick') { const h = t.dataset.h; if (!harnOk(h)) return toast(`${hname(h)} is unavailable`, harnTip(h)); l.agentOpen = false; setDraftHarness(s, h); return $('input').focus(); }
  if (d === 'toggle') return l.open ? locClose() : locOpen();
  if (d === 'back') { Object.assign(l, { view: 'main', q: '', i: 0 }); return locRender(), $('lpq').focus(); }
  if (d === 'pick') return locPick(s, LROWS[+t.dataset.r]);
  if (d === 'seg') { const k = t.dataset.k; if (k === 'at') return locMode(s, 'at'); if (k === 'wt') return l.open && l.view === 'main' ? locClose() : locOpen(); return locMode(s, k === l.mode ? 'at' : k); }
  if (d === 'base') { const on = !l.baseOpen; Object.assign(l, { baseOpen: on, open: false, agentOpen: false, view: on ? 'base' : 'main', q: '', i: 0 }); return locRender(); }
  if (d === 'chpr') return locOpen('pr');
  if (d === 'auto') { Object.assign(l, { edited: false, branch: '', auto: '', reuse: false, err: null }); return locRender(); }
  if (d === 'rename') { l.reuse = false; l.edited = true; l.branch = locBranch(s); locRender(); const b = $('lbr'); if (b) { b.focus(); b.select(); } return; }
  if (d === 'fix') {
    if (t.dataset.k === 'reuse') { l.reuse = true; return locRender(); }
    if (t.dataset.k === 'open') { s.wt = t.dataset.id; Object.assign(l, { mode: 'at' }); renderList(); locRender(); return $('input').focus(); }
  }
}, true);
document.addEventListener('input', e => {
  const s = current(); if (!s || !s.loc) return;
  if (e.target.id === 'agentQ') {
    s.loc.agentQ = e.target.value; s.loc.agentI = 0;
    const list = $('agent-menu')?.querySelector('.hpop-list');
    const tmp = document.createElement('div');
    tmp.innerHTML = hPopHtml(s, availHarnesses(s.harness));
    if (list) list.innerHTML = tmp.querySelector('.hpop-list').innerHTML;
    return;
  }
  if (e.target.id === 'lpq') { s.loc.q = e.target.value; s.loc.i = 0; const l = $('chead').querySelector('.lpl'), f = $('chead').querySelector('.lpop'); const h = locPopHtml(s); const tmp = document.createElement('div'); tmp.innerHTML = h; if (l) l.innerHTML = tmp.querySelector('.lpl').innerHTML; return; }
  if (e.target.id === 'lbr') { const v = e.target.value; Object.assign(s.loc, { edited: !!v.trim(), branch: v, reuse: false, err: null }); return locSoft(s, e.target); } // an emptied field is named when you send
  if (e.target.id === 'input' && s.loc.mode === 'new') { $('chint').innerHTML = locHintHtml(s) }
});
// typing in the branch field updates what depends on it in place: the field keeps its caret and the chip isn't rebuilt
function locSoft(s, input) {
  input.size = locSize(input.value);
  const pb = locProblem(s), chip = input.closest('.lchip');
  if (chip) chip.classList.toggle('bad', !!pb);
  $('lstrip').innerHTML = locErrHtml(s);
  const sb = $('cact').querySelector('.sendb'); if (sb) sb.classList.toggle('pri', !!$('input').value.trim() && !locBlocked(s));
}
// keys that belong to the location control win over the global ones while it has focus
document.addEventListener('keydown', e => {
  const s = current(), mod = e.metaKey || e.ctrlKey;
  if (!locUnsent(s)) return;
  const l = locOf(s), id = e.target.id;
  if (e.altKey && e.code === 'KeyB' && l.mode === 'new' && !l.reuse) { e.preventDefault(); e.stopPropagation(); return l.baseOpen ? locClose() : (Object.assign(l, { baseOpen: true, open: false, view: 'base', q: '', i: 0 }), locRender()); }
  if (e.altKey && e.code === 'KeyL') { e.preventDefault(); e.stopPropagation(); return l.open ? locClose() : locOpen(); }
  if (id === 'agentQ') {
    const btns = [...($('agent-menu')?.querySelectorAll('.hrow:not(:disabled)') || [])];
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault(); e.stopPropagation();
      if (!btns.length) return;
      l.agentI = ((l.agentI || 0) + (e.key === 'ArrowDown' ? 1 : -1) + btns.length) % btns.length;
      btns.forEach((b, k) => b.classList.toggle('kb', k === l.agentI));
      return;
    }
    if (e.key === 'Enter' && btns.length) { e.preventDefault(); e.stopPropagation(); return (btns[l.agentI || 0] || btns[0]).click(); }
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return locClose(); }
    return;
  }
  if (id === 'lpq') {
    const sel = LROWS.filter(locSelectable);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); e.stopPropagation(); l.i = (l.i + (e.key === 'ArrowDown' ? 1 : -1) + sel.length) % Math.max(1, sel.length); return locRender(); }
    if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return sel[l.i] && locPick(s, sel[l.i]); }
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); if (l.view !== 'main' && l.open) { Object.assign(l, { view: 'main', q: '', i: 0 }); return locRender(); } return locClose(); }
    if (mod && e.key === 'n') { e.preventDefault(); e.stopPropagation(); l.open = false; return locMode(s, 'new'); }
    return;
  }
  if (id === 'lbr') {
    if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return $('input').focus(); }
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return $('input').focus(); }
    if (mod && e.key === 'n') return; // falls through to the global ⌘N
    e.stopPropagation(); return;
  }
  if (e.key === 'Escape' && (l.open || l.baseOpen || l.agentOpen)) { e.preventDefault(); e.stopPropagation(); return locClose(); }
}, true);

// ---- the Prototype bar: layouts and the situations worth clicking through ----
function locDemo(k) {
  if (k === 'setupfail') { S.setupFail = !S.setupFail; return renderMain(); }
  // each situation starts from a blank session in the project that shows it
  const pid = k === 'noremote' ? 'blog' : k === 'infra' ? 'infra' : 'billing', pr = PROJECTS.find(x => x.id === pid);
  if (S.profile !== pr.profile) setProfile(pr.profile);
  let s = current();
  if (!locUnsent(s) || wtOf(s).project !== pid) { newAdhoc(locMain(pr).id); s = current(); }
  s.loc = null; const lo = locOf(s); $('input').value = ''; S.drafts[s.id] = '';
  if (k === 'exists') { Object.assign(lo, { mode: 'new', edited: true, branch: 'fix/invoice-rounding' }); $('input').value = 'Round invoice totals half-even'; }
  if (k === 'loose') { Object.assign(lo, { mode: 'new', edited: true, branch: 'feat/tax-ids' }); $('input').value = 'Pick the tax id work back up'; }
  if (k === 'prompt') { lo.mode = 'new'; $('input').value = "Fix the retry jitter so a burst of failures doesn't hit Stripe at the same instant"; }
  if (k === 'pr') Object.assign(lo, { mode: 'pr', open: true, view: 'pr' });
  if (k === 'infra') Object.assign(lo, { mode: 'pr', open: true, view: 'pr' });
  if (k === 'noremote') Object.assign(lo, { mode: 'new' });
  renderList(); renderMain(); if (!lo.open) $('input').focus();
}
const locBar = s => `<div class="lbar"><span class="lbt">Prototype</span><span class="lbg">Try${[['prompt', 'New worktree'], ['pr', 'From PR'], ['exists', 'Branch has a worktree'], ['loose', 'Branch exists'], ['noremote', 'No remote'], ['infra', 'PR list fails'], ['setupfail', S.setupFail ? 'Setup fails ✓' : 'Setup fails']].map(([k, n]) => `<button data-lc="demo" data-k="${k}">${n}</button>`).join('')}</span></div>`;
