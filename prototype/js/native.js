// Sidebar rows open via data-native-open="${a.id}" data-native-session="${s.id}".
// Compare s.nativeOpen to a.id for selection. Each agent has id, title, model,
// state (running, approval, done, failed or stopped), t0 and elapsed seconds.
function nativeFromAgy(s, m, i) {
  if (!m.sub || m.sub.msgs) return null;
  if (m._native) return m._native;
  const b = m.sub;
  const working = !!b.since;
  const parts = String(b.model || '').split('·').map(x => x.trim());
  const model = parts[0] || b.model || 'Gemini';
  const effort = parts[1] ? parts[1].toLowerCase() : null;
  const steps = (b.steps || []).map(st => ({
    tool: st[0] === 'Searched' ? 'Grep' : st[0] === 'Read' ? 'Read' : st[0] === 'Edited' ? 'Edit' : 'Bash',
    arg: st[1] || '',
    res: st[0] || '',
    out: `${st[0]} ${st[1] || ''}`,
  }));
  const last = (b.steps || []).at(-1);
  const activity = last ? `${working ? last[2] : last[0]} ${last[1]}` : (working ? 'Starting…' : '');
  const a = {
    id: `agy-${s.id}-${i}`,
    title: b.role || '',
    prompt: b.prompt || '',
    role: 'subagent',
    model,
    effort,
    harness: 'agy',
    state: working ? 'running' : 'done',
    t0: b.since || (Date.now() - (m.ms || 0)),
    elapsed: (m.ms || 0) / 1000,
    activity,
    msgs: [{ user: b.prompt || '' }, ...steps],
    report: b.report || '',
  };
  m._native = a;
  return a;
}
function nativeAgents(s) {
  if (!s?.msgs) return [];
  const out = [];
  s.msgs.forEach((m, i) => {
    if (m.native) out.push(m.native);
    else if (m.sub && !caps(s).subItems) {
      const a = nativeFromAgy(s, m, i);
      if (a) out.push(a);
    }
  });
  return out;
}

const nativeLive = a => a.state === 'running' || a.state === 'approval';
const nativeWord = { running: 'Working', approval: 'Needs approval', done: 'Finished', failed: 'Failed', stopped: 'Stopped' };
const nativeGlyph = a => GLYPH[a.state === 'approval' ? 'approve' : a.state]();
const nativeTime = a => nativeLive(a) ? since(a.t0) : fmtDur(a.elapsed);
const nativeCanStop = (s, a) => (a.harness || s?.harness) !== 'agy';
const nativeTitleOf = a => {
  const t = oneLine(a.title || '');
  if (t) return t;
  const p = String(a.prompt || a.msgs?.[0]?.user || '').split(/\r?\n/).map(l => l.trim()).find(Boolean) || '';
  return oneLine(p);
};
const nativeLink = (s, a) => `data-native-open="${a.id}" data-native-session="${s.id}" title="Open ${esc(nativeTitleOf(a) || a.model)}"`;
const nativeKind = a => a.role ? `<span class="na-kind">${esc(a.role)}</span>` : '';
const nativeStop = (s, a) => nativeCanStop(s, a) ? `<button class="na-stop-btn" data-native-stop="${a.id}" title="Stop ${esc(a.model)}"><span class="na-sq"></span>Stop</button>` : '';
function nativeEffortHtml(a) {
  const eff = a.effort;
  if (!eff) return '';
  const levels = ['low', 'medium', 'high', 'xhigh', 'max'];
  const idx = Math.max(0, levels.indexOf(eff));
  const bars = levels.slice(0, 4).map((_, k) => `<i class="${k <= idx ? 'on' : ''}" style="height:${4 + k * 2}px"></i>`).join('');
  return `<span class="na-eff" title="Reasoning effort: ${esc(eff)}"><span class="ebars">${bars}</span><span>${esc(eff)}</span></span>`;
}
function closedNativeSet(sid) {
  S.closedNativeTabs ||= {};
  if (!Array.isArray(S.closedNativeTabs[sid])) S.closedNativeTabs[sid] = [];
  return S.closedNativeTabs[sid];
}
function closeNativeTab(s, id) {
  if (!s) return;
  const closed = closedNativeSet(s.id);
  if (!closed.includes(id)) closed.push(id);
  if (s.nativeOpen === id) {
    const openTabs = nativeAgents(s).filter(x => !closed.includes(x.id));
    s.nativeOpen = openTabs.at(-1)?.id || null;
  }
  renderMain(S.detached);
}
function closeOtherNativeTabs(s, keepId) {
  if (!s) return;
  S.closedNativeTabs ||= {};
  S.closedNativeTabs[s.id] = nativeAgents(s).filter(x => x.id !== keepId).map(x => x.id);
  s.nativeOpen = keepId;
  renderMain(S.detached);
}
function openAllNativeTabs(s) {
  if (!s) return;
  S.closedNativeTabs ||= {};
  S.closedNativeTabs[s.id] = [];
  renderMain(S.detached);
}

function nativePlaceholder(s) {
  const agents = nativeAgents(s), active = agents.filter(nativeLive);
  if (!agents.length) return '';
  return 'Message ' + mname(s.harness, s.model) + (!active.length ? '' : active.length === 1 ? `. ${active[0].model} keeps working.` : '. Its agents keep working.');
}

function nativeAsker(s, m) {
  const a = nativeAgents(s).find(x => x.id === m.nativeId);
  return a ? `<button class="na-ask" ${nativeLink(s, a)}>${esc(nativeTitleOf(a) || a.model)}</button>` : '';
}

function nativeTape(a) {
  const steps = a.msgs.filter(m => m.tool);
  return `<span class="na-tape ${a.state}" title="${steps.length} steps">${steps.map(m => `<i class="${m.tool}"></i>`).join('')}</span>`;
}

function nativeStats(a) {
  const edits = new Map(a.msgs.filter(m => m.tool === 'Edit').map(m => [m.arg, m.res]));
  const sums = [...edits.values()].map(v => String(v || '').match(/\d+/g) || []);
  const total = i => sums.reduce((n, pair) => n + Number(pair[i] || 0), 0);
  const lines = edits.size ? `<span class="na-run">+${total(0)}</span><span class="na-minus">−${total(1)}</span>` : '';
  const files = edits.size ? `${edits.size} file${edits.size === 1 ? '' : 's'}` : '';
  return { lines, files, chips: [...edits.keys()].map(f => `<code class="na-kind">${esc(f)}</code>`).join('') };
}

function nativeDock(s) {
  const agents = nativeAgents(s).filter(nativeLive);
  if (!agents.length) return '';
  const count = agents.filter(a => a.state === 'approval').length, working = agents.length - count;
  const row = a => {
    const title = nativeTitleOf(a);
    const act = a.state === 'approval' ? `Waiting for you to allow` : oneLine(commandLine(a.activity || 'Working'));
    return `<div class="na-row ${s.nativeOpen === a.id ? 'chosen' : ''} ${title ? '' : 'nameless'}" ${nativeLink(s,a)}>
      ${nativeGlyph(a)}${title ? `<span class="na-title">${esc(title)}</span>` : ''}<span class="na-model ${title ? '' : 'lead'}">${esc(a.model)}</span>${nativeEffortHtml(a)}
      <div class="na-do ${a.state === 'approval' ? 'na-wait' : ''}"><span>${esc(act)}</span>${a.state === 'approval' ? `<code>${esc(commandLine(a.cmd))}</code>` : ''}</div>
      ${nativeTape(a)}<span class="na-tail"><span>${nativeTime(a)}</span>${nativeStop(s, a)}</span></div>`;
  };
  return `<div class="tdock na-dock" data-native-session="${s.id}"><div class="th" data-native-fold><h3>Agents</h3>
    ${count ? `<span class="na-wait">${count} need${count === 1 ? 's' : ''} approval</span>` : ''}
    ${working ? `<span class="na-run">${working} working</span>` : ''}
    <span class="tb">${mi(MI.chev,12,s.nativeFold ? 'cv' : 'cv o')}</span></div>${s.nativeFold ? '' : agents.map(row).join('')}</div>`;
}

function nativeHandoff(s, a) {
  const title = nativeTitleOf(a);
  return `<div class="na-hand ${s.nativeOpen === a.id ? 'chosen' : ''}" ${nativeLink(s,a)}>
    ${mi(MI.steer,13)}<span>Handed to <b>${esc(a.model)}</b></span>${nativeEffortHtml(a)}${title ? `<span class="na-title">${esc(title)}</span>` : ''}${nativeKind(a)}
    <span class="na-phase ${a.state}">${nativeGlyph(a)}${nativeWord[a.state]}</span>
    <span class="na-tail"><span>${nativeTime(a)}</span><button>Open${mi(MI.chev,11)}</button></span></div>`;
}

function nativeReport(s, id) {
  const a = nativeAgents(s).find(x => x.id === id);
  if (!a) return '';
  const key = `report:${s.id}:${id}`, open = S.open[key], gist = (a.report || '').split('\n\n')[0];
  const word = a.state === 'done' ? 'reported back' : a.state === 'failed' ? 'failed' : 'was stopped';
  const stats = nativeStats(a);
  const title = nativeTitleOf(a);
  return `<div class="na-report ${a.state}"><div class="na-head">${nativeGlyph(a)}<b>${esc(a.model)} ${word}</b>
    ${title ? `<span class="na-title">${esc(title)}</span>` : ''}${stats.lines}${a.state === 'done' ? '' : 'after '}${nativeTime(a)}</div>
    <div class="na-body"><div class="asst">${md(open ? a.report : gist)}</div>
    <div class="na-links">${stats.chips}<span class="sp"></span>${gist !== a.report ? `<button data-copen="${key}">${open ? 'Hide report' : 'Read the report'}</button>` : ''}
    <button ${nativeLink(s,a)}>See what it did ${mi(MI.chev,11)}</button></div></div></div>`;
}

function nativeFinish(s, a, state, report) {
  a.state = state;
  a.elapsed = (Date.now() - a.t0) / 1000;
  a.report = report;
  s.msgs.push({reportId: a.id});
}

function nativeDecision(s, m, allow) {
  const a = nativeAgents(s).find(x => x.id === m.nativeId);
  if (allow) {
    a.msgs.push({ tool: 'Bash', arg: m.cmd, exit: 0, out: '9 passed, 0 failed', ms: 27000 });
    nativeFinish(s, a, 'done', 'Ported the question dock tests to the new harness.\n\nAll nine tests in `dock/tests.rs` pass. Four use the new `pending_question` fixture.');
  } else nativeFinish(s, a, 'stopped', 'Permission to run the dock tests was denied.');
  finishTurn(s, true);
}

new ResizeObserver(([entry]) => {
  $('chatPane').style.setProperty('--chat-head', entry.target.offsetHeight + 'px');
}).observe($('mhead'));

function renderNativePane(s) {
  const agents = nativeAgents(s), a = !s?.btw && agents.find(x => x.id === s.nativeOpen), chat = $('chatPane');
  const previous = $('nativePane'), scroll = previous?.querySelector('.na-scroll');
  const keep = previous?.dataset.agent === a?.id && scroll && scroll.scrollHeight - scroll.clientHeight - scroll.scrollTop > 24 ? scroll.scrollTop : null;
  previous?.remove();
  chat.classList.toggle('na-split', !!a);
  if (!a) return;
  const closed = closedNativeSet(s.id);
  const openTabs = agents.filter(x => !closed.includes(x.id) || x === a);
  const lead = esc(mname(s.harness, s.model)), brief = a.msgs[0]?.user || '', key = `brief:${s.id}:${a.id}`;
  const clipped = brief.split('\n').slice(0,4).join('\n').slice(0,320), cut = clipped !== brief;
  const stats = nativeStats(a);
  const clock = new Date(a.t0).toLocaleTimeString('en-GB',{hour:'2-digit',minute:'2-digit'});
  const title = nativeTitleOf(a) || a.model;
  const details = [['Task',a.id],['Type',a.role || 'general-purpose'],['Model',a.model],
    ['Started',`${clock}, by ${mname(s.harness,s.model)}, in the ${a.foreground ? 'foreground' : 'background'}`],['Works in',pathOf(wtOf(s))]];
  const tab = x => `<div class="na-tab ${x === a ? 'chosen' : ''}" data-nat-tab="${x.id}" data-native-session="${s.id}">
    <button ${nativeLink(s,x)} class="na-tab-btn">${nativeGlyph(x)}<span>${esc(nativeTitleOf(x) || x.model)}</span></button>
    <button class="na-tab-x" data-nat-close="${x.id}" data-native-session="${s.id}" title="Close tab">${mi(MI.x, 10)}</button></div>`;
  const rows = [];
  for (let i = 1; i < a.msgs.length;) {
    const m = a.msgs[i];
    if (!m.tool) { rows.push(`<div class="asst">${md(m.md || '')}</div>`); i++; continue; }
    const start = i;
    while (a.msgs[i]?.tool) i++;
    const tools = a.msgs.slice(start, i), keys = tools.map((_, j) => `${s.id}:${a.id}:${start + j}`);
    rows.push(tools.length === 1 ? toolHtml(m, keys[0]) : runHtml('run:' + keys[0], tools, keys));
  }
  const latestLiveTool = nativeLive(a) ? [...a.msgs].reverse().find(m => m.tool) : null;
  const liveRow = nativeLive(a)
    ? `<div class="na-live-row">${nativeGlyph(a)}<span class="na-live-act">${esc(oneLine(commandLine(a.activity || (latestLiveTool ? `${latestLiveTool.tool} ${latestLiveTool.arg}` : 'Working'))))}</span>${latestLiveTool ? `<code class="mono">${esc(commandLine(latestLiveTool.arg))}</code>` : ''}</div>`
    : '';
  chat.insertAdjacentHTML('beforeend', `<div id="nativePane" data-agent="${a.id}">
    <div class="na-line"></div>
    <div class="na-tabs"><div>${openTabs.map(tab).join('')}</div><button data-native-close title="Close agent pane">${mi(MI.x,13)}</button></div>
    <div class="na-header"><div><b title="${esc(title)}">${esc(oneLine(title))}</b>${nativeLive(a) ? nativeStop(s, a) : ''}</div>
      <div><span class="na-phase ${a.state}">${nativeGlyph(a)}${nativeWord[a.state]} ${nativeLive(a) ? '' : a.state === 'done' ? 'in' : 'after'} ${nativeTime(a)}</span>
      <span>${hbHtml(a.harness || s.harness)} ${esc(a.model)} ${nativeEffortHtml(a)} ${nativeKind(a)}</span><span>for ${lead}</span></div>
      <div>${nativeTape(a)}${a.msgs.filter(m => m.tool).length} steps ${stats.files} ${stats.lines}</div></div>
    <div class="na-scroll"><div class="col">
      ${brief ? `<div class="na-brief-wrap"><div class="na-brief-cap">${lead}'s brief, ${clock}</div><div class="na-brief user">
      <div class="asst ${cut && !S.open[key] ? 'cut' : ''}">${md(S.open[key] ? brief : clipped)}</div>
      ${cut ? `<button data-copen="${key}">${S.open[key] ? 'Show less' : 'Show all'}</button>` : ''}</div></div>` : ''}
      ${rows.join('')}
      ${a.report ? `<div class="asst">${md(a.report)}</div><div class="na-end">${a.state === 'done' ? 'Reported to ' + lead : nativeWord[a.state]}</div>` : liveRow}
      <details class="na-launch"><summary>${mi(MI.chev, 11, 'na-lchev')}Launch details</summary>${details.map(([k,v]) => `<div><span>${k}</span><code>${esc(v)}</code></div>`).join('')}</details>
    </div></div></div>`);
  const pane = $('nativePane'), body = pane.querySelector('.na-scroll');
  pane.querySelector('.na-tab.chosen')?.scrollIntoView({block:'nearest',inline:'nearest'});
  body.scrollTop = keep ?? body.scrollHeight;
  const line = pane.querySelector('.na-line');
  line.onpointerdown = e => {
    if (e.button) return;
    line.setPointerCapture(e.pointerId);
    e.preventDefault();
    line.onpointermove = move => {
      if (move.pointerId !== e.pointerId) return;
      const rect = chat.getBoundingClientRect();
      const width = (rect.right - move.clientX) * chat.clientWidth / rect.width;
      chat.style.setProperty('--na-width', Math.max(380, Math.min(801, chat.clientWidth - 380, width)) + 'px');
    };
  };
  line.onlostpointercapture = () => { line.onpointermove = null; };
  line.ondblclick = () => chat.style.removeProperty('--na-width');
}

document.addEventListener('click', e => {
  const closeTab = e.target.closest('[data-nat-close]');
  if (closeTab) {
    e.stopPropagation();
    const id = closeTab.dataset.nativeSession;
    const s = id ? SESSIONS.find(x => x.id === id) : current();
    return closeNativeTab(s, closeTab.dataset.natClose);
  }
  const el = e.target.closest('[data-native-open],[data-native-close],[data-native-stop],[data-native-fold]');
  if (!el) return;
  e.stopPropagation();
  const id = el.closest('[data-native-session]')?.dataset.nativeSession;
  const s = id ? SESSIONS.find(x => x.id === id) : current();
  if (!s) return;
  if (el.dataset.nativeStop) {
    const a = nativeAgents(s).find(x => x.id === el.dataset.nativeStop);
    if (!a || !nativeLive(a) || !nativeCanStop(s, a)) return;
    if (lastMsg(s).nativeId === a.id) {
      s.msgs.pop();
      s.state = 'idle';
    }
    const request = lastMsg(s).approval && s.msgs.pop();
    nativeFinish(s, a, 'stopped', `It was ${a.msgs.filter(m => m.tool).length} steps in.`);
    if (request) s.msgs.push(request);
  } else if ('nativeFold' in el.dataset) s.nativeFold = !s.nativeFold;
  else if (el.dataset.nativeOpen) {
    if (s.btw) btwClose(s);
    const closed = closedNativeSet(s.id);
    const idx = closed.indexOf(el.dataset.nativeOpen);
    if (idx >= 0) closed.splice(idx, 1);
    s.nativeOpen = el.dataset.nativeOpen;
  } else {
    s.nativeOpen = null;
  }
  if (current() !== s && el.dataset.nativeOpen) return select(s.id);
  renderList();
  renderMain(S.detached);
}, true);

// Middle-click closes subagent tab
document.addEventListener('auxclick', e => {
  if (e.button !== 1) return;
  const tab = e.target.closest('[data-nat-tab]');
  if (!tab) return;
  e.preventDefault(); e.stopPropagation();
  const s = SESSIONS.find(x => x.id === tab.dataset.nativeSession) || current();
  closeNativeTab(s, tab.dataset.natTab);
});

// Right-click menu on subagent tab
document.addEventListener('contextmenu', e => {
  const tab = e.target.closest('[data-nat-tab]');
  if (!tab) return;
  e.preventDefault(); e.stopPropagation();
  const s = SESSIONS.find(x => x.id === tab.dataset.nativeSession) || current();
  const tid = tab.dataset.natTab;
  const hasClosed = closedNativeSet(s?.id).length > 0;
  if (typeof showInlineMenu === 'function') {
    showInlineMenu('natTab', e.clientX, e.clientY, [
      { label: 'Close tab', run: () => closeNativeTab(s, tid) },
      { label: 'Close other tabs', run: () => closeOtherNativeTabs(s, tid) },
      ...(hasClosed ? ['hr', { label: 'Reopen closed tabs', run: () => openAllNativeTabs(s) }] : []),
    ]);
  } else {
    openMenu('natTab', s?.id, null, e.clientX, e.clientY, { tabId: tid });
  }
});

// The invoice session's foreground Explore calls carry their own transcripts.
for (const [i,m] of T.rounding.entries()) {
  if (!m.sub?.msgs) continue;
  const [brief,...steps] = m.sub.msgs;
  const report = steps.pop().md;
  m.native = { id:'explore-'+i, title:m.sub.title, role:'explore', model:'Haiku 5.5',
    state:'done', foreground:true, t0:Date.now()-180000, elapsed:m.ms/1000, msgs:[brief,...steps], report };
}

// The three-way handoff from scripts/demo/agents/stories.ts, paused at the test request.
{
  const cmd = 'cargo nextest run -p chasm-app question_dock', now = Date.now();
  const read = arg => ({tool:'Read', arg, res:'84 lines', out:'…'});
  const edit = arg => ({tool:'Edit', arg, res:'+38 −21', out:'-option(label)\n+option_row(key, label, description)'});
  const cards = { id:'cards', title:'Implement redesigned question cards', model:'Sonnet 5.5', state:'running',
    t0:now-134000, activity:'Editing async_questions.rs', msgs:[
      {user:'Implement the redesigned question cards in chasm-app.\n\nRead the spec first and build the section named “Chosen”.\n\nOptions become full-width rows with the key cap leading and the description under the label. Keep the receipt on one line.'},
      {md:'I’ll read the spec first, then the two files it names.'},
      read('history/2026-12-12-question-dialogs.html'), read('async_questions.rs'), read('dock.rs'), read('tokens.rs'),
      {md:'The card builds every option in `option_row`. I’ll restructure that first, then the dock entry.'},
      edit('async_questions.rs'), {tool:'Bash',arg:'cargo check -p chasm-app',exit:0,out:'Finished dev profile',ms:19000}, read('rows.rs'), edit('dock.rs')
    ] };
  const tests = { id:'tests', title:'Port the question dock tests', model:'Sonnet 5.5', state:'approval',
    t0:now-135000, activity:'Waiting for you to allow ' + cmd, cmd, msgs:[
      {user:'Port the question dock tests to the new harness in chasm-app.\n\nThe old tests are in crates/chasm-app/src/chat/dock/tests_legacy.rs. Write their replacements in crates/chasm-app/src/chat/dock/tests.rs against the shared test harness.\n\nAssert on the dock entry only. Report which tests will need a touch once the new card lands.'},
      {md:'Reading the legacy tests to see what they cover.'},
      read('dock/tests_legacy.rs'), read('dock.rs'), read('dock/tests.rs'), read('test_support.rs'),
      {md:'Nine legacy tests. Five port directly and four need the fixture.'},
      {tool:'Edit',arg:'dock/tests.rs',out:'+let entry = pending_question(cx);',res:'+58'},
      {tool:'Bash',arg:'cargo check -p chasm-app --tests',exit:0,out:'Finished dev profile',ms:24000}
    ] };
  const callers = { id:'callers', title:'Find callers of the old question card', model:'Haiku 5.5', role:'explore',
    state:'done', t0:now-135000, elapsed:51, msgs:[
      {user:'Find every place that builds or renders the old QuestionCard. Give the file, line and whether it goes through async_questions::card.'},
      {tool:'Grep',arg:'QuestionCard',res:'14 matches in 6 files',out:'dock.rs:219\nrecall.rs:77\nworkers.rs:412\npalette.rs:562'},
      read('async_questions.rs'), read('workers.rs'), read('palette.rs'), read('recall.rs'), read('dock.rs')
    ], report:'Seven callers of the old card, in four files.\n\n**Through `async_questions::card`**\n\n- `chat/dock.rs` lines 219, 248 and 301\n- `chat/recall.rs` lines 77 and 134\n\n**Build the card themselves**\n\n- `sidebar/workers.rs:412` for a pending question\n- `palette.rs:562` for the preview row' };
  SESSIONS.push(sess({id:'native01',wt:'w-main',harness:'claude',model:'fable',title:'Redesign question cards',
    state:'approval',effort:'medium',mcp:[],ago:0,work:150000,waitT0:now,msgs:[
      {user:'Split the question card work three ways. Have Sonnet implement the cards, a second Sonnet port the dock tests and Haiku find callers of the old card.'},
      {md:'None of the three depends on another, so they can run side by side.'},
      {native:cards}, {native:tests}, {native:callers}, {md:'All three are running. Each report lands here as it comes back.'},
      {reportId:callers.id}, {think:'Checking the callers outside chat.'},
      {md:'Haiku found seven callers in four files.\n\nFive go through `async_questions::card` and are covered by the cards brief. I’ll update the two in `sidebar/workers.rs` and the palette once the new card lands.'},
      {approval:'Bash',cmd,nativeId:tests.id,nativeModel:tests.model}
    ]}));
}
