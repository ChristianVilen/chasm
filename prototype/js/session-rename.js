// ---------- rename a session ----------
// The session's name is edited where it is shown, in its pane's header: Enter or leaving the field keeps it, Esc drops
// it. Rename in a session's menu, "Rename session" in the palette and a double click on the title start it. A session
// still named by its placeholder opens an empty field, as the placeholder isn't a name to edit.
function renameSession(s) {
  s = s || current(); if (!s) return;
  if (S.sel[S.profile] !== s.id) select(s.id);
  const h = document.querySelector('#mhead h1'); if (!h || h.querySelector('input')) return;
  const inp = document.createElement('input'); inp.id = 'srename'; inp.spellcheck = false; inp.value = s.draft || s.title === 'New session' ? '' : s.title;
  h.replaceChildren(inp); inp.focus(); inp.select();
  let done = false;
  const end = save => {
    if (done) return; done = true;
    const v = inp.value.trim(); if (save && v && v !== s.title) { s.title = v; }
    render();
  };
  inp.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') { e.preventDefault(); end(true); } else if (e.key === 'Escape') { e.preventDefault(); end(false); } });
  inp.addEventListener('blur', () => { if (inp.isConnected) end(true); });
}
document.addEventListener('dblclick', e => { if (e.target.closest('#mhead h1:not(:has(input))')) renameSession(); });

// ---------- rename a project ----------
function renameProject(p) {
  p = typeof p === 'string' ? PROJECTS.find(x => x.id === p) : (p || PROJECTS.find(x => x.id === curProj()));
  if (!p) return;
  S.renamingProject = p.id;
  renderList();
}
function bindProjectRename(inp, p) {
  if (!inp || !p) return;
  let done = false;
  const end = save => {
    if (done) return;
    done = true;
    if (save) {
      const v = inp.value.trim();
      if (!v || v === p.name) delete p.displayName;
      else p.displayName = v;
    }
    S.renamingProject = null;
    renderList();
    if (typeof renderChrome === 'function') renderChrome();
  };
  inp.addEventListener('keydown', e => {
    e.stopPropagation();
    if (e.key === 'Enter') { e.preventDefault(); end(true); }
    else if (e.key === 'Escape') { e.preventDefault(); end(false); }
  });
  inp.addEventListener('blur', () => { if (inp.isConnected) end(true); });
}
