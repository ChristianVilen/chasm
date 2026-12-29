// ---------- settings ----------
// Settings (⌘, the sidebar's foot, or the palette) opens over the panes as History does. It is a window onto
// config.yaml: every row names its key, shows the value in force and where it comes from (the default, a line of
// the file, or the running channel's entry), and a control writes that one key's line through chasmd.
const ST = { on: false, sec: 'agents', file: false, typeT: null, rmRoot: null, dd: null, dragAgent: null, dragBar: null };
const ST_ICON = '<path d="M2.5 5h5M11.5 5h2M2.5 11h2M8.5 11h5"/><circle cx="9.5" cy="5" r="1.8"/><circle cx="6.5" cy="11" r="1.8"/>';
const ST_MODE = { default: 'Default mode', acceptEdits: 'Accept edits', plan: 'Plan mode', auto: 'Auto mode', bypassPermissions: 'Bypass permissions' };
const ST_LOCK = '<rect x="3.5" y="7.5" width="9" height="6" rx="1.5"/><path d="M5.5 7.5V5.5a2.5 2.5 0 0 1 5 0v2"/>';
const ST_LOCK_WHY = { file: 'Read-only until config.yaml reads', away: 'Read-only while chasmd is away', channel: "Read-only: this channel's entry sets it", form: "Read-only: written in a form chasm doesn't edit" };
const ST_HARN = { claude: 'Claude Code', codex: 'Codex', opencode: 'OpenCode', agy: 'Antigravity', pi: 'Pi' };
const ST_HARN_ORDER = ['claude', 'codex', 'opencode', 'agy', 'pi'];
const ST_HARN_MODES = {
  claude: ['default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions'],
  codex: ['default', 'bypassPermissions'],
  opencode: ['default', 'plan', 'bypassPermissions'],
  agy: ['default', 'acceptEdits', 'plan', 'bypassPermissions'],
  pi: null,
};
const ST_GRIP = '<circle cx="5.5" cy="4.5" r=".9" fill="currentColor" stroke="none"/><circle cx="10.5" cy="4.5" r=".9" fill="currentColor" stroke="none"/><circle cx="5.5" cy="8" r=".9" fill="currentColor" stroke="none"/><circle cx="10.5" cy="8" r=".9" fill="currentColor" stroke="none"/><circle cx="5.5" cy="11.5" r=".9" fill="currentColor" stroke="none"/><circle cx="10.5" cy="11.5" r=".9" fill="currentColor" stroke="none"/>';
const stDiags = key => CFG.R.diags.filter(d => d.at === key);
const stClock = t => new Date(t).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });

// ----- Critically damped spring toggle switch (34x20 track, 16px knob, 19px mid-flight stretch, 200ms, reversible) -----
const ST_SPRINGS = new Map();
function stToggleSpringStep(id) {
  const sp = ST_SPRINGS.get(id);
  if (!sp) return;
  const now = performance.now();
  const dt = Math.min(0.032, Math.max(0.001, (now - sp.last) / 1000));
  sp.last = now;
  // Critically damped spring tuned to settle in ~200ms (omega = 24)
  const w = 24;
  const disp = sp.pos - sp.target;
  const acc = -w * w * disp - 2 * w * sp.vel;
  sp.vel += acc * dt;
  sp.pos += sp.vel * dt;
  const done = Math.abs(sp.pos - sp.target) < 0.002 && Math.abs(sp.vel) < 0.01;
  if (done) { sp.pos = sp.target; sp.vel = 0; }
  const btn = document.querySelector(`#setPage .tg[data-tgid="${CSS.escape(id)}"]`);
  if (btn) stApplyToggleFrame(btn, sp.pos);
  if (!done) sp.raf = requestAnimationFrame(() => stToggleSpringStep(id));
  else sp.raf = null;
}
function stApplyToggleFrame(btn, pos) {
  const at = Math.max(0, Math.min(1, pos));
  const width = 16 + 12 * at * (1 - at); // 16px -> 19px peak at t=0.5 -> 16px
  const ml = (30 - width) * at;
  const pct = (at * 100).toFixed(1) + '%';
  btn.style.background = `color-mix(in srgb, var(--accent) ${pct}, var(--edge))`;
  const knob = btn.firstElementChild;
  if (knob) {
    knob.style.width = width.toFixed(2) + 'px';
    knob.style.marginLeft = ml.toFixed(2) + 'px';
    knob.style.background = `color-mix(in srgb, var(--on-accent) ${pct}, var(--text))`;
  }
}
function stKickToggle(id, toOn) {
  const target = toOn ? 1 : 0;
  let sp = ST_SPRINGS.get(id);
  if (!sp) {
    sp = { pos: toOn ? 0 : 1, vel: 0, target, last: performance.now(), raf: null };
    ST_SPRINGS.set(id, sp);
  } else {
    sp.target = target;
    sp.last = performance.now();
  }
  if (!sp.raf) sp.raf = requestAnimationFrame(() => stToggleSpringStep(id));
}
function stSyncToggleFrames() {
  document.querySelectorAll('#setPage .tg[data-tgid]').forEach(btn => {
    const id = btn.dataset.tgid;
    const sp = ST_SPRINGS.get(id);
    if (sp && sp.raf) stApplyToggleFrame(btn, sp.pos);
    else {
      const on = btn.classList.contains('on') ? 1 : 0;
      stApplyToggleFrame(btn, on);
    }
  });
}

// ----- a row: label, what it does, its key and source, and a control -----
function stSrc(e) {
  if (e.source === 'file') return `<button class="src f" data-setline="${e.line}" title="Set in config.yaml. Open it at this line">config.yaml:${e.line}</button>`;
  if (e.source === 'channel') return `<button class="src c" data-setline="${e.line}" title="Set under channels.${esc(CFG.channel)}, which wins over the rest of the file on this channel">channels.${esc(CFG.channel)} · line ${e.line}</button>`;
  if (e.source === 'ghostty') return '<span class="src d" title="Not in config.yaml: taken from Ghostty\'s configuration">from Ghostty</span>';
  return '<span class="src d" title="Not in config.yaml">default</span>';
}
function stRow(key, label, desc, control) {
  const e = cfgE(key), lock = cfgLock(key), ds = CFG.R.ok ? stDiags(key) : [];
  const defShown = e.defNote || CFG_DEF[key][2];
  const why = !lock || lock.why === 'file' || lock.why === 'away' ? ''
    : lock.why === 'channel' ? `<div class="lockn">This channel's entry sets it, so a change here would not apply. <button class="lnk" data-setline="${e.line}">Edit in config.yaml</button></div>`
      : `<div class="lockn">The file writes it in a form chasm doesn't edit (a flow mapping or a quoted value). <button class="lnk" data-setline="${e.line || ''}" data-setkey="${key}">Edit in config.yaml</button></div>`;
  const ctl = control(e, lock ? 'disabled' : ''), mark = lock && / disabled/.test(ctl) ? `<span class="slock" title="${ST_LOCK_WHY[lock.why]}">${mi(ST_LOCK, 12)}</span>` : '';
  return `<div class="strow ${lock ? 'locked' : ''} ${ds.length ? 'bad' : ''}"><div class="sl"><div class="sn">${label}</div>${desc ? `<div class="sd">${desc}</div>` : ''}`
    + `<div class="sm"><code>${key}</code>${stSrc(e)}${e.source === 'file' && !lock ? `<button class="rst" data-setreset="${key}" title="Take ${key} out of config.yaml, back to the default (${esc(defShown)})">Reset</button>` : ''}</div>`
    + ds.map(d => `<div class="serr" data-setline="${d.line}">config.yaml:${d.line}: ${esc(d.key)}: ${esc(d.msg)}<span> · ${esc(e.v || defShown)} applies</span></div>`).join('') + why
    + `</div><div class="sc">${mark}${ctl}</div></div>`;
}
const stToggle = (key, on = 'true', off = 'false') => (e, dis) => {
  const isOn = e.v === on;
  return `<button class="tg ${isOn ? 'on' : ''}" role="switch" aria-checked="${isOn}" data-tgid="${esc(key)}" data-setk="${key}" data-setv="${isOn ? off : on}" ${dis}><i></i></button>`;
};
const stSeg = (key, opts) => (e, dis) => `<div class="seg">${opts.map(([v, l]) => `<button class="${e.v === v ? 'on' : ''}" data-setk="${key}" data-setv="${v}" ${dis}>${l}</button>`).join('')}</div>`;
const stSelect = (key, opts, unset, name = v => v) => (e, dis) => {
  const all = opts.some(([v]) => v === e.v) || !e.v ? opts : [[e.v, name(e.v)], ...opts];
  return `<span class="sel"><select data-setk="${key}" ${dis}>${unset ? `<option value="" ${e.v ? '' : 'selected'}>${unset}</option>` : ''}${all.map(([v, l]) => `<option value="${esc(v)}" ${e.v === v ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>${mi(MI.down, 10)}</span>`;
};
const stStep = (key, lo, hi, by, unit) => (e, dis) => {
  const x = +e.v, r = n => String(Math.round(n * 100) / 100);
  return `<div class="step"><button data-setk="${key}" data-setv="${r(x - by)}" ${x - by < lo ? 'disabled' : dis} title="Less">−</button><span class="mono">${esc(e.v)}${unit}</span><button data-setk="${key}" data-setv="${r(x + by)}" ${x + by > hi ? 'disabled' : dis} title="More">+</button></div>`;
};
const stSound = key => (e, dis) => stSelect(key, [['none', 'No sound'], ...CFG_SOUNDS.map(s => [s, s])])(e, dis) + `<button class="play" data-setplay="${esc(e.v)}" title="Play it" ${e.v === 'none' ? 'disabled' : ''}>${mi('<path d="M5 3.5v9l7-4.5z"/>', 12)}</button>`;
const stDur = (key, opts) => stSelect(key, opts.map(v => [v, v === 'off' ? 'Never' : stDurWords(v)]), null, v => stDurWords(v));
const stDurWords = v => v.replace(/(\d+)\s*([smhd])/g, (_, n, u) => `${n} ${{ s: 'second', m: 'minute', h: 'hour', d: 'day' }[u]}${n === '1' ? '' : 's'}`);
const stGroup = (title, rows, note) => `<div class="sgrp">${title ? `<div class="sgh">${title}</div>` : ''}${rows.join('')}${note ? `<div class="sgn">${note}</div>` : ''}</div>`;
function stSecHeader(secId, title) {
  const meta = ST_SEC_META[secId] || {};
  const sub = meta.about || '';
  const docs = meta.docs ? `<button class="lnk stdocs" data-setdocs="${esc(meta.docs[1])}">${esc(meta.docs[0])} ↗</button>` : '';
  return `<div class="stsechead"><h2 class="stitle">${title}</h2>${(sub || docs) ? `<div class="stsub">${esc(sub)}${sub && docs ? ' ' : ''}${docs}</div>` : ''}</div>`;
}
const stSection = (secId, title, rows, note) => `${stSecHeader(secId, title)}<div class="sgrp">${rows.join('')}${note ? `<div class="sgn">${note}</div>` : ''}</div>`;
const stFixedCtl = key => e => `<span class="ro mono">${esc(e.v || e.defNote || '')}</span><button class="btn" data-setline="${e.line || ''}" data-setkey="${key}">${e.line ? 'Edit' : 'Set'} in config.yaml</button>`;

function stCard(title, key, line, source, body, note) {
  const src = source === 'default' ? '<span class="src d">not in config.yaml</span>' : stSrc({ source, line });
  return `<div class="scard"><div class="sch"><div class="sct"><div class="sn">${title}</div><div class="sm"><code>${key}</code>${src}</div></div>`
    + `<button class="btn" data-setline="${line || ''}" data-setkey="${key}">${line ? 'Edit in config.yaml' : 'Add in config.yaml'}</button></div>`
    + (note ? `<div class="scn">${note}</div>` : '') + `<div class="scb">${body}</div></div>`;
}
const stKv = rows => rows.length ? `<div class="kv ${rows.some(r => r[0].length > 20) ? 'kfull' : ''}">${rows.map(([k, v, line, tag]) => `<div class="kvr" ${line ? `data-setline="${line}"` : ''}><span class="k mono">${esc(k)}</span><span class="v mono">${v}</span>${tag ? `<span class="t">${tag}</span>` : ''}${line ? `<span class="ln mono">:${line}</span>` : ''}</div>`).join('')}</div>` : '';
const stNone = t => `<div class="knone">${t}</div>`;
function stFixed(keys) {
  return stKv(keys.map(k => { const e = cfgE(k); return [k, esc(e.v || e.defNote), e.line, e.source === 'channel' ? `channels.${esc(CFG.channel)}` : e.source === 'file' ? '' : e.defNote && e.v ? esc(e.defNote) : e.source === 'ghostty' ? 'from Ghostty' : 'default']; }));
}
function stNamed(key, show, empty) {
  const sec = cfgSection(cfgNow(), key);
  return { sec, body: sec.rows.length ? stKv(sec.rows.map(r => [r.name, show(r.node), r.line, r.source === 'channel' ? `channels.${esc(CFG.channel)}` : ''])) : stNone(empty) };
}
const stField = (node, k, alt = '') => { const n = node.kind === 'map' ? node.map[k] : null; return n ? esc(cfgText(n)) : alt; };

// ----- Navigation sections (matches real app Section::ORDINARY + ADVANCED) -----
const ST_SEC_META = {
  agents: { about: "A session's model and effort come from its agent's own settings or a preset." },
  servers: { about: 'Connect Linux servers over SSH to run agents that keep working while this machine sleeps.' },
  notifications: { about: "Banners when an agent or a terminal program wants you while you aren't looking, and the sound of each kind." },
  'status-bar': { about: 'What stands at either end of the bar, in this order. Drag to reorder.', docs: ['Learn about the status bar', '/status-bar/'] },
  devices: { docs: ['Learn about devices', '/devices/'] },
  projects: { about: 'Where projects are found, what opens them and how worktrees are kept.', docs: ['Learn about worktrees', '/worktrees/'] },
  profiles: { about: "Profiles separate your accounts, such as work and personal, within one Chasm. Each has its own harness sign-ins, credentials and project roots, and the sidebar shows the active profile's projects.", docs: ['Learn about profiles', '/profiles-and-history/#profiles'] },
  keys: { about: "The file's own bindings, over the built-in ones.", docs: ['Learn about keys', '/keyboard-shortcuts/'] },
  commands: { about: 'Personal commands for the palette or a key, and popup sizes.', docs: ['Learn about scripts and popups', '/configuration/#keyboard-shortcuts-and-prefix-key'] },
  all: { about: 'Every setting in force, as chasm config show lists them.', docs: ['Learn about config.yaml', '/configuration/'] },
};

const ST_SECS = [
  ['agents', 'Agents', ['agents.default_harness', 'agents.order', 'agents.default_mode.claude', 'agents.default_mode.codex', 'agents.default_mode.opencode', 'agents.default_mode.agy', 'agents.hide_older_models.claude', 'agents.hide_older_models.codex', 'agents.idle_stop', 'agents.idle_compact', 'agents.auto_continue', 'power.keep_awake', 'titles.generate', 'titles.harness', 'titles.model']],
  ['servers', 'Servers', []],
  ['notifications', 'Notifications', ['notifications.banners', 'notifications.sound.needs_you', 'notifications.sound.finished', 'notifications.sound.shell']],
  ['appearance', 'Appearance', ['ui.theme', 'ui.light_theme', 'ui.dark_theme', 'ui.text_size', 'ui.spinner', 'ui.spinner_color', 'ui.inactive_pane_opacity']],
  ['status-bar', 'Status bar', ['status_bar.left', 'status_bar.right', 'status_bar.usage.style']],
  ['sidebar', 'Sidebar', ['sidebar.sort', 'ui.project_icons', 'sidebar.hide_project_chevrons', 'sidebar.compact_worktrees', 'github.show_new', 'sidebar.outside_processes']],
  ['terminal', 'Terminal', ['terminal.theme', 'terminal.font_family', 'terminal.font_size', 'terminal.line_height', 'terminal.padding_color', 'terminal.copy_on_select', 'terminal.option_as_meta', 'terminal.cursor_blink', 'terminal.scrollback', 'terminal.shell', 'terminal.shell_integration', 'terminal.remain_on_exit', 'terminal.popup_scope', 'terminal.popup_size']],
  ['devices', 'Devices', ['devices.enabled', 'devices.max']],
  ['projects', 'Projects and worktrees', ['project_roots', 'editor', 'worktree.hook_timeout', 'worktree.cleanup.idle_after', 'worktree.cleanup.disposable', 'worktree.remove_on_merge']],
  null,
  ['profiles', 'Profiles', []],
  ['keys', 'Keys', ['keys.prefix_key']],
  ['commands', 'Scripts and popups', []],
  ['all', 'All settings', []],
];

// ----- Agents table card (settings/agents.rs) -----
function stEnabledAgents() {
  const e = cfgE('agents.order');
  const raw = (e && e.v || '').replace(/^\[|\]$/g, '').split(',').map(x => x.trim()).filter(x => ST_HARN_ORDER.includes(x));
  return raw.length ? [...new Set(raw)] : [...ST_HARN_ORDER];
}
function stSetAgentOrder(next) {
  const def = cfgE('agents.default_harness')?.v || 'claude';
  cfgWrite('agents.order', `[${next.join(', ')}]`);
  if (!next.includes(def) && next.length) cfgWrite('agents.default_harness', next[0]);
}
function stAgentsTableCard() {
  const enabled = stEnabledAgents();
  const lines = [...enabled.map(h => [h, true]), ...ST_HARN_ORDER.filter(h => !enabled.includes(h)).map(h => [h, false])];
  const def = cfgE('agents.default_harness')?.v || 'claude';
  const ordLock = cfgLock('agents.order');
  const defLock = cfgLock('agents.default_harness');
  const rowsHtml = lines.map(([h, on], idx) => {
    const modes = ST_HARN_MODES[h];
    const mKey = modes ? 'agents.default_mode.' + h : null;
    const mLock = mKey ? cfgLock(mKey) : null;
    const modeCtl = modes
      ? stSelect(mKey, modes.map(m => [m, ST_MODE[m]]), h === 'claude' ? "Claude Code's own" : null)(cfgE(mKey), mLock ? 'disabled' : '')
      : '<span class="dim agt-nomode">No modes</span>';
    const isDef = def === h;
    const canToggleOff = !on || enabled.length > 1;
    const newest = h === 'claude'
      ? ['agents.hide_older_models.claude', 'Hide older Claude models', 'The model picker lists only the newest version of each Claude family.']
      : h === 'codex'
        ? ['agents.hide_older_models.codex', 'Hide older Codex models', 'The model picker lists only the newest version of each GPT family.']
        : null;
    const newestHtml = newest ? (() => {
      const ne = cfgE(newest[0]), nLock = cfgLock(newest[0]), nOn = ne.v === 'true';
      return `<div class="agt-sub"><div class="agt-sub-l"><span class="agt-sub-n">${newest[1]}</span><span class="agt-sub-d">${newest[2]}</span></div>`
        + `<button class="tg ${nOn ? 'on' : ''}" role="switch" aria-checked="${nOn}" data-tgid="${newest[0]}" data-setk="${newest[0]}" data-setv="${nOn ? 'false' : 'true'}" ${nLock ? 'disabled' : ''}><i></i></button></div>`;
    })() : '';
    const iconHtml = typeof hIcon === 'function' ? hIcon(h, 14) : '';
    return `<div class="agt-wrap">`
      + `<div class="agt-row${on ? '' : ' off'}" data-agth="${h}" data-agtidx="${idx}" draggable="${on && !ordLock ? 'true' : 'false'}">`
      + `<span class="agt-grip${on && !ordLock ? '' : ' dis'}" title="Drag to reorder">${mi(ST_GRIP, 12)}</span>`
      + `<div class="agt-name">${iconHtml}<span>${ST_HARN[h]}</span></div>`
      + `<div class="agt-mode">${modeCtl}</div>`
      + `<div class="agt-def"><button class="agt-radio${isDef ? ' on' : ''}" role="radio" aria-checked="${isDef}" data-setk="agents.default_harness" data-setv="${h}" ${!on || defLock ? 'disabled' : ''} title="Make ${ST_HARN[h]} the default agent"><i></i></button></div>`
      + `<div class="agt-shown"><button class="tg ${on ? 'on' : ''}" role="switch" aria-checked="${on}" data-tgid="agent-shown-${h}" data-agt-toggle="${h}" ${!canToggleOff || ordLock ? 'disabled' : ''}><i></i></button></div>`
      + `</div>${newestHtml}</div>`;
  }).join('');
  return `<div class="agt-card">`
    + `<div class="agt-head"><span class="agt-h-agent">AGENT</span><span class="agt-h-mode">STARTS IN</span><span class="agt-h-def">DEFAULT</span><span class="agt-h-shown">SHOWN</span></div>`
    + `<div class="agt-list">${rowsHtml}</div>`
    + `</div>`
    + `<div class="sm agt-meta"><code>agents.order</code>${stSrc(cfgE('agents.order'))}<code>agents.default_harness</code>${stSrc(cfgE('agents.default_harness'))}</div>`;
}

// ----- Status bar drag/reorder section (settings/status_bar.rs) -----
const ST_BAR_PARTS = [
  ['connection', 'Connection', 'The connection to chasmd. A lost one always shows.'],
  ['agents', 'Agents', 'How many sessions you have, and which agents need you.'],
  ['memory', 'Memory', 'What Chasm and its agents use.'],
  ['pull_request', 'Pull request', 'The pull request of the worktree you are in.'],
  ['update', 'Update', 'Shows when there is a new version.'],
  ['usage', 'Plan usage', "How much of each provider's plan is used."],
];
const ST_BAR_MAP = Object.fromEntries(ST_BAR_PARTS.map(p => [p[0], p]));
function stParseBarList(key) {
  const e = cfgE(key);
  return (e && e.v || '').replace(/^\[|\]$/g, '').split(',').map(x => x.trim()).filter(x => x in ST_BAR_MAP);
}
function stBarLayout() {
  const left = stParseBarList('status_bar.left');
  const right = stParseBarList('status_bar.right').filter(x => !left.includes(x));
  const hidden = ST_BAR_PARTS.map(p => p[0]).filter(id => !left.includes(id) && !right.includes(id));
  return { left, right, hidden };
}
function stWriteBarLayout(left, right) {
  cfgWrite('status_bar.left', `[${left.join(', ')}]`);
  cfgWrite('status_bar.right', `[${right.join(', ')}]`);
}
function stStatusBarCard() {
  const { left, right, hidden } = stBarLayout();
  const lock = cfgLock('status_bar.left') || cfgLock('status_bar.right');
  const renderPart = (id, side) => {
    const [, label, about] = ST_BAR_MAP[id];
    const on = side !== 'hidden';
    return `<div class="sbar-row${on ? '' : ' off'}" data-barid="${id}" data-barside="${side}" draggable="${lock ? 'false' : 'true'}">`
      + `<span class="agt-grip${lock ? ' dis' : ''}">${mi(ST_GRIP, 12)}</span>`
      + `<div class="sbar-info"><span class="sbar-n">${label}</span><span class="sbar-d">${about}</span></div>`
      + `<button class="tg ${on ? 'on' : ''}" role="switch" aria-checked="${on}" data-tgid="sbar-${id}" data-bartog="${id}" ${lock ? 'disabled' : ''}><i></i></button>`
      + `</div>`;
  };
  const renderZone = (title, side, ids) => `<div class="sbar-zone" data-barzone="${side}">`
    + `<div class="sbar-zh">${title}</div>`
    + (ids.length ? ids.map(id => renderPart(id, side)).join('') : `<div class="sbar-empty">Drop items here</div>`)
    + `</div>`;
  return `<div class="sbar-card">`
    + renderZone('LEFT', 'left', left)
    + renderZone('RIGHT', 'right', right)
    + renderZone('HIDDEN', 'hidden', hidden)
    + `</div>`
    + `<div class="sm agt-meta"><code>status_bar.left</code>${stSrc(cfgE('status_bar.left'))}<code>status_bar.right</code>${stSrc(cfgE('status_bar.right'))}</div>`;
}

// ----- Theme & spinner dropdown helpers -----
const stThemeSelect = (key, includeSystem, onlyMode, withPreview) => (e, dis) => {
  const list = typeof THEMES !== 'undefined' ? THEMES : [{ id: 'default', name: 'Default Dark', isDark: true }];
  const dark = list.filter(t => t.isDark);
  const light = list.filter(t => !t.isDark);
  const opt = ([v, l]) => `<option value="${esc(v)}" ${e.v === v ? 'selected' : ''}>${esc(l)}</option>`;
  let inner = '';
  if (includeSystem) {
    inner += opt(['default', 'Default Dark']) + opt(['system', 'Follow system']);
    inner += `<optgroup label="Dark">${dark.filter(t => t.id !== 'default').map(t => opt([t.id, t.name])).join('')}</optgroup>`;
    inner += `<optgroup label="Light">${light.map(t => opt([t.id, t.name])).join('')}</optgroup>`;
  } else if (onlyMode === 'light') {
    inner += `<optgroup label="Light">${light.map(t => opt([t.id, t.name])).join('')}</optgroup>`;
    inner += `<optgroup label="Dark">${dark.map(t => opt([t.id, t.name])).join('')}</optgroup>`;
  } else {
    inner += `<optgroup label="Dark">${dark.map(t => opt([t.id, t.name])).join('')}</optgroup>`;
    inner += `<optgroup label="Light">${light.map(t => opt([t.id, t.name])).join('')}</optgroup>`;
  }
  const btn = withPreview ? `<button class="btn" data-setact="previewTheme">Preview…</button>` : '';
  return `${btn}<span class="sel"><select data-setk="${key}" ${dis}>${inner}</select>${mi(MI.down, 10)}</span>`;
};
const ST_CHECK = '<path d="M3.5 8.2 6.5 11.2 12.5 5"/>';
const stSpinnerDropdown = (e, dis) => {
  const styles = typeof SPINNER_STYLES !== 'undefined' ? SPINNER_STYLES : [['spinner', 'Spinner']];
  const glyph = id => typeof renderSpinnerGlyph === 'function' ? renderSpinnerGlyph(id) : '<span class="spv spv-arc"></span>';
  const cur = styles.find(([id]) => id === e.v) || [e.v, e.v];
  const open = ST.dd === 'ui.spinner' && !dis;
  return `<div class="stdd">`
    + `<button type="button" class="stdd-btn" data-setdd="ui.spinner" aria-haspopup="listbox" aria-expanded="${open}" ${dis}>${glyph(cur[0])}<span class="stdd-lbl">${esc(cur[1])}</span>${mi(MI.down, 10)}</button>`
    + (open ? `<div class="stdd-menu" role="listbox">${styles.map(([id, label]) => `<button type="button" class="stdd-opt ${e.v === id ? 'on' : ''}" role="option" aria-selected="${e.v === id}" data-setk="ui.spinner" data-setv="${esc(id)}">${glyph(id)}<span>${esc(label)}</span>${e.v === id ? `<span class="stdd-chk">${mi(ST_CHECK, 12)}</span>` : ''}</button>`).join('')}</div>` : '')
    + `</div>`;
};
const stSpinnerColor = (e, dis) => {
  const colors = typeof SPINNER_COLORS !== 'undefined' ? SPINNER_COLORS : [['green', 'Green', 'var(--run)']];
  const match = colors.find(([id]) => id === e.v);
  const isCustom = !match && /^#[0-9a-f]{6}$/i.test(e.v || '');
  const dotColor = match ? match[2] : isCustom ? e.v : 'var(--run)';
  const label = match ? match[1] : isCustom ? e.v : (e.v || 'Green');
  const open = ST.dd === 'ui.spinner_color' && !dis;
  return (isCustom ? `<input class="sin mono swhex on" data-setk="ui.spinner_color" value="${esc(e.v)}" placeholder="#rrggbb" maxlength="7" spellcheck="false" autocomplete="off" ${dis} title="Custom #rrggbb colour">` : '')
    + `<div class="stdd">`
    + `<button type="button" class="stdd-btn" data-setdd="ui.spinner_color" aria-haspopup="listbox" aria-expanded="${open}" ${dis}><i class="spdot" style="background:${esc(dotColor)}"></i><span class="stdd-lbl${isCustom ? ' mono' : ''}">${esc(label)}</span>${mi(MI.down, 10)}</button>`
    + (open ? `<div class="stdd-menu" role="listbox">${colors.map(([id, lbl, css]) => `<button type="button" class="stdd-opt ${e.v === id ? 'on' : ''}" role="option" aria-selected="${e.v === id}" data-setk="ui.spinner_color" data-setv="${esc(id)}"><i class="spdot" style="background:${esc(css)}"></i><span>${esc(lbl)}</span>${e.v === id ? `<span class="stdd-chk">${mi(ST_CHECK, 12)}</span>` : ''}</button>`).join('')}</div>` : '')
    + `</div>`;
};
const stLocalToggle = (key, label, desc, prop) => {
  const on = !!S[prop];
  return `<div class="strow"><div class="sl"><div class="sn">${label}</div><div class="sd">${desc}</div>`
    + `<div class="sm"><code>${key}</code><span class="src d">this channel</span></div></div>`
    + `<div class="sc"><button class="tg ${on ? 'on' : ''}" role="switch" aria-checked="${on}" data-tgid="local-${prop}" data-setlocal="${prop}"><i></i></button></div></div>`;
};
const stProjectRootsCard = () => {
  const e = cfgE('project_roots');
  const src = e.source === 'default' ? '<span class="src d">not in config.yaml</span>' : stSrc(e);
  const rows = PROJECT_ROOTS.map((r, i) => {
    const n = (r.repos || []).length;
    const confirming = ST.rmRoot === r.path;
    return `<div class="rootrow${confirming ? ' confirming' : ''}">`
      + `<div class="rootmeta"><span class="mono rootpath">${esc(r.path)}</span><span class="dim">${n} ${n === 1 ? 'repo' : 'repos'}${r.profile ? ` · ${esc(r.profile)}` : ''}</span></div>`
      + (confirming
        ? `<div class="rootconfirm"><span class="rctext">Stop listing repositories in <code>${esc(r.path)}</code>? Projects you've opened from it stay, and no files are touched.</span>`
          + `<div class="rcacts"><button class="btn" data-rootcancel="1">Cancel</button><button class="btn danger" data-rootdel="${i}">Remove</button></div></div>`
        : `<button class="btn quiet" data-rootask="${esc(r.path)}">Remove</button>`)
      + `</div>`;
  }).join('');
  return `<div class="scard"><div class="sch"><div class="sct"><div class="sn">Project roots</div><div class="sm"><code>project_roots</code>${src}</div></div>`
    + `<button class="btn" data-setact="addRoot">Add project root…</button></div>`
    + `<div class="scn">The app offers the git repositories directly inside these folders.</div>`
    + `<div class="scb">${rows || stNone('No project roots configured.')}</div></div>`;
};

const ST_BODY = {
  agents: () => {
    const presets = stNamed('agents.presets', n => ['harness', 'model', 'effort'].map(f => stField(n, f)).filter(Boolean).join(' · ') || 'the defaults', 'No presets. A preset names a harness, model and effort for <code>chasm agent new --agent &lt;name&gt;</code>.');
    return stSecHeader('agents', 'Agents')
      + stGroup('New sessions', [stAgentsTableCard(), stCard('Agent presets', 'agents.presets', presets.sec.line, presets.sec.source, presets.body)])
      + stGroup('While running', [
        stRow('agents.idle_stop', 'Stop idle agents after', 'An agent waiting for a prompt this long has its process stopped to free memory. Its next prompt resumes the conversation.', stDur('agents.idle_stop', ['off', '15m', '30m', '1h', '2h', '4h', '8h', '1d'])),
        stRow('agents.idle_compact', 'Compact large idle Claude chats', 'Compact a running Claude chat over 200,000 tokens after about 55 minutes idle, before its 1-hour prompt cache expires. Skips archived chats and ones with a draft.', stToggle('agents.idle_compact')),
        stRow('agents.auto_continue', 'Continue after a usage limit', 'When a usage limit ends a turn, send a short prompt to go on once the limit resets.', stToggle('agents.auto_continue')),
        stRow('power.keep_awake', 'Keep the machine awake while agents work', 'While any agent\'s turn runs. The display may still sleep.', stToggle('power.keep_awake', 'while_working', 'off')),
      ])
      + stGroup('Session names', [
        stRow('titles.generate', 'Name sessions with a model', 'Ask a model for a short title once a session has its first prompt. Without it the prompt is the title.', stToggle('titles.generate')),
        stRow('titles.harness', 'Agent for titles', 'The agent that writes titles and names branches. Unset, the first of Claude Code, Codex and Pi installed.', stSeg('titles.harness', [['claude', 'Claude Code'], ['codex', 'Codex'], ['pi', 'Pi']])),
        stRow('titles.model', 'Model for titles', 'What the agent for titles is given as --model. Unset, haiku for Claude Code and the agent\'s default model for Codex and Pi.', stSelect('titles.model', [['haiku', 'haiku'], ['sonnet', 'sonnet'], ['opus', 'opus']])),
      ]);
  },
  servers: () => stSecHeader('servers', 'Servers') + (typeof renderServersSection === 'function' ? renderServersSection() : ''),
  notifications: () => stSecHeader('notifications', 'Notifications')
    + stGroup('', [
      stLocalToggle('notifications.banners', 'Notification banners', 'Kept for this channel, not in config.yaml.', 'banners'),
      stRow('notifications.banners', 'Show banners for', 'Everything includes finished turns and terminal programs. Sounds are set on their own, below.', stSelect('notifications.banners', [['everything', 'Everything'], ['needs_you', 'Only when an agent needs you']])),
    ])
    + stGroup('Sounds', [
      stRow('notifications.sound.needs_you', 'An agent needs you', 'A question, an approval or a failure.', stSound('notifications.sound.needs_you')),
      stRow('notifications.sound.finished', 'An agent finished', 'A turn that ended while you weren\'t looking at it.', stSound('notifications.sound.finished')),
      stRow('notifications.sound.shell', 'A terminal program notifies', 'A notification from a program in a terminal.', stSound('notifications.sound.shell')),
    ], 'These are the sounds of macOS banners; Linux notifications are silent. Whether banners show at all is macOS\'s own setting, under System Settings › Notifications › chasm.'),
  appearance: () => {
    const themeVal = cfgE('ui.theme').v;
    return stSection('appearance', 'Appearance', [
      stRow('ui.theme', 'Theme', "The app's colours: one theme, or one for light and one for dark mode as the system switches.", stThemeSelect('ui.theme', true, null, true)),
      ...(themeVal === 'system' ? [
        stRow('ui.light_theme', 'Light theme', 'Used while the system is in light mode.', stThemeSelect('ui.light_theme', false, 'light', false)),
        stRow('ui.dark_theme', 'Dark theme', 'Used while the system is in dark mode.', stThemeSelect('ui.dark_theme', false, 'dark', false)),
      ] : []),
      stRow('ui.text_size', 'Text size', "The size of the app's body text in pixels. The rest of the interface scales with it; terminals have their own size.", stStep('ui.text_size', 11, 22, 1, '')),
      stRow('ui.spinner', 'Working indicator', 'How working agents and spinners animate.', stSpinnerDropdown),
      stRow('ui.spinner_color', 'Working indicator colour', 'Colour of the working indicator: spinners and running status icons. Named colours adapt to the active theme; config.yaml also accepts #rrggbb.', stSpinnerColor),
      stRow('ui.inactive_pane_opacity', 'Unselected pane opacity', "How opaque a split's panes other than the selected one are drawn, from 0 to 1. At 1 they aren't faded.", stStep('ui.inactive_pane_opacity', 0, 1, 0.1, '')),
    ]);
  },
  'status-bar': () => stSecHeader('status-bar', 'Status bar')
    + stGroup('', [
      stStatusBarCard(),
      stRow('status_bar.usage.style', 'Plan usage meters', "How the status bar draws each provider's plan usage.", stSeg('status_bar.usage.style', [['columns', 'Columns'], ['stacked', 'Stacked']])),
    ]),
  sidebar: () => stSection('sidebar', 'Sidebar', [
    stRow('sidebar.sort', 'Sidebar order', "As you arranged projects and worktrees, or each project's most recently active worktrees and rows first, projects keeping your order: an agent moves up when its turn starts or ends, or when it starts waiting on you. The sidebar's sort button overrides this until it changes.", stSeg('sidebar.sort', [['manual', 'Manual'], ['activity', 'By activity']])),
    stRow('ui.project_icons', 'Project icons', 'Shows an icon beside each project in the sidebar. The icons you chose are kept while this is off.', stToggle('ui.project_icons')),
    stRow('sidebar.hide_project_chevrons', 'Hide project chevrons', "Leaves out the chevron before each project. Click a project's heading to fold it. Has no effect while project icons are off.", stToggle('sidebar.hide_project_chevrons')),
    stRow('sidebar.compact_worktrees', 'Compact worktrees', 'Shows a worktree with one agent as one row, with its branch on a second line.', stToggle('sidebar.compact_worktrees')),
    stRow('github.show_new', 'New on GitHub', "The issues and pull requests counted beside a project. Automatic is Everything for repositories you own, For me for others. Off never checks. A project's own menu can override this.", stSeg('github.show_new', [['auto', 'Automatic'], ['everything', 'Everything'], ['for_me', 'For me'], ['off', 'Off']])),
    stRow('sidebar.outside_processes', "List processes Chasm didn't start", 'A process found working in a worktree gets a line in its card.', stToggle('sidebar.outside_processes', 'all', 'none')),
  ]),
  terminal: () => stSecHeader('terminal', 'Terminal')
    + stGroup('Text and colours', [
      stRow('terminal.theme', 'Colours', "The app theme's terminal colours, or Ghostty's config with its theme, font size and cursor, kept in step as it changes. Keys set here win over Ghostty's.", stSeg('terminal.theme', [['app', 'App theme'], ['ghostty', 'Ghostty']])),
      stRow('terminal.font_family', 'Font', 'A monospaced family, or a list tried in order. Also the font of code, diffs and tool output.', stFixedCtl('terminal.font_family')),
      stRow('terminal.font_size', 'Font size', 'In points.', stStep('terminal.font_size', 6, 72, 1, ' pt')),
      stRow('terminal.line_height', 'Line height', 'As a multiple of the font size.', stStep('terminal.line_height', 1, 3, 0.1, '')),
      stRow('terminal.padding_color', 'Padding colour', "What colours the space round a terminal's grid.", stSelect('terminal.padding_color', [['background', 'Background'], ['extend', 'Extend'], ['extend-always', 'Extend always']])),
    ])
    + stGroup('Behaviour', [
      stRow('terminal.copy_on_select', 'Copy on select', 'Selecting text with the mouse copies it.', stToggle('terminal.copy_on_select')),
      stRow('terminal.option_as_meta', 'Option as Meta', "Option chords reach the terminal's program as Meta instead of typing characters.", stToggle('terminal.option_as_meta')),
      stRow('terminal.cursor_blink', 'Blinking cursor', 'A program can still ask for one when this is off.', stToggle('terminal.cursor_blink')),
      stRow('terminal.scrollback', 'Scrollback', 'Lines of history a terminal keeps.', stFixedCtl('terminal.scrollback')),
    ])
    + stGroup('Shell', [
      stRow('terminal.shell', 'Shell', 'The shell terminals run.', stFixedCtl('terminal.shell')),
      stRow('terminal.shell_integration', 'Shell integration', "New zsh and bash terminals report when a command finishes, so one out of view gets a mark. Your shell's files aren't changed.", stToggle('terminal.shell_integration')),
      stRow('terminal.remain_on_exit', 'Keep a pane whose program exits', 'The pane stays, showing how it ended, instead of closing.', stToggle('terminal.remain_on_exit')),
    ])
    + stGroup('Popup shell', [
      stRow('terminal.popup_scope', 'Popup shell', 'One popup shell for each worktree, or one shared by all of them.', stSeg('terminal.popup_scope', [['worktree', 'Per worktree'], ['global', 'Shared']])),
      stRow('terminal.popup_size', 'Popup shell size', "A preset's name, a share of the window, or a width and height.", stFixedCtl('terminal.popup_size')),
    ]),
  devices: () => stSection('devices', 'Devices', [
    stRow('devices.enabled', 'Give worktrees a device of their own', "An iOS Simulator beside the chat, for you and your agents to run and test apps in. Needs Xcode with an iOS Simulator installed. Turning this off shuts down Chasm's simulators and keeps their apps and data.", stToggle('devices.enabled')),
    stRow('devices.max', 'Devices at once', 'Automatic runs as many as free memory has room for.', stSeg('devices.max', [['auto', 'Automatic'], ['1', '1'], ['2', '2'], ['3', '3'], ['4', '4']])),
  ]),
  profiles: () => {
    const sec = cfgSection(cfgNow(), 'profiles'), colors = ['#7aa2f7', '#5cc8dc', '#e0af68', '#bb9af7', '#9ece6a', '#f7768e'];
    if (!sec.rows.length) return stSection('profiles', 'Profiles', [stCard('Profiles', 'profiles', sec.line, sec.source, stNone("One implicit profile, <code>default</code>: agents take chasmd's own environment and accounts."))]);
    const f = (r, k, alt) => stField(r.node, k, alt), roots = r => (r.node.map.roots ? r.node.map.roots.items || [r.node.map.roots] : []).map(cfgText);
    const def = sec.rows.find(r => f(r, 'default') === 'true') || sec.rows[0];
    const owner = p => { let best = null, len = -1; for (const r of sec.rows) for (const root of roots(r)) if ((p.path + '/').startsWith(root.replace(/\/?$/, '/')) && root.length > len) { best = r.name; len = root.length; } return best; };
    return stSection('profiles', 'Profiles', sec.rows.map((r, i) => {
      const mine = PROJECTS.filter(p => !p.temp && owner(p) === r.name), env = r.node.map.env && r.node.map.env.kind === 'map' ? Object.keys(r.node.map.env.map) : [];
      const label = f(r, 'label', esc(r.name[0].toUpperCase() + r.name.slice(1)));
      return stCard(`<span class="pdot" style="background:${f(r, 'color', colors[i % 6])}"></span>${label}${r === def ? '<span class="tagd">default</span>' : ''}`, 'profiles.' + r.name, r.line, sec.source,
        stKv([['roots', esc(`[${roots(r).join(', ')}]`), r.node.map.roots && r.node.map.roots.line], ['claude_dir', f(r, 'claude_dir', '~/.claude')], ['pi_dir', f(r, 'pi_dir', '~/.pi/agent')], ['codex_dir', f(r, 'codex_dir', '~/.codex')], ['gh_config_dir', f(r, 'gh_config_dir', "gh's own")],
          ['env', env.length ? esc(env.join(', ')) + ' <span class="dim">(names only)</span>' : 'none'], ['codex · agy', `${f(r, 'codex', 'true') === 'true' ? 'on' : 'off'} · ${f(r, 'agy', 'true') === 'true' ? 'on' : 'off'}`]]),
        `Projects here: ${mine.length ? mine.map(p => `<code>${esc(p.name)}</code>`).join(' ') : 'none under its roots'}`);
    }), 'A project belongs to the profile whose <code>roots</code> hold it; the longest root wins. Accounts and credentials stay in config.yaml: this page never shows an <code>env</code> value.');
  },
  keys: () => {
    const tabs = [['keys.prefix', 'After the prefix key', 'Keys pressed after the prefix key.'], ['keys.direct', 'Direct keys', 'Keys that work without the prefix.'], ['keys.composer', 'Composer keys', 'Keys in the chat composer.']];
    return stSection('keys', 'Keys', [stCard('Prefix key', 'keys.prefix_key', cfgE('keys.prefix_key').line, cfgE('keys.prefix_key').source, stFixed(['keys.prefix_key'])),
      ...tabs.map(([key, title, note]) => { const n = stNamed(key, node => node.kind === 'scalar' && node.v === 'none' ? '<span class="dim">unbound</span>' : esc(cfgText(node)), 'None of your own: the built-in keys apply.'); return stCard(title, key, n.sec.line, n.sec.source, n.body, note); })],
      'Only the bindings the file sets are listed. <button class="lnk" data-setshowkeys="1">Show keys</button> lists every key in force.');
  },
  commands: () => {
    const scripts = stNamed('scripts', n => `${stField(n, 'command')}${stField(n, 'title') ? ` <span class="dim">“${stField(n, 'title')}”</span>` : ''}`, 'No scripts. A script is a command of yours in the palette, bindable to a key.');
    const popups = stNamed('popups', n => `${stField(n, 'command')} <span class="dim">${['dir', 'size', 'paste'].map(k => stField(n, k) && `${k} ${stField(n, k)}`).filter(Boolean).join(' · ')}</span>`, 'No popups. A popup runs a command in a terminal over the window.');
    const sizes = stNamed('popup_sizes', n => esc(cfgText(n)), 'None of your own. Built in: small 40%, medium 60%, big 80%, large 92%.');
    return stSection('commands', 'Scripts and popups', [stCard('Personal scripts', 'scripts', scripts.sec.line, scripts.sec.source, scripts.body), stCard('Popups', 'popups', popups.sec.line, popups.sec.source, popups.body), stCard('Popup sizes', 'popup_sizes', sizes.sec.line, sizes.sec.source, sizes.body)]);
  },
  projects: () => {
    const top = k => cfgAt(cfgNow().root, [k]), src = k => top(k) ? 'file' : 'default';
    return stSection('projects', 'Projects and worktrees', [
      stProjectRootsCard(),
      stCard('Editor', 'editor', cfgE('editor').line, cfgE('editor').source, stFixed(['editor']), 'What opens a worktree or a file at a line, and where it runs.'),
      stCard('Hooks, cleanup and removal', 'worktree', (top('worktree') || {}).line, src('worktree'), stFixed(['worktree.hook_timeout', 'worktree.cleanup.idle_after', 'worktree.cleanup.disposable', 'worktree.remove_on_merge']), 'Project defaults live in <code>.chasm.yaml</code>.'),
    ]);
  },
  all: () => stSection('all', 'All settings', [`<div class="scard"><div class="scb">${stFixed(CFG_SCHEMA.map(s => s[0]))}</div></div>`], 'Every fixed key, as <code>chasm config show</code> lists them. Sections keyed by your own names (presets, keys, scripts, popups, profiles) are under their own headings.'),
};

// ----- the page -----
function stProblems() {
  const R = CFG.R, D = R.diags, errs = D.filter(d => d.sev === 'err').length, warns = D.length - errs;
  if (!D.length) return '';
  const lines = D.map(d => `<div class="${d.sev === 'err' ? 'e' : ''}" data-setline="${d.line}">config.yaml:${d.line}: ${d.sev === 'warn' ? 'warning: ' : ''}${d.key ? esc(d.key) + ': ' : ''}${esc(d.msg)}</div>`).join('');
  const n = (c, w) => `${c} ${w}${c === 1 ? '' : 's'}`;
  const msg = !R.ok ? `config.yaml doesn't read, so nothing in it applies. chasm keeps the settings it read at ${stClock(CFG.goodAt)}, shown below, and they can't be changed here until the file reads.`
    : errs ? `${n(errs, 'setting')} in config.yaml ${errs === 1 ? 'is' : 'are'} wrong and ${errs === 1 ? 'keeps' : 'keep'} the value from below${warns ? `; ${n(warns, 'warning')}` : ''}.` : `${n(warns, 'warning')} in config.yaml.`;
  return `<div class="sprob ${errs ? 'err' : ''}"><span class="dot"></span><div class="bd"><div class="msg">${msg}</div><div class="sdl">${lines}</div></div><div class="acts"><button class="btn" data-setline="${D[0].line}">Open config.yaml</button></div></div>`;
}
function stNote() {
  const n = CFG.note;
  if (n && n.err) return `<span class="sstat err">${esc(n.err)}</span>`;
  if (n && n.wrote) return `<span class="sstat ok">${n.value === null ? `Took ${esc(n.wrote)} out of the file` : `Wrote ${esc(n.wrote)}: ${esc(n.value)}`}</span>`;
  if (n && n.typed) return `<span class="sstat ok">Read your edit</span>`;
  return '';
}
function stFileView() {
  const lines = CFG.text.split('\n'), marks = {};
  for (const d of CFG.R.diags) marks[d.line] = marks[d.line] === 'e' ? 'e' : d.sev === 'err' ? 'e' : 'w';
  $('setGut').innerHTML = lines.map((_, i) => `<div class="${marks[i + 1] || ''} ${CFG.flash === i + 1 ? 'fl' : ''}">${i + 1}</div>`).join('');
  $('setHl').innerHTML = (CFG.flash ? `<div class="fl" style="top:${(CFG.flash - 1) * 18}px"></div>` : '') + Object.entries(marks).map(([l, k]) => `<div class="${k}" style="top:${(l - 1) * 18}px"></div>`).join('');
  stScrollSync();
}
function stScrollSync() { const t = $('setTxt'); $('setGut').style.transform = $('setHl').style.transform = `translateY(${-t.scrollTop}px)`; $('setCode').style.transform = `translate(${-t.scrollLeft}px, ${-t.scrollTop}px)`; }
const ST_TOK = /("[^"]*"|'[^']*')|([A-Za-z_][\w.-]*)(?=\s*:(?:\s|$))|(?<![\w.~\/-])(?:(true|false|null|none|off)|(\d+(?:\.\d+)?[smhd%]?))(?![\w.\/-])/g;
function stYamlLine(l) {
  const [body, com] = cfgCut(l), key = /^(\s*(?:- )?)("[^"]*"|'[^']*'|[^\s:#'"[{-][^:]*?)(?=\s*:(?:\s|$))/.exec(body);
  const rest = key ? body.slice(key[0].length) : body;
  let h = key ? esc(key[1]) + `<span class="tk-f">${esc(key[2])}</span>` : '', at = 0;
  for (const m of rest.matchAll(ST_TOK)) { h += esc(rest.slice(at, m.index)) + `<span class="tk-${m[1] ? 's' : m[2] ? 'f' : m[3] ? 'k' : 'n'}">${esc(m[0])}</span>`; at = m.index + m[0].length; }
  return h + esc(rest.slice(at)) + (com ? `<span class="tk-c">${esc(com)}</span>` : '');
}
function stCode() { $('setCode').innerHTML = $('setTxt').value.split('\n').map(stYamlLine).join('\n') + '\n'; }
function stReveal(line) {
  if (!line) return;
  CFG.flash = +line; stFileView();
  const t = $('setTxt'), y = (line - 1) * 18;
  if (y < t.scrollTop + 18 || y > t.scrollTop + t.clientHeight - 54) t.scrollTop = Math.max(0, y - t.clientHeight / 3);
  stScrollSync();
}
function renderSettings(typed) {
  $('setBtn').classList.toggle('on', ST.on);
  if (!ST.on) return;
  const R = CFG.R, bad = k => R.ok && R.diags.some(d => d.at === k);
  $('setPage').classList.toggle('nofile', !ST.file); $('setPage').classList.toggle('ro', !R.ok);
  $('setHead').innerHTML = `<h1>Settings</h1><button class="spath mono" data-setline="" title="Open it in your editor">${CFG_PATH}</button>${stNote()}<span class="sp"></span>`
    + `<button class="btn" data-act="openDiagnostics">Diagnostics</button><button class="btn" data-setline="">Open config.yaml</button><button class="btn quiet stesc" data-setact="close" title="Close settings"><kbd>esc</kbd>close</button>`;
  $('setProb').innerHTML = stProblems();
  $('setNav').innerHTML = ST_SECS.map(s => !s ? '<div class="navh">ADVANCED</div>' : `<button class="${ST.sec === s[0] ? 'on' : ''}" data-setsec="${s[0]}">${s[1]}${s[2].some(bad) ? '<i class="dot"></i>' : ''}</button>`).join('');
  const top = $('setMain').scrollTop;
  $('setMain').innerHTML = `<div class="smax">${ST_BODY[ST.sec]()}</div>`; $('setMain').scrollTop = top;
  stSyncToggleFrames();
  $('setProto').innerHTML = '<b>Prototype</b><div class="grp">File<div class="seg">' + Object.entries(CFG_SCENES).map(([k, [l]]) => `<button class="${CFG.scene === k ? 'on' : ''}" data-setscene="${k}">${l}</button>`).join('') + '</div></div>'
    + '<div class="grp">Channel<div class="seg">' + ['stable', 'dev-settings'].map(c => `<button class="${CFG.channel === c ? 'on' : ''}" data-setchan="${c}">${c}</button>`).join('') + '</div></div>'
    + `<div class="grp">chasmd<div class="seg"><button class="${S.offline ? '' : 'on'}" data-setaway="0">Connected</button><button class="${S.offline ? 'on' : ''}" data-setaway="1">Away</button></div></div>`
    + `<div class="grp"><div class="seg"><button class="${ST.file ? 'on' : ''}" data-setact="file">config.yaml beside</button></div></div>`;
  if (!typed) $('setTxt').value = CFG.text;
  stCode();
  stFileView();
  if (CFG.flash && !typed) stReveal(CFG.flash);
}
function openSettings(sec) {
  if (typeof diagHide === 'function') diagHide();
  if (typeof closeAutomationPage === 'function') closeAutomationPage(true);
  hiHide(); closeMenu(); ST.on = true; if (sec && ST_BODY[sec]) ST.sec = sec; CFG.note = null; CFG.flash = null;
  $('setPage').classList.add('on'); renderSettings(); $('setMain').scrollTop = 0;
}
function setHide() { if (!ST.on) return; ST.on = false; ST.rmRoot = null; ST.dd = null; $('setPage').classList.remove('on'); $('setBtn').classList.remove('on'); }
function closeSettings() { setHide(); $('input').focus(); }

// ----- Add project root sheet (#rootdlg / #rootBody) -----
const ROOT_PREVIEWS = {
  '~/src': ['chasm', 'ghostty', 'ripgrep'],
  '~/work': ['billing-api', 'web-console', 'infra', 'payments-sdk', 'ledger-cli'],
  '~/code': ['workmux', 'aven', 'blog', 'dotfiles'],
  '~/oss': ['gpui-kit', 'serde-yaml-ng', 'ratatui'],
};
function rootMatchRepos(path) {
  const p = String(path || '').trim().replace(/\/+$/, '');
  if (!p) return [];
  if (ROOT_PREVIEWS[p]) return ROOT_PREVIEWS[p];
  const base = p.split('/').pop() || 'project';
  return /^~/.test(p) || p.startsWith('/') ? [`${base}-app`, `${base}-lib`] : [];
}
function rootRenderPreview() {
  const inp = $('rootPath'), pv = $('rootPrev'), add = $('rootAdd');
  if (!inp || !pv || !add) return;
  const val = inp.value.trim().replace(/\/+$/, '');
  const exists = val && PROJECT_ROOTS.some(r => r.path.replace(/\/+$/, '') === val);
  const repos = exists ? [] : rootMatchRepos(val);
  add.disabled = !val || exists;
  if (!val) pv.innerHTML = '<div class="rootp-empty">Enter a folder path to preview git repositories inside it.</div>';
  else if (exists) pv.innerHTML = `<div class="rootp-empty">Already in <code>project_roots</code>.</div>`;
  else if (!repos.length) pv.innerHTML = '<div class="rootp-empty">Start with <code>~/</code> or <code>/</code> to scan direct child repositories.</div>';
  else pv.innerHTML = `<div class="rootp-h">${repos.length} git ${repos.length === 1 ? 'repository' : 'repositories'} found directly inside <code>${esc(val)}</code></div>`
    + `<div class="rootp-list">${repos.map(r => `<span class="rootp-tag mono">${esc(r)}</span>`).join('')}</div>`;
}
function closeRootSheet() { $('rootdlg').classList.remove('on'); }
function openRootSheet() {
  closeMenu();
  $('rootBody').innerHTML = `<h2>Add project root</h2>`
    + `<div class="fld"><label for="rootPath">Folder path</label><input id="rootPath" class="mono" placeholder="~/src" autocomplete="off" spellcheck="false"></div>`
    + `<div class="rootprev" id="rootPrev"></div>`
    + `<div class="mfoot"><button class="btn" data-rootmodal="cancel">Cancel</button><button class="btn pri" id="rootAdd" data-rootmodal="add" disabled>Add root</button></div>`;
  $('rootdlg').classList.add('on');
  rootRenderPreview();
  const inp = $('rootPath');
  inp.focus();
  inp.oninput = rootRenderPreview;
  inp.onkeydown = e => {
    if (e.key === 'Enter' && !$('rootAdd').disabled) { e.preventDefault(); rootConfirmAdd(); }
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeRootSheet(); }
  };
}
function rootConfirmAdd() {
  const inp = $('rootPath');
  if (!inp) return;
  const val = inp.value.trim().replace(/\/+$/, '');
  if (!val || PROJECT_ROOTS.some(r => r.path.replace(/\/+$/, '') === val)) return;
  const repos = rootMatchRepos(val);
  PROJECT_ROOTS.push({ path: val, profile: S.profile, repos });
  closeRootSheet();
  if (typeof renderSettings === 'function' && ST.on) renderSettings();
  if (typeof renderLauncher === 'function' && $('launch').classList.contains('on')) renderLauncher();
  toast('Added project root', `${val} (${repos.length} ${repos.length === 1 ? 'repo' : 'repos'})`);
}
function stOpenEditor(line, key) {
  if (!line && key) { const p = key.split('.'); while (p.length && !line) { const n = cfgAt(cfgNow().root, p); line = n && n.line; p.pop(); } }
  toast('Opens config.yaml in your editor', `zed ${CFG_PATH}${line ? ':' + line : ''}`);
  if (ST.file) stReveal(line || 1);
}
function cfgFromMode(h, mode) { cfgWrite('agents.default_mode.' + h, mode === 'bypass' ? 'bypassPermissions' : mode); }

// ----- Drag & drop for Agents order and Status bar parts -----
document.addEventListener('dragstart', e => {
  const agt = e.target.closest('.agt-row[draggable="true"]');
  if (agt) { ST.dragAgent = agt.dataset.agth; agt.classList.add('dragging'); e.dataTransfer.effectAllowed = 'move'; return; }
  const bar = e.target.closest('.sbar-row[draggable="true"]');
  if (bar) { ST.dragBar = bar.dataset.barid; bar.classList.add('dragging'); e.dataTransfer.effectAllowed = 'move'; }
});
document.addEventListener('dragend', () => {
  ST.dragAgent = null; ST.dragBar = null;
  document.querySelectorAll('#setPage .dragging, #setPage .dragover').forEach(el => el.classList.remove('dragging', 'dragover'));
});
document.addEventListener('dragover', e => {
  if (ST.dragAgent) {
    const row = e.target.closest('.agt-row');
    if (row && !row.classList.contains('off')) { e.preventDefault(); row.classList.add('dragover'); }
  } else if (ST.dragBar) {
    const tgt = e.target.closest('.sbar-row, .sbar-zone');
    if (tgt) { e.preventDefault(); tgt.classList.add('dragover'); }
  }
});
document.addEventListener('dragleave', e => {
  const el = e.target.closest('.agt-row, .sbar-row, .sbar-zone');
  if (el) el.classList.remove('dragover');
});
document.addEventListener('drop', e => {
  if (ST.dragAgent) {
    const row = e.target.closest('.agt-row');
    if (!row || row.classList.contains('off')) return;
    e.preventDefault();
    const from = ST.dragAgent, to = row.dataset.agth;
    ST.dragAgent = null;
    if (from && to && from !== to) {
      const enabled = stEnabledAgents().filter(h => h !== from);
      const idx = enabled.indexOf(to);
      enabled.splice(idx < 0 ? enabled.length : idx, 0, from);
      stSetAgentOrder(enabled);
    }
    return;
  }
  if (ST.dragBar) {
    const row = e.target.closest('.sbar-row'), zone = e.target.closest('.sbar-zone');
    if (!row && !zone) return;
    e.preventDefault();
    const id = ST.dragBar;
    ST.dragBar = null;
    const { left, right } = stBarLayout();
    const nextL = left.filter(x => x !== id), nextR = right.filter(x => x !== id);
    const targetSide = row ? row.dataset.barside : zone.dataset.barzone;
    if (targetSide === 'left' || targetSide === 'right') {
      const arr = targetSide === 'left' ? nextL : nextR;
      const beforeId = row ? row.dataset.barid : null;
      const idx = beforeId ? arr.indexOf(beforeId) : -1;
      arr.splice(idx < 0 ? arr.length : idx, 0, id);
    }
    stWriteBarLayout(nextL, nextR);
  }
});

document.addEventListener('click', e => {
  const open = e.target.closest('[data-setact="open"]'); if (open) return ST.on ? closeSettings() : openSettings();
  if (!ST.on) return;
  if (ST.dd && !e.target.closest('.stdd')) { ST.dd = null; renderSettings(); }
  if (!e.target.closest('#setPage')) return;
  const t = e.target.closest('[data-setdd],[data-setk],[data-setlocal],[data-setreset],[data-setline],[data-setsec],[data-setscene],[data-setchan],[data-setaway],[data-setact],[data-setplay],[data-setshowkeys],[data-setdocs],[data-agt-toggle],[data-bartog],[data-rootask],[data-rootcancel],[data-rootdel]');
  if (!t || t.tagName === 'SELECT' || t.tagName === 'INPUT') return;
  const d = t.dataset;
  if (d.setdd) { ST.dd = ST.dd === d.setdd ? null : d.setdd; return renderSettings(); }
  if (d.setlocal) {
    S[d.setlocal] = !S[d.setlocal];
    if (d.tgid) stKickToggle(d.tgid, S[d.setlocal]);
    renderSettings();
    return toast(`${d.setlocal === 'banners' ? 'Notification banners' : d.setlocal} ${S[d.setlocal] ? 'on' : 'off'}`, 'Kept for this channel, not in config.yaml.');
  }
  if (d.agtToggle) {
    const h = d.agtToggle, enabled = stEnabledAgents(), isOn = enabled.includes(h);
    if (isOn && enabled.length <= 1) return;
    const next = isOn ? enabled.filter(x => x !== h) : [...enabled, h];
    if (d.tgid) stKickToggle(d.tgid, !isOn);
    return stSetAgentOrder(next);
  }
  if (d.bartog) {
    const id = d.bartog, { left, right } = stBarLayout();
    const inL = left.includes(id), inR = right.includes(id);
    const nextOn = !(inL || inR);
    if (d.tgid) stKickToggle(d.tgid, nextOn);
    if (inL || inR) stWriteBarLayout(left.filter(x => x !== id), right.filter(x => x !== id));
    else stWriteBarLayout(id === 'usage' ? left : [...left, id], id === 'usage' ? [...right, id] : right);
    return;
  }
  if (d.setk) {
    ST.dd = null;
    if (t.classList.contains('tg') && d.tgid) stKickToggle(d.tgid, !t.classList.contains('on'));
    return cfgWrite(d.setk, d.setv);
  }
  if (d.setreset) return cfgWrite(d.setreset, null);
  if ('setline' in d) return stOpenEditor(+d.setline || null, d.setkey);
  if (d.setsec) { ST.sec = d.setsec; ST.rmRoot = null; ST.dd = null; CFG.note = null; CFG.flash = null; renderSettings(); $('setMain').scrollTop = 0; return; }
  if (d.setscene) { CFG.scene = d.setscene; if (d.setscene === 'broken') cfgApply(CFG_SAMPLE); return cfgApply(CFG_SCENES[d.setscene][1]()); }
  if (d.setchan) { CFG.channel = d.setchan; return cfgApply(CFG.text); }
  if (d.setaway) { setConn(d.setaway === '1' ? 'reconnecting' : 'connected'); return renderSettings(); }
  if (d.setplay) return toast(`Plays ${d.setplay}`, 'The sound a banner of this kind makes');
  if (d.setshowkeys) return typeof openHintCard === 'function' ? openHintCard() : toast('Lists every key');
  if (d.setdocs) return toast('Opens Chasm documentation', 'https://chasm.sh/docs' + d.setdocs);
  if (d.rootask) { ST.rmRoot = d.rootask; return renderSettings(); }
  if (d.rootcancel) { ST.rmRoot = null; return renderSettings(); }
  if (d.rootdel !== undefined) {
    const idx = +d.rootdel, removed = PROJECT_ROOTS[idx];
    if (removed) PROJECT_ROOTS.splice(idx, 1);
    ST.rmRoot = null;
    renderSettings();
    if (typeof renderLauncher === 'function' && $('launch').classList.contains('on')) renderLauncher();
    if (removed) toast('Removed project root', removed.path);
    return;
  }
  if (d.setact === 'close') return closeSettings();
  if (d.setact === 'file') { ST.file = !ST.file; return renderSettings(); }
  if (d.setact === 'previewTheme') return typeof openThemePicker === 'function' && openThemePicker();
  if (d.setact === 'addRoot') return openRootSheet();
});
document.addEventListener('click', e => {
  if (!$('rootdlg').classList.contains('on')) return;
  if (e.target === $('rootdlg')) return closeRootSheet();
  const b = e.target.closest('[data-rootmodal]');
  if (!b) return;
  if (b.dataset.rootmodal === 'cancel') return closeRootSheet();
  if (b.dataset.rootmodal === 'add') return rootConfirmAdd();
});
document.addEventListener('change', e => {
  const d = e.target.dataset;
  if (!ST.on || !d.setk) return;
  const val = e.target.value.trim();
  if (val === '' && e.target.classList.contains('swhex')) { renderSettings(); return; }
  if (!cfgWrite(d.setk, val === '' && e.target.tagName === 'SELECT' ? null : val)) renderSettings();
});
$('setTxt').addEventListener('input', () => { stCode(); clearTimeout(ST.typeT); ST.typeT = setTimeout(() => { CFG.scene = null; cfgApply($('setTxt').value, { typed: true }); }, 300); });
$('setTxt').addEventListener('scroll', stScrollSync);
document.addEventListener('keydown', e => {
  if ((e.metaKey || e.ctrlKey) && e.key === ',') { e.preventDefault(); e.stopPropagation(); return ST.on ? closeSettings() : openSettings(); }
  if ($('rootdlg').classList.contains('on')) { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeRootSheet(); } return; }
  if ($('serverdlg').classList.contains('on')) return;
  if (!ST.on || $('pal').classList.contains('on') || $('themedlg').classList.contains('on') || S.menu) return;
  const el = document.activeElement, typing = el && el.closest('#setPage') && ['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName);
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); if (ST.dd) { ST.dd = null; return renderSettings(); } return typing ? el.blur() : closeSettings(); }
  if (typing) { e.stopPropagation(); if (e.key === 'Enter' && el.tagName === 'INPUT') el.blur(); }
}, true);
window.addEventListener('load', () => {
  const q = new URLSearchParams(location.search); if (!q.has('settings')) return;
  if (q.get('channel')) CFG.channel = q.get('channel');
  if (CFG_SCENES[q.get('scene')]) { CFG.scene = q.get('scene'); cfgApply(CFG_SAMPLE); cfgApply(CFG_SCENES[CFG.scene][1]()); } else cfgApply(CFG.text);
  openSettings(q.get('settings'));
});
