// ---------- plan usage ----------
// per profile and provider: [percent used, percent of the window elapsed]
const USAGE = {
  work: [{ p: 'Claude', harness: 'claude', h5: [38, 24], wk: [18, 30] }],
  hobby: [{ p: 'Claude', harness: 'claude', h5: [34, 70], wk: [52, 55] }, { p: 'Codex', harness: 'codex', h5: [8, 20], wk: [12, 55] }],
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
// One row per window: how much is used, a bar whose tick marks how much of the window has passed (fill past the
// tick means you're ahead of pace), and one line saying how it ends at this pace.
function usageTip(u) {
  const t = d => `${d.getHours()}:${String(d.getMinutes()).padStart(2, '0')}`, day = d => d.toLocaleDateString('en-US', { weekday: 'short' }) + ' ' + t(d);
  const win = ([used, el], name, mins, fmt) => {
    const now = Date.now(), reset = new Date(now + (100 - el) / 100 * mins * 60e3), hot = used > el, lvl = used >= 90 ? 'over' : hot ? 'hot' : '';
    const fc = hot ? `<span class="w">Runs out ~${fmt(new Date(now + (el * 100 / used - el) / 100 * mins * 60e3))}</span> · resets ${fmt(reset)}`
      : `~${100 - Math.round(used / el * 100)}% left at reset · ${fmt(reset)}`;
    return `<div class="ur ${lvl}"><div class="ul"><span>${name}</span><b>${used}<small>%</small></b></div><div class="ub"><i style="width:${used}%"></i><s style="left:${el}%" title="${el}% of the window has passed"></s></div><div class="uf">${fc}</div></div>`;
  };
  return `<div class="h"><b>${u.p}</b></div>${u.h5 ? win(u.h5, '5-hour window', 300, t) : ''}${u.wk ? win(u.wk, 'Weekly', 10080, day) : ''}<div class="uk"><s></s>time passed in the window</div>`;
}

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
function renderChrome() {
  document.body.className = S.profile + ' L-' + S.layout + (S.offline ? ' offline' : '');
  const allP = profSessions(), cp = PROJECTS.find(p => p.id === curProj());
  $('rail').innerHTML = PROJECTS.filter(p => p.profile === S.profile).map(p => { const st = projState(p.id, allP); return `<button class="ritem ${p.id === curProj() ? 'on' : ''}" data-jump="${p.id}" title="${esc(p.name)}${st.needs ? ' · ' + st.needs + ' needs you' : ''}">${initials(p.name)}${st.needs ? '<i class="rb approval"></i>' : st.running ? '<i class="rb running"></i>' : ''}</button>`; }).join('');
  $('projHead').innerHTML = `<span class="pn">${esc(cp.name)}</span><span class="pp">${esc(cp.path)}</span><kbd>⌃J</kbd>`;
  const dot = k => `<span class="pdot" style="background:${PROFILES[k].color}"></span>`;
  $('profArea').innerHTML = !multi() ? ''
    : (() => {
      const of = k => SESSIONS.filter(x => profOf(x) === k), needs = k => of(k).filter(x => live(x) && !x.snooze && needsYou(x)).length, lv = k => of(k).filter(live).length;
      const others = Object.keys(PROFILES).filter(k => k !== S.profile), away = others.reduce((n, k) => n + needs(k), 0);
      const awayIn = others.filter(needs).map(k => PROFILES[k].label).join(', ');
      // the button's amber badge and a row's amber count are the same mark, so the badge reads as "look in the menu"
      return `<button class="profbtn ${S.profMenu ? 'open' : ''}" data-act="profmenu" title="Switch profile (⌥⌘P)${away ? ` · ${away} need${away === 1 ? 's' : ''} you in ${esc(awayIn)}` : ''}">${dot(S.profile)}<span class="pbl">${esc(PROFILES[S.profile].label)}</span>${svg('', 10, '<path d="M2.5 4 5 6.5 7.5 4"/>')}${away ? '<span class="paway"></span>' : ''}</button>`
        + (S.profMenu ? `<div class="profmenu"><div class="pmlist">${Object.keys(PROFILES).map((k, i) => { const P = PROFILES[k], n = needs(k), cur = k === S.profile, tip = `Projects under ${P.roots.join(', ')}. Agents and shells started there use ${Object.entries(P.env).map(([k, v]) => k + '=' + v).join(', ')}${P.agy ? '' : '. agy is off'}.`;
          // one highlighted row, moved by the keys and by the pointer alike; its trailing slot says what Enter does
          return `<button class="pmrow ${cur ? 'on' : ''} ${i === S.profI ? 'kb' : ''}" data-profile="${k}" data-pi="${i}" title="${esc(tip)}">${dot(k)}<span class="pmb"><span class="pml">${esc(P.label)}</span><span class="pme mono">${esc(P.roots.join('  '))}</span></span>${n ? `<span class="pmn w"><i></i>${n} need${n === 1 ? 's' : ''} you</span>` : `<span class="pmn">${lv(k)} live</span>`}<span class="pmc">${cur ? svg('', 10, CHECKS.pass) : i === S.profI ? '<kbd>↵</kbd>' : ''}</span></button>`; }).join('')}</div><div class="pmf"><span class="kh"><kbd>⌃P</kbd>next</span><span class="kh"><kbd>↑</kbd><kbd>↓</kbd>move</span><span class="kh"><kbd>esc</kbd>close</span></div></div>` : '');
    })();
  document.querySelectorAll('#segLayout button').forEach(b => b.classList.toggle('on', b.dataset.layout === S.layout));
  document.querySelectorAll('#segGone button').forEach(b => b.classList.toggle('on', b.dataset.gone === S.gone));
  const n = profSessions().filter(live).length;
  renderConnBar();
  const hb = $('histBtn'); if (hb) { hb.textContent = 'History'; hb.classList.toggle('on', !!S.hist); }
  const w = curWt(), meters = (USAGE[S.profile] || []).map((u, j) => `<span class="use" data-use="${j}">${meterHtml(u)}</span>`).join('');
  const chan = S.channel ? `<span class="channel">${esc(S.channel)}</span><span class="sep"></span>` : '';
  const skillWarn = S.pluginProblem ? `<span class="sep"></span><button class="skillwarn" data-act="openDiagnostics" title="${esc(S.pluginProblem)}">${mi(MI.warn, 12)}No chasm skill</button>` : '';
  const updHtml = typeof renderUpdateStatus === 'function' ? renderUpdateStatus() : '';
  $('status').innerHTML = `${chan}${connItem()}<span class="sep"></span><span>${n} live</span><span class="sep"></span>${resItem()}`
    + (w?.pr ? `<span class="sep"></span><span class="status-pr">PR ${prBadge(w)}</span>` : '')
    + skillWarn
    + `<span class="sp"></span><span class="experiments">${autoStatus()}<button data-act="simMenu" title="Prototype scenarios and experiments">Simulate…</button></span>${updHtml ? `${updHtml}<span class="sep"></span>` : ''}<span class="meters">${meters}</span>`;
}
function render() { renderChrome(); renderList(); renderMain(); chgFollow(); renderProcs(); }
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
