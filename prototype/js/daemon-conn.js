// ---------- the connection to chasmd ----------
// The daemon owns agents, terminals, window layouts, queued prompts and snoozes; the UI holds only view state, so a
// UI restart loses nothing. Anything but a ready connection is read-only: the UI shows the last state it had. The
// status bar names the state, and a banner under the tab strip says what it means, with Retry where one helps.
S.conn = 'connected';
// every check of S.offline asks whether the connection is anything but ready
Object.defineProperty(S, 'offline', { get: () => S.conn !== 'connected', set: v => { S.conn = v ? 'reconnecting' : 'connected'; } });
const CONN = {
  connecting: ['Connecting to daemon…', 'faint', () => 'Connecting to chasmd…', 'muted'],
  connected: ['Daemon connected', 'run'],
  syncing: ['Daemon syncing · read-only', 'wait', () => 'Syncing with chasmd…', 'muted'],
  recovering: ['Daemon recovering · read-only', 'wait', () => `chasmd is recovering sessions${S.recov ? ` (${S.recov[0]}/${S.recov[1]})` : ''}. Read-only until it is done.`, 'wait'],
  failed: ['Daemon failed · restart it', 'fail', () => 'chasmd hit errors and takes no actions until it is restarted (<code>chasm ctl restart</code>): the state database is locked by another process', 'fail', false, '', true],
  incompatible: ['Daemon incompatible · restart', 'wait', () => 'The running chasmd speaks an older protocol than this app. Restart it to reconnect.', 'wait', true, '', true],
  superseded: ['Update installed · restart', 'accent', () => 'An update was installed. Restart Chasm to switch to the new daemon.', 'accent', false, '', true],
  crashloop: ['Daemon unavailable · read-only', 'fail', () => 'chasmd keeps exiting, so Chasm stopped starting it. Fix the cause, then Retry.', 'fail', true, '', true],
  reconnecting: ['Daemon disconnected · reconnecting… · read-only', 'wait', () => 'Lost connection to chasmd. Reconnecting; open shells keep working, but agents, and creating or closing shells, wait until it is back.', 'wait', false, '', true],
  disconnected: ['Daemon disconnected · read-only', 'wait', () => 'Disconnected from chasmd. Open shells keep working, but agents wait until it reconnects.', 'wait', true, '', true],
  locked: ['Daemon unavailable · read-only', 'fail', () => 'Another chasm window is connected to this channel.', 'wait', true],
  unavailable: ['Daemon unavailable · read-only', 'fail', () => 'Cannot connect to chasmd. Retrying.', 'fail', true, 'connect: No such file or directory (os error 2)', true],
};
const connItem = () => `<span class="conn t-${CONN[S.conn][1]}"><span class="ok"></span>${CONN[S.conn][0]}</span>`;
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
