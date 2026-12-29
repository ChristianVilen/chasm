// ---------- Main-Area Automations Page & Inline Editor ----------
// Mounts into #autoPage inside .pane-col (sibling to #histPage and #setPage).
const AP = {
  on: false,
  name: null,
  runIdx: 0,
  editing: false,
  draft: null,
  dirty: false,
  confirmDiscard: false,
  confirmDelete: false,
};

function apAll() {
  return typeof AUTOS !== 'undefined' ? AUTOS : [];
}
function apCurrent() {
  const list = apAll();
  if (!list.length) return null;
  return list.find(a => a.name === AP.name) || list[0];
}
function apSchedulePreview(d) {
  if (d.schedMode === 'manual') return 'Runs only on Run now or chasm automation run';
  if (d.schedMode === 'daily') return `Every day at ${d.time || '09:00'}`;
  if (d.schedMode === 'every') {
    const n = Math.max(1, parseInt(d.everyVal, 10) || 1);
    const u = d.everyUnit || 'hours';
    const unit = n === 1 ? u.replace(/s$/, '') : u;
    return `Every ${n} ${unit}`;
  }
  if (d.schedMode === 'cron') {
    const c = (d.cron || '').trim();
    if (!c) return 'Enter a 5-field cron expression';
    if (c === '0 7 * * 1-5') return 'Weekdays at 07:00';
    if (c === '0 * * * *') return 'Every hour on the hour';
    if (c === '*/15 * * * *') return 'Every 15 minutes';
    return `Cron schedule: ${c}`;
  }
  return d.cadence || 'No schedule';
}
function apGuessSchedMode(a) {
  if (!a.cadence) return { schedMode: 'manual', time: '09:00', everyVal: '2', everyUnit: 'hours', cron: '' };
  if (a.cron) return { schedMode: 'cron', time: '09:00', everyVal: '2', everyUnit: 'hours', cron: a.cron };
  const mEvery = /every\s+(\d+)\s+(minute|hour|day)/i.exec(a.cadence);
  if (mEvery) return { schedMode: 'every', time: '09:00', everyVal: mEvery[1], everyUnit: mEvery[2].toLowerCase() + 's', cron: '' };
  const mTime = /(\d{1,2}:\d{2})/.exec(a.cadence);
  return { schedMode: 'daily', time: mTime ? mTime[1].padStart(5, '0') : '09:00', everyVal: '2', everyUnit: 'hours', cron: '' };
}
function apOpenEditor(a) {
  const sc = apGuessSchedMode(a);
  AP.editing = true;
  AP.dirty = false;
  AP.confirmDiscard = false;
  AP.draft = {
    origName: a.name,
    name: a.name,
    schedMode: sc.schedMode,
    time: sc.time,
    everyVal: sc.everyVal,
    everyUnit: sc.everyUnit,
    cron: sc.cron,
    prompt: a.prompt || '',
    project: a.project,
    place: a.worktree === 'main' ? 'checkout' : 'worktree',
    harness: a.harness || 'claude',
    model: a.model || (a.harness === 'codex' ? 'gpt-5.4' : 'claude-sonnet-4-6'),
    effort: a.effort || 'medium',
    mode: a.mode || 'acceptEdits',
  };
  renderAutomationPage();
  const inp = $('apNameInp');
  if (inp) inp.focus();
}
function apSaveDraft() {
  const a = apCurrent(), d = AP.draft;
  if (!a || !d) return;
  const newName = d.name.trim() || a.name;
  a.name = newName;
  AP.name = newName;
  a.prompt = d.prompt;
  a.project = d.project;
  a.worktree = d.place === 'checkout' ? 'main' : 'new';
  a.harness = d.harness;
  a.model = d.model;
  a.effort = d.effort;
  a.mode = d.mode;
  if (d.schedMode === 'manual') { a.cadence = null; a.cron = null; }
  else if (d.schedMode === 'cron') { a.cron = d.cron.trim() || '0 9 * * *'; a.cadence = apSchedulePreview(d); }
  else { a.cron = null; a.cadence = apSchedulePreview(d); }
  AP.editing = false;
  AP.draft = null;
  AP.dirty = false;
  AP.confirmDiscard = false;
  renderAutomationPage();
  toast('Saved automation', a.name);
}
function apCancelEditor() {
  if (AP.dirty && !AP.confirmDiscard) {
    AP.confirmDiscard = true;
    renderAutomationPage();
    return;
  }
  AP.editing = false;
  AP.draft = null;
  AP.dirty = false;
  AP.confirmDiscard = false;
  renderAutomationPage();
}

function apRunResultCard(a, r) {
  if (!r) return '';
  if (r.st === 'failed') {
    return `<div class="ap-result fail">`
      + `<div class="ap-result-h">${mi(MI.x, 12)}<span>Run failed</span></div>`
      + `<div class="ap-result-b">${esc(r.why || 'The agent exited with an error before completing the run.')}</div>`
      + `</div>`;
  }
  if (r.st === 'done') {
    const finding = r.why || `Checked ${a.name} — 2 items flagged for follow-up in the run chat below.`;
    return `<div class="ap-result accent">`
      + `<div class="ap-result-h">${mi(MI.info, 12)}<span>Summary</span></div>`
      + `<div class="ap-result-b">${esc(finding)}</div>`
      + `</div>`;
  }
  if (r.st === 'running') {
    return `<div class="ap-result run">`
      + `<div class="ap-result-h"><span class="spv spv-arc"></span><span>Running now</span></div>`
      + `<div class="ap-result-b">${esc(r.why || 'Agent is working on this run.')}</div>`
      + `</div>`;
  }
  return '';
}

function apRunChatPreview(a, r) {
  const s = r && r.sid ? SESSIONS.find(x => x.id === r.sid) : null;
  if (s && s.msgs && s.msgs.length) {
    const items = s.msgs.slice(0, 6).map(m => {
      if (m.user !== undefined) {
        return `<div class="ap-msg user"><div class="ap-msg-role">Chasm · Automation prompt</div><div class="ap-msg-bubble">${esc(m.user)}</div></div>`;
      }
      if (m.asst !== undefined || m.text !== undefined) {
        return `<div class="ap-msg asst"><div class="ap-msg-role">${esc(hname(s.harness || a.harness))}</div><div class="ap-msg-text">${typeof md === 'function' ? md(m.asst || m.text) : esc(m.asst || m.text)}</div></div>`;
      }
      return '';
    }).filter(Boolean).join('');
    return `<div class="ap-chat">${items}</div>`;
  }
  // Synthesize a realistic run preview when no linked session exists
  const replyText = r && r.st === 'failed'
    ? `Hit an error while running \`${a.name}\`: ${r.why || 'command exited non-zero'}. No files were modified.`
    : r && r.st === 'running'
      ? `Scanning repository state and evaluating checks for \`${a.name}\`…`
      : (r && r.why ? `${r.why}. Reviewed recent commits and open items; everything else looks healthy.` : 'Completed run with no blocking issues found.');
  return `<div class="ap-chat">`
    + `<div class="ap-msg user"><div class="ap-msg-role">Chasm · Automation prompt</div><div class="ap-msg-bubble">${esc(a.prompt)}</div></div>`
    + `<div class="ap-msg asst"><div class="ap-msg-role">${esc(hname(a.harness))}</div><div class="ap-msg-text"><p>${esc(replyText)}</p></div></div>`
    + `</div>`;
}

function renderAutomationEditor(a) {
  const d = AP.draft;
  const modelsByH = {
    claude: ['claude-sonnet-4-6', 'claude-opus-4-6', 'claude-haiku-4-5'],
    codex: ['gpt-5.4', 'gpt-5.3-codex', 'o4-mini'],
    opencode: ['claude-sonnet-4-6', 'gpt-5.4'],
    agy: ['gemini-4-neon', 'gemini-4-carbon'],
    pi: ['claude-sonnet-4-6', 'gpt-5.4'],
  };
  const models = modelsByH[d.harness] || ['claude-sonnet-4-6'];
  if (!models.includes(d.model)) d.model = models[0];
  const modes = ['default', 'acceptEdits', 'plan', 'bypassPermissions'];

  let schedInputs = '';
  if (d.schedMode === 'daily') {
    schedInputs = `<input class="sin mono" id="apTimeInp" type="time" value="${esc(d.time)}" data-apfld="time" style="width:110px">`;
  } else if (d.schedMode === 'every') {
    schedInputs = `<input class="sin mono" id="apEveryInp" type="number" min="1" max="168" value="${esc(d.everyVal)}" data-apfld="everyVal" style="width:68px">`
      + `<span class="sel"><select data-apfld="everyUnit">${['minutes', 'hours', 'days'].map(u => `<option value="${u}" ${d.everyUnit === u ? 'selected' : ''}>${u}</option>`).join('')}</select>${mi(MI.down, 10)}</span>`;
  } else if (d.schedMode === 'cron') {
    schedInputs = `<input class="sin mono" id="apCronInp" value="${esc(d.cron)}" placeholder="0 7 * * 1-5" data-apfld="cron" style="width:180px">`;
  }

  return `<div class="ap-ed-wrap">`
    + `<div class="ap-ed-head"><h2>Edit automation</h2><span class="sp"></span>`
    + (AP.confirmDiscard
      ? `<span class="ap-discard-q">Discard unsaved changes?</span><button class="btn" data-apact="keepEditing">Keep editing</button><button class="btn danger" data-apact="discardNow">Discard</button>`
      : `<button class="btn" data-apact="cancelEdit">Cancel</button><button class="btn pri" data-apact="saveEdit">Save <kbd>⌘↵</kbd></button>`)
    + `</div>`
    + `<div class="ap-ed-body">`
    + `<div class="ap-fld"><label>Name</label><input class="sin mono" id="apNameInp" value="${esc(d.name)}" data-apfld="name"></div>`
    + `<div class="ap-fld"><label>Schedule</label><div class="ap-sched-row">`
    + `<div class="seg">${[['daily', 'Daily'], ['every', 'Every'], ['cron', 'Cron'], ['manual', 'Manual']].map(([v, l]) => `<button class="${d.schedMode === v ? 'on' : ''}" data-apsched="${v}">${l}</button>`).join('')}</div>`
    + schedInputs
    + `</div><div class="ap-sched-prev">${esc(apSchedulePreview(d))}</div></div>`
    + `<div class="ap-fld"><label>Prompt</label><textarea class="ap-prompt" id="apPromptInp" rows="4" data-apfld="prompt" placeholder="What should the agent do on each run?">${esc(d.prompt)}</textarea></div>`
    + `<div class="ap-ed-grid">`
    + `<div class="ap-fld"><label>Project</label><span class="sel"><select data-apfld="project">${PROJECTS.filter(p => !p.temp).map(p => `<option value="${esc(p.id)}" ${d.project === p.id ? 'selected' : ''}>${esc(projLabel(p))}</option>`).join('')}</select>${mi(MI.down, 10)}</span></div>`
    + `<div class="ap-fld"><label>Place</label><div class="seg"><button class="${d.place === 'worktree' ? 'on' : ''}" data-applace="worktree">Worktree</button><button class="${d.place === 'checkout' ? 'on' : ''}" data-applace="checkout">Checkout</button></div></div>`
    + `</div>`
    + `<div class="ap-ed-grid4">`
    + `<div class="ap-fld"><label>Agent</label><span class="sel"><select data-apfld="harness">${Object.entries(ST_HARN).map(([k, l]) => `<option value="${k}" ${d.harness === k ? 'selected' : ''}>${l}</option>`).join('')}</select>${mi(MI.down, 10)}</span></div>`
    + `<div class="ap-fld"><label>Model</label><span class="sel"><select data-apfld="model">${models.map(m => `<option value="${esc(m)}" ${d.model === m ? 'selected' : ''}>${esc(m)}</option>`).join('')}</select>${mi(MI.down, 10)}</span></div>`
    + `<div class="ap-fld"><label>Effort</label><span class="sel"><select data-apfld="effort">${['low', 'medium', 'high'].map(ef => `<option value="${ef}" ${d.effort === ef ? 'selected' : ''}>${cap(ef)}</option>`).join('')}</select>${mi(MI.down, 10)}</span></div>`
    + `<div class="ap-fld"><label>Mode</label><span class="sel"><select data-apfld="mode">${modes.map(m => `<option value="${m}" ${d.mode === m ? 'selected' : ''}>${ST_MODE[m] || m}</option>`).join('')}</select>${mi(MI.down, 10)}</span></div>`
    + `</div>`
    + `</div></div>`;
}

function renderAutomationPage() {
  const el = $('autoPage');
  if (!el) return;
  if (!AP.on) { el.classList.remove('on'); return; }
  el.classList.add('on');
  const list = apAll(), a = apCurrent();
  if (!a) {
    el.innerHTML = `<div class="ap-empty">${mi(MI.clock, 22)}<b>No automations yet</b><span>Ask an agent to create one with <code>chasm automation add</code>.</span><button class="btn" data-apact="close">Close</button></div>`;
    return;
  }
  if (AP.editing) {
    el.innerHTML = renderAutomationEditor(a);
    const ta = $('apPromptInp');
    if (ta) { ta.style.height = 'auto'; ta.style.height = Math.max(88, ta.scrollHeight) + 'px'; }
    return;
  }
  const proj = PROJECTS.find(p => p.id === a.project);
  const runs = a.runs || [];
  if (AP.runIdx >= runs.length) AP.runIdx = 0;
  const r = runs[AP.runIdx] || null;
  const total = runs.length;
  const runNum = r && r.n ? r.n : total - AP.runIdx;
  const placeText = a.worktree === 'main' ? 'Main checkout' : 'New worktree';

  const switcher = list.length > 1
    ? `<div class="ap-tabs">${list.map(x => `<button class="ap-tab${x.name === a.name ? ' on' : ''}" data-apswitch="${esc(x.name)}">${mi(MI.clock, 11)}<span>${esc(x.name)}</span></button>`).join('')}</div>`
    : '';

  const head = `<div class="ap-head">`
    + `<div class="ap-head-top">`
    + `<span class="ap-tile">${mi(MI.clock, 14)}</span>`
    + `<h1 class="ap-title">${esc(a.name)}</h1>`
    + (a.paused ? `<span class="ap-paused">Paused</span>` : '')
    + `<span class="sp"></span>`
    + (AP.confirmDelete
      ? `<span class="ap-discard-q">Delete ${esc(a.name)}?</span><button class="btn" data-apact="cancelDel">Cancel</button><button class="btn danger" data-apact="confirmDel">Delete</button>`
      : `<button class="btn quiet" data-apact="edit">Edit</button>`
        + `<button class="btn" data-apact="runNow">Run now</button>`
        + (a.cadence ? `<button class="btn quiet" data-apact="togglePause">${a.paused ? 'Resume' : 'Pause'}</button>` : '')
        + `<button class="btn quiet" data-apact="askDel">Delete</button>`
        + `<button class="btn quiet stesc" data-apact="close" title="Close"><kbd>esc</kbd>close</button>`)
    + `</div>`
    + `<div class="ap-facts">`
    + `<span class="ap-fact">${mi(MI.clock, 13)}<b>${esc(a.cadence || 'Manual only')}</b></span>`
    + `<span class="ap-fact">Runs on <b>This Mac</b> › ${esc(proj ? projLabel(proj) : a.project)}</span>`
    + `<span class="ap-fact">${esc(placeText)}</span>`
    + `<span class="ap-fact">${typeof hIcon === 'function' ? hIcon(a.harness, 13) : ''}${esc(hname(a.harness))} <span class="dim">· ${esc(a.mode || 'default')}</span></span>`
    + `</div></div>`;

  const stripDots = runs.slice(0, 14).map((x, idx) => {
    const cls = x.st === 'done' ? 'ok' : x.st === 'failed' ? 'fail' : x.st === 'running' ? 'run' : 'dim';
    return `<button class="ap-run-pill ${cls}${idx === AP.runIdx ? ' on' : ''}" data-aprun="${idx}" title="Run ${x.n || (total - idx)} · ${RUNST[x.st]?.[0] || x.st} · ${whenAt(x.slot)}"><i class="ap-dot"></i><span>${x.n ? '#' + x.n : whenAt(x.slot)}</span></button>`;
  }).join('');
  const nextHtml = a.paused
    ? `<span class="ap-next dim">Paused</span>`
    : a.cadence
      ? `<span class="ap-next">Next run <b>${whenAt(a.next)}</b>${inMin(a.next) ? ` <span class="dim">${inMin(a.next)}</span>` : ''}</span>`
      : `<span class="ap-next dim">Manual</span>`;
  const strip = `<div class="ap-strip"><div class="ap-strip-runs">${stripDots || '<span class="dim">No runs yet</span>'}</div><span class="sp"></span>${nextHtml}</div>`;

  const wtBar = r ? `<div class="ap-wtbar"><span class="mono">${esc(a.worktree === 'main' ? 'main' : `auto/${a.name}-${runNum}`)}</span><span class="dim">· ${r.st === 'done' ? 'Clean working tree' : r.st === 'running' ? 'Active worktree' : 'No changes'}</span><span class="sp"></span>${r.sid ? `<button class="lnk" data-apopen="${esc(r.sid)}">Open full session →</button>` : ''}</div>` : '';

  const runHead = r ? `<div class="ap-runhead">`
    + `<div class="ap-nav-btns"><button class="ap-nav" data-apstep="1" ${AP.runIdx + 1 >= total ? 'disabled' : ''} title="Older run">‹</button><button class="ap-nav" data-apstep="-1" ${AP.runIdx <= 0 ? 'disabled' : ''} title="Newer run">›</button></div>`
    + `<span class="ap-run-title">${esc(whenAt(r.slot))}</span>`
    + `<span class="ap-run-meta">Run ${runNum} of ${Math.max(total, runNum)} · ${TRIG[r.trig] || 'Schedule'}${r.dur ? ` · ${fmtMins(r.dur)}` : ''}</span>`
    + `<span class="sp"></span>`
    + (AP.runIdx > 0 ? `<button class="btn quiet" data-aprun="0">Latest run</button>` : '')
    + `</div>` : '';

  const body = `<div class="ap-body"><div class="ap-col">${runHead}${apRunResultCard(a, r)}${wtBar}${apRunChatPreview(a, r)}</div></div>`;
  el.innerHTML = switcher + head + strip + body;
}

window.openAutomationPage = function openAutomationPage(name) {
  if (typeof setHide === 'function') setHide();
  if (typeof hiHide === 'function') hiHide();
  if (typeof diagHide === 'function') diagHide();
  if (typeof closeMenu === 'function') closeMenu();
  if (typeof closeAutos === 'function') closeAutos();
  AP.on = true;
  AP.editing = false;
  AP.confirmDiscard = false;
  AP.confirmDelete = false;
  if (name) AP.name = name;
  else if (!AP.name && apAll().length) AP.name = apAll()[0].name;
  AP.runIdx = 0;
  renderAutomationPage();
};

window.closeAutomationPage = function closeAutomationPage(silent) {
  if (!AP.on) return;
  AP.on = false;
  AP.editing = false;
  AP.confirmDiscard = false;
  AP.confirmDelete = false;
  const el = $('autoPage');
  if (el) el.classList.remove('on');
  if (!silent && $('input')) $('input').focus();
};

// Redirect openAutomations / openAutos to the main-area Automations page
window.openAutomations = function (name) { window.openAutomationPage(name); };
window.openAutos = function (name) { window.openAutomationPage(name); };

// Intercept status bar / palette clicks that would open the legacy modal
document.addEventListener('click', e => {
  const openBtn = e.target.closest('[data-act="autosOpen"]');
  if (openBtn) {
    e.preventDefault();
    e.stopImmediatePropagation();
    window.openAutomationPage();
    return;
  }
  if (!AP.on || !e.target.closest('#autoPage')) return;
  const t = e.target.closest('[data-apact],[data-apswitch],[data-aprun],[data-apstep],[data-apsched],[data-applace],[data-apopen]');
  if (!t) return;
  const d = t.dataset, a = apCurrent();
  if (d.apswitch) { AP.name = d.apswitch; AP.runIdx = 0; AP.editing = false; AP.confirmDelete = false; return renderAutomationPage(); }
  if (d.aprun !== undefined) { AP.runIdx = +d.aprun; return renderAutomationPage(); }
  if (d.apstep !== undefined) { AP.runIdx = Math.max(0, Math.min((a?.runs?.length || 1) - 1, AP.runIdx + +d.apstep)); return renderAutomationPage(); }
  if (d.apsched && AP.draft) { AP.draft.schedMode = d.apsched; AP.dirty = true; return renderAutomationPage(); }
  if (d.applace && AP.draft) { AP.draft.place = d.applace; AP.dirty = true; return renderAutomationPage(); }
  if (d.apopen) { window.closeAutomationPage(true); if (typeof select === 'function') select(d.apopen); return; }
  const act = d.apact;
  if (act === 'close') return window.closeAutomationPage();
  if (act === 'edit' && a) return apOpenEditor(a);
  if (act === 'saveEdit') return apSaveDraft();
  if (act === 'cancelEdit') return apCancelEditor();
  if (act === 'keepEditing') { AP.confirmDiscard = false; return renderAutomationPage(); }
  if (act === 'discardNow') { AP.dirty = false; return apCancelEditor(); }
  if (act === 'togglePause' && a) { a.paused = !a.paused; renderAutomationPage(); return toast(a.paused ? `Paused ${a.name}` : `Resumed ${a.name}`); }
  if (act === 'runNow' && a) {
    const n = Math.max(0, ...(a.runs || []).map(r => r.n || 0)) + 1;
    const r = { n, slot: Date.now(), trig: 'run_now', st: 'running', why: 'Starting unattended run…' };
    a.runs.unshift(r);
    AP.runIdx = 0;
    renderAutomationPage();
    toast(`Started ${a.name}`, `Run #${n}`);
    setTimeout(() => { r.st = 'done'; r.dur = 1; r.why = 'Completed checks — 0 issues found'; if (AP.on) renderAutomationPage(); }, 3500);
    return;
  }
  if (act === 'askDel') { AP.confirmDelete = true; return renderAutomationPage(); }
  if (act === 'cancelDel') { AP.confirmDelete = false; return renderAutomationPage(); }
  if (act === 'confirmDel' && a) {
    const ix = apAll().indexOf(a);
    if (ix >= 0) apAll().splice(ix, 1);
    AP.confirmDelete = false;
    AP.name = apAll()[0]?.name || null;
    AP.runIdx = 0;
    renderAutomationPage();
    return toast(`Deleted automation ${a.name}`);
  }
}, true);

document.addEventListener('input', e => {
  if (!AP.on || !AP.editing || !AP.draft) return;
  const f = e.target.dataset && e.target.dataset.apfld;
  if (!f) return;
  AP.draft[f] = e.target.value;
  AP.dirty = true;
  if (e.target.id === 'apPromptInp') {
    e.target.style.height = 'auto';
    e.target.style.height = Math.max(88, e.target.scrollHeight) + 'px';
  }
  const prev = document.querySelector('#autoPage .ap-sched-prev');
  if (prev) prev.textContent = apSchedulePreview(AP.draft);
});
document.addEventListener('change', e => {
  if (!AP.on || !AP.editing || !AP.draft) return;
  const f = e.target.dataset && e.target.dataset.apfld;
  if (!f) return;
  AP.draft[f] = e.target.value;
  AP.dirty = true;
  if (f === 'harness' || f === 'everyUnit') renderAutomationPage();
});
document.addEventListener('keydown', e => {
  if (!AP.on) return;
  if (AP.editing && (e.metaKey || e.ctrlKey) && e.key === 'Enter') {
    e.preventDefault(); e.stopPropagation(); apSaveDraft(); return;
  }
  if (e.key === 'Escape' && !$('pal').classList.contains('on') && !S.menu) {
    e.preventDefault(); e.stopPropagation();
    if (AP.editing) apCancelEditor();
    else window.closeAutomationPage();
  }
}, true);
