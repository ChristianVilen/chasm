// Reloading keeps the view: the tab's session storage holds the profile, selected session, scroll positions, composer
// text and an open launcher (sample data and anything sent start fresh). Served over http, the page also reloads
// itself when a file changes; file:// can't be polled, so there it takes ⌘R.
{
  const KEY = 'proto-view';
  const save = () => {
    const launch = $('launch').classList.contains('on');
    sessionStorage.setItem(KEY, JSON.stringify({ profile: S.profile, sel: S.sel, focus: S.focus, chg: CH.open && { scope: CH.scope, turn: CH.turn, file: CH.file, comments: CH.comments }, conv: $('conv').scrollTop, list: $('list').scrollTop, input: $('input').value,
      launch: launch ? { stage: L.stage, wt: L.wt, newWt: L.newWt, harness: L.harness, picked: L.picked, q: $('lQ').value } : null }));
  };
  addEventListener('pagehide', save);
  try {
    const v = JSON.parse(sessionStorage.getItem(KEY) || 'null');
    if (v) {
      if (PROFILES[v.profile]) S.profile = v.profile;
      if (v.focus) S.focus = v.focus;
      if (v.chg) { Object.assign(CH, v.chg, { open: true }); for (const k in CH.comments) CH.comments[k] = CH.comments[k].filter(c => c.A && c.id); }
      for (const [k, id] of Object.entries(v.sel || {})) if (id && (SESSIONS.some(s => s.id === id) || id.startsWith('wt:'))) S.sel[k] = id;
      render();
      if (v.input) { $('input').value = v.input; $('input').dispatchEvent(new Event('input')); }
      $('list').scrollTop = v.list; $('conv').scrollTop = v.conv;
      const l = v.launch;
      if (l && (!l.wt || WORKTREES.some(w => w.id === l.wt))) {
        openLauncher(l.wt, l.newWt, l.picked ? l.harness : undefined);
        L.stage = l.stage; L.harness = l.harness; $('lQ').value = l.q; renderLauncher();
      }
    }
  } catch (e) { console.warn('view not restored', e); }
  if (location.protocol.startsWith('http')) {
    // every file the page was built from, so an edit to any stylesheet or script reloads it
    const files = [location.pathname, ...[...document.querySelectorAll('script[src], link[rel=stylesheet]')].map(e => e.src || e.href)];
    let stamp = null;
    setInterval(async () => {
      try {
        const heads = await Promise.all(files.map(f => fetch(f, { method: 'HEAD', cache: 'no-store' })));
        const m = heads.map(r => r.headers.get('last-modified') + r.headers.get('content-length')).join('|');
        if (stamp && m !== stamp) location.reload();
        stamp = m;
      } catch { /* server stopped; keep the page as it is */ }
    }, 500);
  }
}
