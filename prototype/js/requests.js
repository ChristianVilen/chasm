// Blocking approvals stay above the composer. Questions render inline inside the
// transcript so answering keeps them in place without flashing back.
// Worker approvals from child sessions stack in a dedicated strip above the composer.

const WORKER_SETTLE_MS = 350;
const LEAVE_HOLD_MS = 400;
const LEAVE_FADE_MS = 100;

function requestWait(s, m) {
  if (m.form) return formHtml(m);
  if (m.ask) return questionHtml(m);
  const tool = m.approval, summary = `${esc(tool)} <code class="mono">${esc(m.cmd)}</code>`;
  const running = tool && !m.nativeId && !m.plan && !m.secret && !m.mcp
    ? `<div class="receipt"><span class="st running"></span>Running <code class="mono">${esc(m.cmd)}</code><span class="na-run">${fmtDur((s.work || 0) / 1000)}</span></div>` : '';
  return running + `<div class="receipt">${mi(MI.shield, 14, 'waiting')}<span>${m.nativeId ? esc(m.nativeModel) + ' waiting for approval' : 'Waiting for approval'}</span>${summary}</div><div class="receipt">Waiting for you</div>`;
}

// Multi-question blocking form with progress pips in the header.
function formHtml(m) {
  const n = m.form.length, doneCount = m.form.filter((_, k) => fDone(m, k)).length;
  const all = doneCount === n, q = m.form[m.fi], a = fAns(m, m.fi);
  const pips = n > 1
    ? `<span class="fpips" aria-hidden="true">${m.form.map((_, k) => `<i class="${fDone(m, k) ? 'done' : k === m.fi ? 'cur' : ''}"></i>`).join('')}</span>`
    : '';
  const opt = (o, j) => `<button class="opt ${a.pick.includes(j) ? 'on' : ''}${S.qpick === j ? ' hi' : ''}" data-fopt="${j}"><kbd>${j + 1}</kbd>${q.multi ? `<span class="box">${a.pick.includes(j) ? mi(MI.check, 10) : ''}</span>` : ''}<div><div class="ol">${esc(o.l)}</div>${o.d ? `<div class="od">${esc(o.d)}</div>` : ''}</div></button>`;
  const other = `<button class="opt other ${a.other ? 'on' : ''}" data-act="fother"><kbd>${q.opts.length + 1}</kbd><div class="ol">${a.other ? esc(a.other) : 'Something else'}<span class="oh">${a.other ? 'your own answer' : 'type it in the composer'}</span></div></button>`;
  const open = `<div class="qs on">${n > 1 ? `<div class="qq"><span class="qn">${m.fi + 1}</span><span>${esc(q.q)}${q.multi ? '<span class="qm">Pick any</span>' : ''}</span></div>` : q.multi ? '<div class="qq"><span class="qm">Pick any</span></div>' : ''}<div class="opts">${q.opts.map(opt).join('')}${other}</div></div>`;
  const line = (x, k) => k === m.fi ? open : fDone(m, k) ? `<div class="qs done" data-fgo="${k}" title="Change this answer">${mi(MI.check, 12)}<span class="qt">${esc(x.q)}</span><span class="qa">${esc(fText(m, k))}</span></div>` : `<div class="qs later" data-fgo="${k}"><span class="qn">${k + 1}</span><span class="qt">${esc(x.q)}</span></div>`;
  const keys = `Press<kbd>1</kbd>–<kbd>${q.opts.length + 1}</kbd>to ${q.multi ? 'toggle' : 'pick'}${n > 1 || q.multi ? `,<kbd>↵</kbd>${all ? 'to submit' : 'for the next question'}` : ''}, or type your own answer below`;
  return `<div class="appr k-ask qf"><div class="q">${mi(MI.ask, 15)}<span>${n === 1 ? esc(q.q) : `The agent has ${n} questions`}</span><span class="fprog">${pips}<span class="fcount">${doneCount} of ${n} answered</span></span></div>${m.form.map(line).join('')}
    <div class="foot"><div class="alt">${keys}</div>${n > 1 || q.multi ? `<div class="btns"><button class="btn pri" data-act="fsubmit" ${all ? '' : 'disabled'}>Submit answers<kbd>↵</kbd></button><span class="sp"></span><button class="btn" data-reject="1">Deny</button></div>` : ''}</div></div>`;
}

function approvalHtml(s, m) {
  const leaving = m._leaving;
  const leaveCls = leaving ? (leaving.phase === 'fade' ? ' leaving-fade' : ' leaving-hold') : '';
  const leaveFoot = leaving
    ? `<div class="foot"><div class="appr-outcome ${leaving.allow ? 'allowed' : 'denied'}">${leaving.allow ? mi(MI.check, 13) : ''}${leaving.label || (leaving.allow ? 'Allowed' : 'Denied')}</div></div>`
    : null;
  if (m.expired) {
    return `<div class="appr expired"><div class="review"><div class="q">${mi(MI.shield, 15)}<span>This request expired</span></div><pre class="mono">${esc(m.cmd || '')}</pre></div><div class="foot"><div class="btns"><span class="anote">No longer waiting for a response</span><span class="sp"></span><button class="btn" disabled>Allow</button><button class="btn" disabled>Deny</button></div></div></div>`;
  }
  if (m.secret) {
    const val = m.secretVal || '';
    const foot = leaveFoot || `<div class="foot"><div class="secret-note">Kept out of chat. Commands running as you can read this file and may print its contents. Chasm deletes it when this turn ends or after 30 minutes, whichever comes first.</div>
      <div class="secret-row"><input id="secretIn" type="password" autocomplete="off" spellcheck="false" placeholder="Enter secret value…" value="${esc(val)}"><button class="btn pri" data-act="allow" ${val ? '' : 'disabled'}>Provide<kbd>↵</kbd></button><button class="btn" data-act="deny">Decline<kbd>esc</kbd></button></div></div>`;
    return `<div class="appr k-ask${leaveCls}"><div class="q">${mi(MI.shield, 15)}Secret requested</div>
      <div class="plan-review"><code>${esc(m.cmd || 'DEPLOY_TOKEN')}</code><div>${esc(m.secretDesc || 'Authenticate the staging deploy')}</div></div>${foot}</div>`;
  }
  const always = caps(s).always && !m.plan && !m.mcp;
  const tool = `<span class="tk mono">${esc(m.approval)}</span>`;
  const heading = m.plan ? 'Proposed plan' : m.nativeId
    ? `<span>Allow <span style="color:var(--wait)">${esc(m.nativeModel)}</span> to run this command?</span>${nativeAsker(s, m)}`
    : `Allow ${tool} ${m.mcp ? 'on ' + esc(m.mcp) : 'to run this command'}?`;
  const review = m.plan ? `<div class="plan-review">${md(m.plan)}</div>` : `<pre class="mono ${m.mcp ? 'args' : ''}">${esc(m.cmd)}</pre>`;
  let foot = leaveFoot;
  if (!foot) {
    let buttons;
    if (m.feedback !== undefined) {
      const submitLabel = m.plan ? 'Keep planning' : 'Deny with feedback';
      buttons = `<div class="denial-inline"><input id="denial" type="text" autocomplete="off" placeholder="Tell ${esc(hshort(s.harness))} what to do instead" value="${esc(m.feedback)}"><button class="btn quiet" data-feedback="cancel">Cancel</button><button class="btn" data-feedback="submit" ${m.feedback.trim() ? '' : 'disabled'}>${submitLabel}<kbd>↵</kbd></button></div>`;
    } else if (m.plan) {
      buttons = `<button class="btn pri" data-plan-act="auto">Approve, auto-accept edits<kbd>↵</kbd></button>
         <button class="btn" data-plan-act="ask">Approve, ask for edits</button>
         <span class="sp"></span>
         ${s.harness === 'claude' ? '<button class="btn quiet" data-feedback="open">Keep planning with feedback…</button>' : ''}
         <button class="btn" data-plan-act="keep">Keep planning<kbd>esc</kbd></button>`;
    } else {
      buttons = `<button class="btn pri" data-act="allow">${always || s.harness === 'claude' ? 'Allow once' : 'Allow'}<kbd>↵</kbd></button>
         ${always ? `<button class="btn" data-act="allowAlways">Always allow <span class="mono">${esc(m.cmd)}</span></button>` : ''}
         <span class="sp"></span>${s.harness === 'claude' ? '<button class="btn quiet" data-feedback="open">Deny with feedback…</button>' : '<span class="anote">No always-allow here</span>'}
         <button class="btn" data-act="deny">Deny<kbd>esc</kbd></button>`;
    }
    const typingHint = !m.plan && m.feedback === undefined ? `<div class="ahint">${mi(MI.info, 12)}Sending a follow-up denies this with your message as feedback</div>` : '';
    foot = `<div class="foot">${typingHint}<div class="btns">${buttons}</div></div>`;
  }
  return `<div class="appr${leaveCls}"><div class="review"><div class="q">${mi(MI.shield, 15)}${heading}</div>${review}${unattWait(s, m)}</div>${foot}</div>`;
}

// ---------- Worker approvals strip stacked above lead composer ----------
function workersStripHtml(s) {
  const list = (s && s.workerRequests) || [];
  if (!list.length) return '';
  const now = Date.now();
  list.forEach(w => { if (!w._seenAt) w._seenAt = now; });
  const open = !!s._workersOpen;
  const shown = open ? list : list.slice(0, 1);
  const rows = shown.map(w => {
    const isQ = w.kind === 'question' || w.kind === 'secret';
    const glyph = isQ ? mi(MI.ask, 13, 'wk-ask') : mi(MI.shield, 13, 'wk-wait');
    const noted = w._notedUntil && now < w._notedUntil;
    const aside = noted
      ? `<span class="wk-note">Just appeared. Read it, then click.</span>`
      : `<span class="wk-el el" data-since="${w.openedAt || now}">${fmtDur((now - (w.openedAt || now)) / 1000)}</span>`;
    const lines = String(w.cmd || w.text || '').split('\n');
    const long = !isQ && (lines.length > 5 || String(w.cmd || '').length > 400);
    const expanded = !!w._whole;
    let bodyHtml;
    if (isQ) {
      bodyHtml = `<div class="wk-words">${esc(w.text || '')}</div>`;
    } else {
      bodyHtml = `<div class="wk-well${long && !expanded ? ' cut' : ''}${long && expanded ? ' whole' : ''}"><div class="wk-cmd mono">${w.shell !== false ? '<span class="wk-p">$</span>' : ''}<span>${esc(w.cmd || '')}</span></div>${long ? `<button class="wk-more" data-wk-toggle="${esc(w.id)}">${expanded ? 'Show less' : `Show all ${lines.length} lines`}</button>` : ''}</div>`;
    }
    let acts;
    if (w._leaving) {
      acts = `<span class="appr-outcome ${w._leaving.allow ? 'allowed' : 'denied'}">${w._leaving.allow ? mi(MI.check, 12) : ''}${w._leaving.allow ? 'Allowed' : 'Denied'}</span>`;
    } else if (isQ || w.answerable === false) {
      acts = `<button class="btn" data-wk-open="${esc(w.sessionId || '')}">Open</button>`;
    } else {
      const settled = (now - (w._seenAt || 0)) >= WORKER_SETTLE_MS;
      acts = `<button class="btn${settled ? '' : ' unsettled'}" data-wk-act="allow" data-wk-id="${esc(w.id)}">Allow</button><button class="btn${settled ? '' : ' unsettled'}" data-wk-act="deny" data-wk-id="${esc(w.id)}">Deny</button>`;
    }
    const fadeCls = w._leaving?.phase === 'fade' ? ' leaving-fade' : '';
    const dimCls = w._leaving ? ' dim' : '';
    return `<div class="worker-row${fadeCls}" data-wk-row="${esc(w.id)}">
      <div class="wk-head">${glyph}<button class="wk-name" data-wk-open="${esc(w.sessionId || '')}">${esc(w.name)}</button><span class="wk-wants">${esc(w.wants || (isQ ? 'asks' : 'wants to run'))}</span>${aside}</div>
      <div class="wk-body"><div class="wk-main${dimCls}">${bodyHtml}</div><div class="wk-acts">${acts}</div></div>
    </div>`;
  }).join('');
  const more = list.length > 1
    ? `<button class="wk-footer" data-wk-expand="1">${open ? 'Show only the oldest' : `Show ${list.length - 1} more waiting`}</button>`
    : '';
  return `<div class="workers-dock" id="workersDock">${rows}${more}</div>`;
}

function handleWorkerAct(s, id, allow) {
  const list = s?.workerRequests || [];
  const w = list.find(x => x.id === id);
  if (!w || w._leaving) return;
  if (Date.now() - (w._seenAt || 0) < WORKER_SETTLE_MS) {
    w._notedUntil = Date.now() + 1800;
    renderComposer();
    setTimeout(() => { if (w._notedUntil && Date.now() >= w._notedUntil) renderComposer(); }, 1850);
    return;
  }
  w._leaving = { allow, phase: 'hold' };
  renderComposer();
  setTimeout(() => {
    if (!w._leaving) return;
    w._leaving.phase = 'fade';
    renderComposer();
    setTimeout(() => {
      const idx = list.indexOf(w);
      if (idx >= 0) list.splice(idx, 1);
      if (list.length < 2) s._workersOpen = false;
      renderComposer();
    }, LEAVE_FADE_MS);
  }, LEAVE_HOLD_MS);
}

// ---------- Approval decision with LEAVE_HOLD (400ms) + LEAVE_FADE (100ms) ----------
function commitDecision(s, m, allow) {
  const idx = s.msgs.indexOf(m);
  if (idx < 0) return;
  s.msgs.splice(idx, 1);
  s.msgs.push({ receipt: allow ? 'allowed' : 'denied', cmd: m.cmd, feedback: !allow && m.feedback?.trim() });
  if (m.nativeId) return nativeDecision(s, m, allow);
  if (!allow && m.feedback?.trim()) { reply(s, "I’ll leave that command out and follow your feedback."); return render(); }
  if (m.plan || m.mcp || m.secret) {
    const result = m.plan ? 'I’ll start with the invoice query.' : m.mcp ? 'There are two open export issues.' : 'The simulated staging check passed.';
    reply(s, allow ? result : 'I’ll stop here.'); return render();
  }
  if (m.then) { allow ? reply(s, m.then.allow, [{ tool: 'Bash', arg: m.cmd, ms: 1200, exit: 0, out: '' }]) : reply(s, m.then.deny); return render(); }
  if (allow) reply(s, "All 15 tests pass, including the new property test.\n\n## Summary\n\n- `allocate` now uses largest-remainder allocation, so shares always sum to the total.\n- The public signature is unchanged.\n- CI on #482 was failing on the old snapshot for the 3-way split; the snapshot is updated in this change.",
    [{ tool: 'Bash', arg: m.cmd, ms: 2600, exit: 0, out: 'running 15 tests\n...............\ntest result: ok. 15 passed; 0 failed; finished in 2.31s', think: 'Running the invoice tests, including the new property test', todo: s.id === '7f3a9c21' ? ROUND_TODO(['done', 'done', 'done', 'done']) : null }]);
  else if (!caps(s).denyMsg) { closeTurn(s); s.state = 'idle'; s.ago = 0; s.work = s.waitT0 = null; s.endAt = Date.now(); }
  else reply(s, "I won't run the tests. The change is in place but unverified; you can run `cargo test -p billing invoice::` yourself.");
  render();
}

function decide(allow, s = current()) {
  if (!s || s.state !== 'approval' || !lastMsg(s).approval) return;
  if (typeof chatInView === 'function' && !chatInView(s)) return notInView(s);
  if (S.offline) return toast('Daemon disconnected', 'Approving waits until it reconnects');
  const m = lastMsg(s);
  if (m.expired || m._leaving) return;
  m._leaving = { allow, phase: 'hold', label: allow ? (m.secret ? 'Provided' : 'Allowed') : (m.secret ? 'Declined' : 'Denied') };
  renderRequest(s);
  setTimeout(() => {
    if (!m._leaving) return;
    m._leaving.phase = 'fade';
    renderRequest(s);
    setTimeout(() => {
      delete m._leaving;
      commitDecision(s, m, allow);
    }, LEAVE_FADE_MS);
  }, LEAVE_HOLD_MS);
}

function planDecision(s, mode) {
  if (!s || s.state !== 'approval' || !lastMsg(s).plan) return;
  if (typeof chatInView === 'function' && !chatInView(s)) return notInView(s);
  if (S.offline) return toast('Daemon disconnected', 'Approving waits until it reconnects');
  const m = lastMsg(s);
  if (m._leaving) return;
  const label = mode === 'auto' ? 'Approved, auto-accepting edits'
    : mode === 'ask' ? 'Approved, asking for edits'
    : 'Kept planning';
  m._leaving = { allow: mode !== 'keep', phase: 'hold', label };
  renderRequest(s);
  setTimeout(() => {
    if (!m._leaving) return;
    m._leaving.phase = 'fade';
    renderRequest(s);
    setTimeout(() => {
      delete m._leaving;
      const idx = s.msgs.indexOf(m);
      if (idx >= 0) s.msgs.splice(idx, 1);
      s.msgs.push({ receipt: mode === 'keep' ? 'denied' : 'allowed', planLabel: label, cmd: m.cmd, feedback: mode === 'keep' && m.feedback?.trim() });
      if (mode === 'auto') { s.mode = 'acceptEdits'; reply(s, 'Plan approved. Auto-accepting edits — starting with the invoice query.'); }
      else if (mode === 'ask') { s.mode = 'default'; reply(s, 'Plan approved. I’ll ask before each edit — starting with the invoice query.'); }
      else reply(s, m.feedback?.trim() ? 'Keeping the plan open with your feedback. Updating the proposal now.' : 'Keeping the plan open. What should I adjust?');
      render();
    }, LEAVE_FADE_MS);
  }, LEAVE_HOLD_MS);
}

// Wrap send() so newly sent prompts get the 150ms 6px landing rise and queued edits save cleanly.
if (typeof send === 'function' && !send._protoWrapped) {
  const _origSend = send;
  send = function(steer) {
    const s = current();
    if (S.qedit && s && S.qedit.sid === s.id && s.queue[S.qedit.idx]) {
      const v = $('input').value.trim();
      if (!v) return;
      s.queue[S.qedit.idx].user = v;
      $('input').value = S.qedit.savedDraft || '';
      S.qedit = null;
      renderComposer();
      $('input').focus();
      return;
    }
    const beforeLen = s ? s.msgs.length : 0;
    const res = _origSend(steer);
    if (s && s.msgs.length > beforeLen) {
      for (let i = beforeLen; i < s.msgs.length; i++) {
        if (s.msgs[i].user !== undefined) s.msgs[i]._landAt = Date.now();
      }
      renderMain(true);
    }
    return res;
  };
  send._protoWrapped = true;
}

function renderRequest(s) {
  const m = lastMsg(s), el = $('requests'), form = m.form || m.ask;
  if ((document.activeElement === $('denial') || document.activeElement === $('secretIn')) && el.request === m && !m._leaving) return;
  el.request = m;
  // Open questions & forms render inline inside the transcript rather than duplicating in the dock
  el.innerHTML = m.approval ? approvalHtml(s, m) : '';
  $('cbox').classList.toggle('answering', !!form);
  $('answering')?.remove();
  if (!form) return;
  const label = m.form ? `Answering ${m.fi + 1} of ${m.form.length}` : 'Answering';
  $('cbox').insertAdjacentHTML('afterbegin', `<div id="answering">${mi(MI.pencil, 12)}<b>${label}</b><span>${esc(m.ask || m.form[m.fi].q)}</span><span class="ans-k"><kbd>esc</kbd> keys</span></div>`);
  $('input').placeholder = 'Type your own answer';
}

$('requests').addEventListener('input', e => {
  const s = current(), m = s && lastMsg(s);
  if (!m) return;
  if (e.target.id === 'denial') {
    m.feedback = e.target.value;
    const sub = $('requests').querySelector('[data-feedback=submit]');
    if (sub) sub.disabled = !e.target.value.trim();
  }
  if (e.target.id === 'secretIn') {
    m.secretVal = e.target.value;
    const btn = $('requests').querySelector('[data-act=allow]');
    if (btn) btn.disabled = !e.target.value;
  }
});

function feedback(action) {
  const s = current(), m = s && lastMsg(s);
  if (!m) return;
  if (action === 'submit') {
    if (m.feedback?.trim()) {
      if (m.plan) planDecision(s, 'keep');
      else decide(false, s);
    }
    return;
  }
  $('denial')?.blur();
  if (action === 'open') m.feedback = '';
  else delete m.feedback;
  renderRequest(s);
  $('denial')?.focus();
}

function handleRequestClick(e) {
  const planBtn = e.target.closest('[data-plan-act]');
  if (planBtn) { e.stopPropagation(); return planDecision(current(), planBtn.dataset.planAct); }
  const action = e.target.dataset?.feedback;
  if (action) return feedback(action);
  if (e.target.closest('[data-reject]')) return stop(current());
}
$('requests').addEventListener('click', handleRequestClick);

// Worker strip events
document.addEventListener('click', e => {
  const wkAct = e.target.closest('[data-wk-act]');
  if (wkAct) {
    e.preventDefault(); e.stopPropagation();
    return handleWorkerAct(current(), wkAct.dataset.wkId, wkAct.dataset.wkAct === 'allow');
  }
  const wkToggle = e.target.closest('[data-wk-toggle]');
  if (wkToggle) {
    e.preventDefault(); e.stopPropagation();
    const s = current(), w = (s?.workerRequests || []).find(x => x.id === wkToggle.dataset.wkToggle);
    if (w) { w._whole = !w._whole; renderComposer(); }
    return;
  }
  if (e.target.closest('[data-wk-expand]')) {
    e.preventDefault(); e.stopPropagation();
    const s = current();
    if (s) { s._workersOpen = !s._workersOpen; renderComposer(); }
    return;
  }
  const wkOpen = e.target.closest('[data-wk-open]');
  if (wkOpen) {
    e.preventDefault(); e.stopPropagation();
    const sid = wkOpen.dataset.wkOpen;
    if (sid && SESSIONS.some(x => x.id === sid)) select(sid);
    else toast('Worker session', 'Opened worker chat');
    return;
  }
}, true);

$('conv').addEventListener('click', e => {
  if (e.target.closest('[data-reject]')) { e.stopPropagation(); return stop(current()); }
  if (e.target.closest('[data-other-inline]')) {
    e.stopPropagation();
    const card = e.target.closest('.inline-q');
    const inp = card?.querySelector('.async-own-input');
    if (inp) return inp.focus();
    return $('input').focus();
  }
  const sendOwn = e.target.closest('[data-inline-send]');
  if (sendOwn) {
    e.preventDefault(); e.stopPropagation();
    const i = +sendOwn.dataset.inlineSend;
    const s = current(), m = s?.msgs[i];
    if (m) submitInlineOwn(s, m, i);
    return;
  }
  const b = e.target.closest('[data-inline]');
  if (b) pickInline(current().msgs[+b.dataset.inline], +b.dataset.option);
});

$('conv').addEventListener('input', e => {
  const inp = e.target.closest('.async-own-input');
  if (!inp) return;
  const i = +inp.dataset.inlineOwn, s = current(), m = s?.msgs[i];
  if (!m) return;
  m._ownDraft = inp.value;
  inp.style.height = 'auto';
  inp.style.height = Math.min(110, inp.scrollHeight) + 'px';
  const row = inp.closest('.opt.other');
  let btn = row?.querySelector('.async-send-btn');
  const has = !!inp.value.trim();
  if (has && !btn && row) {
    row.insertAdjacentHTML('beforeend', `<button class="btn pri async-send-btn" data-inline-send="${i}">Send<kbd>↵</kbd></button>`);
  } else if (!has && btn) {
    btn.remove();
  }
});

$('conv').addEventListener('keydown', e => {
  const inp = e.target.closest('.async-own-input');
  if (!inp) return;
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault(); e.stopPropagation();
    const i = +inp.dataset.inlineOwn, s = current(), m = s?.msgs[i];
    if (m) submitInlineOwn(s, m, i);
  } else if (e.key === 'Escape') {
    e.preventDefault(); e.stopPropagation();
    inp.blur();
  }
});

$('requests').addEventListener('keydown', e => {
  if ((e.target.id !== 'denial' && e.target.id !== 'secretIn') || e.metaKey || (e.ctrlKey && e.shiftKey)) return;
  e.stopPropagation();
  if (e.target.id === 'secretIn') {
    if (e.key === 'Escape') { e.preventDefault(); decide(false); }
    else if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.target.value) { e.preventDefault(); decide(true); }
    return;
  }
  if (e.key === 'Escape' || (e.key === 'Enter' && !e.shiftKey && !e.isComposing)) {
    e.preventDefault();
    feedback(e.key === 'Escape' ? 'cancel' : 'submit');
  }
});

// Escape cancels queued-prompt editing; Enter while an approval is open denies with feedback.
$('input')?.addEventListener('keydown', e => {
  if (e.key === 'Escape' && S.qedit) {
    e.preventDefault(); e.stopImmediatePropagation();
    $('input').value = S.qedit.savedDraft || '';
    S.qedit = null;
    renderComposer();
    return;
  }
  if (e.key !== 'Enter' || e.shiftKey || e.metaKey || e.ctrlKey || e.isComposing) return;
  const s = current(), m = s && lastMsg(s), v = $('input').value.trim();
  if (!s || !m || !m.approval || m.plan || m.secret || !v) return;
  e.preventDefault(); e.stopImmediatePropagation();
  m.feedback = v;
  $('input').value = '';
  S.drafts[s.id] = '';
  document.body.classList.remove('composing', 'cmdheld');
  decide(false, s);
}, true);

// Keyboard-picked question highlight (200ms) for 1-9 on open questions.
document.addEventListener('keydown', e => {
  if (e.metaKey || e.ctrlKey || e.altKey || ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement?.tagName)) return;
  if (!/^[1-9]$/.test(e.key)) return;
  const s = current(); if (!s) return;
  const n = +e.key;
  const m = lastMsg(s);
  if (m && m.ask && !m.form) {
    const opts = m.opts || [];
    if (n <= opts.length) {
      e.preventDefault(); e.stopImmediatePropagation();
      S.qpick = n - 1;
      renderMain(true);
      setTimeout(() => { if (lastMsg(s) === m) answer(s, opts[n - 1].l); }, 200);
      return;
    }
    if (n === opts.length + 1) {
      e.preventDefault(); e.stopImmediatePropagation();
      $('input')?.focus();
      return;
    }
  }
  // Inline async question digit keys
  const inlineIdx = [...s.msgs].reverse().findIndex(x => x.inline && !x.answered && !x.skipped && !x._sending);
  if (inlineIdx >= 0) {
    const i = s.msgs.length - 1 - inlineIdx, qm = s.msgs[i], opts = qm.opts || [];
    if (n <= opts.length) {
      e.preventDefault(); e.stopImmediatePropagation();
      S.qpick = n - 1;
      renderMain(true);
      setTimeout(() => { S.qpick = null; pickInline(qm, n - 1); }, 200);
      return;
    }
    if (n === opts.length + 1) {
      e.preventDefault(); e.stopImmediatePropagation();
      const inp = $('conv')?.querySelector(`[data-inline-own="${i}"]`);
      if (inp) inp.focus();
    }
  }
}, true);

function questionHtml(m, i) {
  const inline = i !== undefined;
  if (inline && m.skipped) {
    return `<div class="async-skipped">
      <div class="as-h">${mi(MI.ask, 15)}<span class="as-t">${esc(m.ask || m.inline)}</span><span class="as-tag">Not answered</span></div>
      <div class="as-opts">${(m.opts || []).map((o, k) => `<div class="as-opt"><span class="as-n">${k + 1}</span><span>${esc(o.l)}</span></div>`).join('')}</div>
    </div>`;
  }
  const sending = inline ? m._sending : null;
  const opts = (m.opts || []).map((o, k) => {
    const isPicked = sending && sending.idx === k;
    const isDim = sending && !isPicked;
    const tail = isPicked ? `<span class="async-sending"><span class="st running"></span>Sending…</span>` : '';
    return `<button class="opt${S.qpick === k ? ' hi' : ''}${isPicked ? ' picked' : ''}${isDim ? ' dim' : ''}" ${inline ? `data-inline="${i}" data-option="${k}"` : `data-ans="${k}"`} ${sending ? 'disabled' : ''}><kbd>${k + 1}</kbd><div class="opt-body"><div class="ol">${esc(o.l)}</div>${o.d ? `<div class="od">${esc(o.d)}</div>` : ''}</div>${tail}</button>`;
  }).join('');
  const otherNum = (m.opts || []).length + 1;
  let otherRow;
  if (inline) {
    const ownPicked = sending && sending.idx === null;
    const ownDim = sending && !ownPicked;
    const draft = m._ownDraft || '';
    if (sending) {
      otherRow = `<div class="opt other${ownPicked ? ' picked' : ''}${ownDim ? ' dim' : ''}"><kbd>${otherNum}</kbd><div class="opt-body"><div class="ol">${ownPicked ? esc(sending.answer) : '<span class="faint">Type your own answer</span>'}</div></div>${ownPicked ? '<span class="async-sending"><span class="st running"></span>Sending…</span>' : ''}</div>`;
    } else {
      otherRow = `<div class="opt other own-row" data-other-inline="1"><kbd>${otherNum}</kbd><textarea class="async-own-input" rows="1" data-inline-own="${i}" placeholder="Type your own answer">${esc(draft)}</textarea>${draft.trim() ? `<button class="btn pri async-send-btn" data-inline-send="${i}">Send<kbd>↵</kbd></button>` : ''}</div>`;
    }
  } else {
    otherRow = `<button class="opt other" data-act="fother"><kbd>${otherNum}</kbd><div><div class="ol">Something else</div><div class="od">Type it in the composer</div></div></button>`;
  }
  const foot = inline
    ? `<div class="foot async-foot"><div class="alt">Press<kbd>1</kbd>–<kbd>${otherNum}</kbd></div><span class="sp"></span><span class="anote">A regular reply moves on without answering</span></div>`
    : `<div class="foot"><div class="btns"><span class="anote">Pick with number keys or type an answer below</span><span class="sp"></span><button class="btn" data-reject="1">Deny</button></div></div>`;
  return `<div class="appr k-ask inline-q"><div class="q">${mi(MI.ask, 15)}<span>${esc(m.ask)}</span></div>
    <div class="opts">${opts}${otherRow}</div>${foot}</div>`;
}

function answerHtml(m) {
  const declined = !!m.declined;
  const raw = m.a != null ? String(m.a).trim() : '';
  const body = raw ? esc(raw) : '<span class="faint">Skipped</span>';
  const icon = declined ? mi(MI.x, 14, 'no') : mi(MI.check, 14, 'ok');
  return `<div class="answered ${declined ? 'declined' : ''}"><span class="aico">${icon}</span><div class="abody"><div class="aq">${esc(m.answered)}</div><div class="aa">${body}</div></div></div>`;
}

function skipInline(s) {
  for (const m of s.msgs) if (m.inline && !m.answered) m.skipped = true;
}

function pickInline(m, k) {
  if (!m?.opts[k] || m.answered || m.skipped || m._sending) return;
  const ans = m.opts[k].l;
  m._sending = { idx: k, answer: ans };
  renderMain(true);
  setTimeout(() => {
    delete m._sending;
    m.answered = m.inline;
    m.a = ans;
    render();
  }, 260);
}

function submitInlineOwn(s, m, i) {
  const ans = (m._ownDraft || '').trim();
  if (!ans || m.answered || m.skipped || m._sending) return;
  m._sending = { idx: null, answer: ans };
  renderMain(true);
  setTimeout(() => {
    delete m._sending;
    delete m._ownDraft;
    m.answered = m.inline;
    m.a = ans;
    render();
  }, 260);
}

function simulateRequest(kind) {
  const request = {
    simPlan: { approval: 'ExitPlanMode', cmd: 'Update the invoice export', plan: '### Update the invoice export\n\n1. Use the existing invoice query.\n2. Stream rows into the CSV writer.\n3. Test an empty export and one with split invoices.' },
    simMcp: { approval: 'list_issues', mcp: 'GitHub', cmd: JSON.stringify({ repo: 'billing-api', labels: ['export'] }, null, 2) },
    simSecret: { approval: 'Secret requested', cmd: 'DEPLOY_TOKEN', secret: true },
  }[kind];
  const title = { simPlan: 'Plan an invoice export', simMcp: 'Look up open export issues', simSecret: 'Test the staging deploy' }[kind];
  const s = sess({ id: Math.random().toString(16).slice(2, 10), wt: 'b-main', harness: 'claude', model: 'sonnet', title, state: 'approval', ago: 0, work: 4000, waitT0: Date.now(), msgs: [{ user: title }, request] });
  SESSIONS.push(s);
  select(s.id);
}
