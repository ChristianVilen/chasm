// ---------- mode and reasoning effort pills ----------
// Beside the model, the composer's foot has the agent's mode and its reasoning effort, each a pill with a menu.
// Claude Code and agy take four modes, Codex two, Pi none; agy's Bypass is skipping its approvals.
const MODES = {
  default: ['Default mode', 'Works as its approvals say', 'default mode'],
  acceptEdits: ['Accept edits', 'Makes edits without asking', 'accept edits'],
  plan: ['Plan mode', 'Plans without changing anything, then asks to go on', 'plan mode'],
  bypass: ['Bypass permissions', 'Runs every tool without asking', 'bypass'],
};
const HMODES = { claude: ['default', 'acceptEdits', 'plan', 'bypass'], agy: ['default', 'acceptEdits', 'plan', 'bypass'], codex: ['default', 'bypass'], pi: [] };
const EFFORTS = { claude: ['low', 'medium', 'high', 'xhigh', 'max'], agy: ['low', 'medium', 'high', 'xhigh'], pi: ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'], codex: [] };
S.modeDef = {};
// what each harness starts with when no effort is chosen
const EFFORT0 = { claude: 'high', agy: 'high', pi: 'medium' };
const EFFORT_SUB = { low: 'Quickest, for simple tasks', medium: 'Balances speed and depth', high: 'Thinks hard about complex tasks', xhigh: 'Thinks longer still', max: 'Thinks as long as it needs' };
const effortLabel = e => e === 'xhigh' ? 'Extra-high' : e[0].toUpperCase() + e.slice(1);
// agy keeps its approval setting as a flag on its process: skipping approvals is its Bypass
const modeOf = s => s.mode || (s.harness === 'agy' && !s.askAppr ? 'bypass' : 'default');
const modeWord = l => l.split(' ')[0];
// When a change takes over: Claude Code switches mid-turn, agy restarts after the turn to bypass or stop bypassing,
// and the others take it from their next turn.
const modeTakes = (s, to) => !busy(s) ? null : s.harness === 'claude' ? 'switching now' : s.harness === 'agy' && (to === 'bypass') !== (modeOf(s) === 'bypass') ? 'after this turn' : 'from the next turn';
function modePill(s) {
  if (!(HMODES[s.harness] || []).length) return '';
  const now = MODES[modeOf(s)][0], nx = s.nextMode && MODES[s.nextMode][0], tk = s.nextMode && modeTakes(s, s.nextMode);
  const tip = !nx ? `How the agent works${stepsModes(s) ? ' (⇧⇥)' : ''}` : `${nx} ${tk}; ${now.toLowerCase()} until then`;
  return `<button class="mpill ${modeOf(s) === 'bypass' && !nx ? 'byp' : ''}" data-act="modeMenu" title="${tip}">${nx ? `${modeWord(now)} → ${modeWord(nx)}` : now}${mi(MI.down, 10)}</button>${nx ? `<span class="mnext">${tk}</span>` : ''}`;
}
// the effort in force: the one chosen, else the one the agent starts with, when known
const effortNow = s => s.effort || EFFORT0[s.harness];
// the bars rise one per level, the first ones lit up to the effort in force; unlit while it is unknown,
// when the pill says "Default effort"
function effortPill(s) {
  const es = EFFORTS[s.harness] || []; if (!es.length) return '';
  const now = effortNow(s), lvl = now ? es.indexOf(now) + 1 : 0, step = Math.max(1, Math.round(5 / Math.max(1, es.length - 1)));
  const bars = `<span class="ebars">${es.map((_, i) => `<i class="${i < lvl ? 'on' : ''}" style="height:${10 - (es.length - 1 - i) * step}px"></i>`).join('')}</span>`;
  const label = now ? `${effortLabel(now)} effort` : 'Default effort';
  const tip = now ? 'How hard the agent thinks from its next turn' : `Whatever ${hname(s.harness)} is configured to use`;
  return `<button class="mpill" data-act="effortMenu" title="${tip}">${bars}${label}${mi(MI.down, 10)}</button>${s.nextEffort ? `<span class="mnext">→ ${effortLabel(s.nextEffort).toLowerCase()} effort from the next turn</span>` : ''}`;
}
const stepsModes = s => (HMODES[s.harness] || []).filter(m => m !== 'bypass').length >= 2;
function modeMenu(s) {
  const want = s.nextMode || modeOf(s), def = S.modeDef[s.harness] || 'default';
  const detail = m => [s.nextMode === m ? modeTakes(s, m) : s.nextMode && modeOf(s) === m ? 'in force' : '', def === m ? 'default' : ''].filter(Boolean).join(' · ');
  return '<div class="mh">Mode</div>' + HMODES[s.harness].map(m => `<button class="mrow tall ${want === m ? 'on' : ''}" data-mact="mode" data-v="${m}"><span class="t">${MODES[m][0]}<small>${MODES[m][1]}</small></span><span class="r">${detail(m)}${want === m ? mi(MI.check, 12) : ''}</span></button>`).join('')
    + (want !== def ? `<hr><button class="mrow" data-mact="modeDef" data-v="${want}"><span class="t">Use ${MODES[want][2]} for new ${hname(s.harness)} sessions</span></button>` : '');
}
function effortMenu(s) {
  const want = s.nextEffort || effortNow(s), def = EFFORT0[s.harness];
  return '<div class="mh">Reasoning effort</div>' + EFFORTS[s.harness].map(e => `<button class="mrow tall ${want === e ? 'on' : ''}" data-mact="effort" data-v="${e}"><span class="t">${effortLabel(e)}${EFFORT_SUB[e] ? `<small>${EFFORT_SUB[e]}</small>` : ''}</span><span class="r">${def === e ? 'default' : ''}${want === e ? mi(MI.check, 12) : ''}</span></button>`).join('');
}
function setMode(s, m) {
  if (busy(s) && s.harness !== 'claude') { s.nextMode = m === modeOf(s) ? null : m; return renderMain(true); }
  s.nextMode = null; s.mode = m; if (s.harness === 'agy') s.askAppr = m !== 'bypass';
  renderMain(true);
}
function setEffort(s, e) {
  if (busy(s)) { s.nextEffort = e === s.effort ? null : e; return renderMain(true); }
  s.effort = e; renderMain(true);
}
// at a turn's end, what waited for it takes over
function modesTurnEnd(s) {
  if (s.nextMode) { s.mode = s.nextMode; if (s.harness === 'agy') s.askAppr = s.mode !== 'bypass'; s.nextMode = null; }
  if (s.nextEffort) { s.effort = s.nextEffort; s.nextEffort = null; }
}
// ⇧⇥ in the composer steps to the next mode, past Bypass, which is only ever chosen from the menu
function stepMode(s) {
  const ms = HMODES[s.harness].filter(m => m !== 'bypass'), cur = s.nextMode || modeOf(s);
  setMode(s, ms[(ms.indexOf(cur) + 1) % ms.length]);
}
