// ---------- wake-ups, automations and unattended runs ----------
const cap = x => x ? x[0].toUpperCase() + x.slice(1) : x;
const inMin = t => { const m = Math.round((t - Date.now()) / MIN); return m < 1 ? 'now' : m < 60 ? `in ${m} min` : ''; };
const fmtLeft = t => { const x = Math.max(0, Math.ceil((t - Date.now()) / 1000)); return `${Math.floor(x / 60)}:${String(x % 60).padStart(2, '0')}`; };
const fmtMins = m => m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60 ? (m % 60) + ' min' : ''}`.trim();
// an automation's session carries a clock; its tooltip names the automation and the run
const autoTip = s => { const a = autoNamed(s.auto.name), r = a.runs.find(x => x.n === s.auto.run); return `Automation ${a.name} · run ${s.auto.run}${r && r.slot ? ' · ' + whenAt(r.slot) : ''}\n${a.session === 'continue' ? 'Every run goes to this one session' : 'Each run gets a new session'}`; };
const autoMark = s => s.auto ? `<span class="amark" title="${esc(autoTip(s))}">${mi(MI.clock, 12)}</span>` : '';
// the chat header's mark: the next wake-up's time; a click lists them all
const wakeups = s => [...(s.hbeats || [])].sort((a, b) => a.next - b.next);
const wakes = s => (s.hbeats || []).filter(h => h.once);
function hbMark(s) {
  const l = wakeups(s), w = l[0]; if (!w) return '';
  const tip = l.length > 1 ? `${l.length} wake-ups, next at ${tHM(w.next)}` : w.once ? `Wakes the agent at ${tHM(w.next)}` : `Wakes the agent ${hbCad(w)}, next at ${tHM(w.next)}`;
  return `<span class="sep"></span><button class="hbm" data-act="hbMenu" title="${tip}">${mi(MI.clock, 12)}${tHM(w.next)}</button>`;
}
// why a due wake hasn't reached the agent yet
const pendWhy = s => busy(s) ? 'waits for the running turn to end' : s.state === 'approval' ? 'waits for the open request' : s.queue.length ? 'waits behind your queued prompts' : 'about to be sent';
function wakeRow(s, h) {
  const left = inMin(h.next), due = h.pending || h.next <= Date.now();
  const facts = h.once ? '' : `<div class="hbf">${cap(hbCad(h))}</div><div class="hbf">${h.runs}${h.max ? ` of ${h.max}` : ''} run${h.runs === 1 && !h.max ? '' : 's'}${h.until ? ` · ends ${tHM(h.until)}` : ''}</div>`;
  const note = due ? `<div class="hbx w">${mi(MI.clock, 11)}Due: ${pendWhy(s)}</div>` : h.coalesced ? `<div class="hbx">Last coalesced at ${tHM(h.coalesced)}: a wake was already waiting</div>` : '';
  return `<div class="hbr"><div class="hbt"><span class="hbw">${tHM(h.next)}</span>${left && !due ? `<span class="hbf">${left}</span>` : ''}${h.once ? '' : `<span class="hbf mono">${esc(h.name)}</span>`}<span class="sp"></span><button class="btn hbstop" data-mact="hbStop" data-v="${esc(h.name)}" title="The agent won't be woken for it">Cancel</button></div>${facts}<div class="hbp">${esc(h.prompt)}</div>${note}</div>`;
}
const hbPopHtml = s => `<div class="hbpop"><div class="mh">Wake-ups</div>${wakeups(s).map(h => wakeRow(s, h)).join('<hr>')}</div>`;
// where the agent set a wake-up: when it comes, and Cancel while it hasn't
function wakeSetHtml(s, m) {
  const h = m.wake, left = inMin(h.next);
  const st = h.fired ? `Woke the agent at ${tHM(h.fired)}` : h.cancelled ? `Cancelled at ${tHM(h.cancelled)}` : `Wakes the agent at ${tHM(h.next)}${left ? ` · ${left}` : ''}`;
  const act = h.fired || h.cancelled ? '' : `<button class="link" data-act="wakeCancel" data-v="${esc(h.name)}">Cancel</button>`;
  return `<div class="wakeset${h.fired || h.cancelled ? ' over' : ''}">${mi(MI.clock, 13)}<span class="w">${st}</span><span class="wp">${esc(h.prompt)}</span>${act}</div>`;
}
// a due wake-up reaches the agent once nothing is in its way
function wakeFire(s, h) {
  h.fired = Date.now(); s.hbeats = s.hbeats.filter(x => x !== h);
  s.msgs.push(wakeMsg(h));
  reply(s, h.then || 'Checked.', []);
}
function wakeCancel(s, name) {
  const h = s.hbeats.find(x => x.name === name); if (!h) return;
  h.cancelled = Date.now(); s.hbeats = s.hbeats.filter(x => x !== h); renderMain(true);
  toast('Cancelled the wake-up', "The agent won't be woken for it");
}
// A session an automation started is unattended until Take over, which lasts until the end of the turn
function unattBanner(s) {
  const a = autoNamed(s.auto.name);
  if (s.unatt.taken) return `<div class="banner taken">${mi(MI.agent)}<span>You took over this <span class="mono">${esc(a.name)}</span> run. Requests wait for you ${busy(s) || s.state === 'approval' ? 'until this turn ends' : 'through your next turn'}${a.session === 'continue' ? '; the next run is unattended again' : ''}.</span></div>`;
  return `<div class="banner unatt">${mi(MI.clock)}<span>Unattended run</span><span class="dim">·</span><span class="mono">${esc(a.name)}</span><span class="dim">· run ${s.auto.run} · requests are denied after ${esc(a.answerWithin.replace('m', ' min'))}</span><span class="link" data-act="takeover">Take over</span></div>`;
}
// the countdown on a request nobody has answered yet
const unattWait = (s, m) => s.unatt && !s.unatt.taken && m.until ? `<div class="uwait">${mi(MI.clock, 12)}<span>Unattended run: chasm denies this in <b data-until="${m.until}">${fmtLeft(m.until)}</b> unless you answer. Answering here answers this request only.</span><span class="sp"></span><span class="link" data-act="takeover">Take over</span></div>` : '';
// a prompt chasm sent: a wake-up or an automation run, never a person's words
function chasmPromptHtml(s, m, i) {
  if (m.src.k === 'wake') { const [head, ...body] = m.user.split('\n'); return `<div class="uwrap gp" data-mi="${i}"><span class="ulab gsrc"><b>Chasm</b>${mi(MI.clock, 11)}Wake-up</span><div class="user chasm"><div class="gh">${esc(head)}</div>${userText(s, body.join('\n'))}</div></div>`; }
  const hbk = m.src.k === 'hb', ls = m.user.split('\n');
  const [head, body, foot] = hbk ? [ls[0], ls.slice(1, -1).join('\n'), ls[ls.length - 1]] : (([h, ...r]) => [h, r.join('\n\n'), ''])(m.user.split('\n\n'));
  const lab = hbk ? `${mi(MI.clock, 11)}Wake-up <span class="mono">${esc(m.src.name)}</span> · run ${m.src.run}` : `${mi(MI.clock, 11)}Automation <span class="mono">${esc(m.src.name)}</span> · run ${m.src.run}`;
  return `<div class="uwrap gp" data-mi="${i}"><span class="ulab gsrc"><b>Chasm</b>${lab}</span><div class="user chasm"><div class="gh">${esc(head)}</div>${userText(s, body)}${foot ? `<div class="gf">${inline(foot)}</div>` : ''}</div></div>`;
}
function autoDeny(s) {
  const m = s.msgs.pop(), a = autoNamed(s.auto.name);
  s.msgs.push({ receipt: 'denied', cmd: m.cmd, by: 'chasm', why: `unattended, ${a.answerWithin.replace('m', ' min')}` });
  reply(s, m.then ? m.then.chasm : 'Skipped that step: the request was denied because nobody was there to approve it.');
  render();
}
// the status bar stands in for the app menu's Automations item
const autoStatus = () => { const l = AUTOS.filter(a => PROJECTS.find(p => p.id === a.project).profile === S.profile), nx = l.filter(a => a.cadence && !a.paused).sort((a, b) => a.next - b.next)[0]; return `<button class="autobtn" data-act="autosOpen" title="Automations (⌥⌘A)">${mi(MI.clock, 11)}Automations${nx ? ` · next ${tHM(nx.next)}` : ''}</button><span class="sep"></span>`; };
// the end of a turn ends Take over, and the end of a run's turn ends the run
function autoTurnEnd(s) {
  if (s.unatt) s.unatt.taken = false;
  const r = autoNamed(s.auto.name).runs.find(x => x.st === 'running' && x.sid === s.id);
  if (r) { r.st = 'done'; r.dur = Math.max(1, Math.round((Date.now() - r.slot) / MIN)); if (S.autoOpen) renderAutos(); }
}

// The automations sheet: one row per automation, expanding to its definition and its runs. Agents create and edit
// automations through the CLI, so the sheet has no form.
const RUNST = {
  done: ['Done', 'ok'], failed: ['Failed', 'bad'], running: ['Running', 'run'], missed: ['Missed', 'dim'], skipped_overlap: ['Skipped: overlap', 'dim'],
  skipped_precheck: ['Skipped: precheck', 'dim'], coalesced: ['Coalesced', 'dim'], dropped: ['Dropped', 'dim'],
};
const TRIG = { schedule: 'Schedule', catch_up: 'Catch-up', run_now: 'Run now', input: 'Input' };
const runChip = r => `<span class="rst ${RUNST[r.st][1]}" title="${r.st}">${r.st === 'running' ? GLYPH.running() : ''}${RUNST[r.st][0]}</span>`;
const autoNext = a => a.paused ? '<span class="dim">Paused</span>' : !a.cadence ? '<span class="dim" title="Runs only on Run now or chasm automation run">—</span>' : `${whenAt(a.next)}${inMin(a.next) ? ` <span class="dim">${inMin(a.next)}</span>` : ''}`;
function openAutos() { S.autoOpen = S.autoOpen || { sel: null, all: false }; $('autodlg').classList.add('on'); renderAutos(); }
function closeAutos() { S.autoOpen = null; $('autodlg').classList.remove('on'); }
function autoRunNow(a) {
  const act = a.runs.find(r => r.st === 'running');
  if (act) { a.runs.unshift({ slot: Date.now(), trig: 'run_now', st: 'dropped', why: `Run ${act.n} was still running` }); toast(`Dropped: run ${act.n} of ${a.name} is active`, 'A run asked for while another is active is dropped, not queued'); return renderAutos(); }
  const n = Math.max(...a.runs.filter(r => r.n).map(r => r.n)) + 1, r = { n, slot: Date.now(), trig: 'run_now', st: 'running', why: a.session === 'continue' ? 'Waiting for its session to be free' : 'Setting up the session' };
  a.runs.unshift(r); toast(`Started ${a.name}, run ${n}`, a.session === 'continue' ? 'In its session, as soon as nothing else is running there' : 'In a new session, unattended; the precheck is skipped');
  setTimeout(() => { r.st = 'done'; r.dur = 1; r.why = 'Nothing new to do'; if (S.autoOpen) renderAutos(); }, 8000);
  renderAutos();
}
function autoDef(a) {
  const kv = [
    ['Worktree', a.worktree === 'new' ? (a.session === 'continue' ? 'New, created once and reused' : 'New for each run') : a.worktree === 'main' ? 'Main checkout' : `<span class="mono">${esc(a.worktree)}</span>`],
    ['Session', a.session === 'continue' ? 'Every run continues one session' : 'New for each run'],
  ];
  if (a.cron) kv.push(['Schedule', `<span class="mono">cron "${esc(a.cron)}"</span>`]);
  if (a.cadence) kv.push(['Catch-up', `Runs a missed slot up to ${esc(a.catchUp.replace('h', ' h'))} late`]);
  if (a.precheck) kv.push(['Precheck', `<span class="mono">${esc(a.precheck)}</span>`]);
  if (a.acceptsInput) kv.push(['Input', `<span class="mono">chasm automation run ${esc(a.name)} --input -</span>`]);
  kv.push(['Limits', `Turns stop after ${esc(a.maxTurn.replace('h', ' h'))}. Unanswered requests are denied after ${esc(a.answerWithin.replace('m', ' min'))}.`]);
  kv.push(['Created', `${whenAt(a.created)}, by an agent in “${esc(a.createdBy)}”`]);
  return `<div class="audef">${kv.map(([k, v]) => `<span class="k">${k}</span><span class="v">${v}</span>`).join('')}</div>`;
}
function autoRuns(a) {
  const sess = autoSess, why = autoWhy;
  return `<div class="aruns"><div class="arh"><span>Slot</span><span>Trigger</span><span>Status</span><span>Took</span><span></span></div>${a.runs.map(r => `<div class="arr ${r.st === 'running' ? 'on' : ''}"><span>${whenAt(r.slot)}${r.n ? ` <span class="dim">· run ${r.n}</span>` : ''}</span><span class="dim">${TRIG[r.trig]}</span><span class="ars">${runChip(r)}${why(r) ? `<span class="why">${esc(why(r))}</span>` : ''}</span><span class="dim">${r.dur ? fmtMins(r.dur) : r.st === 'running' ? since(r.slot) : ''}</span><span class="ago">${sess(r)}</span></div>`).join('')}</div>`;
}
const autoSess = r => { const x = r.sid && SESSIONS.find(y => y.id === r.sid); return x ? `<span class="link" data-act="autoGo" data-v="${x.id}">${live(x) ? 'Open session' : 'Transcript'}</span>` : ''; };
const autoWhy = r => [r.fresh ? 'New session, since the last one was archived' : '', r.why || ''].filter(Boolean).join(' · ');
const AUFOOT = () => `<div class="aufoot">${mi(MI.info, 12)}<span>Agents create and change automations with <span class="mono">chasm automation</span>. To add one or change a schedule or prompt, ask an agent.</span></div>`;
// one automation: what it is, how it's doing, and its newest runs; the whole history is a step further
function autoDetail(a) {
  const O = S.autoOpen, p = PROJECTS.find(x => x.id === a.project), last = a.runs.find(r => r.st !== 'dropped'), act = a.runs.find(r => r.st === 'running');
  const live1 = a.session === 'continue' && a.sid && SESSIONS.find(x => x.id === a.sid);
  const head = `<div class="auh dh"><button class="aback" data-act="autoBack" title="Back (esc)">${mi(MI.chev, 11)}Automations</button><span class="sp"></span><button class="ib" data-act="autoClose" title="Close">${mi(MI.x, 13)}</button></div>`;
  const title = `<div class="adt"><div class="adn"><span class="mono">${esc(a.name)}</span>${a.cadence ? `<span class="abadge ${a.paused ? 'p' : ''}">${a.paused ? 'Paused' : 'Active'}</span>` : ''}<span class="sp"></span>${a.cadence ? `<button class="btn quiet" data-act="autoPause" data-v="${a.name}">${a.paused ? 'Resume' : 'Pause'}</button>` : ''}<button class="btn" data-act="autoRun" data-v="${a.name}">Run now</button></div>
    <div class="ads">${esc(p.name)}<span class="dot">·</span>${hbHtml(a.harness)}${hname(a.harness)} <span class="mono">${esc(a.mode)}</span><span class="dot">·</span>${a.cadence ? esc(a.cadence) : 'No schedule'}${a.acceptsInput ? '<span class="dot">·</span>Takes input' : ''}</div></div>`;
  const cell = (k, v) => `<div class="asc"><span class="k">${k}</span><span class="v">${v}</span></div>`;
  const strip = `<div class="astrip">${cell('Last run', last ? `${runChip(last)}<span class="dim">${whenAt(last.slot)}</span>` : '<span class="dim">Never run</span>')}${cell('Next run', autoNext(a))}${cell('Session', live1 ? `<span class="link" data-act="autoGo" data-v="${a.sid}">${esc(live1.title)}</span>` : a.session === 'continue' ? 'One, made on the first run' : '<span class="dim">New for each run</span>')}</div>`;
  if (O.all) return head + title + `<div class="aubody"><div class="ahh"><span>All ${a.runs.length} runs</span><span class="sp"></span><button class="link" data-act="autoAll">Back to ${esc(a.name)}</button></div>${autoRuns(a)}</div>` + AUFOOT();
  const recent = a.runs.slice(0, 5).map(r => `<div class="arc ${r.st === 'running' ? 'on' : ''}"><div class="arc1">${runChip(r)}<span class="sp"></span><span class="dim">${whenAt(r.slot)}${r.n ? ` · run ${r.n}` : ''}</span></div>${autoWhy(r) || r.trig !== 'schedule' ? `<div class="arc2">${r.trig !== 'schedule' ? `<span>${TRIG[r.trig]}</span>` : ''}${autoWhy(r) ? `<span>${esc(autoWhy(r))}</span>` : ''}</div>` : ''}<div class="arc3"><span class="dim">${r.dur ? fmtMins(r.dur) : r.st === 'running' ? since(r.slot) : ''}</span><span class="sp"></span>${autoSess(r)}</div></div>`).join('');
  const promptOpen = O.prompt;
  return head + title + strip + `<div class="aubody"><div class="adgrid"><div class="adl">
      <div class="ahh"><span>Prompt</span><span class="sp"></span>${a.prompt.length > 220 ? `<button class="link" data-act="autoPrompt">${promptOpen ? 'Show less' : 'Show all'}</button>` : ''}</div><div class="aup ${promptOpen ? 'o' : ''}">${esc(a.prompt)}</div>
      <div class="ahh"><span>Settings</span></div>${autoDef(a)}</div>
    <div class="adr"><div class="ahh"><span>Recent runs</span><span class="sp"></span>${a.runs.length > 5 ? `<button class="link" data-act="autoAll">All ${a.runs.length}</button>` : ''}</div>${recent || '<div class="dim">No runs yet</div>'}</div></div></div>` + AUFOOT();
}
function renderAutos() {
  const O = S.autoOpen, apk = a => PROJECTS.find(p => p.id === a.project).profile, list = AUTOS.filter(a => (multi() && S.autoAllProf) || apk(a) === S.profile);
  const sel = O.sel && list.find(a => a.name === O.sel);
  $('autoBody').classList.toggle('det', !!sel);
  if (sel) return $('autoBody').innerHTML = autoDetail(sel);
  const head = `<div class="auh"><h2>Automations</h2>${multi() ? `<span class="dim">${S.autoAllProf ? 'Every profile' : PROFILES[S.profile].label + ' profile'}</span><button class="aptog ${S.autoAllProf ? 'on' : ''}" data-act="autoAllProf" title="Automations run in their project's profile, whichever profile you are in">All profiles</button>` : ''}<span class="sp"></span><button class="ib" data-act="autoClose" title="Close (esc)">${mi(MI.x, 13)}</button></div>`;
  if (!list.length) return $('autoBody').innerHTML = head + `<div class="auempty">${mi(MI.clock, 20)}<div class="t">No automations in this profile</div><div class="d">To run something on a schedule, ask an agent to set one up, for example “triage new issues every hour” or “check for flaky tests every weekday at 7”. The agent creates it with <span class="mono">chasm automation add</span>, and it appears here.</div></div>`;
  $('autoBody').innerHTML = head + `<div class="aucols"><span>Name</span><span>Schedule</span><span>Session</span><span>Next run</span><span>Last run</span><span></span></div><div class="aulist">${list.map(a => {
    const last = a.runs.find(r => r.st !== 'dropped'), p = PROJECTS.find(x => x.id === a.project);
    return `<div class="aur ${a.paused ? 'paused' : ''}"><div class="aurow" data-act="autoSel" data-v="${a.name}"><span class="an"><span class="mono">${esc(a.name)}</span><small>${apk(a) !== S.profile ? pdot(apk(a)) + ' ' : ''}${esc(p.name)}${a.acceptsInput ? ' · Takes input' : ''}</small></span><span>${a.cadence ? esc(a.cadence) : '<span class="dim" title="Runs only on Run now or chasm automation run">No schedule</span>'}</span><span><span class="smode" title="${a.session === 'continue' ? 'Every run goes to one session' : 'Each run starts a new session'}">${a.session}</span></span><span>${autoNext(a)}</span><span class="al">${last ? `${runChip(last)}<span class="dim">${whenAt(last.slot)}</span>` : '<span class="dim">Never run</span>'}</span><span class="aa">${a.cadence ? `<button class="btn quiet" data-act="autoPause" data-v="${a.name}">${a.paused ? 'Resume' : 'Pause'}</button>` : ''}<button class="btn" data-act="autoRun" data-v="${a.name}">Run now</button>${mi(MI.chev, 11, 'cv')}</span></div></div>`;
  }).join('')}</div>` + AUFOOT();
}

function sessionRow(s, level, ctx, snip) {
  const w = wtOf(s);
  const k = profOf(s), pk = projOf(w).profile, other = pk !== k ? ` · ${esc(PROFILES[pk].label)} project` : '';
  const ctxLine = ctx ? `<div class="sctx">${ctx === 'wt' ? '' : esc(projLabel(projOf(w))) + ' › '}<span class="mono">${esc(w.name)}${w.detached ? ' (detached)' : ''}</span>${w.deleted ? ` · ${removedLabel(w)}` : ''}${other}</div>` : '';
  const title = isUntitled(s) ? 'New session' : s.title;
  const chosen = isChosen(s.id);
  return `<div class="srow l${level} ${live(s) ? '' : 'closed'} ${w.deleted ? 'ro' : ''} ${s.draft ? 'draft' : ''} ${isSel(s) || chosen ? 'sel' : ''} ${chosen ? 'multi-sel' : ''}" data-sel="${s.id}">
    ${statusIcon(s)}
    <div class="sbody"><div class="stitle">${hl(title)}</div>${ctxLine}${snip ? `<div class="snip">${snip}</div>` : ''}</div>
    ${k !== S.profile ? pdot(k) : ''}${autoMark(s)}<span class="time">${fmtAgo(s.ago)}</span>${hb(s)}</div>`;
}
// Sidebar helpers: toggle, untitled check, multi-select, removed label, sort helpers
const isUntitled = s => !!(s && (s.draft || (s.title === 'New session' && !(s.msgs || []).some(m => m.user !== undefined))));
const isChosen = id => Array.isArray(S.chosen) && S.chosen.includes(id);
const removedLabel = w => w.removedBy === 'unlisted' ? 'unlisted' : w.removedBy === 'missing' ? 'missing' : 'removed';
const SORT_ICON = '<path d="M4.5 2.5v11M2.5 11.5l2 2 2-2M2.5 4.5l2-2 2 2M9 4h4.5M9 8h4.5M9 12h4.5"/>';
function toggleSidebar() {
  S.sidebarHidden = !S.sidebarHidden;
  const body = document.querySelector('.body');
  if (body) body.classList.toggle('side-hidden', !!S.sidebarHidden);
  const tog = $('sideTog');
  if (tog) tog.title = S.sidebarHidden ? 'Show sidebar (⌃⌘S)' : 'Hide sidebar (⌃⌘S)';
  if (typeof renderChrome === 'function') renderChrome();
  if (typeof renderTabs === 'function') renderTabs();
}
// Collapsible Automations section at the top of the sidebar (automations.rs)
function automationsSectionHtml() {
  const list = AUTOS.filter(a => {
    const p = PROJECTS.find(x => x.id === a.project);
    return p && p.profile === S.profile;
  });
  if (!list.length) return '';
  const folded = !!S.automationsFolded;
  let needs = 0, news = 0;
  const rowsHtml = list.map(a => {
    const last = a.runs.find(r => r.st !== 'dropped') || a.runs[0];
    const sess = last && last.sid ? SESSIONS.find(x => x.id === last.sid) : null;
    const asks = sess && live(sess) && needsYou(sess);
    const running = last && last.st === 'running';
    const failed = last && last.st === 'failed';
    const unread = sess && live(sess) && sess.done;
    if (asks || failed) needs++;
    else if (unread) news++;
    let glyph, timeText, timeCls = '', note = '', noteCls = '';
    if (a.paused) {
      glyph = `<svg class="sg g-off" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><path d="M6 4.5v7M10 4.5v7"/></svg>`;
      timeText = 'Paused';
    } else if (asks) {
      glyph = statusIcon(sess);
      timeText = fmtAgo(sess.ago);
      timeCls = 'w';
      note = last.why || 'Waiting for you';
      noteCls = 'w';
    } else if (running) {
      glyph = workingGlyph('', 'Running');
      timeText = last.slot ? fmtRun((Date.now() - last.slot) / 1000) : 'now';
      timeCls = 'r';
      if (last.why) note = last.why;
    } else if (failed) {
      glyph = GLYPH.failed();
      timeText = last.slot ? fmtAgo(Math.max(0, Math.round((Date.now() - last.slot) / 60e3))) : '';
      note = last.why || 'Failed';
      noteCls = 'bad';
    } else if (last) {
      glyph = GLYPH.done();
      timeText = last.slot ? fmtAgo(Math.max(0, Math.round((Date.now() - last.slot) / 60e3))) : '';
      if (last.why) note = last.why;
    } else {
      glyph = mi(MI.clock, 13);
      timeText = a.next ? wakesIn(a.next) : '';
    }
    const wt = sess ? wtOf(sess) : null;
    const diffHtml = wt && wt.diff && wt.diff.some(Boolean) ? diffStat(wt, 120) : '';
    const sel = S.autoOpen && S.autoOpen.sel === a.name ? 'sel' : '';
    const l2 = (note || diffHtml) ? `<div class="auto-l2">${diffHtml}<span class="auto-note ${noteCls}">${esc(note)}</span></div>` : '';
    const tip = [a.name, a.cadence || 'Manual', note].filter(Boolean).join('\n');
    return `<div class="fa ln auto-row ${sel} ${a.paused ? 'dim' : ''} ${asks || unread ? 'marked' : ''}" data-mkey="auto-${esc(a.name)}" data-auto-open="${esc(a.name)}" data-auto-menu="${esc(a.name)}" title="${esc(tip)}">`
      + `<div class="l1"><span class="tic">${glyph}</span><span class="ftt">${esc(a.name)}</span><span class="time ${timeCls}">${esc(timeText)}</span>`
      + `<button class="ib auto-run" data-auto-run-side="${esc(a.name)}" title="Run now">${mi(IC_PLAY, 11)}</button></div>${l2}</div>`;
  }).join('');
  const pills = folded
    ? `${needs > 0 ? `<span class="npill">${mi(MI.shield, 11)}${needs} need${needs === 1 ? 's' : ''} you</span>` : ''}${news > 0 ? `<span class="newpill-auto">${news} new</span>` : ''}`
    : '';
  return `<div class="fp auto-head" data-mkey="sec-automations" data-auto-toggle="1" data-folded="${folded ? '1' : '0'}">`
    + `<span class="fchev">${chev(!folded, 'sec-automations')}</span>`
    + `<span class="auto-tile">${mi(IC_AUTO, 12)}</span>`
    + `<span class="fname">Automations</span>`
    + `<span class="auto-cnt">${list.length}</span>`
    + `${pills}</div>`
    + (folded ? '' : `<div class="fbody auto-body" data-mkey="body-automations">${rowsHtml}</div>`);
}

function syncSortBtn() {
  const b = $('sortBtn'); if (!b) return;
  const act = S.sort === 'activity';
  b.classList.remove('on');
  b.title = act ? 'Sorted by activity' : 'Sorted as you arranged it';
  b.innerHTML = mi(act ? MI.clock : SORT_ICON, 14);
}
const wtAgo = (w, all) => {
  const ss = (all || SESSIONS).filter(s => s.wt === w.id && live(s));
  if (ss.length) return Math.min(...ss.map(s => s.ago ?? 9e9));
  const c = typeof CLEAN !== 'undefined' && CLEAN[w.id];
  return c && c.act !== undefined ? c.act : 9e9;
};
function orderByIds(items, keyFn, ids) {
  if (!Array.isArray(ids) || !ids.length) return items;
  const pos = new Map(ids.map((id, i) => [id, i]));
  return [...items].sort((a, b) => (pos.has(keyFn(a)) ? pos.get(keyFn(a)) : 1e6) - (pos.has(keyFn(b)) ? pos.get(keyFn(b)) : 1e6));
}
function sortWtCards(cards, pid, all) {
  if (S.sort === 'activity') {
    if (S.sortHeld && S.sortHeld.cards && S.sortHeld.cards[pid]) return orderByIds(cards, w => w.id, S.sortHeld.cards[pid]);
    return [...cards].sort((a, b) => wtAgo(a, all) - wtAgo(b, all));
  }
  const ord = S.wtOrder && S.wtOrder[pid];
  return ord ? orderByIds(cards, w => w.id, ord) : cards;
}
function captureSortHeld() {
  const cards = {}, lines = {};
  document.querySelectorAll('#list .wtc[data-wt-id]').forEach(el => {
    const pid = el.dataset.pid, wid = el.dataset.wtId;
    if (pid && wid) (cards[pid] = cards[pid] || []).push(wid);
    el.querySelectorAll('[data-sel]').forEach(r => {
      (lines[wid] = lines[wid] || []).push(r.dataset.sel);
    });
  });
  S.sortHeld = { cards, lines };
}
// History covers the current profile; "All profiles" adds the others, each row marked with its profile's
// colour. Opening one switches to its profile.
const allProf = () => multi() && S.allProf;
const allProfBtn = () => multi() ? `<button class="aptog ${S.allProf ? 'on' : ''}" data-act="allProf" title="${S.allProf ? `Show only ${esc(PROFILES[S.profile].label)}` : 'Include the other profiles'}">All profiles</button>` : '';

// Focus: every project is one row with a pip per agent; only the current project unfolds, into worktrees and their agents.
// selecting an agent unfolds its project; only a click on the header folds it again
const fOpen = pid => S.fopen[pid] !== undefined ? S.fopen[pid] : pid === curProj();
function termTitle(w) {
  const W = fitChat(w); return W.list.length ? [...new Set(W.list.map(winName))].join(' · ') : 'zsh';
}
// Compact worktree 2-line row (compact.rs): 1-agent worktree with no separate shells/strays collapses into 2 lines.
function compactWtRow(w, s, W, workerItems, active) {
  const n = reg(s), st = sttOf(s), k = waitOf(s), on = !!isSel(s) && W.cur === chatWin(W, s.id), chosen = isChosen(s.id) || S.chosenWorktrees.includes(w.id);
  if (on) S.rowOn = s.id;
  const rc = ['running', 'queued', 'idle', 'off', 'bg', 'stopped', 'setup'].includes(k) ? 'recede' : '';
  const dft = hasDraft(s) ? `<span class="dft" title="Has an unsent draft">${mi(MI.pencil, 11)}</span>` : '';
  const arch = canArchive(s);
  const stripW = s.draft ? 23 : (arch ? 44 : 23);
  const acts = s.draft
    ? `<span class="racts"><button class="ib" data-dclose="${s.id}" title="Close this new session (⌃F q)">${mi(MI.x, 11)}</button></span>`
    : `<span class="racts"><button class="ib" data-row="${s.id}" title="Session actions">${mi(MI.more, 12)}</button>${arch ? `<button class="ib" data-archive="${s.id}" title="Archive">${mi(MI.check, 12)}</button>` : ''}</span>`;
  const key = 's:' + s.id, chips = lineChips(jobsAt(key), key);
  const title = isUntitled(s) ? 'New session' : s.title;
  const pr = w.pr;
  const ic = pr ? `<span class="wic ${pr.state === 'merged' ? 'merged' : pr.checks === 'fail' ? 'bad' : pr.state}">${mi(MI.pr, 12)}</span>` : `<span class="wic">${mi(noGit(w) ? MI.folder : MI.branch, 12)}</span>`;
  const wLabel = (noGit(w) ? projOf(w).path : w.name) + (w.detached ? ' (detached)' : '');
  const hasW = workerItems && workerItems.length > 0;
  const foldedW = hasW && workersFolded(s.id, workerItems);
  const foldPart = hasW ? `<span class="compact-wfold"><button class="worker-toggle compact-wtog" data-workers="${s.id}" title="${foldedW ? 'Show' : 'Fold'} workers">${chev(!foldedW, 'workers-' + s.id)}</button>${foldedW ? workerBadge(s.id, workerItems, true) : ''}</span>` : '';
  const landed = landedTag(w);
  const stats = landed ? '' : (wtTag(w) || diffStat(w, 60));
  const canDrag = S.sort !== 'activity' && !w.main;
  const dragAttr = canDrag ? ` draggable="true" data-drag-wt="${esc(w.id)}" data-drag-pid="${esc(w.project)}"` : '';
  return `<div class="wtc compact-card ${active ? 'on' : ''}${S.chosenWorktrees.includes(w.id) ? ' wt-chosen' : ''}" data-mkey="wt-${esc(w.id)}" data-wt-id="${esc(w.id)}" data-pid="${esc(w.project)}"${dragAttr}>`
    + `<div class="fa ln compact-row t-${st} ${attnRank(s) < 2 ? 'attention' : ''} ${rc} ${on || chosen ? 'sel' : ''} ${chosen ? 'multi-sel' : ''} ${chips ? 'chips' : ''}" data-sel="${s.id}" data-wtm="${esc(w.id)}" data-mkey="row-${esc(s.id)}">`
    + `<div class="l1"><span class="gn" title="⌥${n}">${n < 10 ? n : ''}</span><span class="tic">${statusIcon(s)}</span>${hb(s)}<span class="ftt">${esc(title)}</span>${foldPart}${dft}${armedMark(s)}${chips}<span class="tail" style="min-width:${stripW}px">${slotTime(s)}</span>${acts}</div>`
    + `<div class="compact-l2"><span class="tic">${ic}</span><span class="wname">${esc(wLabel)}</span>${prBadge(w)}${issueBadge(w)}${stats}${landed}${behindTag(w)}${deviceMark(w)}</div>`
    + `${nativeRows(s)}</div>`
    + `${hasW && !foldedW ? workerRows(s.id, workerItems, true) : ''}</div>`;
}
// A worktree is a card: its branch, PR, diff and latest activity once, then a line per window in tab-strip order,
// agents and shells alike. Lines carry the ⌥ numbers; the line shown in the panes is the selected one.
function wtCard(w, ls, groups = new Map(), nestedIds = new Set()) {
  const W = fitChat(w), mine = ls.filter(s => s.wt === w.id && !nestedIds.has(s.id)), here = curWt() === w, lines = [];
  const leads = mine.filter(s => groups.has(s.id));
  const hasShells = W.list.some(L => !chatLeaves(L.root).length);
  const hasStrays = S.outsideProcesses && jobsIn(w).some(j => j.role === 'stray');
  const active = here || leads.some(s => groups.get(s.id).some(x => isSel(x.s)));
  if (S.compactWorktrees && mine.length === 1 && !hasShells && !hasStrays) {
    return compactWtRow(w, mine[0], W, groups.get(mine[0].id), active);
  }
  const addAgent = (s, i) => lines.push(leadLine(s, agentLine(s, W, i), groups.get(s.id), leads.length > 1));
  const badge = leads.length === 1 ? workerBadge(leads[0].id, groups.get(leads[0].id)) : '';
  if (S.sort === 'activity') {
    let ord = [...mine];
    if (S.sortHeld && S.sortHeld.lines && S.sortHeld.lines[w.id]) ord = orderByIds(ord, s => s.id, S.sortHeld.lines[w.id]);
    else ord.sort((a, b) => (a.ago ?? 9e9) - (b.ago ?? 9e9));
    ord.forEach(s => addAgent(s, chatWin(W, s.id)));
    W.list.forEach((L, i) => { if (!chatLeaves(L.root).length) lines.push(shellLine(w, W, L, i, here)); });
  } else {
    W.list.forEach((L, i) => {
      const cs = chatLeaves(L.root);
      if (!cs.length) return lines.push(shellLine(w, W, L, i, here));
      cs.forEach(n => { const s = mine.find(x => x.id === n.sid); if (s) addAgent(s, i); });
    });
    for (const s of mine) if (chatWin(W, s.id) < 0) addAgent(s, -1);
  }
  if (S.outsideProcesses) lines.push(...jobsIn(w).filter(j => j.role === 'stray').map(strayLine));
  const pr = w.pr, ic = pr ? `<span class="wic ${pr.state === 'merged' ? 'merged' : pr.checks === 'fail' ? 'bad' : pr.state}">${mi(MI.pr, 13)}</span>` : `<span class="wic">${mi(noGit(w) ? MI.folder : MI.branch, 13)}</span>`;
  const canDrag = S.sort !== 'activity' && !w.main && lines.length > 0;
  const dragAttr = canDrag ? ` draggable="true" data-drag-wt="${esc(w.id)}" data-drag-pid="${esc(w.project)}"` : '';
  const wLabel = (noGit(w) ? projOf(w).path : w.name) + (w.detached ? ' (detached)' : '');
  const isMerged = !!(w.merged || (pr && pr.state === 'merged'));
  const wtChosen = S.chosenWorktrees.includes(w.id);
  const wacts = S.offline
    ? `<button class="ib" data-wtmore="${w.id}" title="Worktree actions">${mi(MI.more, 12)}</button>`
    : `<button class="ib" data-wtagent="${w.id}" title="New agent here">${mi(MI.agent, 12)}</button><button class="ib" data-wtterm="${w.id}" title="New shell here">${mi(MI.term, 12)}</button><button class="ib" data-wtmore="${w.id}" title="Worktree actions">${mi(MI.more, 12)}</button>`;
  const landed = landedTag(w);
  const stats = landed ? '' : diffStat(w, badge ? 84 : 0);
  const rowsWrap = lines.length ? `<div class="wt-rows">${lines.join('')}</div>` : '';
  return `<div class="wtc ${active ? 'on' : ''} ${lines.length ? '' : 'quiet'}${wtChosen ? ' wt-chosen' : ''}" data-mkey="wt-${esc(w.id)}" data-wt-id="${esc(w.id)}" data-pid="${esc(w.project)}"${dragAttr}><div class="wt-heading"><div class="wth${isMerged ? ' is-merged' : ''}${S.offline ? ' off' : ''}" data-gowin="${w.id}:" data-wtm="${w.id}">${ic}<span class="wname">${esc(wLabel)}</span>${prBadge(w)}${issueBadge(w)}${wtTag(w)}${stats}${landed}${behindTag(w)}${deviceMark(w)}<span class="wacts">${wacts}</span></div>${badge}</div>${rowsWrap}</div>`;
}
// a worktree has lines when it has a window, or a live agent shown in the sidebar
const hasLines = (w, ls) => ls.some(s => s.wt === w.id) || (S.outsideProcesses && STRAY.some(p => p.wt === w.id)) || fitChat(w).list.some(L => !chatLeaves(L.root).length || chatLeaves(L.root).some(n => ls.some(s => s.id === n.sid)));
function agentLine(s, W, i, isNested = false) {
  const n = reg(s), st = sttOf(s), k = waitOf(s), on = !!isSel(s) && (W.cur === i || isNested), chosen = isChosen(s.id);
  if (on) S.rowOn = s.id;
  // lines that need nothing from you recede, so the ones that do stand out
  const rc = ['running', 'queued', 'idle', 'off', 'bg', 'stopped', 'setup'].includes(k) ? 'recede' : '';
  const dft = hasDraft(s) ? `<span class="dft" title="Has an unsent draft">${mi(MI.pencil, 11)}</span>` : '';
  const arch = canArchive(s);
  const stripW = s.draft ? 23 : (arch ? 44 : 23);
  const acts = s.draft
    ? `<span class="racts"><button class="ib" data-dclose="${s.id}" title="Close this new session (⌃F q)">${mi(MI.x, 11)}</button></span>`
    : `<span class="racts"><button class="ib" data-row="${s.id}" title="Session actions">${mi(MI.more, 12)}</button>${arch ? `<button class="ib" data-archive="${s.id}" title="Archive">${mi(MI.check, 12)}</button>` : ''}</span>`;
  const key = 's:' + s.id, chips = lineChips(jobsAt(key), key);
  const title = isUntitled(s) ? 'New session' : s.title;
  const pk = projOf(wtOf(s)).profile, other = pk !== profOf(s) ? `<span class="prof-tag">· ${esc(PROFILES[pk].label)} project</span>` : '';
  const dragAttr = !isNested && S.sort !== 'activity' && i >= 0 ? ` draggable="true" data-drag-tab="${esc(s.wt)}:${i}" data-drag-sid="${esc(s.id)}"` : '';
  return `<div class="fa ln t-${st} ${attnRank(s) < 2 ? 'attention' : ''} ${rc} ${on || chosen ? 'sel' : ''} ${chosen ? 'multi-sel' : ''} ${chips ? 'chips' : ''}" data-sel="${s.id}" data-mkey="row-${esc(s.id)}"${dragAttr}><div class="l1"><span class="gn" title="⌥${n}">${n < 10 ? n : ''}</span><span class="tic">${statusIcon(s)}</span>${hb(s)}${autoMark(s)}<span class="ftt">${esc(title)}</span>${other}${dft}${armedMark(s)}${s.hidden ? `<span class="nwin" title="In no window; select it to open one">${mi(MI.winoff, 12)}</span>` : ''}${chips}<span class="tail" style="min-width:${stripW}px">${slotTime(s)}</span>${acts}</div>${nativeRows(s)}</div>`;
}
function shellLine(w, W, L, i, here) {
  const id = `win:${w.id}:${i}`, n = regId(id), on = here && W.cur === i, ts = leavesOf(L.root).map(x => TERMS[x]).filter(Boolean), k = leavesOf(L.root).length;
  if (on) S.rowOn = id;
  const key = `w:${w.id}:${i}`;
  const singleTid = ts.length === 1 && !S.offline ? ts[0].id : null;
  const dragAttr = S.sort !== 'activity' ? ` draggable="true" data-drag-tab="${esc(w.id)}:${i}"` : '';
  const closeBtn = singleTid ? `<span class="racts"><button class="ib term-close" data-close-shell="${esc(singleTid)}" title="Close">${mi(MI.x, 11)}</button></span>` : '';
  return `<div class="fa ln sh recede ${on ? 'sel' : ''}" data-gowin="${w.id}:${i}" data-mkey="sh-${esc(w.id)}-${i}"${dragAttr}><div class="l1"><span class="gn" title="⌥${n}">${n < 10 ? n : ''}</span><span class="tic">${mi(MI.term, 13)}</span><span class="hbsp"></span><span class="ftt">${esc(winName(L))}</span>${lineChips(jobsAt(key), key)}<span class="tail"${singleTid ? ' style="min-width:23px"' : ''}>${ts.some(t => t.dead) ? '<span class="ttag fail">failed</span>' : ''}${termFlag(ts)}${k > 1 ? `<span class="time">${k} panes</span>` : ''}</span>${closeBtn}</div></div>`;
}
// a process no chasm window started, found by its working directory: dim, unnumbered, and a click opens its menu
function strayLine(j) {
  return `<div class="fa ln stray recede" data-procmenu="${j.line}" data-mkey="stray-${j.pid}" title="${esc(j.cmd)} · pid ${j.pid} · not started by chasm, found by its working directory · started ${ago(j.start)} ago"><div class="l1"><span class="tic">${mi(MI.proc, 13)}</span><span class="ftt">${esc(j.cmd)}</span>${lineChips([j], j.line)}<span class="time">Outside Chasm</span></div></div>`;
}
// Focused, the sidebar holds only the project you're in. Going to another project (search, ⌃F Space, a needs-you
// pill) takes the focus along; what waits on you in the others stays one click away.
const focused = () => !!S.focus[S.profile] && PROJECTS.some(p => p.id === curProj());
function setFocus(on, pid) {
  S.focus[S.profile] = on;
  if (pid && pid !== curProj()) return jump(pid);
  render();
}
const waitingElsewhere = () => PROJECTS.filter(p => p.profile === S.profile && p.id !== curProj()).map(p => [p, waitingIn(p.id)]).filter(([, l]) => l.length);
function vFocus(all, projs) {
  let h = '';
  const fo = focused(), nw = fo ? waitingElsewhere().reduce((t, [, l]) => t + l.length, 0) : 0;
  if (fo) projs = projs.filter(p => p.id === curProj());
  for (const p of projs) {
    const ls = stable(inProj(all, p).filter(live)), cur = p.id === curProj(), open = fo || fOpen(p.id);
    const cnt = f => ls.filter(s => sttOf(s) === f).length, needs = ls.filter(needsYou).length, done = cnt('done'), run = cnt('running');
    const tws = WORKTREES.filter(w => w.project === p.id && !w.deleted && termsOf(w).length && !ls.some(s => s.wt === w.id));
    const nt = tws.reduce((n, w) => n + termsOf(w).length, 0);
    const inactive = !cur && ls.length === 0 && nt === 0;
    // folded, "needs you" is a button: one waiting agent opens directly, several open a list
    // unfolded, the rows show their own state, so the summary is left out
    const sum = open ? '' : needs ? `<button class="npill" data-needs="${p.id}" title="Show the agents waiting on you">${mi(MI.shield, 11)}${needs} need${needs === 1 ? 's' : ''} you</button>`
      : done ? `<span class="fsum d">${done} finished</span>` : run ? `<span class="fsum r">${run} working</span>` : `<span class="fsum">${ls.length ? ls.length + ' idle' : nt ? `${nt} terminal${nt === 1 ? '' : 's'}` : ''}</span>`;
    const pips = open ? '' : `<span class="pips">${ls.map(s => `<span class="pip ${isSel(s)}" ${needsYou(s) ? 'data-must="1"' : ''} data-sel="${s.id}" title="${esc(wtName(s))} · ${esc(isUntitled(s) ? 'New session' : s.title)}${timeWords(s) ? ' · ' + timeWords(s) : ''}">${statusIcon(s)}</span>`).join('')}${tws.map(w => { const id = 'wt:' + w.id; return `<span class="pip ${S.sel[S.profile] === id ? 'sel' : ''}" data-sel="${id}" title="${esc(w.name)} · ${esc(termTitle(w))}">${mi(MI.term, 12)}</span>`; }).join('')}</span>`;
    // folded, a runaway anywhere in the project shows on its header, so it is seen without unfolding
    const pw = WORKTREES.filter(w => w.project === p.id), ph = open ? null : worst(pw.flatMap(jobsIn));
    const tmp = p.temp && !p.home ? '<span class="ftmp" title="Not a project: it is listed while it has terminals or a new session open, and becomes a project when you send a first message in it">temporary</span>' : '';
    const plabel = projLabel(p);
    const dragProj = S.sort !== 'activity' && !fo ? ` draggable="true" data-drag-proj="${esc(p.id)}"` : '';
    const mutedMark = p.muted ? `<span class="pmuted" title="Notifications muted">${mi(IC_BELL_OFF, 12)}</span>` : '';
    const nameEl = S.renamingProject === p.id
      ? `<input class="prename" id="prename" value="${esc(plabel)}" spellcheck="false" autocomplete="off">`
      : `<span class="fname">${esc(plabel)}</span>${mutedMark}`;
    const pIcon = projectIconHtml(p, inactive);
    const hideChev = S.hideProjectChevrons && S.projectIcons;
    const isGit = !noGitProj(p) && !S.offline;
    const plusBtn = isGit && !fo && S.renamingProject !== p.id ? `<button class="ib proj-plus" data-proj-plus="${esc(p.id)}" title="Open branch or PR…">${mi(MI.plus, 12)}</button>` : '';
    const ghHtml = S.renamingProject === p.id ? '' : githubCountsHtml(p);
    // the other projects shrink to one count of what waits on you there; it opens the list of those agents
    const exit = !fo ? '' : (nw ? `<button class="npill" data-elsewhere="1" title="Agents waiting on you in other projects">${mi(MI.shield, 11)}${nw}</button>` : '') + `<button class="fexit" data-act="unfocus" title="Show every project">All projects</button>`;
    const tipPath = ls.length === 0 && nt === 0 ? `${p.path} · No sessions` : p.path;
    h += fo
      ? `<div class="fp cur foc" data-mkey="proj-${esc(p.id)}" data-proj="${p.id}" data-folded="0" title="${esc(tipPath)}"><span class="tic">${mi(MI.focus, 13)}</span>${pIcon}${nameEl}${tmp}${nw ? '' : ghHtml}${exit}</div>`
      : `<div class="fp ${cur ? 'cur' : ''} ${ls.length || nt ? '' : 'quiet'}${hideChev ? ' no-chev' : ''}${isGit ? ' has-plus' : ''}" data-mkey="proj-${esc(p.id)}" data-proj="${p.id}" data-ftoggle="${p.id}" data-folded="${open ? '0' : '1'}"${dragProj} title="${esc(tipPath)}">${hideChev ? '' : `<span class="fchev" data-fchev="${p.id}">${chev(open, 'proj-' + p.id)}</span>`}${pIcon}${nameEl}${tmp}${pips}${ghHtml}${heatChip(ph, true)}${sum}${plusBtn}</div>`;
    if (!open) continue;
    // All quiet linked worktrees collapse behind "N quiet worktrees" (with "· M uncommitted" when applicable)
    const wts = WORKTREES.filter(w => w.project === p.id && !w.deleted);
    const act = wts.filter(w => hasLines(w, ls) || w.main);
    const qs = (p.temp ? [] : wts.filter(w => !act.includes(w))).sort((a, b) => wtAgo(a, all) - wtAgo(b, all));
    const kq = 'quiet-' + p.id;
    const quietOpen = !!S.open[kq];
    const quietUncommitted = qs.filter(w => {
      const files = CHG_FILES[w.id], scope = CHG_SCOPE[w.id];
      if (scope && scope.uncommitted && scope.uncommitted.length) return true;
      return !!(w.diff && w.diff.some(Boolean));
    }).length;
    const { groups, nestedIds, cards } = workerGroups(act, ls);
    const orderedCards = sortWtCards(cards, p.id, all);
    h += `<div class="fbody" data-mkey="pbody-${esc(p.id)}">` + orderedCards.map(w => wtCard(w, ls, groups, nestedIds)).join('');
    // what still runs in a removed worktree's directory, under the branch it was
    if (S.outsideProcesses) for (const w of WORKTREES.filter(w => w.project === p.id && w.deleted && STRAY.some(x => x.wt === w.id)))
      h += `<div class="wtc gone" data-mkey="wt-${esc(w.id)}"><div class="wth"><span class="wic">${mi(MI.branch, 13)}</span><span class="wname">${esc(w.name)}${w.detached ? ' (detached)' : ''}</span><span class="wgone">${removedLabel(w)}</span></div>${jobsIn(w).filter(j => j.role === 'stray').map(strayLine).join('')}</div>`;
    if (qs.length) {
      const qLabel = `${qs.length} quiet worktree${qs.length === 1 ? '' : 's'}${!quietOpen && quietUncommitted > 0 ? ` · ${quietUncommitted} uncommitted` : ''}`;
      h += `<div class="fpast" data-open="${kq}" data-mkey="qtog-${esc(p.id)}">${chev(quietOpen, 'quiet-' + p.id)}${qLabel}</div>`;
      if (quietOpen) {
        h += `<div class="quiet-body" data-mkey="qbody-${esc(p.id)}">${qs.map(w => wtCard(w, ls)).join('')}</div>`;
      }
    }
    h += '</div>';
  }
  return h;
}

// History: every past session in the profile, newest first, in place of the agent list.
function listHtml() {
  const all = profSessions(), projs = PROJECTS.filter(p => p.profile === S.profile);
  S.winIds = []; S.rowOn = null;
  $('histBtn').innerHTML = 'History'; $('histBtn').classList.toggle('on', !!S.hist);
  const nArchived = archivedList().length; $('archivedBtn').hidden = !nArchived; $('archivedBtn').innerHTML = `${mi(MI.cdone, 12)}Archived`;
  // a snoozed agent comes back early once it asks for something new
  all.forEach(s => { if (s.snooze && needsYou(s) && s.msgs.length > s.snooze.n) s.snooze = null; });
  const shown = all.filter(s => !s.snooze);
  const emptyHtml = `<div class="empty-side"><span>Projects you're working in appear here.</span></div>`;
  const autos = focused() ? '' : automationsSectionHtml();
  const projsHtml = vFocus(shown, projs);
  return autos + (projsHtml || emptyHtml) + shelfHtml(focused() ? all.filter(s => wtOf(s).project === curProj()) : all);
}
function shelfHtml(all) {
  const zz = all.filter(s => s.snooze); if (!zz.length) return '';
  const open = !!S.open.snoozed;
  const visZz = zz.filter(s => open || s.id === S.sel[S.profile]);
  return `<div class="fpast" data-open="snoozed" data-mkey="sec-snoozed">${chev(open, 'sec-snoozed')}Snoozed<span class="n">${zz.length}</span></div>` + (visZz.length ? `<div class="fbody" data-mkey="body-snoozed">` + visZz.map(s => {
    const chosen = isChosen(s.id);
    const until = s.snooze.untilWoken ? 'until woken' : s.snooze.at ? `wakes ${wakesIn(s.snooze.at)}` : 'until needed';
    const mark = busy(s) ? workingGlyph('', 'Working') : mi(MI.alarm, 13);
    const tip = s.snooze.untilWoken ? 'Snoozed until woken' : s.snooze.at ? `Snoozed until ${s.snooze.label}` : 'Snoozed until it needs you';
    return `<div class="fa zz ${isSel(s) || chosen ? 'sel' : ''} ${chosen ? 'multi-sel' : ''}" data-sel="${s.id}" data-mkey="zz-${esc(s.id)}" title="${esc(tip)}">`
      + `<div class="l1"><span class="gn"></span><span class="tic">${mark}</span><span class="ftt">${esc(isUntitled(s) ? 'New session' : s.title)}</span><span class="tail" style="min-width:44px">${slotTime(s)}</span><span class="racts"><button class="ib" data-wake="${s.id}" title="Wake">${mi(MI.undo, 12)}</button><button class="ib" data-row="${s.id}" title="Session actions">${mi(MI.more, 12)}</button></span></div>`
      + `<div class="l2"><span class="name">${esc(wtName(s))}</span><span class="sp"></span><span class="zz-until">${esc(until)}</span>${hb(s)}</div></div>`;
  }).join('') + '</div>' : '');
}
function renderList() {
  const body = document.querySelector('.body');
  if (body) body.classList.toggle('side-hidden', !!S.sidebarHidden);
  const tog = $('sideTog');
  if (tog) tog.title = S.sidebarHidden ? 'Show sidebar (⌃⌘S)' : 'Hide sidebar (⌃⌘S)';
  syncSortBtn();
  const fb = $('focBtn'); fb.classList.toggle('on', focused()); fb.title = focused() ? 'Show all projects' : 'Focus on this project';
  // Update search-row attention counts
  const liveProf = profSessions().filter(s => live(s) && !s.snooze && !s.draft);
  const needsCnt = liveProf.filter(needsYou).length;
  const doneCnt = liveProf.filter(s => !needsYou(s) && waitOf(s) === 'done').length;
  if (window.SidebarMotion) SidebarMotion.updateAttentionCounts(needsCnt, doneCnt);
  if (S.sidebarHidden) { if (typeof paintTabs === 'function') paintTabs(); return; }
  if (window.SidebarMotion) SidebarMotion.captureBefore();
  $('list').innerHTML = listHtml();
  fitPips();
  if (window.SidebarMotion) SidebarMotion.animateAfter();
  if (typeof paintTabs === 'function') paintTabs();
  if (S.renamingProject) {
    const inp = $('prename');
    if (inp) { inp.focus(); inp.select(); bindProjectRename(inp, PROJECTS.find(x => x.id === S.renamingProject)); }
  }
}
// A folded heading's pips that don't fit give way to "+N", which unfolds the project as the heading does: as many as
// fit beside it, the ones that need you first and then the others in order.
function fitPips() {
  for (const box of document.querySelectorAll('#list .pips')) {
    const ps = [...box.children], n = ps.length; if (!n) continue;
    const room = box.clientWidth, gap = 3, w = ps[0].offsetWidth, width = k => k ? k * w + (k - 1) * gap : 0;
    const most = Math.min(n, Math.max(0, Math.floor((room + gap) / (w + gap)))); if (most === n) continue;
    const more = document.createElement('span'); more.className = 'pmore mono'; box.append(more);
    const marker = h => { more.textContent = '+' + h; return more.offsetWidth; };
    let shown = 0; for (let k = most; k >= 1; k--) if (width(k) + gap + marker(n - k) <= room) { shown = k; break; }
    let must = Math.min(shown, ps.filter(p => p.dataset.must).length), extra = shown - must;
    for (const p of ps) { const keep = p.dataset.must ? must-- > 0 : extra-- > 0; if (!keep) p.remove(); }
    const name = box.closest('.fp').querySelector('.fname').textContent;
    more.textContent = '+' + (n - shown); more.title = `${n - shown} more; unfold ${name} to see them`;
  }
}
