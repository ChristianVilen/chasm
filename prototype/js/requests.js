// Blocking approvals stay above the composer. Questions render inline inside the
// transcript so answering keeps them in place without flashing back.
function requestWait(s, m) {
  if (m.form) return formHtml(m);
  if (m.ask) return questionHtml(m);
  const tool = m.approval, summary = `${esc(tool)} <code class="mono">${esc(m.cmd)}</code>`;
  const running = tool && !m.nativeId && !m.plan && !m.secret && !m.mcp
    ? `<div class="receipt"><span class="st running"></span>Running <code class="mono">${esc(m.cmd)}</code><span class="na-run">${fmtDur((s.work || 0) / 1000)}</span></div>` : '';
  return running + `<div class="receipt">${mi(MI.shield, 14, 'waiting')}<span>${m.nativeId ? esc(m.nativeModel) + ' waiting for approval' : 'Waiting for approval'}</span>${summary}</div><div class="receipt">Waiting for you</div>`;
}
function approvalHtml(s, m) {
  if (m.secret) return `<div class="appr k-ask"><div class="q">${mi(MI.shield,16)}Secret requested</div>
    <div class="plan-review"><code>DEPLOY_TOKEN</code><div>Authenticate the staging deploy</div></div>
    <div class="foot">Kept out of chat. Commands running as you can read this file and may print its contents. Chasm deletes it when this turn ends or after 30 minutes, whichever comes first.
    <input aria-label="Simulated secret" value="••••••••  (prototype value)" readonly>
    <div class="btns"><button class="btn pri" data-act="allow">Provide</button><button class="btn" data-act="deny">Decline</button></div></div></div>`;
  const always = caps(s).always && !m.plan && !m.mcp;
  const tool = `<span class="tk">${esc(m.approval)}</span>`;
  const heading = m.plan ? 'Proposed plan' : m.nativeId
    ? `<span>Allow <span style="color:var(--wait)">${esc(m.nativeModel)}</span> to run this command?</span>${nativeAsker(s,m)}`
    : `Allow ${tool} ${m.mcp ? 'on ' + esc(m.mcp) : 'to run this command'}?`;
  const review = m.plan ? `<div class="plan-review">${md(m.plan)}</div>` : `<pre class="mono ${m.mcp ? 'args' : ''}">${esc(m.cmd)}</pre>`;
  let buttons;
  if (m.feedback !== undefined) {
    buttons = `<textarea id="denial" placeholder="Tell ${esc(hshort(s.harness))} what to do instead">${esc(m.feedback)}</textarea><span class="sp"></span><button class="btn" data-feedback="cancel">Cancel</button><button class="btn pri" data-feedback="submit" ${m.feedback.trim() ? '' : 'disabled'}>Deny with feedback</button>`;
  } else if (m.plan) {
    buttons = `<button class="btn pri" data-plan-act="auto">Approve, auto-accept edits</button>
       <button class="btn" data-plan-act="ask">Approve, ask for edits</button>
       <span class="sp"></span>
       <button class="btn" data-plan-act="keep">Keep planning</button>`;
  } else {
    buttons = `<button class="btn pri" data-act="allow">${always || s.harness === 'claude' ? 'Allow once' : 'Allow'}</button>
       ${always ? `<button class="btn" data-act="allowAlways">Always allow <span class="mono">${esc(m.cmd)}</span></button>` : ''}
       <span class="sp"></span>${s.harness === 'claude' ? '<button class="btn quiet" data-feedback="open">Deny with feedback…</button>' : '<span class="anote">No always-allow here</span>'}
       <button class="btn" data-act="deny">Deny</button>`;
  }
  const typingHint = !m.plan ? `<div class="ahint">${mi(MI.info, 12)}Sending a follow-up denies this with your message as feedback</div>` : '';
  return `<div class="appr"><div class="review"><div class="q">${mi(MI.shield, 16)}${heading}</div>${review}${unattWait(s,m)}</div><div class="foot">${typingHint}<div class="btns">${buttons}</div></div></div>`;
}
function planDecision(s, mode) {
  if (!s || s.state !== 'approval' || !lastMsg(s).plan) return;
  if (typeof chatInView === 'function' && !chatInView(s)) return notInView(s);
  if (S.offline) return toast('Daemon disconnected', 'Approving waits until it reconnects');
  const m = s.msgs.pop();
  const label = mode === 'auto' ? 'Approved, auto-accepting edits'
    : mode === 'ask' ? 'Approved, asking for edits'
    : 'Kept planning';
  s.msgs.push({ receipt: mode === 'keep' ? 'denied' : 'allowed', planLabel: label, cmd: m.cmd });
  if (mode === 'auto') { s.mode = 'acceptEdits'; reply(s, 'Plan approved. Auto-accepting edits — starting with the invoice query.'); }
  else if (mode === 'ask') { s.mode = 'default'; reply(s, 'Plan approved. I’ll ask before each edit — starting with the invoice query.'); }
  else reply(s, 'Keeping the plan open. What should I adjust?');
  render();
}
function renderRequest(s) {
  const m = lastMsg(s), el = $('requests'), form = m.form || m.ask;
  if (document.activeElement === $('denial') && el.request === m) return;
  el.request = m;
  // Open questions & forms render inline inside the transcript rather than duplicating in the dock
  el.innerHTML = m.approval ? approvalHtml(s, m) : '';
  $('cbox').classList.toggle('answering', !!form);
  $('answering')?.remove();
  if (!form) return;
  const label = m.form ? `Answering ${m.fi + 1} of ${m.form.length}` : 'Answering';
  $('cbox').insertAdjacentHTML('afterbegin', `<div id="answering"><b>${label}</b><span>${esc(m.ask || m.form[m.fi].q)}</span><kbd>esc</kbd> keys</div>`);
  $('input').placeholder = 'Type your own answer';
}
$('requests').addEventListener('input', e => {
  if (e.target.id !== 'denial') return;
  lastMsg(current()).feedback = e.target.value;
  $('requests').querySelector('[data-feedback=submit]').disabled = !e.target.value.trim();
});
function feedback(action) {
  const m = lastMsg(current());
  if (action === 'submit') {
    if (m.feedback?.trim()) decide(false);
    return;
  }
  $('denial')?.blur();
  if (action === 'open') m.feedback = '';
  else delete m.feedback;
  renderRequest(current());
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
$('conv').addEventListener('click', e => {
  if (e.target.closest('[data-reject]')) { e.stopPropagation(); return stop(current()); }
  if (e.target.closest('[data-other-inline]')) { e.stopPropagation(); return $('input').focus(); }
  const b = e.target.closest('[data-inline]');
  if (b) pickInline(current().msgs[b.dataset.inline], +b.dataset.option);
});
$('requests').addEventListener('keydown', e => {
  if (e.target.id !== 'denial' || e.metaKey || e.ctrlKey && e.shiftKey) return;
  e.stopPropagation();
  if (e.key === 'Escape' || e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    feedback(e.key === 'Escape' ? 'cancel' : 'submit');
  }
});
// Follow-up routing: sending text while an approval is open denies with that feedback
$('input')?.addEventListener('keydown', e => {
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
function questionHtml(m, i) {
  const inline = i !== undefined;
  const opts = (m.opts || []).map((o, k) => `<button class="opt ${S.qpick === k ? 'hi' : ''}" ${inline ? `data-inline="${i}" data-option="${k}"` : `data-ans="${k}"`}><kbd>${k + 1}</kbd><div><div class="ol">${esc(o.l)}</div>${o.d ? `<div class="od">${esc(o.d)}</div>` : ''}</div></button>`).join('');
  const otherNum = (m.opts || []).length + 1;
  const otherRow = `<button class="opt other" ${inline ? 'data-other-inline="1"' : 'data-act="fother"'}><kbd>${otherNum}</kbd><div><div class="ol">Something else</div><div class="od">Type it in the composer</div></div></button>`;
  return `<div class="appr k-ask inline-q"><div class="q">${mi(MI.ask, 15)}<span>${esc(m.ask)}</span></div>
    <div class="opts">${opts}${otherRow}</div>
    <div class="foot"><div class="btns"><span class="anote">Pick with number keys or type an answer below</span><span class="sp"></span><button class="btn" data-reject="1">Deny</button></div></div></div>`;
}
function answerHtml(m) {
  const declined = !!m.declined;
  const raw = m.a != null ? String(m.a).trim() : '';
  const body = raw ? esc(raw) : '<span class="faint">Skipped</span>';
  const icon = declined ? mi(MI.x, 12, 'no') : mi(MI.check, 12, 'ok');
  const label = declined ? 'Declined' : 'Answered';
  return `<div class="answered ${declined ? 'declined' : ''}"><div class="ahead">${icon}<span class="al">${label}</span><span class="aq">${esc(m.answered)}</span></div><div class="aa">${body}</div></div>`;
}
function skipInline(s) {
  for (const m of s.msgs) if (m.inline && !m.answered) m.skipped = true;
}
function pickInline(m, k) {
  if (!m?.opts[k] || m.answered || m.skipped) return;
  m.answered = m.inline; m.a = m.opts[k].l;
  render();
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
