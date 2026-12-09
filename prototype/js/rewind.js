// ---------- rewind: edit from here ----------
// "Edit from here" under a prompt opens a short confirm: the chat goes back to before the prompt, which returns to the
// composer. When files changed since, one line names them and "Restore files too" puts them back as well; ↵ keeps
// them. A notice in the transcript says what was done, with Undo until the next prompt is sent.
const plural2 = (n, one, many) => `${n} ${n === 1 ? one : many}`;
// what the turns from prompt i on changed: an edit is changed back, a file they created is deleted
function rewindFiles(s, i) {
  const seen = new Map();
  for (const m of s.msgs.slice(i)) if (m.tool === 'Edit' || m.tool === 'Write') if (!seen.has(m.arg)) seen.set(m.arg, m.tool === 'Write' || (/^\+\d+$/.test(m.res || '')) ? 'D' : 'M');
  return [...seen];
}
function openRewind(s, i) {
  S.rewind = { sid: s.id, i, checking: true };
  $('rwdlg').classList.add('on'); renderRewind();
  setTimeout(() => { if (S.rewind && S.rewind.sid === s.id) { S.rewind.checking = false; renderRewind(); } }, 600);
}
function closeRewind() { S.rewind = null; $('rwdlg').classList.remove('on'); }
function renderRewind() {
  const r = S.rewind; if (!r) return;
  const s = SESSIONS.find(x => x.id === r.sid), files = rewindFiles(s, r.i);
  const others = SESSIONS.filter(x => x.id !== s.id && x.wt === s.wt && live(x) && !x.draft).map(x => x.title);
  let body = '';
  if (r.checking) body = '<div class="checking"><span class="st running"></span>Looking at what changed since…</div>';
  else {
    body += '<div class="d">The chat goes back to before this prompt, which returns to the composer.</div>';
    if (s.bg) body += `<div class="loss"><div class="lh">${mi(MI.warn, 13)}Stopping the agent ends its background tasks</div><div class="lr"><span class="k">•</span><span class="p">${esc(s.bg.cmd)}</span></div></div>`;
    if (files.length) {
      const named = files.slice(0, 3).map(([p]) => p.split('/').pop()), rest = files.length - named.length;
      body += `<div class="d faint">${plural2(files.length, 'file', 'files')} changed since this prompt: ${named.map(esc).join(', ')}${rest ? ` and ${rest} more` : ''}.</div>`;
      if (others.length) body += `<div class="d warn">Restoring also undoes the edits of ${others.map(esc).join(', ')}, in this worktree too.</div>`;
    }
  }
  const go = r.checking ? '' : (files.length ? '<button class="btn danger" data-act="rewindFiles">Restore files too</button>' : '')
    + `<button class="btn" data-act="rewindOk">${files.length ? 'Rewind, keep files' : 'Rewind'}<kbd>↵</kbd></button>`;
  $('rwBody').innerHTML = '<h2>Edit from here?</h2>' + body
    + `<div class="mfoot"><button class="btn quiet" data-act="rewindNo">Cancel<kbd>esc</kbd></button>${go}</div>`;
}
function doRewind(restore) {
  const r = S.rewind, s = r && SESSIONS.find(x => x.id === r.sid); if (!s || r.checking) return;
  const m = s.msgs[r.i], files = restore === true ? rewindFiles(s, r.i) : [], was = { msgs: s.msgs, state: s.state, queue: s.queue };
  const line = m.user.split('\n')[0], short = line.length > 60 ? line.slice(0, 60) + '…' : line;
  s.msgs = s.msgs.slice(0, r.i); s.pending = ''; s.steps = []; s.queue = []; s.stopping = null; if (live(s)) s.state = 'idle';
  s.msgs.push({ note: `Rewound to before “${short}”${files.length ? ` · ${plural2(files.length, 'file', 'files')} restored` : ''}`, rewound: was });
  closeRewind(); $('input').value = m.user; render(); $('input').focus();
}
// Undo puts the conversation back as it was; once a prompt follows the notice, it can't be undone
function undoRewind(s) {
  const n = s.msgs[s.msgs.length - 1]; if (!n || !n.rewound) return;
  s.msgs = n.rewound.msgs; s.state = n.rewound.state; s.queue = n.rewound.queue; $('input').value = ''; render();
}
