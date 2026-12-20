// ---------- the connection to chasmd ----------
// The daemon owns agents, terminals, window layouts, queued prompts and snoozes; the UI holds only view state, so a
// UI restart loses nothing. Anything but a ready connection is read-only: the UI shows the last state it had. The
// status bar names the state, and a banner under the tab strip says what it means, with Retry where one helps.
S.conn = 'connected';
// every check of S.offline asks whether the connection is anything but ready
Object.defineProperty(S, 'offline', { get: () => S.conn !== 'connected', set: v => { S.conn = v ? 'reconnecting' : 'connected'; } });
const CONN = {
  connecting: ['Connecting to chasmd…', 'faint', () => 'Connecting to chasmd…', 'muted'],
  connected: ['chasmd connected', 'run'],
  syncing: ['Syncing with chasmd… · Read-only', 'wait', () => 'Syncing with chasmd…', 'muted'],
  recovering: ['Recovering sessions… · Read-only', 'wait', () => `chasmd is recovering sessions${S.recov ? ` (${S.recov[0]}/${S.recov[1]})` : ''}. Read-only until it is done.`, 'wait'],
  failed: ['chasmd failed · Restart chasmd', 'fail', () => 'chasmd hit errors and takes no actions until it is restarted (<code>chasm ctl restart</code>): the state database is locked by another process', 'fail', false, '', true],
  incompatible: ['chasmd incompatible · Restart chasmd', 'wait', () => 'The running chasmd speaks an older protocol than this app. Restart it to reconnect.', 'wait', true, '', true],
  superseded: ['Update installed · Restart Chasm', 'accent', () => 'An update was installed. Restart Chasm to switch to the new daemon.', 'accent', false, '', true],
  crashloop: ['chasmd unavailable · Read-only', 'fail', () => 'chasmd keeps exiting, so Chasm stopped starting it. Fix the cause, then Retry.', 'fail', true, '', true],
  reconnecting: ['Reconnecting to chasmd… · Read-only', 'wait', () => 'Lost connection to chasmd. Reconnecting; open shells keep working, but agents, and creating or closing shells, wait until it is back.', 'wait', false, '', true],
  disconnected: ['chasmd disconnected · Read-only', 'wait', () => 'Disconnected from chasmd. Open shells keep working, but agents wait until it reconnects.', 'wait', true, '', true],
  locked: ['chasmd unavailable · Read-only', 'fail', () => 'Another chasm window is connected to this channel.', 'wait', true],
  unavailable: ['chasmd unavailable · Read-only', 'fail', () => 'Cannot connect to chasmd. Retrying.', 'fail', true, 'connect: No such file or directory (os error 2)', true],
};
// The state in its tone, then what it means for the user, quieter.
const connItem = () => { const [state, note] = CONN[S.conn][0].split(' · '); return `<span class="conn t-${CONN[S.conn][1]}"><span class="ok"></span>${state}${note ? `<span class="note">${note}</span>` : ''}</span>`; };
function renderConnBar() {
  const c = CONN[S.conn], bar = document.querySelector('.offbar');
  if (!bar) return;
  bar.className = 'offbar t-' + (c[3] || 'wait');
  const btns = [];
  if (c[6]) btns.push('<button class="btn sm" data-act="openDiagnostics">Diagnose</button>');
  if (c[4]) btns.push('<button class="btn sm" data-act="connRetry">Retry</button>');
  bar.innerHTML = c[2] ? `<span class="m">${c[2]()}</span>${c[5] ? `<span class="det mono">${c[5]}</span>` : ''}<span class="sp"></span>${btns.length ? `<span class="acts">${btns.join('')}</span>` : ''}` : '';
}
function setConn(k) { S.conn = k; $('input').disabled = S.offline; render(); }
// Lost after it was up: it comes back on its own, and nothing says so but the banner going
function goOffline() { setConn('reconnecting'); setTimeout(() => setConn('connected'), 4000); }
// Recovering after a crash: connected, read-only until every session is back
function simRecover() {
  S.recov = [0, 12]; setConn('recovering');
  const t = setInterval(() => { S.recov[0] += 3; if (S.recov[0] >= S.recov[1]) { clearInterval(t); S.recov = null; setConn('connected'); } else render(); }, 900);
}
function simSuperseded() { setConn('superseded'); }
function simCrashLoop() { setConn('crashloop'); }
function connRetry() { setConn('connecting'); setTimeout(() => setConn('connected'), 1200); }
