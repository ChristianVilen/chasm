// ---------- sidebar ----------
const svg = (cls, size, body) => `<svg class="${cls}" viewBox="0 0 10 10" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;
const chev = open => svg('cv' + (open ? ' o' : ''), 10, '<path d="M3.5 2 6.5 5 3.5 8"/>');
const PLUS = svg('plus', 10, '<path d="M5 1.5v7M1.5 5h7"/>');
const CHECKS = { pass: '<path d="M1.8 5.3 4 7.5 8.2 2.8"/>', fail: '<path d="M2.3 2.3l5.4 5.4M7.7 2.3 2.3 7.7"/>', pending: '<circle cx="5" cy="5" r="2.4" fill="currentColor" stroke="none"/>' };
function prBadge(w) {
  // a project whose PRs can't be looked up says so on its branches, faintly; it is a standing fact, not an alert
  if (!w.pr) return !w.main && projOf(w).prErr ? `<span class="pr unk" title="No PR status: ${esc(projOf(w).prErr)}">PR ?</span>` : '';
  return `<span class="pr ${w.pr.state} ${w.pr.state !== 'merged' && w.pr.checks === 'fail' ? 'bad' : ''}" title="${w.pr.state} · checks ${w.pr.checks} · cached 2m ago">#${w.pr.n}${w.pr.state === 'merged' ? '' : svg('ck-' + w.pr.checks, 9, CHECKS[w.pr.checks])}</span>`;
}
function hl(text) {
  if (!S.q) return esc(text);
  const i = text.toLowerCase().indexOf(S.q.toLowerCase());
  return i < 0 ? esc(text) : esc(text.slice(0, i)) + '<mark>' + esc(text.slice(i, i + S.q.length)) + '</mark>' + esc(text.slice(i + S.q.length));
}
// what an agent is waiting for, which decides its glyph
function waitOf(s) {
  if (s.draft) return 'draft';
  if (s.setup) return 'setup';
  const m = lastMsg(s);
  if (m.approval) return 'approve';
  if (m.ask || m.form) return 'ask';
  if (s.state !== 'idle') return s.state;
  // no agent process: an unexpected exit needs you only when it lost something (a turn, a command it left running, a
  // queued prompt); otherwise it reads as not running, in a dashed ring, with the reason on hover
  if (s.off && s.off.why === 'crash' && s.off.lost) return 'failed';
  if (s.off && !s.done && (!s.end || s.end === 'stopped')) return 'off';
  return s.end || (s.bg ? 'bg' : s.done ? 'done' : 'idle');
}
// status glyphs: one family on a 16px grid at 14px, a 6px ring with a 1.5 stroke; states that need you get a soft fill
const RING = '<circle cx="8" cy="8" r="6"/>';
const sg = (k, tip, d) => `<svg class="sg g-${k}" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><title>${esc(tip)}</title>${d}</svg>`;
const SOFT = 'fill="currentColor" fill-opacity=".16"';
const GLYPH = {
  idle: () => sg('idle', 'Idle', RING),
  off: s => sg(s && s.off && s.off.why === 'crash' ? 'off bad' : 'off', s && s.off && s.off.why === 'crash' ? 'Exited · ' + (s.off.sig || 'crashed') : 'Not running', '<circle cx="8" cy="8" r="6" stroke-dasharray="2.1 2.6"/>'),
  running: () => sg('run', 'Working', '<circle cx="8" cy="8" r="6" stroke-opacity=".38"/><path d="M8 2a6 6 0 1 1-6 6"/>'),
  setup: () => sg('run', 'Setting up the worktree', '<circle cx="8" cy="8" r="6" stroke-opacity=".38"/><path d="M8 2a6 6 0 1 1-6 6"/>'),
  done: () => sg('done', 'Done', RING + '<path d="M5.5 8.2 7.2 9.9 10.6 6.3"/>'),
  draft: () => sg('draft', 'Unsent draft', '<circle cx="8" cy="8" r="6" stroke-dasharray="2.1 2.6"/>'),
  bg: s => sg('bg', `Idle · ${s.bg.cmd} still running`, RING + '<circle cx="8" cy="8" r="2" fill="currentColor" stroke="none"/>'),
  stopped: () => sg('stopped', 'Stopped', RING + '<rect x="6" y="6" width="4" height="4" rx=".8" fill="currentColor" stroke="none"/>'),
  failed: s => sg('failed', s && s.off ? 'The agent\'s process exited unexpectedly' : 'The last turn failed', `<circle cx="8" cy="8" r="6" ${SOFT}/><path d="M6 6l4 4M10 6l-4 4"/>`),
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
const needsYou = s => ['approve', 'ask', 'failed', 'limited'].includes(waitOf(s));
const attnRank = s => needsYou(s) ? 0 : waitOf(s) === 'done' ? 1 : 2;
// composer text left in a session you switched away from
const hasDraft = s => s.id !== S.sel[S.profile] && !!(S.drafts[s.id] || '').trim();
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
const HARN = ['claude', 'pi', 'agy'];
const hname = h => ({ claude: 'Claude Code', pi: 'Pi', agy: 'Antigravity' })[h];
// the short name a transcript uses for the agent's turns
const hshort = h => ({ claude: 'Claude', pi: 'Pi', agy: 'Antigravity' })[h];
// a new session starts on its harness's default model; agy has no model picker, so its default is the only one
const DEFMODEL = { claude: 'opus', pi: 'gpt-5.2', agy: 'gemini-4-neon-high' };
// What a harness lets chasm do. agy has no "always allow", takes no reason with a denial, can't stop a subagent, doesn't
// show subagent transcripts and reports context as one number.
const CAPS = { claude: { always: true, denyMsg: true, subItems: true, ctxSplit: true, models: true }, pi: { always: true, denyMsg: true, subItems: true, ctxSplit: true, models: true }, agy: { always: false, denyMsg: false, subItems: false, ctxSplit: false, models: false } };
const caps = s => CAPS[s.harness];
// [id the agent takes, name shown, description]. Names drop the vendor and keep the version, as the agents' own
// pickers do; Claude's descriptions are Claude Code's.
const MODELS = {
  claude: [['fable', 'Fable 5.2', 'For the hardest, longest tasks'], ['opus', 'Opus 5.5', 'Best for everyday, complex tasks'], ['sonnet', 'Sonnet 5.5', 'Efficient for routine tasks'], ['haiku', 'Haiku 5.5', 'Fastest for quick answers']],
  pi: [['gpt-5.2', 'GPT-5.2', 'General purpose'], ['gpt-5.2-codex', 'GPT-5.2 Codex', 'Tuned for coding'], ['gpt-5.2-mini', 'GPT-5.2 Mini', 'Fastest']],
  agy: [['gemini-4-neon-high', 'Gemini 4 Neon High', '']],
};
const mname = (h, id) => ((MODELS[h] || []).find(m => m[0] === id) || [id, id])[1];
const hb = s => HICON[s.harness].replace('<svg ', `<svg data-tip="${hname(s.harness)}" `).replace('>', `><title>${hname(s.harness)}</title>`);
const diffStat = w => w.diff && (w.diff[0] || w.diff[1]) ? `<span class="dstat" title="Show changes (⌃F d)"><span class="a">+${w.diff[0]}</span><span class="d">−${w.diff[1]}</span></span>` : '';
