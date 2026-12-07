// ---------- fork ----------
function fork(src, upto) {
  const f = sess({ id: Math.random().toString(16).slice(2, 10), wt: src.wt, harness: src.harness, model: src.model, title: src.title + ' (fork)', state: 'idle', ago: 0, ctx: src.ctx,
    msgs: src.msgs.slice(0, upto + 1).filter(m => !m.approval && !m.ask && !m.form).map(m => ({ ...m })) });
  f.msgs.push({ note: `Forked from “${src.title}”` });
  SESSIONS.push(f); return f;
}
