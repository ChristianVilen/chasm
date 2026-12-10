// ---------- where a new session runs, chosen in its composer ----------
// A blank session's composer carries the agent tabs and, at its right, where the agent runs: the main checkout, an
// existing worktree, a new worktree or a pull request's branch. Choosing a new one adds no dialog: the branch name
// (suggested from the prompt) and the base branch sit in the composer and are edited there. Send creates the worktree
// and the session opens at once on the setup card (create → copy files → hook → start the agent) with the prompt held.
// Three layouts of the same control (`?loc=a|b|c`, or the Prototype bar): A chip + menu, B segments, C one smart field.
const LOCV = { v: (new URLSearchParams(location.search).get('loc') || 'a').slice(0, 1) };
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
const locBases = p => LOCDATA.bases[p.id] || ['main'];
const locPrs = p => LOCDATA.prs[p.id] || LOCDATA.anyPrs;
const locPrWt = (p, n) => WORKTREES.find(w => w.project === p.id && !w.deleted && w.pr && w.pr.n === n);
const locMain = p => WORKTREES.find(w => w.project === p.id && w.main);
const locMine = p => WORKTREES.filter(w => w.project === p.id && !w.main && !w.deleted);
function locOf(s) { return s.loc || (s.loc = { mode: 'at', base: null, branch: '', auto: '', naming: false, edited: false, reuse: false, pr: null, open: false, view: 'main', q: '', i: 0, baseOpen: false }); }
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
// The name comes from a model, a moment after typing stops: the last name stays (dimmed) while the next one is made.
// The prototype stands in for the model with canned names for a few prompts and the word heuristic otherwise.
function locLlm(text) {
  if (/retry.*jitter|jitter/i.test(text)) return 'fix/retry-burst-jitter';
  if (/csv/i.test(text)) return 'feat/csv-export';
  if (/round/i.test(text)) return 'fix/half-even-rounding';
  return locSuggest(text);
}
function locNameSoon(s, now) {
  const l = locOf(s); clearTimeout(l.nt);
  const text = $('input').value.trim();
  if (!text || l.edited || l.mode !== 'new') { l.naming = false; if (!text) l.auto = ''; return; }
  const done = () => { l.naming = false; l.auto = locLlm($('input').value.trim()); if (current() === s && locUnsent(s)) locRender(); };
  l.naming = true; if (now) return done();
  l.nt = setTimeout(done, 900);
}
// what Send would use: the model's name, or the heuristic's if Send comes before it
const locBranch = s => { const l = locOf(s); return l.mode === 'pr' ? l.pr.b : l.edited ? l.branch : l.auto || ($('input').value.trim() ? locSuggest($('input').value) : ''); };
const locShown = s => { const l = locOf(s); return l.edited ? l.branch : l.auto; };
// what is wrong with the branch name, if anything: { why, fix } with the fixes the row offers
function locProblem(s) {
  const l = locOf(s), p = locProj(s); if (l.mode !== 'new') return null;
  const b = locBranch(s); if (!b) return null;
  if (/\s/.test(b) || /[~^:?*\[\\]/.test(b) || /\.\.|\/\/|^[-\/]|[\/.]$|\.lock$/.test(b)) return { why: `<code>${esc(b)}</code> isn't a valid branch name. Spaces and <code>~ ^ : ? * [ \\</code> can't be used.` };
  const w = WORKTREES.find(x => x.project === p.id && !x.deleted && x.name === b && !x.main);
  if (w) return { why: `<code>${esc(b)}</code> already has a worktree.`, fix: [['Open it', 'open', w.id]] };
  if ((LOCDATA.loose[p.id] || []).includes(b) || WORKTREES.some(x => x.project === p.id && x.deleted && x.name === b)) return { why: `<code>${esc(b)}</code> exists as a branch with no worktree.`, fix: [['Use that branch', 'reuse']] };
  return null;
}
function locBase(s) { const l = locOf(s), p = locProj(s); return l.base || locBases(p)[0]; }

// ---- mutations ----
function locSet(s, patch) { Object.assign(locOf(s), patch); locRender(); }
function locMode(s, mode) {
  const l = locOf(s), p = locProj(s);
  if (mode === 'new' && noGit(wtOf(s))) return toast('No worktrees here', npNoWt(wtOf(s)));
  if (mode === 'pr' && locRemote(p)) return toast('No pull requests to pick', locRemote(p));
  Object.assign(l, { mode, open: false, view: 'main', q: '', i: 0, baseOpen: false, reuse: false });
  if (mode === 'at') s.wt = locMain(p).id;
  if (mode === 'pr') { l.pr = null; l.open = true; l.view = 'pr'; }
  renderList(); if (mode === 'new') locNameSoon(s, true); locRender();
  if (mode === 'new' && LOCV.v === 'c') return;
  if (!l.open) $('input').focus();
}
// ⌘N, the palette's New worktree and the prefix's `a n`: the composer's location flips, nothing opens over it
function newWorktreeDraft() {
  let s = current();
  if (!locUnsent(s)) { const w = s && !wtOf(s).deleted ? wtOf(s) : null; newAdhoc(w ? locMain(projOf(w)).id : undefined); s = current(); }
  const l = locOf(s);
  if (l.mode === 'new' || l.mode === 'pr') return locMode(s, 'at'); // ⌘N again goes back
  locMode(s, 'new');
  if (LOCV.v === 'c') locOpen('new');
}
function locOpen(view) { const s = current(), l = locOf(s); Object.assign(l, { open: true, view: view || 'main', q: '', i: 0, baseOpen: false }); locRender(); const q = $('lpq'); if (q) q.focus(); }
function locClose(refocus = true) { const s = current(); if (!s || !s.loc || !(s.loc.open || s.loc.baseOpen)) return false; Object.assign(s.loc, { open: false, baseOpen: false, view: 'main', q: '' }); locRender(); if (refocus) $('input').focus(); return true; }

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
  const main = locMain(p), smart = LOCV.v === 'c' && q;
  if (smart) { // C: what you type is a name, a PR number or a branch
    const num = (q.match(/(?:pull\/|^#)(\d+)\/?$/) || q.match(/^(\d+)$/) || [])[1], pr = num && locPrs(p).find(x => String(x.n) === num);
    if (num) rows.push(pr ? { pr } : { none: `No open pull request #${num}` });
    else rows.push({ create: q.includes(' ') ? locSuggest(q) || q : q, raw: q });
  }
  if (f(`main checkout ${main.name}`) || f(p.name)) rows.push({ at: main });
  if (!smart) rows.push({ newWt: true });
  if (!smart) rows.push({ fromPr: true });
  const mine = locMine(p).filter(w => f(w.name));
  if (mine.length) rows.push({ head: 'Worktrees' }); mine.forEach(w => rows.push({ at: w }));
  return rows;
}
const locSelectable = r => !r.head && !r.err && !r.none;
function locPick(s, r) {
  const l = locOf(s), p = locProj(s);
  if (r.at) { s.wt = r.at.id; Object.assign(l, { mode: 'at', open: false, q: '' }); renderList(); locRender(); return $('input').focus(); }
  if (r.newWt) return locMode(s, 'new');
  if (r.fromPr) return locMode(s, 'pr');
  if (r.create) { Object.assign(l, { mode: 'new', branch: r.create, edited: true, open: false, q: '', reuse: false }); locRender(); const b = $('lbr'); return b ? b.focus() : $('input').focus(); }
  if (r.base) { Object.assign(l, { base: r.base, baseOpen: false, open: false, view: 'main', q: '' }); locRender(); return $('input').focus(); }
  if (r.pr) {
    const w = locPrWt(p, r.pr.n);
    if (w) { s.wt = w.id; Object.assign(l, { mode: 'at', open: false, q: '' }); renderList(); locRender(); toast(`#${r.pr.n} already has a worktree`, `Opened ${w.name} instead`); return $('input').focus(); }
    Object.assign(l, { mode: 'pr', pr: r.pr, open: false, q: '' }); locRender(); return $('input').focus();
  }
}
function locRowHtml(r, on) {
  if (r.head) return `<div class="lph">${r.head}</div>`;
  if (r.err) return `<div class="lpe">${mi(MI.info, 13)}<span>${esc(r.err)}</span></div>`;
  if (r.none) return `<div class="lpe n">${esc(r.none)}</div>`;
  const cls = `lpr ${on ? 'hi' : ''}`;
  if (r.at) { const cur = current().wt === r.at.id && locOf(current()).mode === 'at'; return `<button class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.branch, 13)}<span class="mono">${esc(r.at.name)}</span>${r.at.main ? '<span class="d">main checkout</span>' : ''}${r.at.pr ? `<span class="d">#${r.at.pr.n}</span>` : ''}<span class="sp"></span>${cur ? mi(MI.check, 12) : ''}</button>`; }
  if (r.newWt) return `<button class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.plus, 13)}<span>New worktree</span><span class="d">branch named from your prompt</span><span class="sp"></span><kbd>⌘N</kbd></button>`;
  if (r.fromPr) { const why = locRemote(locProj(current())); return `<button class="${cls} ${why ? 'off' : ''}" data-lc="pick" data-r="${r.k}">${mi(MI.pr, 13)}<span>From pull request…</span>${why ? `<span class="d">${esc(why)}</span>` : '<span class="d">a PR’s branch, forks too</span>'}</button>`; }
  if (r.create) return `<button class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.plus, 13)}<span>New worktree</span><span class="mono acc">${esc(r.create)}</span><span class="sp"></span><kbd>↵</kbd></button>`;
  if (r.base) return `<button class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.branch, 13)}<span class="mono">${esc(r.base)}</span>${r.base === locBase(current()) ? `<span class="sp"></span>${mi(MI.check, 12)}` : ''}</button>`;
  if (r.pr) { const x = r.pr, w = locPrWt(locProj(current()), x.n); return `<button class="${cls}" data-lc="pick" data-r="${r.k}">${mi(MI.pr, 13)}<span class="n">#${x.n}</span><span class="t">${esc(x.t)}</span><span class="sp"></span>${x.draft ? '<span class="d">draft</span>' : ''}${x.fork ? `<span class="d">fork · ${esc(x.fork)}</span>` : ''}${w ? '<span class="d o">has a worktree · opens it</span>' : `<span class="d mono">${esc(x.b)}</span>`}</button>`; }
  return '';
}
let LROWS = [];
function locPopHtml(s) {
  const l = locOf(s), p = locProj(s);
  LROWS = locRows(s); LROWS.forEach((r, k) => r.k = k);
  const sel = LROWS.filter(locSelectable); l.i = Math.max(0, Math.min(l.i, sel.length - 1));
  const ph = l.view === 'pr' ? 'Filter, or paste a number or URL' : l.view === 'base' ? 'Filter branches' : LOCV.v === 'c' ? 'Find a worktree, or type a branch name, #123 or a PR link' : 'Filter worktrees';
  const title = l.view === 'pr' ? `<div class="lpt"><button class="ib" data-lc="back" title="Back">${mi(MI.chev, 11, 'bk')}</button>Pull requests in <b>${esc(p.name)}</b></div>` : l.view === 'base' ? `<div class="lpt"><button class="ib" data-lc="back" title="Back">${mi(MI.chev, 11, 'bk')}</button>Start from</div>` : '';
  const foot = l.view === 'main' ? `<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>use</span><span class="kh"><kbd>⌘N</kbd>new worktree</span><span class="kh end"><kbd>esc</kbd>close</span>` : `<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>use</span><span class="kh end"><kbd>esc</kbd>back</span>`;
  return `<div class="lpop ${LOCV.v === 'b' && l.view === 'main' ? 'bw' : ''}">${title}<div class="lpi">${mi(MI.search, 13)}<input id="lpq" autocomplete="off" spellcheck="false" placeholder="${ph}" value="${esc(l.q)}"></div>
    <div class="lpl">${LROWS.map(r => locRowHtml(r, locSelectable(r) && sel.indexOf(r) === l.i)).join('')}</div><div class="lpf">${foot}</div></div>`;
}

// ---- the trigger and the strip under it ----
const locLabel = s => { const l = locOf(s), p = locProj(s), w = wtOf(s); return l.mode === 'new' ? `${p.name}<i>›</i><span class="acc">new worktree</span>` : l.mode === 'pr' ? `${p.name}<i>›</i><span class="acc">PR${l.pr ? ' #' + l.pr.n : ''}</span>` : `${p.name}<i>›</i><span class="mono">${esc(w.name)}</span>${w.main ? '<span class="d">· main checkout</span>' : ''}`; };
function locChipHtml(s) {
  const l = locOf(s), w = wtOf(s), ic = noGit(w) ? MI.folder : l.mode === 'pr' ? MI.pr : l.mode === 'new' ? MI.plus : MI.branch;
  if (LOCV.v === 'b') {
    const seg = (k, on, txt, tip, kb) => `<button class="${on ? 'on' : ''} ${tip && tip.off ? 'off' : ''}" data-lc="seg" data-k="${k}" ${tip ? `title="${esc(tip.t)}"` : ''}>${txt}${kb ? `<kbd>${kb}</kbd>` : ''}</button>`;
    const p = locProj(s), existing = l.mode === 'at' && !w.main;
    return `<div class="seg lseg">${seg('at', l.mode === 'at' && w.main, 'Main checkout')}${seg('wt', existing, existing ? `<span class="mono">${esc(w.name)}</span>${mi(MI.down, 10)}` : `Worktree${mi(MI.down, 10)}`)}${seg('new', l.mode === 'new', 'New', { t: noGit(w) ? 'A folder has no worktrees' : 'Start in a new worktree (⌘N)', off: noGit(w) }, '⌘N')}${seg('pr', l.mode === 'pr', 'From PR', { t: locRemote(p) || 'Start on a pull request’s branch', off: !!locRemote(p) })}</div>`;
  }
  if (LOCV.v === 'c' && l.mode === 'new' && !l.open) return locSmartHtml(s);
  return `<button class="lchip ${l.open ? 'on' : ''} ${l.mode !== 'at' ? 'nw' : ''}" data-lc="toggle" title="Where the agent runs (⌥L)">${mi(ic, 13)}<span class="lt">${locLabel(s)}</span>${mi(MI.down, 10)}</button>`;
}
// C: the chip turns into the branch field itself, so a new worktree takes one line
function locSmartHtml(s) {
  const l = locOf(s), p = locProj(s), pb = locProblem(s), b = locBranch(s), base = locBase(s);
  return `<span class="lchip nw smart ${pb ? 'bad' : ''}">${mi(MI.plus, 13)}<span class="lt">${esc(p.name)}<i>›</i></span><input id="lbr" class="mono ${l.naming && !l.edited ? 'nm' : ''}" autocomplete="off" spellcheck="false" value="${esc(locShown(s))}" placeholder="${$('input').value.trim() ? 'naming it…' : 'named from your prompt'}" size="${Math.max(16, Math.min(40, locShown(s).length + 2))}">${l.naming && !l.edited ? '<span class="st running"></span>' : ''}${l.reuse ? '<span class="d">existing branch</span>' : `<button class="lbase" data-lc="base">from <span class="mono">${esc(base)}</span></button>`}<button class="ib" data-lc="toggle" title="Change where it runs (⌥L)">${mi(MI.down, 10)}</button></span>`;
}
function locStripHtml(s) {
  const l = locOf(s), p = locProj(s); if (!locNew(s) || (LOCV.v === 'c' && l.mode === 'new')) return '';
  if (l.mode === 'pr') return l.pr ? `<div class="lst"><span class="lk">Pull request</span><span class="n">#${l.pr.n}</span><span class="t">${esc(l.pr.t)}</span><span class="d mono">${esc(l.pr.b)}</span>${l.pr.fork ? `<span class="d">fork · ${esc(l.pr.fork)}</span>` : ''}<span class="sp"></span><button class="link" data-lc="chpr">Change</button></div>` : `<div class="lst"><span class="lk">Pull request</span><button class="link" data-lc="chpr">Choose one…</button></div>`;
  const pb = locProblem(s), b = locBranch(s), base = locBase(s);
  return `<div class="lst ${pb ? 'bad' : ''}"><span class="lk">Branch</span><span class="lbw ${l.naming && !l.edited ? 'nm' : ''}">${mi(MI.branch, 12)}<input id="lbr" class="mono" autocomplete="off" spellcheck="false" value="${esc(locShown(s))}" placeholder="${$('input').value.trim() ? 'naming it…' : 'named from your prompt'}" size="${Math.max(18, Math.min(40, locShown(s).length + 2))}">${l.naming && !l.edited ? '<span class="nmt"><span class="st running"></span>naming</span>' : !l.edited && l.auto ? `<span class="nmt">${mi(MI.spark, 11)}from your prompt</span>` : ''}</span>${l.reuse ? '<span class="d">existing branch, checked out as is</span>' : `<span class="lk">from</span><button class="lbase" data-lc="base"><span class="mono">${esc(base)}</span>${mi(MI.down, 10)}</button>${locRemote(p) ? '<span class="d">local branch, no remote to fetch</span>' : ''}`}<span class="sp"></span>${l.edited ? '<button class="link" data-lc="auto" title="Name it from the prompt again">Reset</button>' : ''}</div>`;
}
function locHintHtml(s) {
  const l = locOf(s), w = wtOf(s), p = locProj(s);
  if (l.mode === 'new') return `Send creates <b class="mono">${esc(locBranch(s) || 'a branch')}</b>${l.reuse ? '' : ` from <b class="mono">${esc(locBase(s))}</b>`}, sets it up and starts the agent. <kbd>⌘N</kbd> goes back to ${w.main ? 'the main checkout' : esc(w.name)}.`;
  if (l.mode === 'pr') return `Send checks out the pull request’s branch in a new worktree, sets it up and starts the agent. <kbd>⌘N</kbd> goes back.`;
  return w.main ? `The agent works in the main checkout. <kbd>⌘N</kbd> starts in a new worktree instead.` : `The agent works in <b class="mono">${esc(w.name)}</b>. <kbd>⌘N</kbd> starts in a new worktree instead.`;
}
function locRender() {
  const s = current(), h = $('chead'); if (!h) return;
  const on = locUnsent(s);
  $('chint').innerHTML = on ? locHintHtml(s) : ''; $('chint').style.display = on ? '' : 'none';
  h.style.display = $('lstrip').style.display = on ? '' : 'none';
  if (!on) { h.innerHTML = $('lstrip').innerHTML = ''; return; }
  const l = locOf(s), keep = document.activeElement && document.activeElement.id === 'lbr' ? [document.activeElement.selectionStart, document.activeElement.selectionEnd] : null;
  const ok = HARN.filter(k => harnOk(k)), tabs = `<div class="htabs" title="⇧⇥ switches the agent">${HARN.map(k => `<button class="${s.harness === k ? 'on' : ''} ${!harnOk(k) ? 'off' : ''}" data-harness="${k}" ${!harnOk(k) ? `title="${esc(harnTip(k))}"` : ''}>${hbHtml(k)}${hname(k)}</button>`).join('')}${ok.length > 1 ? '<kbd class="cyc">⇧⇥</kbd>' : ''}</div>`;
  h.innerHTML = `${tabs}<span class="sp"></span><div class="lwrap">${locChipHtml(s)}${l.open ? locPopHtml(s) : ''}${l.baseOpen ? locBasePop(s) : ''}</div>`;
  $('lstrip').innerHTML = locStripHtml(s) + locErrHtml(s);
  const q = $('lpq'); if ((l.open || l.baseOpen) && q && document.activeElement !== q) q.focus();
  const b = $('lbr'); if (keep && b) { b.focus(); b.setSelectionRange(...keep); }
  $('cact').querySelector('.sendb') && $('cact').querySelector('.sendb').classList.toggle('pri', !!$('input').value.trim() && !locBlocked(s));
}
const locBasePop = s => locPopHtml(s).replace('class="lpop', 'class="lpop base');
function locBlocked(s) { const l = locOf(s); return l.mode === 'pr' ? !l.pr : l.mode === 'new' ? !!locProblem(s) || !locBranch(s) : false; }
function locErrHtml(s) {
  const l = locOf(s), pb = locProblem(s), e = l.err;
  if (pb) return `<div class="lerr">${mi(MI.info, 13)}<span>${pb.why}</span>${(pb.fix || []).map(([t, k, id]) => `<button class="link" data-lc="fix" data-k="${k}" data-id="${id || ''}">${t}</button>`).join('')}<button class="link" data-lc="rename">Choose another name</button></div>`;
  return e ? `<div class="lerr">${mi(MI.info, 13)}<span>${e}</span></div>` : '';
}

// ---- send ----
function locStart(s, text) {
  const l = locOf(s), p = locProj(s);
  if (l.mode === 'pr' && !l.pr) { locOpen('pr'); return; }
  if (locBlocked(s)) { if (l.mode === 'new' && !locBranch(s)) l.err = 'The branch needs a name. Reset names it from your prompt.'; locRender(); const b = $('lbr'); if (b) { b.focus(); b.select(); } return; }
  const br = locBranch(s), base = locBase(s);
  const w = { id: 'n' + Date.now(), project: p.id, name: br };
  if (l.mode === 'pr') w.pr = { n: l.pr.n, state: l.pr.draft ? 'draft' : 'open', checks: 'pending' };
  WORKTREES.push(w);
  const o = { mode: l.mode, br, base, pr: l.pr, reuse: l.reuse };
  s.wt = w.id; s.draft = false; s.title = text.slice(0, 60); s.loc = null; p.temp = false;
  s.msgs.push({ user: text, held: true }); startSetup(s, o);
  S.paste = null; $('input').value = ''; S.drafts[s.id] = ''; document.body.classList.remove('composing', 'cmdheld');
  render();
}

// ---- events ----
document.addEventListener('click', e => {
  const t = e.target.closest('[data-lc]'), s = current();
  if (!t) { if (s && s.loc && (s.loc.open || s.loc.baseOpen) && !e.target.closest('.lpop')) locClose(false); return; }
  e.stopPropagation();
  const d = t.dataset.lc;
  if (d === 'demo') return locDemo(t.dataset.k);
  const l = locOf(s);
  if (d === 'toggle') return l.open ? locClose() : locOpen();
  if (d === 'back') { Object.assign(l, { view: 'main', q: '', i: 0 }); return locRender(), $('lpq').focus(); }
  if (d === 'pick') return locPick(s, LROWS[+t.dataset.r]);
  if (d === 'seg') { const k = t.dataset.k; if (k === 'at') return locMode(s, 'at'); if (k === 'wt') return l.open && l.view === 'main' ? locClose() : locOpen(); return locMode(s, k === l.mode ? 'at' : k); }
  if (d === 'base') { const on = !l.baseOpen; Object.assign(l, { baseOpen: on, open: false, view: on ? 'base' : 'main', q: '', i: 0 }); return locRender(); }
  if (d === 'chpr') return locOpen('pr');
  if (d === 'auto') { Object.assign(l, { edited: false, branch: '', reuse: false, err: null }); locNameSoon(s, true); return locRender(); }
  if (d === 'rename') { l.reuse = false; l.edited = true; l.branch = locBranch(s); locRender(); const b = $('lbr'); if (b) { b.focus(); b.select(); } return; }
  if (d === 'fix') {
    if (t.dataset.k === 'reuse') { l.reuse = true; return locRender(); }
    if (t.dataset.k === 'open') { s.wt = t.dataset.id; Object.assign(l, { mode: 'at' }); renderList(); locRender(); return $('input').focus(); }
  }
}, true);
document.addEventListener('input', e => {
  const s = current(); if (!s || !s.loc) return;
  if (e.target.id === 'lpq') { s.loc.q = e.target.value; s.loc.i = 0; const l = $('chead').querySelector('.lpl'), f = $('chead').querySelector('.lpop'); const h = locPopHtml(s); const tmp = document.createElement('div'); tmp.innerHTML = h; if (l) l.innerHTML = tmp.querySelector('.lpl').innerHTML; return; }
  if (e.target.id === 'lbr') { const v = e.target.value; Object.assign(s.loc, { edited: !!v.trim(), branch: v, reuse: false, err: null }); if (!s.loc.edited) locNameSoon(s, true); return locRender(); } // an emptied field is named from the prompt again
  if (e.target.id === 'input' && s.loc.mode === 'new' && !s.loc.edited) { locNameSoon(s); locRender(); }
});
// keys that belong to the location control win over the global ones while it has focus
document.addEventListener('keydown', e => {
  const s = current(), mod = e.metaKey || e.ctrlKey;
  if (!locUnsent(s)) return;
  const l = locOf(s), id = e.target.id;
  if (e.altKey && e.code === 'KeyL') { e.preventDefault(); e.stopPropagation(); return l.open ? locClose() : locOpen(); }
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
  if (e.key === 'Escape' && (l.open || l.baseOpen)) { e.preventDefault(); e.stopPropagation(); return locClose(); }
}, true);

// ---- the Prototype bar: layouts and the situations worth clicking through ----
function locDemo(k) {
  if (k === 'a' || k === 'b' || k === 'c') { LOCV.v = k; return render(); }
  if (k === 'setupfail') { S.setupFail = !S.setupFail; return renderMain(); }
  // each situation starts from a blank session in the project that shows it
  const pid = k === 'noremote' ? 'blog' : k === 'infra' ? 'infra' : 'billing', pr = PROJECTS.find(x => x.id === pid);
  if (S.profile !== pr.profile) setProfile(pr.profile);
  let s = current();
  if (!locUnsent(s) || wtOf(s).project !== pid) { newAdhoc(locMain(pr).id); s = current(); }
  s.loc = null; const lo = locOf(s); $('input').value = ''; S.drafts[s.id] = '';
  if (k === 'exists') { Object.assign(lo, { mode: 'new', edited: true, branch: 'fix/invoice-rounding' }); $('input').value = 'Round invoice totals half-even'; }
  if (k === 'loose') { Object.assign(lo, { mode: 'new', edited: true, branch: 'feat/tax-ids' }); $('input').value = 'Pick the tax id work back up'; }
  if (k === 'prompt') { lo.mode = 'new'; $('input').value = "Fix the retry jitter so a burst of failures doesn't hit Stripe at the same instant"; locNameSoon(s, true); }
  if (k === 'pr') Object.assign(lo, { mode: 'pr', open: true, view: 'pr' });
  if (k === 'infra') Object.assign(lo, { mode: 'pr', open: true, view: 'pr' });
  if (k === 'noremote') Object.assign(lo, { mode: 'new' });
  renderList(); renderMain(); if (!lo.open) $('input').focus();
}
const locBar = s => `<div class="lbar"><span class="lbt">Prototype</span><span class="lbg">Layout${['a:A chip + menu', 'b:B segments', 'c:C one field'].map(x => { const [k, n] = x.split(':'); return `<button class="${LOCV.v === k ? 'on' : ''}" data-lc="demo" data-k="${k}">${n}</button>`; }).join('')}</span>
  <span class="lbg">Try${[['prompt', 'New worktree'], ['pr', 'From PR'], ['exists', 'Branch has a worktree'], ['loose', 'Branch exists'], ['noremote', 'No remote'], ['infra', 'PR list fails'], ['setupfail', S.setupFail ? 'Setup fails ✓' : 'Setup fails']].map(([k, n]) => `<button data-lc="demo" data-k="${k}">${n}</button>`).join('')}</span></div>`;
