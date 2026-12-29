// ---------- plan usage & status bar ----------
// per profile and provider: [percent used, percent of the window elapsed]
const USAGE = {
  work: [{
    p: 'Claude', harness: 'claude',
    account: { email: 'raine@acme.dev', plan: 'Max' },
    updatedAgo: null,
    h5: [38, 24], wk: [18, 30],
  }],
  hobby: [
    {
      p: 'Claude', harness: 'claude',
      account: { email: 'raine@home.dev', plan: 'Pro' },
      updatedAgo: '14m',
      h5: [34, 70], wk: [52, 55],
    },
    {
      p: 'Codex', harness: 'codex',
      account: { email: 'raine@home.dev', plan: 'Plus' },
      updatedAgo: null,
      h5: [8, 20], wk: [12, 55],
    },
  ],
};
function meterHtml(u) {
  const stacked = S.usageMeters === 'stacked';
  const levels = [u.h5, u.wk].filter(Boolean).map(([used, elapsed]) => ({
    used, tone: used >= 90 ? 2 : used > elapsed ? 1 : 0,
  }));
  const tone = l => ['', 'hot', 'over'][l.tone];
  const bars = levels.map(l => `<i><span class="${tone(l)}" style="${stacked ? 'width' : 'height'}:${Math.min(l.used, 100)}%"></span></i>`).join('');
  const top = levels.reduce((a, b) => a.tone > b.tone || (a.tone === b.tone && a.used > b.used) ? a : b);
  return `${HICON[u.harness]}<span class="levels ${stacked ? 'stacked' : ''}">${bars}</span>`
    + (stacked ? `<b class="${tone(top)}">${top.used}<small>%</small></b>` : '');
}
// Matches crates/chasm-app/src/status_bar.rs UsageTip
function usageTip(u) {
  const t = d => `${d.getHours()}:${String(d.getMinutes()).padStart(2, '0')}`, day = d => d.toLocaleDateString('en-US', { weekday: 'short' }) + ' ' + t(d);
  const win = ([used, el], name, mins, fmt) => {
    const now = Date.now(), reset = new Date(now + (100 - el) / 100 * mins * 60e3), hot = used > el, lvl = used >= 90 ? 'over' : hot ? 'hot' : '';
    const fc = hot ? `<span class="w">Runs out ~${fmt(new Date(now + (el * 100 / used - el) / 100 * mins * 60e3))}</span> · resets ${fmt(reset)}`
      : `~${100 - Math.round(used / el * 100)}% left at reset · ${fmt(reset)}`;
    return `<div class="ur ${lvl}"><div class="ul"><span>${name}</span><b>${used}<small>%</small></b></div><div class="ub"><i style="width:${used}%"></i><s style="left:${el}%" title="${el}% of the window has passed"></s></div><div class="uf">${fc}</div></div>`;
  };
  const head = `<div class="uh-wrap"><div class="h"><b>${esc(u.p)}</b>${u.updatedAgo ? `<span class="uage">updated ${esc(u.updatedAgo)} ago</span>` : ''}</div>`
    + (u.account ? `<div class="uacct"><span class="uemail">${esc(u.account.email)}</span>${u.account.plan ? `<span class="uplan">${esc(u.account.plan)}</span>` : ''}</div>` : '')
    + `</div>`;
  let body = '';
  if (Array.isArray(u.groups) && u.groups.length) {
    body = u.groups.map((g, ix) =>
      `<div class="ugroup${ix > 0 ? ' sep' : ''}">${g.name ? `<div class="ugname">${esc(g.name)}</div>` : ''}`
      + `${g.h5 ? win(g.h5, '5-hour window', 300, t) : ''}${g.wk ? win(g.wk, 'Weekly', 10080, day) : ''}</div>`
    ).join('');
  } else {
    body = `${u.h5 ? win(u.h5, '5-hour window', 300, t) : ''}${u.wk ? win(u.wk, 'Weekly', 10080, day) : ''}`;
  }
  return `${head}${body}<div class="uk"><s></s>time passed in the window</div><div class="ufoot">Click to see what used it</div>`;
}

// ---------- Agents status-bar item & 330px hover card ----------
// Matches crates/chasm-app/src/status_bar/agents.rs
let agCardEl = null, agShowT = null, agHideT = null;

function agentsGroupsData() {
  const all = profSessions().filter(s => live(s) && !s.draft);
  const needs = [], working = [], finished = [];
  let idle = 0;
  for (const s of all) {
    if (s.snooze) { idle++; continue; }
    const st = sttOf(s);
    if (needsYou(s)) needs.push(s);
    else if (st === 'running' || (s.queue && s.queue.length)) working.push(s);
    else if (st === 'done' || s.done) finished.push(s);
    else idle++;
  }
  needs.sort((a, b) => b.ago - a.ago);
  finished.sort((a, b) => a.ago - b.ago);
  return {
    groups: [
      ['Needs you', needs],
      ['Working', working],
      ['Finished, not read yet', finished],
    ].filter(([, list]) => list.length > 0),
    idle,
    total: all.length,
    hasNeeds: needs.length > 0,
  };
}

function agentCardDetail(s, groupName) {
  const lm = lastMsg(s);
  if (groupName === 'Needs you') {
    if (lm.approval) return `Approve ${oneLine(lm.cmd || 'tool')}`;
    if (lm.ask) return oneLine(lm.ask);
    if (lm.form) return oneLine(typeof formSummary === 'function' ? formSummary(lm) : 'Waiting for input');
    if (lm.note) return oneLine(lm.note);
  } else if (groupName === 'Working') {
    if (s.setup) return 'Setting up worktree';
    if (s.queue && s.queue.length && sttOf(s) !== 'running') return 'Prompt queued';
    return '';
  } else if (groupName === 'Finished, not read yet') {
    const a = [...s.msgs].reverse().find(m => m.md);
    if (a && typeof plain === 'function') {
      const txt = oneLine(plain(a.md));
      if (txt) return `“${txt.slice(0, 80)}${txt.length > 80 ? '…' : ''}”`;
    }
  }
  return '';
}

function ensureAgentsCard() {
  if (!agCardEl) {
    agCardEl = document.createElement('div');
    agCardEl.id = 'agentsCard';
    agCardEl.className = 'ag-card';
    document.body.appendChild(agCardEl);
    agCardEl.addEventListener('mouseenter', () => { clearTimeout(agHideT); });
    agCardEl.addEventListener('mouseleave', () => { scheduleHideAgentsCard(220); });
    agCardEl.addEventListener('click', e => {
      const row = e.target.closest('[data-ag-jump]');
      if (!row) return;
      const s = SESSIONS.find(x => x.id === row.dataset.agJump);
      closeAgentsCard();
      if (s) goSession(s);
    });
  }
  return agCardEl;
}

function openAgentsCard(anchor) {
  clearTimeout(agShowT);
  clearTimeout(agHideT);
  const el = anchor || document.querySelector('[data-agents-item]');
  if (!el) return;
  const card = ensureAgentsCard();
  const data = agentsGroupsData();
  let listHtml = '';
  if (!data.groups.length) {
    listHtml = '<div class="ag-quiet">Nothing is running or waiting for you.</div>';
  } else {
    for (const [name, list] of data.groups) {
      listHtml += `<div class="ag-sec">${esc(name)}</div>`;
      for (const s of list) {
        const w = wtOf(s), p = projOf(w);
        const det = agentCardDetail(s, name);
        const parts = [projLabel(p), !w.main ? w.name : '', det].filter(Boolean);
        const age = sttOf(s) === 'running' && typeof turnTime === 'function' ? turnTime(s) : fmtAgo(s.ago);
        const glyph = sttOf(s) === 'running' && window.ChasmMotion
          ? window.ChasmMotion.workingGlyph(S.spinner, '', 'Working')
          : statusIcon(s);
        listHtml += `<button type="button" class="ag-row" data-ag-jump="${esc(s.id)}">`
          + `<div class="ag-l1"><span class="ag-ic">${glyph}</span><span class="ag-title">${esc(s.title)}</span><span class="ag-age">${esc(age)}</span></div>`
          + `<div class="ag-l2">${esc(parts.join(' · '))}</div>`
          + `</button>`;
      }
    }
  }
  card.innerHTML = `<div class="ag-list" id="agCardList">${listHtml}</div>`
    + (data.idle > 0 ? `<div class="ag-idle">${data.idle} idle</div>` : '');
  card.classList.add('on');
  const r = el.getBoundingClientRect();
  const left = Math.max(8, Math.min(r.left, innerWidth - card.offsetWidth - 8));
  const top = Math.max(8, r.top - card.offsetHeight - 6);
  card.style.left = left + 'px';
  card.style.top = top + 'px';
  const listEl = $('agCardList');
  if (listEl && window.ChasmMotion) window.ChasmMotion.attachScrollEdges(listEl, { left: false, right: false, zIndex: 32 });
}

function closeAgentsCard() {
  clearTimeout(agShowT);
  clearTimeout(agHideT);
  if (agCardEl) agCardEl.classList.remove('on');
}

function scheduleHideAgentsCard(delay = 220) {
  clearTimeout(agShowT);
  clearTimeout(agHideT);
  agHideT = setTimeout(closeAgentsCard, delay);
}

window.openAgentsCard = openAgentsCard;
window.closeAgentsCard = closeAgentsCard;

document.addEventListener('mouseover', e => {
  const item = e.target.closest('[data-agents-item]');
  if (item) {
    clearTimeout(agHideT);
    if (!agCardEl || !agCardEl.classList.contains('on')) {
      clearTimeout(agShowT);
      agShowT = setTimeout(() => openAgentsCard(item), 220);
    }
  }
});
document.addEventListener('mouseout', e => {
  const item = e.target.closest('[data-agents-item]');
  if (item && !item.contains(e.relatedTarget) && (!agCardEl || !agCardEl.contains(e.relatedTarget))) {
    scheduleHideAgentsCard(220);
  }
});
document.addEventListener('click', e => {
  if (agCardEl && agCardEl.classList.contains('on') && !agCardEl.contains(e.target) && !e.target.closest('[data-agents-item]')) {
    closeAgentsCard();
  }
});
document.addEventListener('keydown', e => {
  if (e.key === 'Escape' && agCardEl && agCardEl.classList.contains('on')) {
    closeAgentsCard();
  }
});

function pickMark(text, q) {
  const s = String(text || '');
  if (!q) return esc(s);
  const ql = q.toLowerCase(), i = s.toLowerCase().indexOf(ql);
  if (i >= 0) return esc(s.slice(0, i)) + '<mark>' + esc(s.slice(i, i + ql.length)) + '</mark>' + esc(s.slice(i + ql.length));
  // subsequence highlight fallback
  let qi = 0, out = '';
  for (const ch of s) {
    if (qi < ql.length && ch.toLowerCase() === ql[qi]) { out += '<mark>' + esc(ch) + '</mark>'; qi++; }
    else out += esc(ch);
  }
  return qi === ql.length ? out : esc(s);
}
function pickStatusIcon(s) {
  if (sttOf(s) === 'running' && typeof workingGlyph === 'function') return workingGlyph();
  return statusIcon(s);
}
function syncPickAllBtn() {
  const pin = document.querySelector('#pick .pin'); if (!pin) return;
  let btn = $('pickAll');
  if (!btn) {
    btn = document.createElement('button');
    btn.id = 'pickAll'; btn.className = 'aptog'; btn.dataset.act = 'pickAllProf';
    btn.title = 'Include other profiles (⌘J)';
    btn.textContent = 'All profiles';
    pin.appendChild(btn);
  }
  btn.hidden = !multi();
  btn.classList.toggle('on', !!S.pickAllProfiles);
}
// ⌃J lists live agents first, ordered by how much they need you, then projects. One query filters both.
function renderPicker() {
  syncPickAllBtn();
  const showAll = multi() && !!S.pickAllProfiles;
  const all = showAll ? SESSIONS : profSessions();
  const q = $('pickQ').value.trim().toLowerCase();
  if (S.pickTree) {
    S.pickI = Math.max(0, S.pickI); let h = treeHtml(q, showAll);
    if (S.pickI >= S.pickItems.length) { S.pickI = Math.max(0, S.pickItems.length - 1); h = treeHtml(q, showAll); }
    $('pickList').innerHTML = h || '<div class="empty">No tabs match.</div>';
    return $('pickList').querySelector('.prow.sel')?.scrollIntoView({ block: 'nearest' });
  }
  const rank = { approval: 0, done: 1, running: 2, idle: 3, draft: 4 }, word = { approval: 'needs you', done: 'finished', running: 'working', idle: 'idle', draft: 'draft' }, cls = { approval: 'w', done: 'd', running: 'r' };
  const byProfFirst = (aProf, bProf) => (aProf === S.profile ? 0 : 1) - (bProf === S.profile ? 0 : 1);
  const ags = all.filter(s => live(s) && (fz(projOf(wtOf(s)).name + ' ' + wtOf(s).name, q) || fz(s.title, q, false)))
    .sort((a, b) => byProfFirst(profOf(a), profOf(b)) || rank[sttOf(a)] - rank[sttOf(b)] || a.ago - b.ago);
  const ps = PROJECTS.filter(p => (showAll || p.profile === S.profile) && fz(projLabel(p), q))
    .map(p => [p, projState(p.id, all)])
    .sort((a, b) => byProfFirst(a[0].profile, b[0].profile) || (a[0].id === curProj()) - (b[0].id === curProj()) || a[1].last - b[1].last);
  // a typed query that names a project puts that project first; its agents follow
  const pf = !!q && ps.length > 0, a0 = pf ? ps.length : 0, p0 = pf ? 0 : ags.length;
  S.pickItems = pf ? [...ps.map(([p]) => ({ p })), ...ags.map(s => ({ s }))] : [...ags.map(s => ({ s })), ...ps.map(([p]) => ({ p }))];
  S.pickI = Math.max(0, Math.min(S.pickI, S.pickItems.length - 1));
  const on = i => i === S.pickI ? 'sel' : '';
  const ah = (ags.length ? '<div class="sec">Agents</div>' : '') + ags.map((s, i) => {
    const w = wtOf(s), p = projOf(w), st = sttOf(s), foreign = showAll && profOf(s) !== S.profile;
    const n = S.winIds.indexOf(s.id) + 1;
    return `<div class="prow tall t-${st} ${on(a0 + i)}" data-sel="${s.id}">
    <span class="gn">${n > 0 && n < 10 ? n : ''}</span><span class="pav ag">${pickStatusIcon(s)}</span>
    <div class="sbody"><div class="stitle"><b>${pickMark(s.title, q)}</b>${foreign ? ` <span class="tag c">${pdot(profOf(s))}${esc(PROFILES[profOf(s)].label)}</span>` : ''}</div>
    <div class="sctx">${esc(projLabel(p))}${w.main ? '' : ` › <span class="mono">${esc(w.name)}</span>`}</div></div>
    ${s.id === S.sel[S.profile] ? '<span class="tag cur">current</span>' : ''}<span class="tag ${cls[st] || 'c'}">${word[st]}</span><span class="time ${st === 'approval' ? 'w' : st === 'running' ? 'r' : ''}">${st === 'running' ? turnTime(s) : fmtAgo(s.ago)}</span></div>`;
  }).join('');
  const ph = (ps.length ? '<div class="sec">Projects</div>' : '') + ps.map(([p, st], i) => {
    const foreign = showAll && p.profile !== S.profile;
    const wtCount = WORKTREES.filter(w => w.project === p.id && !w.deleted).length;
    return `<div class="prow tall ${on(p0 + i)}" data-jump="${p.id}">
    <span class="pav">${initials(p.name)}</span>
    <div class="sbody"><div class="stitle"><b>${pickMark(projLabel(p), q)}</b>${foreign ? ` <span class="tag c">${pdot(p.profile)}${esc(PROFILES[p.profile].label)}</span>` : ''}<span class="pp">${esc(p.path)}</span></div>
    <div class="sctx">${wtCount} ${wtCount === 1 ? 'worktree' : 'worktrees'} · ${st.live} live · last active ${fmtAgo(st.last)}</div></div>
    ${st.needs ? `<span class="tag w"><span class="st approval"></span>${st.needs} need${st.needs === 1 ? 's' : ''} you</span>` : ''}${st.running ? `<span class="tag r"><span class="st running"></span>${st.running} running</span>` : ''}</div>`;
  }).join('');
  $('pickList').innerHTML = (pf ? ph + ah : ah + ph) || '<div class="empty">Nothing matches.</div>';
  $('pickList').querySelector('.prow.sel')?.scrollIntoView({ block: 'nearest' });
}
function openPicker(tree) { S.pickTree = !!tree; $('pickQ').value = ''; S.pickI = 0; $('pick').classList.add('on'); renderPicker(); $('pickQ').focus(); }
// ⌃F w: tmux's choose-tree. Projects, their worktrees, and each tab, numbered as in its tab strip. Choosing a
// worktree with no tabs opens a shell there.
function treeHtml(q, showAll) {
  const items = [], on = () => items.length - 1 === S.pickI ? 'sel' : '';
  let h = '';
  const ordered = PROJECTS.filter(p => showAll || p.profile === S.profile)
    .sort((a, b) => (a.profile === S.profile ? 0 : 1) - (b.profile === S.profile ? 0 : 1));
  for (const p of ordered) {
    const ws = WORKTREES.filter(w => w.project === p.id && !w.deleted && (!p.temp || fitChat(w).list.length)).map(w => [w, fitChat(w)]);
    const pMatch = q && fz(projLabel(p), q);
    const rows = [];
    for (const [w, W] of ws) {
      const wins = W.list.map((L, i) => [L, i]).filter(([L]) => !q || fz(projLabel(p) + ' ' + w.name + ' ' + winName(L), q));
      if (!wins.length && (W.list.length || (q && !fz(projLabel(p) + ' ' + w.name, q)))) continue;
      items.push({ w }); const cw = curWt() === w;
      rows.push(`<div class="prow ${on()}" data-gowin="${w.id}:" style="padding-left:30px"><span class="mi-wrap">${mi(MI.branch, 13)}</span><div class="sbody"><div class="stitle"><span class="mono">${esc(noGit(w) ? p.path : w.name)}</span></div></div>${cw ? '<span class="tag cur">current</span>' : ''}<span class="tag c">${W.list.length ? `${W.list.length} ${W.list.length === 1 ? 'tab' : 'tabs'}` : 'no tabs'}</span></div>`);
      for (const [L, i] of wins) {
        items.push({ w, i }); const n = chatLeaf(L.root), s = n && SESSIONS.find(x => x.id === n.sid), k = leavesOf(L.root).length;
        rows.push(`<div class="prow ${on()}" data-gowin="${w.id}:${i}" style="padding-left:52px"><span class="gn">${i + 1}</span><span class="pav ag">${s ? pickStatusIcon(s) : mi(MI.term, 13)}</span><div class="sbody"><div class="stitle">${s ? pickMark(winName(L), q) : `<span class="mono">${pickMark(winName(L), q)}</span>`}</div></div>${k > 1 ? `<span class="tag c">${k} panes</span>` : ''}${cw && i === W.cur ? '<span class="tag cur">here</span>' : ''}</div>`);
      }
    }
    if (rows.length || pMatch) {
      const badge = showAll && p.profile !== S.profile ? `<span class="prof-badge">${pdot(p.profile)}${esc(PROFILES[p.profile].label)}</span>` : '';
      h += `<div class="sec">${pickMark(projLabel(p), q)}${p.temp ? ' <span class="n">temporary</span>' : ''}${badge}</div>` + rows.join('');
    }
  }
  S.pickItems = items; return h;
}
function jump(pid) {
  hiHide();
  $('pick').classList.remove('on');
  saveDraft(); S.proj[S.profile] = pid; S.q = $('q').value = ''; if (S.find) closeFind(true);
  const ss = profSessions().filter(s => wtOf(s).project === pid && !s.draft && !s.hidden).sort(byRecency);
  S.sel[S.profile] = (ss.find(s => s.id === S.lastSel[pid]) || ss[0] || {}).id; S.fopen[pid] = true;
  loadDraft(); render();
}
function syncFocBtnTitle() {
  const fb = $('focBtn');
  if (!fb || typeof focused !== 'function') return;
  fb.title = focused() ? 'Show all projects (⌥⌘F)' : 'Focus on this project (⌥⌘F)';
}
function renderChrome() {
  document.body.className = S.profile + ' L-' + S.layout + (S.offline ? ' offline' : '');
  const dot = k => `<span class="pdot" style="background:${PROFILES[k].color}"></span>`;
  $('profArea').innerHTML = !multi() ? ''
    : (() => {
      const of = k => SESSIONS.filter(x => profOf(x) === k), needs = k => of(k).filter(x => live(x) && !x.snooze && needsYou(x)).length, lv = k => of(k).filter(live).length;
      const others = Object.keys(PROFILES).filter(k => k !== S.profile), away = others.reduce((n, k) => n + needs(k), 0);
      const awayIn = others.filter(needs).map(k => PROFILES[k].label).join(', ');
      return `<button class="profbtn ${S.profMenu ? 'open' : ''}" data-act="profmenu" title="Switch profile (⌥⌘P)${away ? ` · ${away} need${away === 1 ? 's' : ''} you in ${esc(awayIn)}` : ''}">${dot(S.profile)}<span class="pbl">${esc(PROFILES[S.profile].label)}</span>${svg('', 10, '<path d="M2.5 4 5 6.5 7.5 4"/>')}${away ? '<span class="paway"></span>' : ''}</button>`
        + (S.profMenu ? `<div class="profmenu"><div class="pmlist">${Object.keys(PROFILES).map((k, i) => { const P = PROFILES[k], n = needs(k), cur = k === S.profile, tip = `Projects under ${P.roots.join(', ')}. Agents and shells started there use ${Object.entries(P.env).map(([k, v]) => k + '=' + v).join(', ')}${P.agy ? '' : '. agy is off'}.`;
          return `<button class="pmrow ${cur ? 'on' : ''} ${i === S.profI ? 'kb' : ''}" data-profile="${k}" data-pi="${i}" title="${esc(tip)}">${dot(k)}<span class="pmb"><span class="pml">${esc(P.label)}</span><span class="pme mono">${esc(P.roots.join('  '))}</span></span>${n ? `<span class="pmn w"><i></i>${n} need${n === 1 ? 's' : ''} you</span>` : `<span class="pmn">${lv(k)} live</span>`}<span class="pmc">${cur ? svg('', 10, CHECKS.pass) : i === S.profI ? '<kbd>↵</kbd>' : ''}</span></button>`; }).join('')}</div><div class="pmf"><span class="kh"><kbd>⌃P</kbd>next</span><span class="kh"><kbd>↑</kbd><kbd>↓</kbd>move</span><span class="kh"><kbd>esc</kbd>close</span></div></div>` : '');
    })();
  document.querySelectorAll('#segLayout button').forEach(b => b.classList.toggle('on', b.dataset.layout === S.layout));
  document.querySelectorAll('#segGone button').forEach(b => b.classList.toggle('on', b.dataset.gone === S.gone));
  const ag = agentsGroupsData();
  const agLabel = ag.total === 1 ? '1 session' : `${ag.total} sessions`;
  const agHtml = `<span class="ag-item" id="statusAgents" data-agents-item="1">${ag.hasNeeds ? '<span class="ag-dot" aria-hidden="true"></span>' : ''}${agLabel}</span>`;
  renderConnBar();
  const hb = $('histBtn'); if (hb) { hb.textContent = 'History'; hb.classList.toggle('on', !!S.hist); }
  const w = curWt(), meters = (USAGE[S.profile] || []).map((u, j) => `<span class="use" data-use="${j}">${meterHtml(u)}</span>`).join('');
  const skillWarn = S.pluginProblem
    ? `<span class="sep"></span><span class="skillwarn" title="${esc(`Agents start without Chasm's skill, so they don't know the Chasm command: ${S.pluginProblem}`)}">No chasm skill</span>`
    : '';
  const diskWarn = S.diskFull
    ? `<span class="sep"></span><span class="diskwarn" title="The disk is full. Free space so Chasm can save sessions and run agents.">Disk full</span>`
    : '';
  const updHtml = typeof renderUpdateStatus === 'function' ? renderUpdateStatus() : '';
  $('status').innerHTML = `${connItem()}<span class="sep"></span>${agHtml}<span class="sep"></span>${resItem()}`
    + (w?.pr ? `<span class="sep"></span><span class="status-pr">PR ${prBadge(w)}</span>` : '')
    + skillWarn
    + diskWarn
    + `<span class="sp"></span><span class="experiments">${autoStatus()}<button data-act="simMenu" title="Prototype scenarios and experiments">Simulate…</button></span>${updHtml ? `${updHtml}<span class="sep"></span>` : ''}<span class="meters">${meters}</span>`;
  syncFocBtnTitle();
}
function render() { renderChrome(); renderList(); syncFocBtnTitle(); renderMain(); chgFollow(); renderProcs(); }
// the panel follows the worktree in view; a new worktree starts on Branch, as does a new recipient in Turn scope
function chgFollow() {
  if (typeof CH === 'undefined' || !CH.open) return;
  const w = chgWt(), to = chgTo(), k = (w && w.id) + ':' + (to && to.id);
  if (CH.at && CH.at !== k && (CH.at.split(':')[0] !== k.split(':')[0] || CH.scope === 'turn')) { CH.scope = 'branch'; CH.turn = 0; CH.draft = null; CH.pick = null; }
  CH.at = k; renderChg();
}
// a temporary directory is listed only while something is open in it: a terminal or a new session
function pruneTemp() {
  for (const p of PROJECTS.filter(x => x.temp)) {
    if (SESSIONS.some(s => wtOf(s).project === p.id) || WORKTREES.some(x => x.project === p.id && termsOf(x).length)) continue;
    PROJECTS.splice(PROJECTS.indexOf(p), 1);
    for (let j = WORKTREES.length - 1; j >= 0; j--) if (WORKTREES[j].project === p.id) WORKTREES.splice(j, 1);
    for (const k of Object.keys(S.proj)) if (S.proj[k] === p.id) S.proj[k] = (PROJECTS.find(x => x.id === S.prevProj && x.profile === k) || PROJECTS.find(x => x.profile === k)).id;
    for (const k of Object.keys(S.sel)) if (S.sel[k] && S.sel[k].startsWith('wt:') && !wtSel(S.sel[k])) S.sel[k] = null;
  }
}
// opens with the next profile preselected, so ⌃P then Enter flips between two profiles
function openProfMenu() { if (!multi()) return; const ks = Object.keys(PROFILES); S.profI = (ks.indexOf(S.profile) + 1) % ks.length; S.profMenu = true; renderChrome(); }
function goSession(s) { const k = profOf(s); if (k !== S.profile) setProfile(k); S.q = $('q').value = ''; select(s.id); }
function nextAttention() {
  const list = SESSIONS.filter(s => live(s) && !s.draft && !s.snooze && attnRank(s) < 2).sort((a, b) => attnRank(a) - attnRank(b) || a.ago - b.ago);
  if (!list.length) return toast('Nothing needs you', 'No agent is waiting, failed, limited or finished unread');
  const i = list.indexOf(current()); goSession(list[(i + 1) % list.length]);
}
function setProfile(k) { saveDraft(); if (k !== S.profile) S.lastProfile = S.profile; S.profMenu = false; S.profile = k; S.q = $('q').value = ''; if (S.find) closeFind(true); loadDraft(); render(); }
