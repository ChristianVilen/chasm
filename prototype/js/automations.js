// ---------- heartbeats, automations and unattended runs ----------
const cap = x => x ? x[0].toUpperCase() + x.slice(1) : x;
const inMin = t => { const m = Math.round((t - Date.now()) / MIN); return m < 1 ? 'now' : m < 60 ? `in ${m} min` : ''; };
const fmtLeft = t => { const x = Math.max(0, Math.ceil((t - Date.now()) / 1000)); return `${Math.floor(x / 60)}:${String(x % 60).padStart(2, '0')}`; };
const fmtMins = m => m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60 ? (m % 60) + ' min' : ''}`.trim();
// an automation's session carries a clock; its tooltip names the automation and the run
const autoTip = s => { const a = autoNamed(s.auto.name), r = a.runs.find(x => x.n === s.auto.run); return `Automation ${a.name} · run ${s.auto.run}${r && r.slot ? ' · ' + whenAt(r.slot) : ''}\n${a.session === 'continue' ? 'Every run goes to this one session' : 'Each run gets a new session'}`; };
const autoMark = s => s.auto ? `<span class="amark" title="${esc(autoTip(s))}">${mi(MI.clock, 12)}</span>` : '';
// the chat header's heartbeat count; a click lists them
// the chat header's marks: the next wake-up's time, and how many heartbeats repeat; either lists them all
const wakes = s => (s.hbeats || []).filter(h => h.once), repeats = s => (s.hbeats || []).filter(h => !h.once);
function hbMark(s) {
  const w = wakes(s).sort((a, b) => a.next - b.next)[0], r = repeats(s).length;
  return (w ? `<span class="sep"></span><button class="hbm" data-act="hbMenu" title="The agent asked to be woken at ${tHM(w.next)}${wakes(s).length > 1 ? ` (and ${wakes(s).length - 1} more)` : ''}">${mi(MI.clock, 12)}${tHM(w.next)}</button>` : '')
    + (r ? `<span class="sep"></span><button class="hbm" data-act="hbMenu" title="Heartbeats wake this agent on a schedule">${mi(MI.loop, 12)}${r}</button>` : '');
}
// why a due wake hasn't reached the agent yet
const pendWhy = s => busy(s) ? 'waits for the running turn to end' : s.state === 'approval' ? 'waits for the open request' : s.queue.length ? 'waits behind your queued prompts' : 'about to be sent';
function wakeRow(s, h) {
  const left = inMin(h.next), due = h.next <= Date.now();
  const note = due ? `<div class="hbx w">${mi(MI.clock, 11)}Due: ${pendWhy(s)}</div>` : '';
  return `<div class="hbr"><div class="hbt"><span class="hbw">${tHM(h.next)}</span>${left && !due ? `<span class="hbf">${left}</span>` : ''}<span class="sp"></span><button class="btn hbstop" data-mact="hbStop" data-v="${esc(h.name)}">Cancel</button></div><div class="hbp">${esc(h.prompt)}</div>${note}</div>`;
}
function hbRow(s, h) {
  const left = inMin(h.next), when = `${tHM(h.next)}${left ? ` (${left})` : ''}`;
  const facts = [h.once ? `Once, at ${when}` : `${cap(hbCad(h))} · next ${when}`, `${h.runs} run${h.runs === 1 ? '' : 's'}${h.max ? ` of at most ${h.max}` : ''}`];
  if (h.until) facts.push(`until ${tHM(h.until)}`);
  const note = h.pending ? `<div class="hbx w">${mi(MI.clock, 11)}Pending: ${pendWhy(s)}</div>` : h.coalesced ? `<div class="hbx">Last coalesced at ${tHM(h.coalesced)}: a wake was already waiting</div>` : '';
  return `<div class="hbr"><div class="hbt"><span class="hbn">${esc(h.name)}</span><span class="sp"></span><button class="btn hbstop" data-mact="hbStop" data-v="${esc(h.name)}" title="Removes it; a wake that is waiting is dropped too">Stop</button></div><div class="hbf">${facts.join(' · ')}</div><div class="hbp">${esc(h.prompt)}</div>${note}</div>`;
}
const hbPopHtml = s => `<div class="hbpop">${wakes(s).length ? `<div class="mh">Wake-ups</div>${wakes(s).sort((a, b) => a.next - b.next).map(h => wakeRow(s, h)).join('<hr>')}` : ''}${wakes(s).length && repeats(s).length ? '<hr>' : ''}${repeats(s).length ? `<div class="mh">Heartbeats</div>${repeats(s).map(h => hbRow(s, h)).join('<hr>')}` : ''}</div>`;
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
// a prompt chasm sent: a heartbeat's wake or an automation run, never a person's words
function chasmPromptHtml(s, m, i) {
  if (m.src.k === 'wake') { const [head, ...body] = m.user.split('\n'); return `<div class="uwrap gp" data-mi="${i}"><span class="ulab gsrc"><b>Chasm</b>${mi(MI.clock, 11)}Wake-up</span><div class="user chasm"><div class="gh">${esc(head)}</div>${userText(s, body.join('\n'))}</div></div>`; }
  const hbk = m.src.k === 'hb', ls = m.user.split('\n');
  const [head, body, foot] = hbk ? [ls[0], ls.slice(1, -1).join('\n'), ls[ls.length - 1]] : (([h, ...r]) => [h, r.join('\n\n'), ''])(m.user.split('\n\n'));
  const lab = hbk ? `${mi(MI.loop, 11)}Heartbeat <span class="mono">${esc(m.src.name)}</span> · run ${m.src.run}` : `${mi(MI.clock, 11)}Automation <span class="mono">${esc(m.src.name)}</span> · run ${m.src.run}`;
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
const autoWhy = r => [r.fresh ? 'New session, since the last one was settled' : '', r.why || ''].filter(Boolean).join(' · ');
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
  const ctxLine = ctx ? `<div class="sctx">${ctx === 'wt' ? '' : esc(projOf(w).name) + ' › '}<span class="mono">${esc(w.name)}</span>${w.deleted ? ' · removed' : ''}${other}</div>` : '';
  return `<div class="srow l${level} ${live(s) ? '' : 'closed'} ${w.deleted ? 'ro' : ''} ${s.draft ? 'draft' : ''} ${isSel(s)}" data-sel="${s.id}">
    ${statusIcon(s)}
    <div class="sbody"><div class="stitle">${hl(s.title)}</div>${ctxLine}${snip ? `<div class="snip">${snip}</div>` : ''}</div>
    ${k !== S.profile ? pdot(k) : ''}${autoMark(s)}<span class="time">${fmtAgo(s.ago)}</span>${hb(s)}</div>`;
}
// Search and History cover the current profile; "All profiles" adds the others, each row marked with its profile's
// colour. Opening one switches to its profile.
const allProf = () => multi() && S.allProf;
const allProfBtn = () => multi() ? `<button class="aptog ${S.allProf ? 'on' : ''}" data-act="allProf" title="${S.allProf ? `Show only ${esc(PROFILES[S.profile].label)}` : 'Include the other profiles'}">All profiles</button>` : '';
function searchHtml(all) {
  const q = S.q.toLowerCase(), hits = []; let h = '';
  for (const s of all) {
    let snip = '';
    // a snippet says whose words matched, or which hidden field did
    for (const m of s.msgs) {
      const t = m.user || m.md || (m.tool && m.out) || '';
      const i = t.toLowerCase().indexOf(q);
      if (i < 0) continue;
      const a = Math.max(0, i - 18), who = m.src ? '<b class="who k">chasm:</b> ' : m.user !== undefined ? '<b class="who u">You:</b> ' : m.md !== undefined ? `<b class="who a">${hshort(s.harness)}:</b> ` : `<span class="who k">${esc(m.tool)} output:</span> `;
      snip = who + (a ? '…' : '') + hl(t.slice(a, i + 60).replace(/\s+/g, ' ')); break;
    }
    if (!snip && !s.title.toLowerCase().includes(q) && wtOf(s).name.toLowerCase().includes(q)) snip = `<span class="who k">Branch:</span> <span class="mono">${hl(wtOf(s).name)}</span>`;
    if (snip || fz(s.title + ' ' + projOf(wtOf(s)).name + ' ' + wtOf(s).name, q, false)) hits.push([s, snip]);
  }
  const jumps = WORKTREES.filter(w => !w.deleted && projOf(w).profile === S.profile && fz(projOf(w).name + ' ' + w.name, q)).slice(0, 5);
  const where = !multi() ? '' : allProf() ? 'in every profile' : `in ${PROFILES[S.profile].label} only`;
  if (jumps.length) h += '<div class="sec">New session in</div>' + jumps.map(w => `<div class="srow l0" data-adhoc="${w.id}"><span class="jplus">${PLUS}</span><div class="sbody"><div class="stitle">${hl(projOf(w).name)} › <span class="mono">${hl(w.name)}</span></div></div>${prBadge(w)}</div>`).join('');
  h += `<div class="sec">${hits.length} result${hits.length === 1 ? '' : 's'} <span class="n">${where}</span>${allProfBtn()}</div>`;
  return h + (hits.sort((a, b) => byRecency(a[0], b[0])).map(([s, snip]) => sessionRow(s, 0, true, snip)).join('') || (jumps.length ? '' : '<div class="empty">No sessions match.</div>'));
}

// Focus: every project is one row with a pip per agent; only the current project unfolds, into worktrees and their agents.
// selecting an agent unfolds its project; only a click on the header folds it again
const fOpen = pid => S.fopen[pid] !== undefined ? S.fopen[pid] : pid === curProj();
function termTitle(w) {
  const W = fitChat(w); return W.list.length ? [...new Set(W.list.map(winName))].join(' · ') : 'zsh';
}
// A worktree is a card: its branch, PR, diff and latest activity once, then a line per window in tab-strip order,
// agents and shells alike. Lines carry the ⌥ numbers; the line shown in the panes is the selected one.
function wtCard(w, ls) {
  const W = fitChat(w), mine = ls.filter(s => s.wt === w.id), here = curWt() === w, lines = [];
  W.list.forEach((L, i) => {
    const cs = chatLeaves(L.root);
    if (!cs.length) return lines.push(shellLine(w, W, L, i, here));
    cs.forEach(n => { const s = mine.find(x => x.id === n.sid); if (s) lines.push(agentLine(s, W, i)); });
  });
  for (const s of mine) if (chatWin(W, s.id) < 0) lines.push(agentLine(s, W, -1));
  lines.push(...jobsIn(w).filter(j => j.role === 'stray').map(strayLine));
  const pr = w.pr, ic = pr ? `<span class="wic ${pr.state === 'merged' ? 'merged' : pr.checks === 'fail' ? 'bad' : pr.state}">${mi(MI.pr, 13)}</span>` : `<span class="wic">${mi(noGit(w) ? MI.folder : MI.branch, 13)}</span>`;
  return `<div class="wtc ${here ? 'on' : ''} ${lines.length ? '' : 'quiet'}"><div class="wth" data-gowin="${w.id}:" data-wtm="${w.id}">${ic}<span class="wname">${esc(noGit(w) ? projOf(w).path : w.name)}</span>${prBadge(w)}${wtTag(w)}${diffStat(w)}<span class="wacts">${S.offline ? '' : `<button class="ib" data-wtnew="${w.id}" title="New shell here">${mi(MI.plus, 12)}</button>`}<button class="ib" data-wtmore="${w.id}" title="Open in…">${mi(MI.more, 12)}</button></span></div>${lines.join('')}</div>`;
}
// a worktree has lines when it has a window, or a live agent shown in the sidebar
const hasLines = (w, ls) => ls.some(s => s.wt === w.id) || STRAY.some(p => p.wt === w.id) || fitChat(w).list.some(L => !chatLeaves(L.root).length || chatLeaves(L.root).some(n => ls.some(s => s.id === n.sid)));
function agentLine(s, W, i) {
  const n = reg(s), st = sttOf(s), k = waitOf(s), t = s.setup ? '' : st === 'running' ? turnTime(s) : fmtAgo(s.ago), on = !!isSel(s) && W.cur === i;
  if (on) S.rowOn = s.id;
  // lines that need nothing from you recede, so the ones that do stand out
  const rc = ['running', 'idle', 'off', 'bg', 'stopped', 'setup'].includes(k) ? 'recede' : '';
  const dft = hasDraft(s) ? `<span class="dft" title="Unsent draft">${mi(MI.pencil, 11)}</span>` : '';
  const acts = s.draft ? `<span class="racts"><button class="ib" data-dclose="${s.id}" title="Close this new session (⌃F &)">${mi(MI.x, 11)}</button></span>` : `<span class="racts"><button class="ib" data-snz="${s.id}" title="Snooze">${mi(MI.alarm, 12)}</button>${busy(s) || s.setup ? '' : `<button class="ib" data-settle="${s.id}" title="Settle">${mi(MI.check, 12)}</button>`}</span>`;
  const key = 's:' + s.id, chips = lineChips(jobsAt(key), key);
  return `<div class="fa ln t-${st} ${rc} ${on ? 'sel' : ''} ${chips ? 'chips' : ''}" data-sel="${s.id}"><div class="l1"><span class="gn" title="⌥${n}">${n < 10 ? n : ''}</span><span class="tic">${statusIcon(s)}</span>${hb(s)}${autoMark(s)}<span class="ftt">${esc(s.draft && (S.drafts[s.id] || '').trim() ? S.drafts[s.id].trim().split('\n')[0] : s.title)}</span>${dft}${s.hidden ? '<span class="nwin" title="Its window is closed; select it to open one">No window</span>' : ''}${chips}<span class="time ${st === 'approval' ? 'w' : st === 'running' ? 'r' : ''}">${t}</span>${acts}</div></div>`;
}
function shellLine(w, W, L, i, here) {
  const id = `win:${w.id}:${i}`, n = regId(id), on = here && W.cur === i, ts = leavesOf(L.root).map(x => TERMS[x]).filter(Boolean), run = ts.some(t => t.run), k = leavesOf(L.root).length;
  if (on) S.rowOn = id;
  const key = `w:${w.id}:${i}`;
  return `<div class="fa ln sh recede ${on ? 'sel' : ''}" data-gowin="${w.id}:${i}"><div class="l1"><span class="gn" title="⌥${n}">${n < 10 ? n : ''}</span><span class="tic">${run ? '<span class="st running"></span>' : mi(MI.term, 13)}</span><span class="hbsp"></span><span class="ftt">${esc(winName(L))}</span>${ts.some(t => t.dead) ? '<span class="ttag fail">failed</span>' : ''}${termFlag(ts)}${lineChips(jobsAt(key), key)}${k > 1 ? `<span class="time">${k} panes</span>` : ''}</div></div>`;
}
// a process no chasm window started, found by its working directory: dim, unnumbered, and a click opens its menu
function strayLine(j) {
  return `<div class="fa ln stray recede" data-procmenu="${j.line}" title="${esc(j.cmd)} · pid ${j.pid} · not started by chasm, found by its working directory · started ${ago(j.start)} ago"><div class="l1"><span class="tic">${mi(MI.proc, 13)}</span><span class="ftt">${esc(j.cmd)}</span>${lineChips([j], j.line)}<span class="time">Outside Chasm</span></div></div>`;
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
    const ls = stable(inProj(all, p).filter(live)), c = pastOf(all, p), cur = p.id === curProj(), open = fo || fOpen(p.id), k = 'closed-' + p.id;
    const cnt = f => ls.filter(s => sttOf(s) === f).length, needs = ls.filter(needsYou).length, done = cnt('done'), run = cnt('running');
    const tws = WORKTREES.filter(w => w.project === p.id && !w.deleted && termsOf(w).length && !ls.some(s => s.wt === w.id));
    const nt = tws.reduce((n, w) => n + termsOf(w).length, 0);
    // folded, "needs you" is a button: one waiting agent opens directly, several open a list
    // unfolded, the rows show their own state, so the summary is left out
    const sum = open ? '' : needs ? `<button class="npill" data-needs="${p.id}" title="Show the agents waiting on you">${mi(MI.shield, 11)}${needs} need${needs === 1 ? 's' : ''} you</button>`
      : done ? `<span class="fsum d">${done} finished</span>` : run ? `<span class="fsum r">${run} working</span>` : `<span class="fsum">${ls.length ? ls.length + ' idle' : nt ? `${nt} terminal${nt === 1 ? '' : 's'}` : 'no agents'}</span>`;
    const pips = open ? '' : `<span class="pips">${ls.map(s => { const n = reg(s); return `<span class="pip ${isSel(s)}" ${needsYou(s) ? 'data-must="1"' : ''} data-sel="${s.id}" title="${n < 10 ? `⌥${n} · ` : ''}${esc(wtName(s))} · ${esc(s.title)}">${statusIcon(s)}</span>`; }).join('')}${tws.map(w => { const id = 'wt:' + w.id, n = regId(id); return `<span class="pip ${S.sel[S.profile] === id ? 'sel' : ''}" data-sel="${id}" title="${n < 10 ? `⌥${n} · ` : ''}${esc(w.name)} · ${esc(termTitle(w))}">${mi(MI.term, 12)}</span>`; }).join('')}</span>`;
    // folded, a runaway anywhere in the project shows on its header, so it is seen without unfolding
    const pw = WORKTREES.filter(w => w.project === p.id), ph = open ? null : worst(pw.flatMap(jobsIn));
    const tmp = p.temp && !p.home ? '<span class="ftmp" title="Not a project: it is listed while it has terminals or a new session open, and becomes a project when you send a first message in it">temporary</span>' : '';
    // the other projects shrink to one count of what waits on you there; it opens the list of those agents
    const exit = !fo ? '' : (nw ? `<button class="npill" data-elsewhere="1" title="Agents waiting on you in other projects">${mi(MI.shield, 11)}${nw} elsewhere</button>` : '') + `<button class="fexit" data-act="unfocus" title="Show every project (⌃F F)">All projects</button>`;
    h += fo ? `<div class="fp cur foc" data-proj="${p.id}" title="${esc(p.path)}"><span class="tic">${mi(MI.focus, 13)}</span><span class="fname">${esc(p.name)}</span>${tmp}${exit}</div>`
      : `<div class="fp ${cur ? 'cur' : ''} ${ls.length || nt ? '' : 'quiet'}" data-ftoggle="${p.id}" title="${esc(p.path)}"><span class="tic">${chev(open)}</span><span class="fname">${esc(p.name)}</span>${tmp}${pips}${heatChip(ph, true)}${sum}</div>`;
    if (!open) continue;
    // every worktree is listed until it is removed; one with no windows is a quiet line, and past a few they fold
    const wts = WORKTREES.filter(w => w.project === p.id && !w.deleted), act = wts.filter(w => hasLines(w, ls)), qs = p.temp ? [] : wts.filter(w => !act.includes(w));
    const QMAX = 3, kq = 'quiet-' + p.id, fold = qs.length > QMAX && !S.open[kq] ? qs.filter(w => curWt() !== w).slice(QMAX - 1) : [];
    h += '<div class="fbody">' + act.map(w => wtCard(w, ls)).join('') + qs.filter(w => !fold.includes(w)).map(w => wtCard(w, ls)).join('');
    // what still runs in a removed worktree's directory, under the branch it was
    for (const w of WORKTREES.filter(w => w.project === p.id && w.deleted && STRAY.some(x => x.wt === w.id)))
      h += `<div class="wtc gone"><div class="wth"><span class="wic">${mi(MI.branch, 13)}</span><span class="wname">${esc(w.name)}</span><span class="wgone">Removed</span></div>${jobsIn(w).filter(j => j.role === 'stray').map(strayLine).join('')}</div>`;
    if (qs.length > QMAX) h += `<div class="fpast" data-open="${kq}">${chev(S.open[kq])}${S.open[kq] ? 'Fewer' : `${fold.length} more quiet worktree${fold.length === 1 ? '' : 's'}`}</div>`;
    if (c.length) h += `<div class="fpast" data-open="${k}">${chev(S.open[k])}${c.length} past session${c.length === 1 ? '' : 's'}</div>` + (S.open[k] ? c.map(s => sessionRow(s, 0, 'wt')).join('') : '');
    h += '</div>';
  }
  return h;
}

// History: every past session in the profile, newest first, in place of the agent list.
function histHtml(all) {
  const past = all.filter(s => !live(s)).sort((a, b) => a.ago - b.ago);
  const sec = (title, list) => list.length ? `<div class="sec">${title} <span class="n">${list.length}</span></div>` + list.map(s => sessionRow(s, 0, true)).join('') : '';
  return (multi() ? `<div class="sec">${allProf() ? 'Every profile' : PROFILES[S.profile].label}${allProfBtn()}</div>` : '') + (sec('Today', past.filter(s => s.ago < 1440)) + sec('This week', past.filter(s => s.ago >= 1440 && s.ago < 10080)) + sec('This month', past.filter(s => s.ago >= 10080 && s.ago < 43200)) + sec('Older', past.filter(s => s.ago >= 43200)) || '<div class="empty">No past sessions.</div>');
}
function listHtml() {
  const all = profSessions(), projs = PROJECTS.filter(p => p.profile === S.profile), wide = allProf() ? SESSIONS.filter(s => !s.draft || profOf(s) === S.profile) : all;
  S.winIds = []; S.rowOn = null;
  $('histBtn').innerHTML = S.hist ? `${svg('', 10, '<path d="M6.5 2 3.5 5l3 3"/>')}Back to agents` : `History<span class="cn">${all.filter(s => !live(s)).length}</span>`;
  const nst = settledList().length; $('setBtn').hidden = !nst; $('setBtn').innerHTML = `${mi(MI.check, 12)}Settled<span class="cn">${nst}</span>`;
  if (S.q) return searchHtml(wide);
  if (S.hist) return histHtml(wide);
  // a snoozed agent comes back early once it asks for something new
  all.forEach(s => { if (s.snooze && needsYou(s) && s.msgs.length > s.snooze.n) s.snooze = null; });
  const shown = all.filter(s => !s.snooze);
  return (vFocus(shown, projs) || '<div class="empty">No sessions.</div>') + shelfHtml(focused() ? all.filter(s => wtOf(s).project === curProj()) : all);
}
function shelfHtml(all) {
  const zz = all.filter(s => s.snooze); if (!zz.length) return '';
  return `<div class="fpast" data-open="snoozed">${chev(S.open.snoozed)}Snoozed<span class="n">${zz.length}</span></div>` + (S.open.snoozed ? '<div class="fbody">' + zz.map(s => `<div class="fa zz ${isSel(s)}" data-sel="${s.id}"><div class="l1"><span class="gn"></span><span class="tic">${mi(MI.alarm, 13)}</span><span class="ftt">${esc(s.title)}</span><span class="time" title="${s.snooze.at ? (s.snooze.at <= Date.now() ? 'Waking now' : `Snoozed until ${esc(s.snooze.label)}`) : 'Snoozed until it needs you'}">${s.snooze.at ? wakesIn(s.snooze.at) : 'until needed'}</span><span class="racts"><button class="ib" data-wake="${s.id}" title="Wake">${mi(MI.undo, 12)}</button></span></div><div class="l2"><span class="name">${esc(wtName(s))}</span><span class="sp"></span>${hb(s)}</div></div>`).join('') + '</div>' : '');
}
function renderList() { const fb = $('focBtn'); fb.classList.toggle('on', focused()); fb.title = focused() ? 'Show all projects (⌃F F)' : 'Focus on this project (⌃F F)'; $('list').innerHTML = listHtml(); fitPips(); if (typeof paintTabs === 'function') paintTabs(); }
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
