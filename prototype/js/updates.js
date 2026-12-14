// ---------- auto-update ----------
// How chasm says an update is there, the sheet with the notes of every release the user skipped, and What's new after
// the restart. The page is the main prototype with this file on top: the strip above the window steps through the
// states, and everything inside the window is the design.

// CHANGELOG.md as the release ships it: one bullet a line, a prefix naming its group.
const CHANGELOG = `# Changelog

## v0.4.0 (2027-01-25)

- Breaking: \`chasm terminal create --command\` runs the command through your login shell instead of \`sh -c\`. Wrap a command that needs POSIX syntax under fish or nushell in \`sh -c '…'\`.
- New: **Merge from the sidebar.** A worktree's menu has Merge into main, which rebases the branch, runs the project's checks, merges and removes the worktree, with a toast that restores it.
- New: Agents can open a local web preview beside their chat with \`chasm browser open\`, then read, click through and script the page to check their own work.
- New: Annotate a page with \`⇧⌘M\`: drag over a region, write a note, and the agent gets the note with a crop of what you marked.
- New: A file opens as its own mode of the changes panel, with find and go to line.
- New: The window chooser (\`⌘J\`) lists the windows of every profile, not only the current one.
- UX: Agent banners name the agent, its project and branch, and say what happened: the start of the reply, the command awaiting approval, or why the turn failed.
- UX: The browser pane's address bar selects its text on focus, completes from the pages you opened, and takes a bare port such as \`:5173\`.
- UX: A plan awaiting approval shows as a card with Approve, Keep planning and a field for what to change.
- UX: A working subagent's latest tool call shows live in the agent pane.
- UX: Filtering the window chooser keeps the project headings, so matches stay grouped.
- Perf: A long chat opens at its latest message without laying out the whole transcript first.
- Perf: Output from a busy build in one terminal no longer slows typing in another pane.
- Fix: The file picker doesn't list a file twice when it sits inside an excluded directory.
- Fix: A new terminal's tab appears before its sidebar row, so clicking the row never opens an empty window.
- Fix: Notification sounds play when banners are off.
- Fix: A command popup shows its output when the command fails before the popup is drawn.
- Fix: The chooser's list stays in place when you toggle profiles.
- Changed: \`notifications.sound\` takes a sound for each kind (\`needs_you\`, \`finished\`, \`shell\`) instead of one name. A single name still works and applies to all three.

## v0.3.0 (2027-01-11)

- New: **Browser pane.** Open a local web page beside a chat on macOS and Linux, split right or down, and drag the divider to size it.
- New: Rewind lists every prompt you can go back to. Press \`esc\` \`esc\` in the composer, or from a shell.
- New: \`chasm docs\` reads the user guide from the terminal, compiled into the CLI so it matches your version.
- New: Clean up worktrees lists merged and idle worktrees with what each would lose, and removes the ones you tick.
- UX: An answered question reads as its heading, your answer and the arguments, instead of the raw tool call.
- UX: The image viewer keeps its toolbar still when you go between images.
- UX: History folds heartbeat wakes and carried-over conversations, so a session reads as what you and the agent said.
- Perf: The sidebar stays responsive with hundreds of archived sessions.
- Fix: Stopping a turn before its prompt reaches the agent no longer starts it anyway.
- Fix: The dock under a chat stays while another pane has focus.
- Fix: A command popup closes when its command is cancelled.
- Changed: chasm installs on Linux without the system's WebKitGTK. The browser pane's helper ships with the app and is checked against its digest.

## v0.2.1 (2026-12-28)

- Fix: chasm no longer asks for the privacy permissions again after each update.
- Fix: Shells reopen in their worktree after chasmd restarts, not in the home directory.
- Fix: \`chasm agent new\` refuses a model its harness doesn't list, instead of starting an agent that fails on its first turn.

## v0.2.0 (2026-12-20)

- New: **chasm updates itself.** It downloads a new release in the background and installs it when you restart, while agents and terminals keep running.
`;

const UPD_GROUPS = [['Breaking', 'Breaking'], ['New', 'New'], ['UX', 'Improved'], ['Perf', 'Performance'], ['Fix', 'Fixes'], ['Changed', 'Changed']];
// the parser chasm-update shares between the sheet, the toast and `chasm changelog`
function parseChangelog(src) {
  const rels = [];
  for (const line of src.split('\n')) {
    const h = line.match(/^## v(\d+\.\d+\.\d+) \((\d{4}-\d{2}-\d{2})\)$/), b = line.match(/^- (\w+): (.+)$/);
    if (h) rels.push({ v: h[1], date: h[2], items: [] });
    else if (b && rels.length) rels[rels.length - 1].items.push({ kind: b[1], text: b[2] });
  }
  return rels;
}
const RELEASES = parseChangelog(CHANGELOG);
const vcmp = (a, b) => { const x = a.split('.').map(Number), y = b.split('.').map(Number); return x[0] - y[0] || x[1] - y[1] || x[2] - y[2]; };
// every release in (from, to], newest first
const releasesBetween = (from, to) => RELEASES.filter(r => vcmp(r.v, from) > 0 && vcmp(r.v, to) <= 0);
const updDate = d => new Date(d + 'T12:00:00').toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric' });
const updInline = t => esc(t).replace(/\*\*(.+?)\*\*/g, '<b>$1</b>').replace(/`(.+?)`/g, (m, c) => /^(esc|[⇧⌘⌥⌃]+.)$/.test(c) ? `<kbd>${c}</kbd>` : `<code>${c}</code>`).replace(/\[(.+?)\]\((.+?)\)/g, '<a title="$2">$1</a>');
function notesHtml(rels) {
  return rels.map(r => `<div class="upd-rel"><div class="rh"><span class="rv">${r.v}</span><span class="rd">${updDate(r.date)}</span></div>`
    + UPD_GROUPS.map(([k, label]) => { const es = r.items.filter(i => i.kind === k); return es.length ? `<div class="upd-grp ${k.toLowerCase()}"><div class="gl">${label}</div><div class="ge">${es.map(e => `<div class="en">${updInline(e.text)}</div>`).join('')}</div></div>` : ''; }).join('')
    + '</div>').join('');
}

const OFFER = '0.4.0', OFFER_MB = 43.2;
// phase: none | checking | downloading | ready | restarting | dlFailed | verifyFailed
// sheet: null | update | whatsnew | checkFailed | source
const U = { phase: 'none', sheet: null, installed: '0.2.1', from: '0.2.1', pct: 0, seen: false, held: false, toast: null, install: 'stable', latest: false, scene: 1, timer: null };
const UPD_ICON = '<svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.25"/><path d="M8 11V5.2M5.6 7.4 8 5l2.4 2.4"/></svg>';
const updBar = pct => `<span class="upd-bar"><i style="width:${pct}%"></i></span>`;

// The status bar item. Nothing shows while there is nothing to say.
function updItem() {
  const b = (cls, tip, html) => `<button class="upd-item ${cls}" data-upd="open" title="${tip}">${html}</button>`;
  if (U.conn) return '';
  if (U.phase === 'checking') return `<span class="upd-item quiet"><span class="upd-spin"></span>Checking for updates…</span>`;
  if (U.phase === 'downloading') return b('quiet', `Downloading Chasm ${OFFER} in the background`, `${updBar(U.pct)}Downloading ${OFFER} · ${Math.round(U.pct)}%`);
  if (U.phase === 'ready') return b(U.seen ? 'seen' : '', `Chasm ${OFFER} is ready. Click for what's new`, `${UPD_ICON}Update ${OFFER}`);
  if (U.phase === 'restarting') return `<span class="upd-item"><span class="upd-spin"></span>Restarting…</span>`;
  if (U.phase === 'dlFailed') return b('t-wait', 'The download failed; Chasm tries again on its own', `${UPD_ICON}Update ${OFFER} · download failed`);
  if (U.phase === 'verifyFailed') return b('t-fail', "The download didn't pass verification and wasn't installed", `${UPD_ICON}Update ${OFFER} · not verified`);
  return '';
}
function updStatus() {
  const st = $('status'), meters = st.querySelector('.meters');
  st.querySelectorAll('.upd-item, .upd-sep').forEach(e => e.remove());
  const html = updItem();
  if (html && meters) meters.insertAdjacentHTML('beforebegin', html + (meters.children.length ? '<span class="sep upd-sep"></span>' : ''));
  if (U.conn) { // updated from outside: the app's existing strip
    const bar = document.querySelector('.offbar');
    bar.insertAdjacentHTML('beforeend', `<button class="btn" data-upd="restartOld" ${U.phase === 'restarting' ? 'disabled' : ''}>${U.phase === 'restarting' ? 'Restarting…' : 'Restart Chasm'}<kbd>⌘R</kbd></button>`);
  }
}
CONN.superseded = ['Update installed · restart', 'accent', () => 'Chasm was updated. Restart to reconnect.', 'accent'];
{ const base = renderChrome; renderChrome = function () { base(); updStatus(); }; }

// ---------- the sheet ----------
const drafts = () => 2;
function sheetHtml() {
  const kb = k => `<kbd>${k}</kbd>`, later = (label = 'Later') => `<button class="btn quiet" data-upd="later">${label}${kb('esc')}</button>`;
  const say = (tone, msg, det) => `<div class="upd-say t-${tone}"><span class="dot"></span><div class="bd"><span>${msg}</span>${det ? `<span class="det">${esc(det)}</span>` : ''}</div></div>`;
  const notes = rels => `<div class="upd-notes"><div class="upd-scroll" id="updScroll" tabindex="-1">${notesHtml(rels)}</div></div>`;
  const count = n => n === 1 ? '' : ` · ${n} releases`;
  if (U.sheet === 'checkFailed') return ['small', `<div class="upd-head"><h2>Couldn't check for updates</h2></div>
    <div class="upd-text"><span>Chasm couldn't reach the release feed. It checks again on its own.</span><span class="det">github.com: operation timed out</span></div>
    <div class="upd-foot"><span class="hint">You have ${U.installed}</span>${later('Close')}<button class="btn acc" data-upd="retryCheck">Retry</button></div>`];
  if (U.sheet === 'checking') return ['small', `<div class="upd-head"><h2>Checking for updates…</h2></div>
    <div class="upd-foot"><span class="hint"><span class="upd-spin"></span>You have ${U.installed}</span>${later('Close')}</div>`];
  if (U.sheet === 'source') return ['small', `<div class="upd-head"><h2>This build doesn't update itself</h2></div>
    <div class="upd-text"><span>You're running Chasm built from source, <code>0.1.0+3f9c2a17</code>. Update it from its checkout with <code>just install</code>.</span><span>Installed releases update themselves. The latest is ${OFFER}.</span></div>
    <div class="upd-foot"><button class="link" data-upd="whatsnewAll">Release notes</button><span class="hint"></span>${later('Close')}</div>`];
  if (U.sheet === 'whatsnew') {
    const rels = releasesBetween(U.from, U.installed);
    return ['', `<div class="upd-head"><h2>What's new in Chasm ${U.installed}</h2><span class="sub">${U.from === '0.0.0' ? 'Every release so far' : `Updated from ${U.from}${count(rels.length)}`}</span></div>${notes(rels)}
      <div class="upd-foot"><button class="link" data-upd="docs">Full changelog</button><span class="hint"></span><button class="btn" data-upd="later">Done${kb('esc')}</button></div>`];
  }
  const rels = releasesBetween(U.installed, OFFER), head = sub => `<div class="upd-head"><h2>Chasm ${OFFER} is available</h2><span class="sub">${sub}</span></div>${notes(rels)}`;
  // an install chasm can't replace: the notes, and what to do instead of Restart
  if (U.install !== 'stable') {
    const mac = U.install === 'preview';
    return ['', head(mac ? `You have ${U.installed} on the <code>preview</code> channel${count(rels.length)}` : `You have ${U.installed} in <code>/opt/chasm</code>${count(rels.length)}`)
      + say('muted', mac ? 'Only the stable app updates itself. To update this one, install the release archive over it.' : "Chasm updates itself only where its installer put it. To update this copy, run the release archive's <code>install</code>.", mac ? `chasm-${OFFER}-macos-aarch64.tar.gz` : `chasm-${OFFER}-linux-x86_64.tar.gz`)
      + `<div class="upd-foot"><span class="hint"></span>${later()}<button class="btn acc" data-upd="release">Show release</button></div>`];
  }
  const p = U.phase;
  let mid = '', hint = 'Agents and terminals keep running through the restart.', act = `<button class="btn pri" data-upd="restart">Restart to update${kb('⌘R')}</button>`, left = later();
  if (p === 'downloading') {
    hint = `${updBar(U.pct)}Downloading · ${(OFFER_MB * U.pct / 100).toFixed(1)} of ${OFFER_MB} MB`;
    act = `<button class="btn pri" disabled>Restart to update${kb('⌘R')}</button>`;
  } else if (p === 'restarting') {
    hint = `Installing ${OFFER}. Agents and terminals keep running.`;
    left = ''; act = `<button class="btn pri" disabled><span class="upd-spin"></span>Restarting…</button>`;
  } else if (p === 'dlFailed') {
    mid = say('wait', `Couldn't download ${OFFER}. Chasm tries again on its own.`, 'objects.githubusercontent.com: connection reset after 18.4 MB');
    hint = `You have ${U.installed}`; act = `<button class="btn acc" data-upd="retryDl">Retry</button>`;
  } else if (p === 'verifyFailed') {
    mid = say('fail', `The download didn't pass verification, so nothing was installed.`, `chasm-${OFFER}-macos-aarch64.tar.gz: SHA-256 doesn't match the signed manifest`);
    hint = `You have ${U.installed}`; act = `<button class="btn acc" data-upd="retryDl">Download again</button>`;
  } else if (U.held) {
    const n = drafts();
    mid = say('wait', `${n === 1 ? 'A draft has' : `${n} drafts have`} edits that aren't saved yet. Copy what you need, then restart to discard them.`);
    hint = ''; left = later('Back to drafts'); act = `<button class="btn pri" data-upd="restart">Discard and restart${kb('⌘R')}</button>`;
  }
  return ['', head(`You have ${U.installed}${count(rels.length)}`) + mid + `<div class="upd-foot"><span class="hint">${hint}</span>${left}${act}</div>`];
}
function updEdges() {
  const sc = $('updScroll'); if (!sc) return;
  sc.parentNode.classList.toggle('more-up', sc.scrollTop > 2);
  sc.parentNode.classList.toggle('more-down', sc.scrollTop + sc.clientHeight < sc.scrollHeight - 2);
}
function renderUpd(keep) {
  const top = keep && $('updScroll') ? $('updScroll').scrollTop : 0;
  $('updScrim').classList.toggle('on', !!U.sheet);
  if (U.sheet) {
    const [cls, html] = sheetHtml();
    $('updSheet').className = 'modal upd ' + cls; $('updSheet').innerHTML = html;
    const sc = $('updScroll'); if (sc) { sc.scrollTop = top; sc.addEventListener('scroll', updEdges); updEdges(); }
  }
  let ts = $('updToasts');
  if (!ts) { ts = document.createElement('div'); ts.id = 'updToasts'; ts.className = 'upd-toasts'; document.querySelector('.pane-col').appendChild(ts); }
  ts.innerHTML = U.toast ? `<div class="upd-toast"><span>${esc(U.toast.text)}</span>${U.toast.act ? `<button class="ta" data-upd="${U.toast.act[1]}">${U.toast.act[0]}</button>` : ''}<button class="tx" data-upd="toastX" title="Dismiss"><svg viewBox="0 0 16 16" width="10" height="10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg></button></div>` : '';
  $('macbar').classList.toggle('on', U.scene === 10);
  $('macbar').innerHTML = `<span class="apple"></span><span class="app ${U.menu ? 'on' : ''}" data-upd="menu">Chasm</span>`;
  $('macmenu').classList.toggle('on', !!U.menu);
  $('macmenu').innerHTML = `<button data-upd="check">Check for Updates…</button><button data-upd="whatsnewAll">What's New</button><hr><button>Turn On Notification Banners…</button><hr><button>Quit<span class="k">⌘Q</span></button>`;
  renderChrome(); renderProto();
}

// ---------- what happens ----------
const updClear = () => { clearInterval(U.timer); clearTimeout(U.timer); U.timer = null; };
function download(from = 0) {
  updClear(); U.phase = 'downloading'; U.pct = from;
  U.timer = setInterval(() => { U.pct = Math.min(100, U.pct + 1.5); if (U.pct >= 100) { updClear(); U.phase = 'ready'; } renderUpd(true); }, 180);
  renderUpd(true);
}
function updRestart() {
  if (U.phase !== 'ready' && !U.conn) return;
  // the app's may_restart: unsaved drafts hold the first restart
  if (U.drafts && !U.held) { U.held = true; U.sheet = 'update'; return renderUpd(true); }
  updClear(); U.phase = 'restarting'; renderUpd(true);
  if (U.still) return;
  U.timer = setTimeout(() => {
    $('recon').classList.add('on'); $('reconText').textContent = 'Connecting to chasmd…';
    U.timer = setTimeout(() => { $('recon').classList.remove('on'); S.conn = 'connected'; $('input').disabled = false; scene(6); }, 900);
  }, 1600);
}
function manualCheck() {
  U.menu = false;
  if (U.latest) { // nothing newer: a moment in the status bar, then a toast
    U.phase = 'checking'; renderUpd(); updClear();
    U.timer = setTimeout(() => { U.phase = 'none'; U.toast = { text: `Chasm ${U.installed} is the latest version` }; renderUpd(); }, 1100);
    return;
  }
  if (U.phase === 'none') U.phase = 'ready';
  U.sheet = 'update'; renderUpd();
}
const UPD_ACTS = {
  open: () => { U.sheet = 'update'; renderUpd(); },
  later: () => { if (U.phase === 'restarting') return; if (U.sheet === 'update' && U.phase === 'ready') U.seen = true; U.held = false; U.sheet = null; renderUpd(); },
  restart: updRestart, restartOld: updRestart,
  retryCheck: () => { U.sheet = 'checking'; renderUpd(); updClear(); U.timer = setTimeout(() => { U.sheet = 'update'; download(0); }, 1000); },
  retryDl: () => download(U.phase === 'dlFailed' ? 42 : 0),
  whatsnew: () => { U.toast = null; U.sheet = 'whatsnew'; renderUpd(); },
  whatsnewAll: () => { U.menu = false; U.toast = null; if (U.sheet === 'source' || vcmp(U.from, U.installed) >= 0) U.from = '0.0.0'; U.sheet = 'whatsnew'; renderUpd(); },
  toastX: () => { U.toast = null; renderUpd(); },
  menu: () => { U.menu = !U.menu; renderUpd(); },
  check: manualCheck,
  release: () => {}, docs: () => {},
};
document.addEventListener('click', e => {
  const sw = e.target.closest('[data-scene]'), opt = e.target.closest('[data-opt]'), b = e.target.closest('[data-upd]');
  if (sw) return scene(+sw.dataset.scene);
  if (opt) { const [k, v] = opt.dataset.opt.split('='); OPT[k] = v; return scene(U.scene); }
  if (b) { e.stopPropagation(); return UPD_ACTS[b.dataset.upd]?.(); }
  if (U.menu && !e.target.closest('.macmenu')) { U.menu = false; renderUpd(); }
  if (e.target === $('updScrim')) UPD_ACTS.later();
}, true);
// The sheet is modal: it takes every key while it is open. esc closes, ⌘R restarts, j/k and the arrows scroll.
addEventListener('keydown', e => {
  if (U.menu && e.key === 'Escape') { U.menu = false; return renderUpd(); }
  if (!U.sheet) {
    if (U.conn && e.metaKey && e.key === 'r') { e.preventDefault(); e.stopImmediatePropagation(); return updRestart(); }
    const typing = ['INPUT', 'TEXTAREA'].includes(document.activeElement.tagName);
    if (!typing && !e.metaKey && !e.ctrlKey && (e.key === '[' || e.key === ']')) { e.preventDefault(); e.stopImmediatePropagation(); scene(Math.min(SCENES.length, Math.max(1, U.scene + (e.key === ']' ? 1 : -1)))); }
    return;
  }
  e.stopImmediatePropagation();
  const sc = $('updScroll'), by = d => { if (sc) { e.preventDefault(); sc.scrollBy({ top: d }); } };
  if (e.key === 'Escape') { e.preventDefault(); return UPD_ACTS.later(); }
  if (e.metaKey && e.key === 'r') { e.preventDefault(); if (U.sheet === 'update' && U.install === 'stable') updRestart(); return; }
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === 'j' || e.key === 'ArrowDown') by(60);
  else if (e.key === 'k' || e.key === 'ArrowUp') by(-60);
  else if (e.key === ' ' || e.key === 'PageDown') by(sc ? (e.shiftKey ? -1 : 1) * (sc.clientHeight - 40) : 0);
  else if (e.key === 'PageUp') by(sc ? -(sc.clientHeight - 40) : 0);
  else if (e.key === 'g' || e.key === 'Home') { if (sc) sc.scrollTop = 0; }
  else if (e.key === 'G' || e.key === 'End') { if (sc) sc.scrollTop = sc.scrollHeight; }
  else if (e.key === 'Enter') { e.preventDefault(); }
}, true);

// ---------- prototype chrome: the scenes ----------
const SCENES = [
  ['Downloading', 'Found by the background check (30 s after launch, then every 6 h). A faint item with the progress; no accent, nothing to act on. Click it for the notes while it downloads.'],
  ['Update ready', 'Downloaded and verified. The accent item is the whole notification: no banner, no toast, no dot elsewhere. Click it.'],
  ['Update sheet', 'Opened from the status bar item or Chasm → Check for Updates…. Later keeps the item but mutes it until a newer release.'],
  ['Drafts hold it', "may_restart: unsaved drafts hold the first restart. The sheet says so in place and the button names what the second press does."],
  ['Restarting', 'After Restart to update: swap, restart chasmd, relaunch. Nothing can be pressed.'],
  ['After relaunch', "A toast with one action. It goes by itself; What's New in the Chasm menu brings the notes back."],
  ["What's new", 'The same sheet with the notes for (last seen, current], read from the changelog built into the app.'],
  ['Errors', "A failed background check says nothing. These show only where the user is looking: in the sheet, with a Retry."],
  ["Can't update here", 'A source build, a non-stable macOS bundle, or a Linux tree the installer didn\'t make.'],
  ['Chasm menu', 'Check for Updates… and What\'s New. Click the menu items.'],
  ['Updated outside', 'Existing behaviour, for comparison: chasm update or a manual install replaced the app under a running window.'],
];
const OPT = { have: '0.2.1', err: 'check', where: 'source', found: 'yes' };
function scene(n) {
  updClear();
  Object.assign(U, { scene: n, phase: 'none', sheet: null, installed: OPT.have, from: OPT.have, pct: 0, seen: false, held: false, toast: null, install: 'stable', latest: false, menu: false, drafts: false, still: false, conn: false });
  if (S.conn === 'superseded') { S.conn = 'connected'; $('input').disabled = false; }
  if (n === 1) download(24);
  if (n === 2) U.phase = 'ready';
  if (n === 3) { U.phase = 'ready'; U.sheet = 'update'; }
  if (n === 4) { U.phase = 'ready'; U.sheet = 'update'; U.drafts = U.held = true; }
  if (n === 5) { U.phase = 'restarting'; U.sheet = 'update'; U.still = true; }
  if (n === 6 || n === 7) { U.installed = OFFER; U.toast = n === 6 ? { text: `Updated to ${OFFER}`, act: ["What's new", 'whatsnew'] } : null; U.sheet = n === 7 ? 'whatsnew' : null; }
  if (n === 8) { U.phase = { check: 'none', download: 'dlFailed', verify: 'verifyFailed' }[OPT.err]; U.sheet = OPT.err === 'check' ? 'checkFailed' : 'update'; }
  if (n === 9) { if (OPT.where === 'source') U.sheet = 'source'; else { U.install = OPT.where; U.phase = 'ready'; U.sheet = 'update'; } }
  if (n === 10) { U.menu = true; U.latest = OPT.found === 'no'; if (!U.latest) U.phase = 'ready'; else U.installed = OFFER; }
  if (n === 11) { U.conn = true; S.conn = 'superseded'; $('input').disabled = true; }
  history.replaceState(null, '', `?s=${n}` + Object.entries(OPT).map(([k, v]) => `&${k}=${v}`).join(''));
  renderUpd();
}
function renderProto() {
  const seg = (k, opts) => `<span class="seg">${opts.map(([v, t]) => `<button class="${OPT[k] === v ? 'on' : ''}" data-opt="${k}=${v}">${t}</button>`).join('')}</span>`;
  const n = U.scene;
  const extra = n === 8 ? seg('err', [['check', 'Check failed'], ['download', 'Download failed'], ['verify', 'Verification failed']])
    : n === 9 ? seg('where', [['source', 'Source build'], ['preview', 'Preview channel (macOS)'], ['linux', 'Other layout (Linux)']])
    : n === 10 ? seg('found', [['yes', 'Update found'], ['no', 'Up to date']])
    : n <= 7 ? `<span class="lab">Installed</span>${seg('have', [['0.3.0', '0.3.0'], ['0.2.1', '0.2.1'], ['0.2.0', '0.2.0']])}` : '';
  $('updProto').innerHTML = `<b>Auto-update</b><span class="seg">${SCENES.map(([t], i) => `<button class="${n === i + 1 ? 'on' : ''}" data-scene="${i + 1}"><i>${i + 1}</i>${t}</button>`).join('')}</span><span class="grp">${extra}</span>`
    + `<span class="upd-note"><b>${SCENES[n - 1][0]}.</b> ${SCENES[n - 1][1]} <span class="lab">· <kbd>[</kbd> <kbd>]</kbd> step · in the sheet: <kbd>esc</kbd> <kbd>⌘R</kbd> <kbd>j</kbd> <kbd>k</kbd></span></span>`;
}
{
  const q = new URLSearchParams(location.search);
  for (const k of Object.keys(OPT)) if (q.get(k)) OPT[k] = q.get(k);
  scene(Math.min(SCENES.length, Math.max(1, +q.get('s') || 1)));
}
