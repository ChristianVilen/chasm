// ---------- copy a session's debug info ----------
// What a bug report needs, one `key: value` line per fact, as chasmd gives it to the app's "Copy debug info".
function copyDebugInfo(s) {
  s = s || current(); if (!s) return;
  const w = wtOf(s), p = projOf(w), line = (k, v) => `${k}: ${v == null || v === '' ? 'unknown' : String(v).replace(/\s+/g, ' ')}`;
  const text = [line('session', s.id), line('title', s.draft ? '' : s.title), line('harness', s.harness), line('model', mname(s.harness, s.model)), line('project', p.name),
    line('worktree', pathOf(w)), line('branch', w.name), line('state', s.state)].join('\n') + '\n';
  navigator.clipboard?.writeText(text).catch(() => {});
  toast('Copied debug info', `session ${s.id}`);
}
