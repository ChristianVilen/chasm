// ---------- rewind in place of the composer ----------
const plural2 = (n, one, many) => `${n} ${n === 1 ? one : many}`;
const rewindable = m => m.user !== undefined && !m.held && !m.src;
const canOpenRewind = s => chatInView(s) && !S.hist && !S.offline && !s.sub && !s.sideChat && !s.setup &&
  !wtOf(s).deleted && !inTurn(s) && !lastMsg(s).ask && !lastMsg(s).form && s.msgs.some(rewindable);

// Only consecutive, unhandled presses count, including when another control takes the intervening key.
let rewindEsc = null, previousEsc = null;
window.addEventListener('keydown', () => { previousEsc = rewindEsc; rewindEsc = null; }, true);
function rewindEscape(e, s) {
  if (S.rewind || e.repeat || e.defaultPrevented || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || !canOpenRewind(s)) return false;
  if (previousEsc?.s === s && e.timeStamp - previousEsc.time <= 500) openRewind(s);
  else rewindEsc = { s, time: e.timeStamp };
  e.preventDefault();
  return true;
}
function rewindKey(e) {
  const r = S.rewind;
  if (!chatInView(r.s) || S.hist || S.profMenu || S.rm || S.autoOpen || $('pick').classList.contains('on') || e.metaKey || e.altKey) return false;
  const key = e.ctrlKey ? { p: 'ArrowUp', n: 'ArrowDown' }[e.key] : e.key;
  if (!key || (e.shiftKey && key !== 'Enter')) return false;
  e.preventDefault();
  if (key === 'Escape') closeRewind();
  else if (key === 'Enter') doRewind(e.shiftKey);
  else if (key === 'Tab') toggleRewindFiles();
  else if (key === 'ArrowUp') pickRewind(r.at - 1);
  else if (key === 'ArrowDown') pickRewind(r.at + 1);
  else if (key === 'Home') pickRewind(0);
  else if (key === 'End') pickRewind(r.prompts.length);
  else if (/^[1-9]$/.test(key) && +key <= r.prompts.length) pickRewind(+key - 1);
  return true;
}

const rewindDock = $('rwBody');
rewindDock.className = 'rw-dock';
rewindDock.tabIndex = -1;
$('rwdlg').remove();
$('composer').after(rewindDock);
rewindDock.addEventListener('mousedown', e => { e.preventDefault(); rewindDock.focus(); });
rewindDock.addEventListener('click', e => {
  const row = e.target.closest('[data-rw]');
  if (row) pickRewind(+row.dataset.rw);
  if (e.target.closest('[data-rw-toggle]')) toggleRewindFiles();
});
$('conv').addEventListener('mousedown', e => {
  if (S.rewind) { e.preventDefault(); rewindDock.focus(); }
});
$('conv').addEventListener('click', e => {
  if (!S.rewind) return;
  e.stopPropagation();
  const row = e.target.closest('.uwrap[data-mi]');
  if (row) pickRewind(S.rewind.prompts.indexOf(+row.dataset.mi));
}, true);

// renderMain replaces the transcript, including on session switches.
new MutationObserver(() => {
  if (!rewindDock.classList.contains('on')) return;
  if (!S.rewind || current() !== S.rewind.s || !canOpenRewind(current())) closeRewind(false);
  else markRewind();
}).observe($('conv'), { childList: true });

function openRewind(s, i) {
  if (!canOpenRewind(s)) return;
  rewindEsc = null;
  const prompts = s.msgs.flatMap((m, j) => rewindable(m) ? [j] : []);
  const c = $('conv');
  S.rewind = { s, prompts, at: -1, focus: document.activeElement, top: c.scrollTop, detached: S.detached };
  rewindDock.classList.add('on');
  pickRewind(prompts.includes(i) ? prompts.indexOf(i) : prompts.length);
  rewindDock.focus({ preventScroll: true });
}
function closeRewind(restore = true) {
  const r = S.rewind;
  S.rewind = null;
  rewindDock.classList.remove('on');
  rewindDock.replaceChildren();
  $('conv').querySelector('.rw-cut')?.classList.remove('rw-cut');
  if (restore && r && current() === r.s) {
    S.detached = r.detached;
    $('conv').scrollTop = r.detached ? r.top : $('conv').scrollHeight;
    r.focus.focus({ preventScroll: true });
  }
}
function markRewind() {
  const r = S.rewind, c = $('conv');
  c.querySelector('.rw-cut')?.classList.remove('rw-cut');
  const row = c.querySelector(`.uwrap[data-mi="${r.prompts[r.at]}"]`);
  if (row) {
    row.classList.add('rw-cut');
    S.detached = true;
    c.scrollTop += row.getBoundingClientRect().top - c.getBoundingClientRect().top - 136;
  } else {
    S.detached = r.detached;
    c.scrollTop = r.detached ? r.top : c.scrollHeight;
  }
}
function rewindFiles(msgs) {
  return [...new Set(msgs.filter(m => (m.tool === 'Edit' || m.tool === 'Write') && !failed(m) && !stopped(m)).map(m => m.arg))];
}
function pickRewind(at) {
  const r = S.rewind;
  if (at < 0 || at > r.prompts.length || at === r.at) return;
  r.at = at;
  r.restore = false;
  r.files = at === r.prompts.length ? [] : rewindFiles(r.s.msgs.slice(r.prompts[at]));
  r.others = SESSIONS.filter(x => x !== r.s && x.wt === r.s.wt && live(x) && !x.draft).map(x => x.title);
  renderRewind();
  markRewind();
}
function toggleRewindFiles() {
  if (!S.rewind.files.length) return;
  S.rewind.restore = !S.rewind.restore;
  renderRewind();
}

function rewindRows(r) {
  const { s, prompts } = r;
  let age = s.ago * 60;
  const rows = ['<span class="rw-num"></span>Now<small>The conversation as it is</small>'];
  for (let at = prompts.length - 1; at >= 0; at--) {
    const m = s.msgs[prompts[at]], turn = s.msgs.slice(prompts[at], prompts[at + 1]);
    age += m.secs || 14 + stepCount(turn) * 11;
    const ago = fmtAgo(Math.floor(age / 60));
    const edits = rewindFiles(turn).length, runs = turn.filter(x => x.tool === 'Bash').length;
    const work = [edits && `edited ${plural2(edits, 'file', 'files')}`, runs && `ran ${runs === 1 ? 'a command' : runs + ' commands'}`].filter(Boolean).join(' and ');
    const chips = (m.attachments || []).map(a => a.name);
    if (m.paste) chips.push('Pasted text');
    const line = m.user.trim().split('\n')[0] || (chips.length ? '' : 'No text');
    rows.unshift(`<span class="rw-num">${at < 9 ? at + 1 : ''}</span>
      <span class="rw-label">${m.steer ? '<span class="rw-steer">steer</span>' : ''}${chips.slice(0, 3).map(name => `<span class="pchip">${esc(name)}</span>`).join('')}${chips.length > 3 ? `+${chips.length - 3}` : ''}
      <span>${esc(line.length > 200 ? line.slice(0, 200) + '…' : line)}</span></span>
      ${work ? `<small>${work[0].toUpperCase() + work.slice(1)}</small>` : ''}<small class="rw-age">${ago === 'now' ? ago : ago + ' ago'}</small>`);
  }
  return rows.map((html, i) => `<button data-rw="${i}" class="${i === r.at ? 'chosen' : i > r.at ? 'going' : ''}"><i></i>${html}</button>`).join('');
}
function rewindRowIsJoined(s, msgIdx) {
  const m = s.msgs[msgIdx];
  return !!(m && m.steer);
}
function rewindDetail({ s, prompts, at, restore, files, others }) {
  const n = prompts.length - at;
  if (!n) return `<div>Nothing is rewound yet. ↑ steps back through your prompts.</div>
    <div class="rw-faint">The conversation ends before the one you stop at, and that prompt returns to the composer.</div>`;
  const msgIdx = prompts[at];
  const joinedTurn = rewindRowIsJoined(s, msgIdx);
  const chat = n === 1 ? 'This prompt and its reply go; the prompt returns to the composer.' : `${n} prompts and their replies go; this one returns to the composer.`;
  const agent = joinedTurn
    ? 'rolls back to before the turn this steer joined; your next prompt carries that turn up to here.'
    : at && ['pi', 'agy'].includes(s.harness)
      ? 'starts a new session; your next prompt carries the conversation kept.'
      : 'continues from before this prompt, with no memory of what goes.';
  let changes = '<span class="rw-faint">None changed since this prompt.</span>';
  if (files.length) {
    const names = files.slice(0, 3).map(p => esc(p.split('/').pop())).join(', ');
    changes = `<div class="rw-names"><span>${plural2(files.length, 'file', 'files')} changed since: ${names}</span>${files.length > 3 ? ` and ${files.length - 3} more.` : '.'}${restore ? '' : '<span class="rw-faint">They stay as they are.</span>'}</div>`;
    if (restore) changes += `<div class="rw-restored">Restored to how they were before this prompt.</div>${others.length ? `<div class="rw-warning">Restoring can also undo edits by ${others.map(esc).join(', ')} in this worktree.</div>` : ''}`;
  }
  return `<div class="rw-consequence"><span>Chat</span><div>${chat}</div></div>
    <div class="rw-consequence"><span>Agent</span><div>${esc(hname(s.harness))} ${agent}</div></div>
    ${joinedTurn ? '<div class="rw-consequence"><span>Note</span><div class="rw-faint">This prompt steered a turn already in progress. Rewinding rolls back to before that turn and your next prompt carries the turn up to here.</div></div>' : ''}
    ${s.bg ? `<div class="rw-consequence"><span></span><div class="rw-warning">Stopping the agent ends 1 background task: ${esc(s.bg.cmd)}.</div></div>` : ''}
    <div class="rw-consequence"><span>Files</span><div>${changes}</div></div>`;
}
function renderRewind() {
  const r = S.rewind, top = rewindDock.querySelector('.rw-list')?.scrollTop || 0;
  rewindDock.innerHTML = `<div class="rw-head">Rewind<small>Choose where the conversation ends. You can undo it until you send another prompt.</small></div>
    <div class="rw-list">${rewindRows(r)}</div>
    <div class="rw-detail">${rewindDetail(r)}</div>
    <div class="rw-foot">${r.files.length ? `<button data-rw-toggle role="checkbox" aria-checked="${r.restore}"><span>${r.restore ? '✓' : ''}</span>Also restore files<kbd>⇥</kbd></button>` : ''}
    <button class="btn quiet" data-act="rewindNo">Cancel<kbd>esc</kbd></button>
    <button class="btn ${r.restore ? 'danger' : ''}" data-act="rewindOk" ${r.at === r.prompts.length ? 'disabled' : ''}>${r.restore ? 'Rewind and restore files' : 'Rewind'}<kbd>↵</kbd></button></div>`;
  rewindDock.querySelector('.rw-list').scrollTop = top;
  rewindDock.querySelector('.chosen').scrollIntoView({ block: 'nearest' });
}
function doRewind(withFiles = false) {
  const r = S.rewind;
  if (!r || r.at === r.prompts.length || !canOpenRewind(r.s)) return;
  if (withFiles && !r.restore && r.files.length && r.others.length) return toggleRewindFiles();
  const s = r.s, i = r.prompts[r.at], m = s.msgs[i], files = withFiles || r.restore ? r.files : [];
  const was = { msgs: s.msgs, state: s.state, queue: s.queue, end: s.end };
  const line = m.user.split('\n')[0], short = line.length > 60 ? line.slice(0, 60) + '…' : line;
  s.msgs = s.msgs.slice(0, i); s.pending = ''; s.steps = []; s.queue = []; s.stopping = null; s.end = null; s.bg = null;
  if (live(s)) s.state = 'idle';
  s.msgs.push({ note: `Rewound to before “${short}”${files.length ? ` · ${plural2(files.length, 'file', 'files')} restored` : ''}`, rewound: was });
  closeRewind(false);
  S.detached = false;
  restoreComposer(s, { ...m, attachments: [...(m.attachments || [])] });
  render();
}
function undoRewind(s) {
  const n = lastMsg(s); if (!n.rewound) return;
  Object.assign(s, n.rewound);
  S.paste = null; S.attachments = [];
  S.drafts[s.id] = $('input').value = '';
  render();
}
