// ---------- sidebar ----------
// A lead shares the invoice worktree with another agent (same-worktree worker), linked-worktree workers, and shells.
WORKTREES.push(
  { id: 'b-split-tests', project: 'billing', name: 'invoice-split-tests', diff: [28, 0] },
  { id: 'b-split-docs', project: 'billing', name: 'invoice-split-docs' },
);
SESSIONS.push(
  sess({ id: 'a8fc50b4', parent: '7f3a9c21', wt: 'b-split-tests', harness: 'pi', model: 'gpt-5.2', title: 'Cover uneven invoice splits', state: 'idle', done: true, ago: 2,
    msgs: [{ user: 'Add regression tests for uneven splits.' }, { md: 'Added cases for three and seven recipients. Both assert that the shares add up to the original total.' }] }),
  sess({ id: 'd2e896ba', parent: '7f3a9c21', wt: 'b-split-docs', harness: 'claude', model: 'sonnet', title: 'Document how the remainder is distributed', state: 'approval', ago: 1,
    msgs: [{ user: 'Document the rounding rule.' }, { ask: 'Where should the example go?', opts: [{ l: 'API reference', d: 'Next to the split endpoint.' }, { l: 'Billing guide', d: 'In the section on invoice totals.' }] }] }),
  sess({ id: 'e4b1209c', parent: '7f3a9c21', wt: 'b-round', harness: 'codex', model: 'gpt-6.2-sol', title: 'Verify snapshot diffs in parallel', state: 'running', ago: 0,
    msgs: [{ user: 'Run invoice snapshot diffs against the updated allocator.' }, { md: 'Running snapshot comparisons across 3-way and tax fixtures.' }] }),
);
const svg = (cls, size, body) => `<svg class="${cls}" viewBox="0 0 10 10" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${body}</svg>`;
const chev = (open, key = '') => `<svg class="cv${open ? ' o' : ''}"${key ? ` data-chev-key="${esc(key)}" data-chev-open="${open ? '1' : '0'}"` : ''} viewBox="0 0 10 10" width="10" height="10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 2 6.5 5 3.5 8"/></svg>`;
const PLUS = svg('plus', 10, '<path d="M5 1.5v7M1.5 5h7"/>');
const CHECKS = { pass: '<path d="M1.8 5.3 4 7.5 8.2 2.8"/>', fail: '<path d="M2.3 2.3l5.4 5.4M7.7 2.3 2.3 7.7"/>', pending: '<circle cx="5" cy="5" r="2.4" fill="currentColor" stroke="none"/>' };
const IC_BELL_OFF = '<path d="M5.5 3.2A4 4 0 0 1 12 6.5v3.2M4 6.5V11l-1 1h8.5M6.5 14h3M2 2l12 12"/>';
const IC_ISSUE = '<circle cx="8" cy="8" r="5.5"/><circle cx="8" cy="8" r="1.4" fill="currentColor" stroke="none"/>';
const IC_ARROW_DOWN = '<path d="M8 3v10M4.5 9.5 8 13l3.5-3.5"/>';
const IC_PLAY = '<path d="M5 3.5 12.5 8 5 12.5z" fill="currentColor" stroke="none"/>';
const IC_AUTO = '<path d="M8 1.8v2.2M8 12v2.2M3.6 3.6l1.5 1.5M10.9 10.9l1.5 1.5M1.8 8H4M12 8h2.2M3.6 12.4l1.5-1.5M10.9 5.1l1.5-1.5"/><circle cx="8" cy="8" r="2.4"/>';
const IC_HOME = '<path d="M2.5 7.5 8 3l5.5 4.5v5a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1z"/><path d="M6.2 13.5V9.5h3.6v4"/>';
const IC_DEVICE = '<rect x="2" y="3" width="12" height="8" rx="1.2"/><path d="M5.5 13.5h5M8 11v2.5"/>';

// Project icons (project_icon.rs): crisp SVG emblems for demo projects, deterministic 8-hue letter tile otherwise
const PROJ_HUES = ['#e5597b', '#e0783a', '#c99a1e', '#4fa85a', '#2ba79b', '#4a8fe0', '#7d7bea', '#b668d8'];
const PROJ_SVGS = {
  'svg-billing': '<svg viewBox="0 0 18 18" width="18" height="18"><rect width="18" height="18" rx="4" fill="#2b4c7e"/><path d="M5.5 5.2h5.2a2.1 2.1 0 0 1 0 4.2H5.5zm0 4.2h5.8a2.1 2.1 0 0 1 0 4.2H5.5z" fill="none" stroke="#9ec5ff" stroke-width="1.5" stroke-linejoin="round"/></svg>',
  'svg-console': '<svg viewBox="0 0 18 18" width="18" height="18"><rect width="18" height="18" rx="4" fill="#244f4c"/><path d="M4.5 12.5 7.5 9l2.4 2.2 3.6-5.2" fill="none" stroke="#6ee7d2" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  'svg-workmux': '<svg viewBox="0 0 18 18" width="18" height="18"><rect width="18" height="18" rx="4" fill="#463366"/><path d="M4.5 5.2h9v7.6h-9zM9 5.2v7.6M9 9h4.5" fill="none" stroke="#cbb2ff" stroke-width="1.4" stroke-linejoin="round"/></svg>',
};
function projectHue(name) {
  let hash = 0x811c9dc5;
  for (let i = 0; i < name.length; i++) {
    hash ^= name.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return PROJ_HUES[((hash ^ (hash >>> 16)) >>> 0) % PROJ_HUES.length];
}
function projectIconHtml(p, inactive) {
  if (!S.projectIcons) return '';
  const cls = `picon${inactive ? ' dim' : ''}`;
  if (p.emoji) return `<span class="${cls} emoji">${esc(p.emoji)}</span>`;
  if (p.icon && PROJ_SVGS[p.icon]) return `<span class="${cls} img">${PROJ_SVGS[p.icon]}</span>`;
  if (p.home) return `<span class="${cls} home">${mi(IC_HOME, 15)}</span>`;
  const ch = (projLabel(p).match(/[a-zA-Z0-9]/) || ['?'])[0].toUpperCase();
  const hue = projectHue(projLabel(p));
  return `<span class="${cls} letter" style="--phue:${hue}">${esc(ch)}</span>`;
}
function githubCountsHtml(p) {
  const g = p.github;
  if (!g) return '';
  const hasNew = (g.newIssues || 0) + (g.newPrs || 0) > 0;
  const hasOpen = (g.openIssues || 0) + (g.openPrs || 0) > 0;
  if (!hasNew && !hasOpen) return '';
  const isNew = hasNew;
  const issues = isNew ? g.newIssues : g.openIssues;
  const prs = isNew ? g.newPrs : g.openPrs;
  const fmt = n => isNew && n >= 50 ? '50+' : String(n);
  const parts = [];
  if (issues > 0) parts.push(`<span class="gh-p">${mi(IC_ISSUE, 12)}${fmt(issues)}</span>`);
  if (prs > 0) parts.push(`<span class="gh-p">${mi(MI.pr, 12)}${fmt(prs)}</span>`);
  const kind = isNew ? 'new' : 'open';
  const tip = [issues > 0 ? `${fmt(issues)} ${kind} issue${issues === 1 ? '' : 's'}` : '', prs > 0 ? `${fmt(prs)} ${kind} pull request${prs === 1 ? '' : 's'}` : ''].filter(Boolean).join(', ');
  const openCls = S.githubOpen === p.id ? ' open' : '';
  return `<button class="gh-counts ${isNew ? 'gh-new' : 'gh-open'}${openCls}" data-gh-proj="${esc(p.id)}" title="${esc(tip)}">${parts.join('')}</button>`;
}
function armedMark(s) {
  const hb = Array.isArray(s.hbeats) ? s.hbeats : [];
  const ciWt = WORKTREES.find(w => w.pr && w.pr.watch && w.pr.watch.sid === s.id && w.pr.watch.status === 'watching');
  if (!hb.length && !ciWt && !s.armed) return '';
  const lines = [];
  if (hb.length === 1) {
    const h = hb[0];
    lines.push(h.once ? `Wakes at ${tHM(h.next)}` : `Wake-up ${hbCad(h)}, next at ${tHM(h.next)}`);
  } else if (hb.length > 1) {
    const nx = [...hb].sort((a, b) => a.next - b.next)[0];
    lines.push(`${hb.length} wake-ups, next at ${tHM(nx.next)}`);
  }
  if (ciWt) lines.push(`Watching CI (#${ciWt.pr.n})`);
  if (s.armed && typeof s.armed === 'string') lines.push(s.armed);
  return `<span class="armed-mark" title="${esc(lines.join('\n'))}">${mi(MI.clock, 11)}</span>`;
}
function canArchive(s) {
  if (!s || s.draft || busy(s) || s.setup) return false;
  return !needsYou(s) || waitOf(s) === 'done';
}
function behindTag(w) {
  if (!w.upstream || !w.upstream.behind || S.offline) return '';
  const b = w.upstream.behind, a = w.upstream.ahead || 0;
  const tip = a ? `Update ${w.name} from ${w.upstream.name}: ${b} behind, ${a} of your own` : `Update ${w.name}: ${b} commit${b === 1 ? '' : 's'} behind ${w.upstream.name}`;
  return `<button class="wt-behind" data-update-main="${esc(w.id)}" title="${esc(tip)}">${mi(IC_ARROW_DOWN, 12)}<span>${b} behind</span></button>`;
}
function landedTag(w) {
  if (!w.landedMerges || !w.landedMerges.merges || !w.landedMerges.merges.length) return '';
  const n = w.landedMerges.merges.length;
  return `<span class="wt-landed" data-landed="${esc(w.id)}" title="${n} merged into ${esc(w.landedMerges.into || w.name)}">${mi(MI.cdone, 12)}<span>${n} merged</span></span>`;
}
function issueBadge(w) {
  if (!w.issue || w.pr) return '';
  return `<span class="wissue" title="Issue #${w.issue}">#${w.issue}</span>`;
}
function deviceMark(w) {
  if (!w.device) return '';
  return `<span class="wdev" title="Running on ${esc(w.device)}">${mi(IC_DEVICE, 11)}</span>`;
}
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
HICON.opencode = '<svg class="hb opencode" width="13" height="13" viewBox="0 0 16 16"><path fill="currentColor" fill-rule="evenodd" d="M3 2.5h10v11H3zM5.5 5v6h5V5z"/><rect x="6.8" y="6.3" width="2.4" height="3.4" fill="currentColor" fill-opacity=".45"/></svg>';
const HARN = ['claude', 'pi', 'agy', 'codex', 'opencode'];
function offeredHarnesses(include) {
  const base = Array.isArray(S.agentsOrder) && S.agentsOrder.length
    ? S.agentsOrder.filter(h => HARN.includes(h))
    : [...HARN];
  const list = base.length ? base : [...HARN];
  if (include && HARN.includes(include) && !list.includes(include)) list.push(include);
  return list;
}
const hname = h => ({ claude: 'Claude Code', codex: 'Codex', pi: 'Pi', agy: 'Antigravity', opencode: 'OpenCode' })[h] || h;
// the short name a transcript uses for the agent's turns
const hshort = h => ({ claude: 'Claude', codex: 'Codex', pi: 'Pi', agy: 'Antigravity', opencode: 'OpenCode' })[h] || h;
// a new session starts on its harness's default model
const DEFMODEL = { claude: 'opus', codex: 'gpt-6-astra', pi: 'gpt-5.2', agy: 'gemini-4-neon-high', opencode: 'claude-sonnet-4' };
// What a harness lets chasm do. Only Claude Code splits context usage; Pi does not expose subagent transcripts.
const CAPS = {
  claude: { always: true, denyMsg: true, subItems: true, ctxSplit: true, models: true },
  codex: { always: false, denyMsg: false, subItems: true, ctxSplit: false, models: true },
  pi: { always: true, denyMsg: true, subItems: false, ctxSplit: false, models: true },
  agy: { always: false, denyMsg: false, subItems: true, ctxSplit: false, models: true },
  opencode: { always: true, denyMsg: true, subItems: true, ctxSplit: false, models: true },
};
const caps = s => CAPS[s.harness] || CAPS.claude;
// [id the agent takes, name shown, description]. Names drop the vendor and keep the version, as the agents' own
// pickers do; Claude's descriptions are Claude Code's.
const MODELS = {
  codex: [['gpt-6.2-sol', 'GPT-6.2-Sol', 'Fast, everyday work'], ['gpt-6.2-astra', 'GPT-6.2-Astra', 'Complex coding and professional work'], ['gpt-6-astra', 'GPT-6-Astra', 'Previous generation']],
  claude: [['fable', 'Fable 5.2', 'For the hardest, longest tasks'], ['opus', 'Opus 5.5', 'Best for everyday, complex tasks'], ['sonnet', 'Sonnet 5.5', 'Efficient for routine tasks'], ['haiku', 'Haiku 5.5', 'Fastest for quick answers']],
  pi: [['gpt-5.2', 'GPT-5.2', 'General purpose'], ['gpt-5.2-codex', 'GPT-5.2 Codex', 'Tuned for coding'], ['gpt-5.2-mini', 'GPT-5.2 Mini', 'Fastest']],
  agy: [['gemini-4-neon-high', 'Gemini 4 Neon High', ''], ['gemini-4-neon-low', 'Gemini 4 Neon Low', '']],
  opencode: [['claude-sonnet-4', 'Sonnet 4', 'Balanced coding model'], ['gpt-5.2', 'GPT-5.2', 'General purpose']],
};
const mname = (h, id) => ((MODELS[h] || []).find(m => m[0] === id) || [id, id])[1];
const hb = s => (HICON[s.harness] || HICON.claude).replace('<svg ', `<svg data-tip="${hname(s.harness)}" `).replace('>', `><title>${hname(s.harness)}</title>`);
// Use the changes panel's patches when present. Other fixtures carry only totals.
function diffStat(w, extra = 0) {
  const files = CHG_FILES[w.id], scope = CHG_SCOPE[w.id];
  const sum = list => list.map(chgStat).reduce(([a, d], [x, y]) => [a + x, d + y], [0, 0]);
  const branch = files ? sum(files) : w.diff;
  const local = scope ? sum(files.filter(f => scope.uncommitted.includes(f.p))) : branch;
  const sideEl = document.querySelector('.side');
  const room = (sideEl ? sideEl.clientWidth : 280) - extra - 48 - (w.pr ? 48 : 0) - 6.9 * Math.min(w.name.length, 12);
  const width = ([a, d]) => 6.9 * `+${a} −${d}`.length;
  const stat = ([a, d], key, tip, mark = false) => `<span class="dstat ${key}${mark ? ' dot' : ''}" data-stat="${key}" title="${tip} (+${a} −${d})">${mark ? '<i class="udot"></i>' : `<span class="a">+${a}</span><span class="d">−${d}</span>`}</span>`;
  let html = '';
  if (local?.some(Boolean) && room >= 9) html = stat(local, 'uncommitted', 'Uncommitted changes', width(local) > room);
  if (!w.main && branch?.some(Boolean) && String(local) !== String(branch) && width(branch) + (html ? width(local) + 6 : 0) <= room)
    html += stat(branch, 'branch', 'Branch changes');
  if (!html && w.binaryFiles > 0) {
    html = `<span class="dstat uncommitted files" data-stat="uncommitted" title="${w.binaryFiles} changed file${w.binaryFiles === 1 ? '' : 's'}">${w.binaryFiles} file${w.binaryFiles === 1 ? '' : 's'}</span>`;
  }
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

// Workers can be in their own linked worktree OR in the same worktree as their lead (c073ac9f5).
function workerGroups(cards, sessions) {
  const cardSet = new Set(cards);
  const agents = sessions.filter(s => cardSet.has(wtOf(s)));
  const ownWtCandidates = agents.filter(s => {
    const w = wtOf(s);
    if (w.main) return false;
    if (S.outsideProcesses && STRAY.some(p => p.wt === s.wt)) return false;
    if (!agents.some(l => l.id === s.parent && l.wt !== s.wt)) return false;
    if (agents.some(other => other !== s && other.wt === s.wt)) return false;
    return fitChat(w).list.every(L => chatLeaves(L.root).length);
  });
  const ownWtWorkers = ownWtCandidates.filter(s => !ownWtCandidates.some(l => l.id === s.parent));
  const ownWtIds = new Set(ownWtWorkers.map(s => s.id));
  const sameWtWorkers = agents.filter(s => {
    if (ownWtIds.has(s.id) || !s.parent) return false;
    const lead = agents.find(l => l.id === s.parent);
    return lead && lead.wt === s.wt && !ownWtIds.has(lead.id);
  });
  const groups = new Map();
  const nestedIds = new Set();
  const push = (s, ownWorktree) => {
    if (!groups.has(s.parent)) groups.set(s.parent, []);
    groups.get(s.parent).push({ s, ownWorktree });
    nestedIds.add(s.id);
  };
  for (const s of ownWtWorkers) push(s, true);
  for (const s of sameWtWorkers) push(s, false);
  return { groups, nestedIds, cards: cards.filter(w => !ownWtWorkers.some(s => s.wt === w.id)) };
}

// Remember a deliberately hidden selection until the user navigates away.
const foldedWorkers = new Map();
function workersFolded(lead, items) {
  const rows = items.map(x => x.s || x);
  if (rows.some(isSel) && foldedWorkers.get(lead) !== S.sel[S.profile]) foldedWorkers.delete(lead);
  else if (foldedWorkers.has(lead) && !rows.some(isSel)) foldedWorkers.set(lead, null);
  return foldedWorkers.has(lead);
}
function workerBadge(lead, items, short = false) {
  if (!items || !items.length || !workersFolded(lead, items)) return '';
  const rows = items.map(x => x.s || x);
  const waiting = rows.filter(needsYou).sort((a, b) => waitSince(a) - waitSince(b));
  const working = rows.filter(s => busy(s) || waitOf(s) === 'running').length;
  const first = waiting[0], n = waiting.length;
  if (first) {
    const count = waiting.every(s => waitOf(s) === 'ask') ? 'waiting' : n === 1 ? 'needs you' : 'need you';
    const label = short ? `${statusIcon(first)}${n}` : `${statusIcon(first)}${n} ${count}`;
    return `<button class="worker-badge ${short ? 'short ' : ''}${waitOf(first)}" data-workers="${lead}" data-target="${first.id}" title="${esc('Go to ' + first.title)}">${label}</button>`;
  }
  if (working > 0) {
    const label = short ? `${workingGlyph('', 'Working')}${working}` : `${workingGlyph('', 'Working')}${working} working`;
    return `<button class="worker-badge working${short ? ' short' : ''}" data-workers="${lead}" title="${working} of ${rows.length} worker${rows.length === 1 ? '' : 's'} working. Show workers">${label}</button>`;
  }
  const label = short ? String(rows.length) : `${rows.length} worker${rows.length === 1 ? '' : 's'}`;
  return `<button class="worker-badge${short ? ' short' : ''}" data-workers="${lead}" title="Show workers">${label}</button>`;
}
function leadLine(s, line, items, multiple) {
  if (!items || !items.length) return line;
  const rows = items.map(x => x.s || x);
  const folded = workersFolded(s.id, items), hides = folded && rows.some(isSel);
  if (hides) S.rowOn = s.id;
  const hasSubagents = sidebarAgents(s).length > 0;
  const toggle = `<div class="worker-toggle-wrap"><button class="worker-toggle ${hides ? 'hides' : ''}" data-workers="${s.id}" aria-expanded="${!folded}" title="${folded ? 'Show' : 'Fold'} workers">${chev(!folded, 'workers-' + s.id)}</button>${!folded && hasSubagents ? '<span class="lead-rail"></span>' : ''}</div>`;
  return `<div class="lead-group" data-mkey="lead-${esc(s.id)}"><div class="lead-line">${toggle}${line}${multiple ? workerBadge(s.id, items) : ''}</div>${folded ? '' : workerRows(s.id, items, false)}</div>`;
}
function workerRows(leadId, items, tight = false) {
  const ownNames = items.filter(x => x.ownWorktree).map(x => wtName(x.s));
  let common = 0;
  if (ownNames.length >= 2) {
    while (common < ownNames[0].length && ownNames.every(n => n[common] === ownNames[0][common])) common++;
  }
  const base = ownNames.length >= 2 ? ownNames[0].slice(0, common).search(/[^-_/.]*$/) : 0;
  const cutOf = name => {
    if (ownNames.length < 2) return 0;
    const cut = /[-_/.]/.test(name[common]) ? common + 1 : base;
    return cut < name.length ? cut : 0;
  };
  return `<div class="worker-rows${tight ? ' tight' : ''}" data-mkey="wbody-${esc(leadId)}">` + items.map(({ s, ownWorktree }) => {
    if (!ownWorktree) {
      // Same-worktree worker: its title, frame, markers, and hover strip along the guide rail
      const W = fitChat(wtOf(s));
      return `<div class="guided same-wt" data-mkey="wk-${esc(s.id)}">${agentLine(s, W, chatWin(W, s.id), true)}</div>`;
    }
    const w = wtOf(s), name = wtName(s), cut = cutOf(name), n = reg(s);
    if (isSel(s)) S.rowOn = s.id;
    const chosen = isChosen(s.id);
    const pr = w.pr;
    const brIcon = pr
      ? `<span class="wic ${pr.state === 'merged' ? 'merged' : pr.checks === 'fail' ? 'bad' : pr.state}">${mi(MI.pr, 13)}</span>`
      : mi(MI.branch, 13);
    const stats = wtTag(w) || diffStat(w, 64);
    const timeHtml = waitOf(s) === 'ask' && !stats
      ? `<span class="time a">${busy(s) ? 'Question' : 'Waiting'}</span>`
      : slotTime(s);
    const arch = canArchive(s);
    const stripW = arch ? 44 : 23;
    const acts = `<span class="racts"><button class="ib" data-row="${s.id}" title="Session actions">${mi(MI.more, 12)}</button>${arch ? `<button class="ib" data-archive="${s.id}" title="Archive">${mi(MI.check, 12)}</button>` : ''}</span>`;
    return `<div class="guided" data-mkey="wk-${esc(s.id)}"><div class="fa ln worker ${isSel(s) || chosen ? 'sel' : ''} ${chosen ? 'multi-sel' : ''} ${waitOf(s)}" data-sel="${s.id}" data-mkey="row-${esc(s.id)}">
      <div class="l1"><span class="gn">${n < 10 ? n : ''}</span><span class="tic">${statusIcon(s)}</span><span class="tic">${brIcon}</span>
      <span class="worker-name">${cut ? `<span>${esc(name.slice(0, cut))}</span>` : ''}<span>${esc(name.slice(cut))}</span></span>${stats}${armedMark(s)}<span class="tail" style="min-width:${stripW}px">${timeHtml}</span>${acts}</div>${nativeRows(s)}
    </div></div>`;
  }).join('') + '</div>';
}
