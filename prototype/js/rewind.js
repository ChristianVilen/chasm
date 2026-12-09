// ---------- rewind: edit from here ----------
// "Edit from here" under a prompt opens a sheet: the prompt and what followed it leave the conversation, the prompt
// goes back to the composer, and the files can go back to before it too. A notice in the transcript says what was
// done, with Undo until the next prompt is sent.
const plural2 = (n, one, many) => `${n} ${n === 1 ? one : many}`;
// what the turns from prompt i on changed: an edit is changed back, a file they created is deleted
function rewindFiles(s, i) {
  const seen = new Map();
  for (const m of s.msgs.slice(i)) if (m.tool === 'Edit' || m.tool === 'Write') if (!seen.has(m.arg)) seen.set(m.arg, m.tool === 'Write' || (/^\+\d+$/.test(m.res || '')) ? 'D' : 'M');
  return [...seen];
}
function openRewind(s, i) {
  S.rewind = { sid: s.id, i, files: false, checking: true };
  $('rwdlg').classList.add('on'); renderRewind();
  setTimeout(() => { if (S.rewind && S.rewind.sid === s.id) { S.rewind.checking = false; renderRewind(); } }, 600);
}
function closeRewind() { S.rewind = null; $('rwdlg').classList.remove('on'); }
function renderRewind() {
  const r = S.rewind; if (!r) return;
  const s = SESSIONS.find(x => x.id === r.sid), m = s.msgs[r.i], line = m.user.split(/\s+/).join(' ').trim();
  const quoted = line.length > 160 ? `“${line.slice(0, 160)}…”` : `“${line}”`;
  const n = s.msgs.slice(r.i).filter(x => x.user !== undefined).length, files = rewindFiles(s, r.i), restore = r.files && files.length;
  const removed = n === 2 ? 'This prompt and the one after it leave the conversation' : n > 2 ? `This prompt and the ${plural2(n - 1, 'prompt', 'prompts')} after it leave the conversation` : 'This prompt and what followed it leave the conversation';
  const others = SESSIONS.filter(x => x.id !== s.id && x.wt === s.wt && live(x) && !x.draft).map(x => x.title);
  const what = { M: ['m', 'changed back'], D: ['d', 'deleted'], A: ['a', 'brought back'] };
  let body = '';
  if (r.checking) body = '<div class="checking"><span class="st running"></span>Looking at what changed since…</div>';
  else {
    if (s.bg) body += `<div class="loss"><div class="lh">${mi(MI.warn, 13)}Stopping the agent ends its background tasks</div><div class="lr"><span class="k">•</span><span class="p">${esc(s.bg.cmd)}</span></div></div>`;
    if (!files.length) body += '<div class="d">The files are as they were before this prompt.</div>';
    else {
      body += `<label class="cbx"><input type="checkbox" id="rwFiles" ${r.files ? 'checked' : ''}>Also restore files</label>`;
      body += !r.files ? `<div class="d faint">${plural2(files.length, 'file', 'files')} changed since stay as they are.</div>`
        : `<div class="loss"><div class="lh">${mi(MI.undo, 13)}${plural2(files.length, 'file', 'files')} go back to before this prompt</div>${files.slice(0, 8).map(([p, k]) => `<div class="lr"><span class="k ${what[k][0]}">${k}</span><span class="p">${esc(p)}</span><span class="r">${what[k][1]}</span></div>`).join('')}${files.length > 8 ? `<div class="lr"><span class="k"></span><span class="p">and ${files.length - 8} more</span></div>` : ''}</div>`
          + (others.length ? `<div class="d warn">Also in this worktree: ${others.map(esc).join(', ')}. Their edits go back too.</div>` : '');
    }
  }
  $('rwBody').innerHTML = `<h2>Edit from here?</h2><div class="rwq">${esc(quoted)}</div>`
    + (r.checking ? '' : `<div class="d">${removed}, and the agent goes on from before it. The prompt goes back to the composer.</div>`)
    + body + (r.checking ? '' : '<div class="d faint">You can undo it until you send the next prompt.</div>')
    + `<div class="mfoot"><button class="btn quiet" data-act="rewindNo">Cancel<kbd>esc</kbd></button>${r.checking ? '' : `<button class="btn ${restore ? 'danger' : ''}" data-act="rewindOk">${restore ? 'Rewind and restore files' : 'Rewind'}</button>`}</div>`;
}
$('rwdlg').addEventListener('change', e => { if (e.target.id === 'rwFiles') { S.rewind.files = e.target.checked; renderRewind(); } });
function doRewind() {
  const r = S.rewind, s = r && SESSIONS.find(x => x.id === r.sid); if (!s || r.checking) return;
  const m = s.msgs[r.i], files = r.files ? rewindFiles(s, r.i) : [], was = { msgs: s.msgs, state: s.state, queue: s.queue };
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
