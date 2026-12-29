// ---------- the connection to chasmd ----------
// Matches crates/chasm-app/src/status_bar.rs, shell.rs (Strip), crash_banner.rs, relaunch.rs.
S.conn = 'connected';
// every check of S.offline asks whether the connection is anything but ready
Object.defineProperty(S, 'offline', { get: () => S.conn !== 'connected', set: v => { S.conn = v ? 'reconnecting' : 'connected'; } });

const CONN_PENDING = new Set(['connecting', 'syncing', 'recovering', 'reconnecting']);

const CONN = {
  connecting: ['Connecting to chasmd…', 'faint', () => 'Connecting to chasmd…', 'muted'],
  connected: ['chasmd connected', 'run'],
  syncing: ['Syncing with chasmd… · Read-only', 'wait', null, 'wait'],
  recovering: [
    () => (S.recov && S.recov[1] > 0 ? `Recovering ${S.recov[0]} of ${S.recov[1]}… · Read-only` : 'Recovering sessions… · Read-only'),
    'wait', null, 'wait',
  ],
  failed: ['chasmd failed · Restart chasmd', 'fail', () => 'chasmd hit errors and takes no actions until it is restarted (<code>chasm ctl restart</code>): the state database is locked by another process', 'fail', false, '', true],
  incompatible: ['chasmd incompatible · Restart chasmd', 'wait', () => 'The running chasmd speaks an older protocol than this app. Restart it to reconnect.', 'wait', true, '', true],
  superseded: ['Update installed · Restart Chasm', 'accent', () => 'Chasm was updated. Restart to reconnect.', 'accent', false, '', true, true],
  crashloop: ['chasmd unavailable · Read-only', 'fail', () => 'chasmd keeps exiting, so Chasm stopped starting it. Fix the cause, then Retry.', 'fail', true, '', true],
  reconnecting: ['Reconnecting to chasmd… · Read-only', 'wait', () => 'Lost connection to chasmd. Reconnecting; open shells keep working, but agents, and creating or closing shells, wait until it is back.', 'wait', false, '', true],
  disconnected: ['chasmd disconnected · Read-only', 'wait', () => 'Disconnected from chasmd. Open shells keep working, but agents wait until it reconnects.', 'wait', true, '', true],
  locked: ['chasmd unavailable · Read-only', 'fail', () => 'Another chasm window is connected to this channel.', 'wait', true],
  unavailable: ['chasmd unavailable · Read-only', 'fail', () => 'Cannot connect to chasmd. Retrying.', 'fail', true, 'connect: No such file or directory (os error 2)', true],
};

function channelTagHtml() {
  const ch = S.channel;
  if (!ch || ch === 'stable' || String(ch).startsWith('demo-')) return '';
  return `<span class="channel-pill mono" title="Running on the ${esc(ch)} channel">${esc(ch)}</span>`;
}

// The state in its tone, then what it means for the user, quieter, followed by channel pill.
function connItem() {
  const c = CONN[S.conn] || CONN.connected;
  const raw = typeof c[0] === 'function' ? c[0]() : c[0];
  const [state, note] = raw.split(' · ');
  const tone = c[1];
  const pending = CONN_PENDING.has(S.conn);
  const glyph = pending
    ? (window.ChasmMotion ? window.ChasmMotion.workingGlyph('spinner', 'sm conn-spin', '') : '<span class="conn-spin-fb"></span>')
    : '<span class="ok"></span>';
  return `<span class="conn t-${tone}"><span class="cglyph">${glyph}</span><span class="cstate">${esc(state)}</span>${note ? `<span class="note">${esc(note)}</span>` : ''}${channelTagHtml()}</span>`;
}

function bannerStripHtml(tone, messageHtml, detailText, buttonsHtml) {
  return `<div class="strip-row">`
    + `<div class="strip-said"><span class="strip-dot t-${tone}"></span><div class="strip-text">`
    + `<div class="strip-msg">${messageHtml}</div>`
    + (detailText ? `<div class="strip-det mono">${esc(detailText)}</div>` : '')
    + `</div></div>`
    + (buttonsHtml ? `<div class="strip-acts">${buttonsHtml}</div>` : '')
    + `</div>`;
}

function renderConnBar() {
  const bar = document.querySelector('.offbar');
  if (!bar) return;
  const strips = [];

  // Crash report banner (stands above connection strip, matching crash_banner.rs)
  if (S.crashBanner) {
    const cr = typeof S.crashBanner === 'object' ? S.crashBanner : { binary: 'chasmd', count: 1, firstLine: 'panic: index out of bounds' };
    const msg = `${esc(cr.binary || 'chasmd')} crashed last time.${cr.count > 1 ? ` ${cr.count} crash logs since you last looked.` : ''}`;
    const det = cr.firstLine ? `${cr.firstLine}\nCrashes that aren't panics are in ~/Library/Logs/DiagnosticReports; \`chasm ctl crashes\` lists both.` : '';
    const btns = '<button class="btn sm" data-banner-act="showCrashLog">Show crash log</button>'
      + '<button class="btn sm" data-act="openDiagnostics">Diagnose</button>'
      + '<button class="btn sm" data-banner-act="dismissCrash">Dismiss</button>';
    strips.push(bannerStripHtml('fail', msg, det, btns));
  }

  // Connection / restart strip (no duplicate banner for syncing/recovering once loaded)
  const c = CONN[S.conn];
  if (c && c[2]) {
    const btns = [];
    if (c[6]) btns.push('<button class="btn sm" data-act="openDiagnostics">Diagnose</button>');
    if (c[4]) btns.push('<button class="btn sm" data-act="connRetry">Retry</button>');
    if (c[7]) btns.push('<button class="btn sm pri" data-banner-act="restartApp">Restart Chasm</button>');
    strips.push(bannerStripHtml(c[3] || 'wait', c[2](), c[5] || '', btns.join('')));
  }

  bar.className = 'offbar' + (strips.length ? ' on' : '');
  bar.innerHTML = strips.join('');
}

document.addEventListener('click', e => {
  const b = e.target.closest('[data-banner-act]');
  if (!b) return;
  const act = b.dataset.bannerAct;
  if (act === 'showCrashLog') {
    const path = (S.crashBanner && S.crashBanner.path) || '~/Library/Application Support/chasm/crashes/latest.log';
    S.crashBanner = null;
    renderConnBar();
    toast('Revealed crash log', path);
  } else if (act === 'dismissCrash') {
    S.crashBanner = null;
    renderConnBar();
  } else if (act === 'restartApp') {
    setConn('connecting');
    toast('Restarting Chasm…', 'Agents and shells keep running');
    setTimeout(() => setConn('connected'), 1000);
  }
});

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
function simCrashBanner() { S.crashBanner = { binary: 'chasmd', count: 1, firstLine: 'thread \'main\' panicked at crates/chasmd/src/store.rs:214:17: database is locked' }; renderConnBar(); }
function connRetry() { setConn('connecting'); setTimeout(() => setConn('connected'), 1200); }
