// Blocking requests stay above the composer. The transcript keeps a compact
// record of the wait, so scrolling back never moves the decision buttons.
function requestWait(s, m) {
  const tool = m.approval, summary = tool ? `${esc(tool)} <code class="mono">${esc(m.cmd)}</code>` : m.form ? formSummary(m) : esc(m.ask);
  const running = tool && !m.nativeId && !m.plan && !m.secret && !m.mcp
    ? `<div class="receipt"><span class="st running"></span>Running <code class="mono">${esc(m.cmd)}</code><span class="na-run">${fmtDur((s.work || 0) / 1000)}</span></div>` : '';
  return running + `<div class="receipt">${mi(tool ? MI.shield : MI.ask, 14, tool ? 'waiting' : 'asking')}<span>${m.nativeId ? esc(m.nativeModel) + ' waiting for approval' : tool ? 'Waiting for approval' : 'Waiting for an answer'}</span>${summary}</div><div class="receipt">Waiting for you</div>`;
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
  const buttons = m.feedback !== undefined
    ? `<textarea id="denial" placeholder="Tell Claude what to do instead">${esc(m.feedback)}</textarea><span class="sp"></span><button class="btn" data-feedback="cancel">Cancel</button><button class="btn pri" data-feedback="submit" ${m.feedback.trim() ? '' : 'disabled'}>Deny with feedback</button>`
    : `<button class="btn pri" data-act="allow">${m.plan ? 'Approve plan' : always || s.harness === 'claude' ? 'Allow once' : 'Allow'}</button>
       ${always ? `<button class="btn" data-act="allowAlways">Always allow <span class="mono">${esc(m.cmd)}</span></button>` : ''}
       <span class="sp"></span>${s.harness === 'claude' ? '<button class="btn quiet" data-feedback="open">Deny with feedback…</button>' : '<span class="anote">No always-allow here</span>'}
       <button class="btn" data-act="deny">Deny</button>`;
  return `<div class="appr"><div class="review"><div class="q">${mi(MI.shield, 16)}${heading}</div>${review}${unattWait(s,m)}</div><div class="foot"><div class="btns">${buttons}</div></div></div>`;
}
function renderRequest(s) {
  const m = lastMsg(s), el = $('requests'), form = m.form || m.ask;
  if (document.activeElement === $('denial') && el.request === m) return;
  el.request = m;
  el.innerHTML = m.approval ? approvalHtml(s,m) : m.form ? formHtml(m) : m.ask ? questionHtml(m) : '';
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
$('requests').addEventListener('click', e => {
  const action = e.target.dataset.feedback;
  if (action) feedback(action);
  if (e.target.dataset.reject) stop(current());
});
$('requests').addEventListener('keydown', e => {
  if (e.target.id !== 'denial' || e.metaKey || e.ctrlKey && e.shiftKey) return;
  e.stopPropagation();
  if (e.key === 'Escape' || e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    feedback(e.key === 'Escape' ? 'cancel' : 'submit');
  }
});
function questionHtml(m, i) {
  const inline = i !== undefined;
  return `<div class="appr k-ask"><div class="q">${mi(MI.ask, 15)}${esc(m.ask)}</div>
    <div class="opts">${m.opts.map((o, k) => `<button class="opt ${S.qpick === k ? 'hi' : ''}" ${inline ? `data-inline="${i}" data-option="${k}"` : `data-ans="${k}"`}><kbd>${k + 1}</kbd><div><div class="ol">${esc(o.l)}</div><div class="od">${esc(o.d || '')}</div></div></button>`).join('')}</div>
    ${inline ? '' : '<div class="foot"><div class="btns"><span class="anote">Pick with number keys or type an answer below</span><span class="sp"></span><button class="btn" data-reject="1">Deny</button></div></div>'}</div>`;
}
function answerHtml(m) {
  return `<details class="answer-log"><summary>${esc(m.answered)} <span>${esc(m.a)}</span></summary>${(m.opts || []).map(o => `<div>${esc(o.l)} ${esc(o.d || '')}</div>`).join('')}</details>`;
}
function skipInline(s) {
  for (const m of s.msgs) if (m.inline && !m.answered) m.skipped = true;
}
function pickInline(m, k) {
  if (!m?.opts[k] || m.answered || m.skipped) return;
  m.answered = m.inline; m.a = m.opts[k].l;
  render();
}
$('conv').addEventListener('click', e => {
  const b = e.target.closest('[data-inline]');
  if (b) pickInline(current().msgs[b.dataset.inline], +b.dataset.option);
});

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
