// ---------- continue in another harness ----------
// The agent's harness in its header opens "Continue in…": every other harness, each starting a new agent of that
// harness in the same worktree that carries the conversation on. No harness can resume another's session, so the new
// agent starts afresh with the transcript in its first prompt; it shows the conversation above its own, under a notice
// naming where it came from. The source is left as it is.
function handoverBusy(s) {
  if (S.offline) return "chasmd isn't available";
  if (s.draft && !s.msgs.length) return 'nothing to carry yet';
  if (needsYou(s)) return 'waiting for you';
  if (busy(s)) return 'turn running';
  return '';
}
function handoverMenu(s) {
  const b = handoverBusy(s);
  return '<div class="mh">Continue in…</div>' + HARN.filter(h => h !== s.harness).map(h => {
    const why = b || harnWhy(h, profOf(s));
    return why ? `<div class="mrow dis"><span class="tic">${hbHtml(h)}</span><span class="t">${hname(h)}</span><span class="r">${esc(why)}</span></div>`
      : `<button class="mrow" data-mact="handover" data-v="${h}"><span class="tic">${hbHtml(h)}</span><span class="t">${hname(h)}</span></button>`;
  }).join('');
}
function handOver(s, h) {
  const n = sess({ id: Math.random().toString(16).slice(2, 10), wt: s.wt, harness: h, model: DEFMODEL[h], title: s.title, state: 'idle', ago: 0, ctx: 0,
    msgs: s.msgs.filter(m => !m.approval && !m.ask && !m.form).map(m => ({ ...m })) });
  n.msgs.push({ note: `Handed over from ${hshort(s.harness)} · “${s.title}”` });
  SESSIONS.push(n); select(n.id); $('input').focus();
}
