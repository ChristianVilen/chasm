// ---------- mode and reasoning effort pills ----------
// Beside the model, the composer's foot has the agent's mode and its reasoning effort, each a pill with a menu.
// Claude also reports dontAsk, which has a label but is not a selectable mode.
const MODES = {
  dontAsk: ["Don't ask"],
  auto: ['Auto mode', 'Claude reviews tool calls and may ask you', 'auto mode'],
  default: ['Default mode', 'Works as its approvals say', 'default mode'],
  acceptEdits: ['Accept edits', 'Makes edits without asking', 'accept edits'],
  plan: ['Plan mode', 'Plans without changing anything, then asks to go on', 'plan mode'],
  bypass: ['Bypass permissions', 'Runs every tool without asking', 'bypass'],
};
const HMODES = { claude: ['default', 'acceptEdits', 'plan', 'auto', 'bypass'], agy: ['default', 'acceptEdits', 'plan', 'bypass'], codex: ['default', 'acceptEdits', 'auto', 'bypass'], pi: [] };
const CODEX_MODE_SUB = {
  default: 'Reads in a sandbox and asks before anything else',
  acceptEdits: 'Edits the workspace without asking',
  auto: 'Edits the workspace; Codex reviews anything beyond it',
  bypass: 'Runs every tool without asking',
};
const modeSub = (h, m) => (h === 'codex' && CODEX_MODE_SUB[m]) || MODES[m][1] || '';
const EFFORTS = { claude: ['low', 'medium', 'high', 'xhigh', 'max'], agy: ['low', 'medium', 'high', 'xhigh'], pi: ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'], codex: ['low', 'medium', 'high', 'xhigh'] };
S.modeDef = { codex: 'bypass', agy: 'bypass' };
// what each harness starts with when no effort is chosen
const EFFORT0 = { claude: 'high', codex: 'xhigh', agy: 'high', pi: 'medium' };
const EFFORT_SUB = { low: 'Quickest, for simple tasks', medium: 'Balances speed and depth', high: 'Thinks hard about complex tasks', xhigh: 'Thinks longer still', max: 'Thinks as long as it needs', ultra: 'Maximum reasoning depth' };
const availHarnesses = include => typeof offeredHarnesses === 'function' ? offeredHarnesses(include) : HARN;
const effortLabel = e => e === 'xhigh' ? 'Extra-high' : e[0].toUpperCase() + e.slice(1);
// agy keeps its approval setting as a flag on its process: skipping approvals is its Bypass
function modeOf(s) {
  if (s.mode) return s.mode;
  if (s.draft) return S.modeDef[s.harness] || 'default';
  return s.harness === 'codex' || (s.harness === 'agy' && !s.askAppr) ? 'bypass' : 'default';
}
const modeWord = l => l === "Don't ask" ? l : l.split(' ')[0];
// When a change takes over: Claude Code switches mid-turn, agy restarts after the turn to bypass or stop bypassing,
// and the others take it from their next turn.
const modeTakes = (s, to) => !inTurn(s) ? null : s.harness === 'claude' ? 'switching now' : s.harness === 'agy' && (to === 'bypass') !== (modeOf(s) === 'bypass') ? 'after this turn' : 'from the next turn';
function modePill(s) {
  if (!(HMODES[s.harness] || []).length) return '';
  const now = MODES[modeOf(s)][0], nx = s.nextMode && MODES[s.nextMode][0], tk = s.nextMode && modeTakes(s, s.nextMode);
  const tip = !nx ? `How the agent works${stepsModes(s) ? ' (⇧⇥)' : ''}` : `${nx} ${tk}; ${now.toLowerCase()} until then`;
  return `<button class="mpill ${modeOf(s) === 'bypass' && !nx ? 'byp' : ''}" data-act="modeMenu" title="${tip}"><span class="long">${nx ? `${modeWord(now)} → ${modeWord(nx)}` : now}</span><span class="short">${nx ? '→ ' + modeWord(nx) : modeWord(now)}</span>${mi(MI.down, 10)}</button>${nx ? `<span class="mnext">${tk}</span>` : ''}`;
}
// the effort in force: the one chosen, else the one the agent starts with, when known
const effortNow = s => s.nextEffort || s.effort || EFFORT0[s.harness];
// the bars rise one per level, the first ones lit up to the effort in force; unlit while it is unknown,
// when the pill says "Default effort"
function effortPill(s) {
  const es = EFFORTS[s.harness] || []; if (!es.length) return '';
  const now = effortNow(s), lvl = now ? es.indexOf(now) + 1 : 0, step = Math.max(1, Math.round(5 / Math.max(1, es.length - 1)));
  const bars = `<span class="ebars">${es.map((_, i) => `<i class="${i < lvl ? 'on' : ''}" style="height:${10 - (es.length - 1 - i) * step}px"></i>`).join('')}</span>`;
  const label = now ? `${effortLabel(now)} effort` : 'Default effort';
  const tip = now ? 'How hard the agent thinks from its next turn' : `Whatever ${hname(s.harness)} is configured to use`;
  return `<button class="mpill" data-act="effortMenu" title="${tip}">${bars}<span class="long">${label}</span><span class="short">${now ? effortLabel(now) : 'Effort'}</span>${mi(MI.down, 10)}</button>${speedPill(s)}`;
}
const modeCycle = s => (HMODES[s.harness] || []).filter(m => (m !== 'bypass' || s.harness === 'claude') && !(m === 'auto' && s.autoDisabled));
const stepsModes = s => modeCycle(s).length >= 2;
function modeMenu(s) {
  const want = s.nextMode || modeOf(s), def = S.modeDef[s.harness] || 'default';
  const detail = m => [s.nextMode === m ? modeTakes(s, m) : s.nextMode && modeOf(s) === m ? 'in force' : '', def === m ? 'default' : ''].filter(Boolean).join(' · ');
  return '<div class="mh">Mode</div>' + HMODES[s.harness].map(m => `<button class="mrow tall ${want === m ? 'on' : ''}" data-mact="mode" data-v="${m}" ${m === 'auto' && s.autoDisabled ? 'disabled' : ''}><span class="t">${MODES[m][0]}<small>${modeSub(s.harness, m)}</small></span><span class="r">${detail(m)}${want === m ? mi(MI.check, 12) : ''}</span></button>`).join('')
    + (want !== def && HMODES[s.harness].includes(want) ? `<hr><button class="mrow" data-mact="modeDef" data-v="${want}"><span class="t">Use ${MODES[want][2]} for new ${hname(s.harness)} sessions</span></button>` : '');
}
function effortMenu(s) {
  const want = s.nextEffort || effortNow(s), def = EFFORT0[s.harness];
  return '<div class="mh">Reasoning effort</div>' + EFFORTS[s.harness].map(e => `<button class="mrow tall ${want === e ? 'on' : ''}" data-mact="effort" data-v="${e}"><span class="t">${effortLabel(e)}${EFFORT_SUB[e] ? `<small>${EFFORT_SUB[e]}</small>` : ''}</span><span class="r">${def === e ? 'default' : ''}${want === e ? mi(MI.check, 12) : ''}</span></button>`).join('');
}
function setMode(s, m) {
  if (inTurn(s) && s.harness !== 'claude') { s.nextMode = m === modeOf(s) ? null : m; return renderMain(true); }
  s.nextMode = null; s.mode = m; if (s.harness === 'agy') s.askAppr = m !== 'bypass';
  renderMain(true);
}
function setEffort(s, e) {
  if (inTurn(s)) { s.nextEffort = e === (s.effort || EFFORT0[s.harness]) ? null : e; return renderMain(true); }
  s.effort = e; renderMain(true);
}
// at a turn's end, what waited for it takes over
function modesTurnEnd(s) {
  if (s.nextSpeed) { s.speed = s.nextSpeed; s.nextSpeed = null; }
  if (s.nextMode) { s.mode = s.nextMode; if (s.harness === 'agy') s.askAppr = s.mode !== 'bypass'; s.nextMode = null; }
  if (s.nextEffort) { s.effort = s.nextEffort; s.nextEffort = null; }
}
// Only Claude cycles through Bypass.
function stepMode(s) {
  const ms = modeCycle(s), cur = s.nextMode || modeOf(s);
  setMode(s, ms[(ms.indexOf(cur) + 1) % ms.length]);
}

function speedOptions(s) {
  const model = s.nextModel || s.model;
  if (s.harness === 'claude' && model === 'opus') return { Standard: '', Fast: 'Costs more per token' };
  if (s.harness !== 'codex') return {};
  const tiers = { Standard: '', Fast: '2x speed, increased usage' };
  if (model === 'gpt-6.2-sol') tiers.Ultrafast = 'The fastest available responses for latency-sensitive work. · May cost more';
  return tiers;
}
function speedPill(s) {
  const options = speedOptions(s);
  if (!options.Fast) return '';
  const now = Object.hasOwn(options, s.speed) ? s.speed : 'Standard';
  return `<button class="mpill" data-act="speedMenu" title="Speed for the next turn">${now}${s.nextSpeed ? ' → ' + s.nextSpeed : ''}${mi(MI.down, 10)}</button>`;
}
function speedMenu(s, confirm) {
  const options = speedOptions(s), selected = s.nextSpeed || s.speed || 'Standard';
  const heading = confirm ? 'Confirm speed' : s.harness === 'claude' ? 'Speed' : 'Service tier';
  const rows = confirm ? ['Cancel', confirm] : Object.keys(options);
  return `<div class="mh">${heading}</div>` + rows.map(tier => {
    const checked = !confirm && tier === selected, blocked = tier !== 'Standard' && tier !== 'Cancel' && s.speedBlocked;
    const sub = blocked ? 'Unavailable · ' + esc(blocked) : options[tier];
    return `<button class="mrow ${sub ? 'tall' : ''} ${checked ? 'on' : ''}" data-act="speedPick" data-tier="${tier}" ${blocked ? 'disabled' : ''}><span class="t">${confirm && tier !== 'Cancel' ? 'Use ' + tier + ' for this session' : tier}${sub ? '<small>' + sub + '</small>' : ''}</span>${checked ? mi(MI.check, 12) : ''}</button>`;
  }).join('');
}
function chooseSpeed(s, tier) {
  const confirmed = S.menu?.confirm === tier;
  closeMenu();
  if (tier === 'Cancel') return;
  s.confirmedSpeeds ||= [];
  if (tier !== 'Standard' && !s.confirmedSpeeds.includes(tier)) {
    if (!confirmed) return composerMenu(s, 'speed', tier);
    s.confirmedSpeeds.push(tier);
  }
  if (inTurn(s)) s.nextSpeed = tier === (s.speed || 'Standard') ? null : tier;
  else s.speed = tier;
  renderMain(true);
}

function mcpRows(s) {
  if (s.draft || s.off || !live(s) || !['claude', 'codex'].includes(s.harness)) return [];
  return s.mcp ??= s.harness === 'claude' ? [{ name: 'filesystem', status: 'Connected' }, { name: 'github', status: 'Needs sign-in' }] : [];
}
const needsLogin = row => ['Needs sign-in', 'Sign-in failed'].includes(row.status);
function mcpMenu(s) {
  const rows = mcpRows(s), count = rows.filter(r => needsLogin(r) || r.status === 'Failed').length;
  const connected = rows.filter(r => r.status === 'Connected').length;
  const summary = rows.some(r => r.waiting) ? 'Signing in…' : count ? (count === 1 ? '1 needs' : count + ' need') + ' attention' : connected + (connected === rows.length ? '' : ' of ' + rows.length) + ' connected';
  return `<div class="mcp-panel"><header>MCP servers<span class="sp"></span>${summary}<button data-act="mcpRefresh" title="Refresh">↻</button></header>` + rows.map((r, i) =>
    `<div class="mcp-row"><span class="mcp-name">${esc(r.name)}</span><span class="${r.status === 'Connected' ? 'good' : needsLogin(r) ? 'warn' : ''}">${r.waiting ? 'Waiting for sign-in…' : esc(r.status)}</span>${needsLogin(r) ? `<button data-act="mcpLogin" data-i="${i}">${r.waiting ? 'Paste callback URL' : r.status === 'Sign-in failed' ? 'Retry' : 'Sign in'}</button>` : ''}</div>`
  ).join('') + '</div>';
}
function composerMenu(s, kind, confirm) {
  const anchor = document.querySelector('#composer [data-act="' + kind + 'Menu"]');
  if (!anchor) return closeMenu();
  const r = anchor.getBoundingClientRect(), el = $('menu');
  S.menu = { kind, arg: s.id, confirm };
  el.innerHTML = kind === 'speed' ? speedMenu(s, confirm) : mcpMenu(s);
  el.classList.add('on');
  el.style.left = Math.max(8, Math.min(r.left, innerWidth - el.offsetWidth - 8)) + 'px';
  el.style.top = Math.max(8, r.top - el.offsetHeight - 4) + 'px';
}
function syncModelPillTip() {
  const s = current(); if (!s) return;
  const pill = document.querySelector('#cmeta [data-act="modelMenu"], #cmeta .mpill.ro');
  if (!pill) return;
  const id = s.nextModel || s.model;
  const base = !caps(s).models ? `${hname(s.harness)}'s default model` : "Model for this session's next turns";
  const next = s.nextModel ? `\nNext turn: ${mname(s.harness, s.nextModel)}` : '';
  pill.title = `${base}\nModel ID: ${id}${next}${caps(s).models ? '\nClick to choose model' : ''}`;
}
function fitComposer() {
  syncModelPillTip();
  const el = $('cmeta');
  el.className = 'cmeta';
  for (const step of ['no-notes', 'short-effort', 'short-mode', 'no-effort', 'no-mode']) {
    if (el.scrollWidth <= el.clientWidth) break;
    el.classList.add(step);
  }
}
new ResizeObserver(fitComposer).observe($('cmeta'));

// Keep attachments with their session, including drafts in other panes.
Object.defineProperties(S, {
  attachments: {
    get() { const s = current(); return s ? (s.draftMedia ||= []) : []; },
    set(files) { current().draftMedia = files; }
  },
  paste: {
    get() { return current()?.draftPaste; },
    set(paste) { current().draftPaste = paste; }
  }
});
const hasAttachments = () => !!(S.paste || S.attachments.length);
function stashComposer(s) {
  const t = $('input').value;
  if (!t.trim() && !hasAttachments()) return false;
  s.stash.unshift({ t, at: Date.now(), attachments: S.attachments, paste: S.paste });
  S.paste = null; S.attachments = []; $('input').value = ''; S.drafts[s.id] = '';
  return true;
}
function restoreComposer(s, x) {
  stashComposer(s);
  $('input').value = S.drafts[s.id] = x.t ?? x.user;
  S.attachments = x.attachments || []; S.paste = x.paste;
  S.stashOpen = false; composing(); renderComposer(); $('input').focus();
}
function composerCommand(s, v) {
  if (!s.sideChat && /^\/(side|btw)\s+\S/.test(v))
    return { kind: 'side', label: 'Run', hint: hasAttachments() ? 'Remove attachments to ask a side question' : '' };
  if (s.harness !== 'codex') return;
  const idle = s.draft || s.off || !live(s);
  if (v === '/compact') return { kind: 'compact', label: 'Compact', hint: hasAttachments() ? 'Remove attachments to compact' : idle ? 'Start or resume Codex before compacting' : inTurn(s) ? 'Wait for Codex to finish before compacting' : '' };
  if (/^\/goal(\s|$)/.test(v)) {
    const arg = v.slice(5).trim(), set = arg && !['pause', 'resume', 'clear'].includes(arg);
    const hint = !arg ? 'Enter a goal, pause, resume or clear' : idle ? "Codex isn't running: send it a message first, then set the goal" : hasAttachments() ? 'Remove attachments to change the goal' : !set && !s.goal ? 'No goal set' : '';
    return { kind: 'goal', label: set ? 'Set goal' : 'Run', arg, hint };
  }
}
