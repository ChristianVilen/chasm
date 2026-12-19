// ---------- sidebar ----------
// A lead shares the invoice worktree with another agent and shells.
WORKTREES.push(
  { id: 'b-split-tests', project: 'billing', name: 'invoice-split-tests', diff: [28, 0] },
  { id: 'b-split-docs', project: 'billing', name: 'invoice-split-docs' },
);
SESSIONS.push(
  sess({ id: 'a8fc50b4', parent: '7f3a9c21', wt: 'b-split-tests', harness: 'pi', model: 'gpt-5.2', title: 'Cover uneven invoice splits', state: 'idle', done: true, ago: 2,
    msgs: [{ user: 'Add regression tests for uneven splits.' }, { md: 'Added cases for three and seven recipients. Both assert that the shares add up to the original total.' }] }),
  sess({ id: 'd2e896ba', parent: '7f3a9c21', wt: 'b-split-docs', harness: 'claude', model: 'sonnet', title: 'Document how the remainder is distributed', state: 'approval', ago: 1,
    msgs: [{ user: 'Document the rounding rule.' }, { ask: 'Where should the example go?', opts: [{ l: 'API reference', d: 'Next to the split endpoint.' }, { l: 'Billing guide', d: 'In the section on invoice totals.' }] }] }),
);
const svg = (cls, size, body) => `<svg class="${cls}" viewBox="0 0 10 10" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;
const chev = open => svg('cv' + (open ? ' o' : ''), 10, '<path d="M3.5 2 6.5 5 3.5 8"/>');
const PLUS = svg('plus', 10, '<path d="M5 1.5v7M1.5 5h7"/>');
const CHECKS = { pass: '<path d="M1.8 5.3 4 7.5 8.2 2.8"/>', fail: '<path d="M2.3 2.3l5.4 5.4M7.7 2.3 2.3 7.7"/>', pending: '<circle cx="5" cy="5" r="2.4" fill="currentColor" stroke="none"/>' };
function prBadge(w) {
  // a project whose PRs can't be looked up says so on its branches, faintly; it is a standing fact, not an alert
  if (!w.pr) return !w.main && projOf(w).prErr ? `<span class="pr unk" title="No PR status: ${esc(projOf(w).prErr)}">PR ?</span>` : '';
  return `<span class="pr ${w.pr.state} ${w.pr.state !== 'merged' && w.pr.checks === 'fail' ? 'bad' : ''}" data-pr="${esc(w.id)}" title="${esc(w.pr.state)} · checks ${esc(w.pr.checks)} · updated ${esc(w.pr.updatedAgo || '2m')} ago">#${w.pr.n}${w.pr.state === 'merged' ? '' : svg('ck-' + w.pr.checks, 9, CHECKS[w.pr.checks])}</span>`;
}
function hl(text) {
  if (!S.q) return esc(text);
  const i = text.toLowerCase().indexOf(S.q.toLowerCase());
  return i < 0 ? esc(text) : esc(text.slice(0, i)) + '<mark>' + esc(text.slice(i, i + S.q.length)) + '</mark>' + esc(text.slice(i + S.q.length));
}
// what an agent is waiting for, which decides its glyph
const sidebarQuestion = s => s.msgs.findLast(m => m.inline && !m.skipped && !m.answered);
function waitOf(s) {
  if (s.draft) return 'draft';
  if (s.setup) return s.setup.stop === 'failed' ? 'failed' : s.setup.stop ? 'interrupted' : 'setup';
  const m = lastMsg(s);
  if (m.approval) return 'approve';
  if ((!m.inline && (m.ask || m.form)) || sidebarQuestion(s)) return 'ask';
  const children = sidebarAgents(s);
  if (children.some(a => a.state === 'approval')) return 'approve';
  if (children.length && s.state === 'idle' && !s.end) return 'running';
  if (s.state !== 'idle') return s.state;
  // no agent process: an unexpected exit needs you only when it lost something (a turn, a command it left running, a
  // queued prompt); otherwise it reads as not running, in a dashed ring, with the reason on hover
  if (s.off && s.off.why === 'crash' && s.off.lost) return 'failed';
  if (s.off && !s.done && (!s.end || s.end === 'stopped')) return 'off';
  if ((s.queue || []).length && !s.end) return 'queued';
  return s.end || (s.bg ? 'bg' : s.done ? 'done' : 'idle');
}
// Configurable working indicator styles (7 styles), coloured with var(--working)
const WORKING_STYLES = ['spinner', 'pulse-bars', 'neural-matrix', 'quad-stepper', 'braille-trace', 'breathing-core', 'log-tail'];
function workingGlyph(extraClass = '', title = 'Working') {
  const style = WORKING_STYLES.includes(S.spinner) ? S.spinner : 'spinner';
  const cls = extraClass ? ' ' + extraClass : '';
  const t = esc(title);
  if (style === 'pulse-bars') return `<span class="wi wi-pulse-bars${cls}" title="${t}" aria-label="${t}"><i></i><i></i><i></i></span>`;
  if (style === 'neural-matrix') return `<span class="wi wi-neural-matrix${cls}" title="${t}" aria-label="${t}">${'<i></i>'.repeat(9)}</span>`;
  if (style === 'quad-stepper') return `<span class="wi wi-quad-stepper${cls}" title="${t}" aria-label="${t}"><i></i><i></i><i></i><i></i></span>`;
  if (style === 'braille-trace') return `<span class="wi wi-braille-trace${cls}" title="${t}" aria-label="${t}"></span>`;
  if (style === 'breathing-core') return `<span class="wi wi-breathing-core${cls}" title="${t}" aria-label="${t}"><i class="ring"></i><i class="core"></i></span>`;
  if (style === 'log-tail') return `<span class="wi wi-log-tail${cls}" title="${t}" aria-label="${t}"><i></i><i></i><i></i></span>`;
  return `<svg class="sg g-run wi-spinner${cls}" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><title>${t}</title><circle cx="8" cy="8" r="6" stroke-opacity=".38"/><path d="M8 2a6 6 0 1 1-6 6"/></svg>`;
}
// status glyphs: one family on a 16px grid at 14px, a 6px ring with a 1.5 stroke; states that need you get a soft fill
const RING = '<circle cx="8" cy="8" r="6"/>';
const sg = (k, tip, d) => `<svg class="sg g-${k}" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><title>${esc(tip)}</title>${d}</svg>`;
const SOFT = 'fill="currentColor" fill-opacity=".16"';
const GLYPH = {
  idle: () => sg('idle', 'Idle', RING),
  off: s => sg(s && s.off && s.off.why === 'crash' ? 'off bad' : 'off', s && s.off && s.off.why === 'crash' ? 'Exited · ' + (s.off.sig || 'crashed') : 'Not running', '<circle cx="8" cy="8" r="6" stroke-dasharray="2.1 2.6"/>'),
  running: () => workingGlyph('', 'Working'),
  queued: () => workingGlyph('soft', 'Prompt queued'),
  setup: () => workingGlyph('', 'Setting up the worktree'),
  interrupted: () => sg('interrupted', 'Setup interrupted', RING + '<rect x="6" y="6" width="4" height="4" rx=".8" fill="currentColor" stroke="none"/>'),
  done: () => sg('done', 'Done', RING + '<path d="M5.5 8.2 7.2 9.9 10.6 6.3"/>'),
  draft: () => sg('draft', 'Unsent draft', '<circle cx="8" cy="8" r="6" stroke-dasharray="2.1 2.6"/>'),
  bg: s => sg('bg', `Idle · ${s.bg.cmd} still running`, RING + '<circle cx="8" cy="8" r="2" fill="currentColor" stroke="none"/>'),
  stopped: () => sg('stopped', 'Stopped', RING + '<rect x="6" y="6" width="4" height="4" rx=".8" fill="currentColor" stroke="none"/>'),
  failed: s => sg('failed', s && s.off ? 'The agent\'s process exited unexpectedly' : s && s.setup ? 'Worktree setup failed' : 'The last turn failed', `<circle cx="8" cy="8" r="6" ${SOFT}/><path d="M6 6l4 4M10 6l-4 4"/>`),
  limited: s => sg('limited', s.reset ? `Usage limit · resets at ${s.reset}` : 'Usage limit', `<circle cx="8" cy="8" r="6" ${SOFT}/><path d="M8 8.6 10.6 5.6"/><circle cx="8" cy="8.6" r=".9" fill="currentColor" stroke="none"/><path d="M4.6 10.4h.01M11.4 10.4h.01"/>`),
  approve: () => sg('appr', 'Waiting for approval', `<path d="M8 1.6 13.4 3.5v4.2c0 3.1-2.2 5.5-5.4 6.7-3.2-1.2-5.4-3.6-5.4-6.7V3.5z" ${SOFT}/><path d="M5.7 8 7.4 9.7 10.5 6.4"/>`),
  ask: () => sg('ask', 'Waiting for your answer', `<circle cx="8" cy="8" r="6" ${SOFT}/><path d="M6.3 6.4a1.75 1.75 0 1 1 2.4 1.6c-.45.2-.7.55-.7 1v.3"/><circle cx="8" cy="11.1" r=".55" fill="currentColor" stroke="none"/>`),
};
function statusIcon(s) {
  const k = waitOf(s);
  return GLYPH[k] ? GLYPH[k](s) : `<span class="st ${s.state}" title="${s.state}"></span>`;
}
const lastTurnSecs = s => ([...s.msgs].reverse().find(m => m.user !== undefined) || {}).secs;
// when an agent began waiting on you; sample sessions only know it to the minute
const waitSince = s => s.waitT0 || Date.now() - s.ago * 60e3;
// a line's times in words, for hovers with room for exact times: "working 4m 12s", "waiting 3m · worked 2m 14s"
function timeWords(s) {
  if (busy(s) && s.t0) return 'working ' + fmtDur((Date.now() - s.t0) / 1000);
  if (s.state === 'approval') { const m = Math.floor((Date.now() - waitSince(s)) / 60e3); return (m < 1 ? 'waiting since just now' : `waiting ${fmtAgo(m)}`) + (s.work != null ? ` · worked ${fmtDur(s.work / 1000)}` : ''); }
  return '';
}
// The time slot at a line's end. Working, it is the turn's clock in the run colour. Waiting on you, the clock pauses
// and the slot says how long it has waited, in the colour of the glyph beside it. Otherwise it is how long ago the agent
// last did anything, faint; the hover says how long the last turn worked.
function slotTime(s) {
  if (s.setup || s.draft) return '';
  const k = waitOf(s);
  if (busy(s)) return `<span class="time r" title="How long this turn has worked">${turnTime(s)}</span>`;
  if ((k === 'approve' || k === 'ask') && s.state === 'approval') {
    const at = waitSince(s), did = s.work != null ? ` · worked ${fmtDur(s.work / 1000)} before that` : '';
    return `<span class="time ${k === 'ask' ? 'a' : 'w'}" data-ago="${at}" title="${k === 'ask' ? 'Waiting for your answer' : 'Waiting for approval'}${did}">${fmtAgo(Math.floor((Date.now() - at) / 60e3))}</span>`;
  }
  const secs = lastTurnSecs(s), tip = secs ? ` title="Its last turn worked for ${fmtDur(secs)}"` : '';
  return s.endAt ? `<span class="time" data-ago="${s.endAt}"${tip}>${fmtAgo(Math.floor((Date.now() - s.endAt) / 60e3))}</span>` : `<span class="time"${tip}>${fmtAgo(s.ago)}</span>`;
}
// The attention ladder, used everywhere: needs you (approval, question, failed turn, usage limit), then finished and
// unread, then nothing. Rows, tabs, folded projects, the rail, the profile switcher and notifications all use it.
const needsYou = s => ['approve', 'ask', 'failed', 'limited', 'interrupted'].includes(waitOf(s));
const attnRank = s => needsYou(s) ? 0 : waitOf(s) === 'done' ? 1 : 2;
// composer text left in a session, shown even when selected
const hasDraft = s => !!(S.drafts[s.id] || '').trim();
// every live agent rendered gets the next ⌥-number, in sidebar order
const regId = id => { S.winIds.push(id); return S.winIds.length; };
const reg = s => s.draft ? 99 : regId(s.id);
const wn = s => { const n = reg(s); return n < 10 ? `<span class="wn" title="⌥${n}">${n}</span>` : '<span class="wn none"></span>'; };
const sttOf = s => s.draft ? 'draft' : s.state === 'idle' && s.done ? 'done' : s.state;
const isSel = s => S.sel[S.profile] === s.id ? 'sel' : '';
// Agent marks: Claude's logo and Antigravity's arch (lobe-icons, MIT) in their own colours, Pi's block glyph (pi.dev
// favicon) in the text colour.
const HICON = {
  claude: `<svg class="hb claude" viewBox="0 0 24 24" width="14" height="14"><path fill="#D97757" d="M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z"/></svg>`,
  pi: '<svg class="hb pi" viewBox="165.29 165.29 469.43 469.43" width="12" height="12"><path fill="currentColor" fill-rule="evenodd" d="M165.29 165.29 H517.36 V400 H400 V517.36 H282.65 V634.72 H165.29 Z M282.65 282.65 V400 H400 V282.65 Z"/><path fill="currentColor" d="M517.36 400 H634.72 V634.72 H517.36 Z"/></svg>',
};
HICON.agy = '<svg class="hb agy" viewBox="0 0 24 24" width="13" height="13"><use href="#agy-mark"/></svg>';
HICON.codex = '<svg class="hb codex" width="13" height="13" viewBox="0 0 16 16"><path fill="currentColor" fill-rule="evenodd" d="M8 0.5 14.5 4.25V11.75L8 15.5 1.5 11.75V4.25Z M4.3 5.4 5.4 4.6 8.6 8 5.4 11.4 4.3 10.6 6.8 8Z M8.8 10.2H12V11.6H8.8Z"/></svg>';
const HARN = ['claude', 'pi', 'agy', 'codex'];
function offeredHarnesses(include) {
  const base = Array.isArray(S.agentsOrder) && S.agentsOrder.length
    ? S.agentsOrder.filter(h => HARN.includes(h))
    : [...HARN];
  const list = base.length ? base : [...HARN];
  if (include && HARN.includes(include) && !list.includes(include)) list.push(include);
  return list;
}
const hname = h => ({ claude: 'Claude Code', codex: 'Codex', pi: 'Pi', agy: 'Antigravity' })[h];
// the short name a transcript uses for the agent's turns
const hshort = h => ({ claude: 'Claude', codex: 'Codex', pi: 'Pi', agy: 'Antigravity' })[h];
// a new session starts on its harness's default model
const DEFMODEL = { claude: 'opus', codex: 'gpt-6-astra', pi: 'gpt-5.2', agy: 'gemini-4-neon-high' };
// What a harness lets chasm do. Only Claude Code splits context usage; Pi does not expose subagent transcripts.
const CAPS = {
  claude: { always: true, denyMsg: true, subItems: true, ctxSplit: true, models: true },
  codex: { always: false, denyMsg: false, subItems: true, ctxSplit: false, models: true },
  pi: { always: true, denyMsg: true, subItems: false, ctxSplit: false, models: true },
  agy: { always: false, denyMsg: false, subItems: true, ctxSplit: false, models: true },
};
const caps = s => CAPS[s.harness];
// [id the agent takes, name shown, description]. Names drop the vendor and keep the version, as the agents' own
// pickers do; Claude's descriptions are Claude Code's.
const MODELS = {
  codex: [['gpt-6.2-sol', 'GPT-6.2-Sol', 'Fast, everyday work'], ['gpt-6.2-astra', 'GPT-6.2-Astra', 'Complex coding and professional work'], ['gpt-6-astra', 'GPT-6-Astra', 'Previous generation']],
  claude: [['fable', 'Fable 5.2', 'For the hardest, longest tasks'], ['opus', 'Opus 5.5', 'Best for everyday, complex tasks'], ['sonnet', 'Sonnet 5.5', 'Efficient for routine tasks'], ['haiku', 'Haiku 5.5', 'Fastest for quick answers']],
  pi: [['gpt-5.2', 'GPT-5.2', 'General purpose'], ['gpt-5.2-codex', 'GPT-5.2 Codex', 'Tuned for coding'], ['gpt-5.2-mini', 'GPT-5.2 Mini', 'Fastest']],
  agy: [['gemini-4-neon-high', 'Gemini 4 Neon High', ''], ['gemini-4-neon-low', 'Gemini 4 Neon Low', '']],
};
const mname = (h, id) => ((MODELS[h] || []).find(m => m[0] === id) || [id, id])[1];
const hb = s => HICON[s.harness].replace('<svg ', `<svg data-tip="${hname(s.harness)}" `).replace('>', `><title>${hname(s.harness)}</title>`);
// Use the changes panel's patches when present. Other fixtures carry only totals.
function diffStat(w, extra = 0) {
  const files = CHG_FILES[w.id], scope = CHG_SCOPE[w.id];
  const sum = list => list.map(chgStat).reduce(([a, d], [x, y]) => [a + x, d + y], [0, 0]);
  const branch = files ? sum(files) : w.diff;
  const local = scope ? sum(files.filter(f => scope.uncommitted.includes(f.p))) : branch;
  const room = document.querySelector('.side').clientWidth - extra - 48 - (w.pr ? 48 : 0) - 6.9 * Math.min(w.name.length, 12);
  const width = ([a, d]) => 6.9 * `+${a} −${d}`.length;
  const stat = ([a, d], key, tip, mark = false) => `<span class="dstat ${key}" data-stat="${key}" title="${tip} (+${a} −${d})">${mark ? '●' : `<span class="a">+${a}</span><span class="d">−${d}</span>`}</span>`;
  let html = '';
  if (local?.some(Boolean) && room >= 9) html = stat(local, 'uncommitted', 'Uncommitted changes', width(local) > room);
  if (!w.main && branch?.some(Boolean) && String(local) !== String(branch) && width(branch) + (html ? width(local) + 6 : 0) <= room)
    html += stat(branch, 'branch', 'Branch changes');
  return html;
}

function sidebarAgents(s) {
  return nativeAgents(s).filter(nativeLive);
}
function nativeRows(s) {
  const rows = sidebarAgents(s).map(a => {
    const approval = a.state === 'approval', title = a.title?.trim() || a.model;
    const end = approval ? 'approve' : a.t0 ? turnTime(a) : '';
    const open = caps(s).subItems ? `data-native-open="${esc(a.id)}" data-native-session="${s.id}"` : '';
    return `<button class="native-row" ${open} title="${esc([title, a.model !== title && a.model].filter(Boolean).join(', '))}">
      ${nativeGlyph(a)}<span>${esc(title)}</span><span class="time ${approval ? 'w' : ''}">${end}</span>
    </button>`;
  });
  return rows.length ? `<div class="native-rows">${rows.join('')}</div>` : '';
}

// Only a linked checkout with one agent and no separate shell line can
// give up its card. A candidate's own children stay at the top level.
function workerGroups(cards, sessions) {
  const linked = cards.filter(w => !w.main);
  const agents = sessions.filter(s => linked.includes(wtOf(s)));
  const candidates = agents.filter(s => {
    if (S.outsideProcesses && STRAY.some(p => p.wt === s.wt)) return false;
    if (!agents.some(l => l.id === s.parent && l.wt !== s.wt)) return false;
    if (agents.some(other => other !== s && other.wt === s.wt)) return false;
    return fitChat(wtOf(s)).list.every(L => chatLeaves(L.root).length);
  });
  const workers = candidates.filter(s => !candidates.some(l => l.id === s.parent));
  const groups = new Map();
  for (const s of workers) {
    if (!groups.has(s.parent)) groups.set(s.parent, []);
    groups.get(s.parent).push(s);
  }
  return { groups, cards: cards.filter(w => !workers.some(s => s.wt === w.id)) };
}

// Remember a deliberately hidden selection until the user navigates away.
const foldedWorkers = new Map();
function workersFolded(lead, rows) {
  if (rows.some(isSel) && foldedWorkers.get(lead) !== S.sel[S.profile]) foldedWorkers.delete(lead);
  else if (foldedWorkers.has(lead) && !rows.some(isSel)) foldedWorkers.set(lead, null);
  return foldedWorkers.has(lead);
}
function workerBadge(lead, rows) {
  if (!workersFolded(lead, rows)) return '';
  const waiting = rows.filter(needsYou).sort((a, b) => waitSince(a) - waitSince(b));
  const first = waiting[0], n = waiting.length;
  const count = waiting.every(s => waitOf(s) === 'ask') ? 'waiting' : n === 1 ? 'needs you' : 'need you';
  const label = first ? `${statusIcon(first)}${n} ${count}` : `${rows.length} worker${rows.length === 1 ? '' : 's'}`;
  return `<button class="worker-badge ${first ? waitOf(first) : ''}" data-workers="${lead}" data-target="${first?.id || ''}" title="${first ? 'Go to ' + esc(first.title) : 'Show workers'}">${label}</button>`;
}
function leadLine(s, line, rows, multiple) {
  if (!rows) return line;
  const folded = workersFolded(s.id, rows), hides = folded && rows.some(isSel);
  if (hides) S.rowOn = s.id;
  const toggle = `<button class="worker-toggle ${hides ? 'hides' : ''}" data-workers="${s.id}" aria-expanded="${!folded}" title="${folded ? 'Show' : 'Fold'} workers">${chev(!folded)}</button>`;
  return `<div class="lead-line">${toggle}${line}${multiple ? workerBadge(s.id, rows) : ''}</div>${folded ? '' : workerRows(rows)}`;
}
function workerRows(rows) {
  const names = rows.map(wtName);
  let common = 0;
  while (common < names[0].length && names.every(n => n[common] === names[0][common])) common++;
  const base = names[0].slice(0, common).search(/[^-_/.]*$/);
  const cuts = names.map(name => {
    const cut = /[-_/.]/.test(name[common]) ? common + 1 : base;
    return cut < name.length ? cut : 0;
  });
  const shared = cuts.filter(Boolean).length >= 2;
  return '<div class="worker-rows">' + rows.map((s, i) => {
    const w = wtOf(s), name = names[i], cut = shared ? cuts[i] : 0, n = reg(s);
    if (isSel(s)) S.rowOn = s.id;
    const end = wtTag(w) || diffStat(w, 48) || (waitOf(s) === 'ask' ? `<span class="time a">${busy(s) ? 'Question' : 'Waiting'}</span>` : slotTime(s));
    return `<div class="guided"><div class="fa ln worker ${isSel(s)} ${waitOf(s)}" data-sel="${s.id}">
      <div class="l1"><span class="gn">${n < 10 ? n : ''}</span><span class="tic">${statusIcon(s)}</span><span class="tic">${mi(MI.branch, 13)}</span>
      <span class="worker-name">${cut ? `<span>${esc(name.slice(0, cut))}</span>` : ''}<span>${esc(name.slice(cut))}</span></span>${end}</div>${nativeRows(s)}
    </div></div>`;
  }).join('') + '</div>';
}
