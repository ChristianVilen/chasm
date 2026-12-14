// ---------- settings ----------
// Settings (⌘, the sidebar's foot, or the palette) opens over the panes as History does. It is a window onto
// config.yaml: every row names its key, shows the value in force and where it comes from (the default, a line of
// the file, or the running channel's entry), and a control writes that one key's line through chasmd. Sections that
// don't suit controls (profiles, keys, scripts, popups, projects, worktrees) are summaries with "Edit in
// config.yaml", which opens the editor at the key's line. While the file doesn't read, the page shows its
// problems as `chasm config check` prints them, keeps showing what chasmd read last, and its controls are read-only.
const ST = { on: false, sec: 'agents', file: true, typeT: null };
const ST_ICON = '<path d="M2.5 5h5M11.5 5h2M2.5 11h2M8.5 11h5"/><circle cx="9.5" cy="5" r="1.8"/><circle cx="6.5" cy="11" r="1.8"/>';
const ST_MODE = { default: 'Default mode', acceptEdits: 'Accept edits', plan: 'Plan mode', auto: 'Auto mode', bypassPermissions: 'Bypass permissions' };
const ST_LOCK = '<rect x="3.5" y="7.5" width="9" height="6" rx="1.5"/><path d="M5.5 7.5V5.5a2.5 2.5 0 0 1 5 0v2"/>';
const ST_LOCK_WHY = { file: 'Read-only until config.yaml reads', away: 'Read-only while chasmd is away', channel: "Read-only: this channel's entry sets it", form: "Read-only: written in a form chasm doesn't edit" };
const ST_HARN = { claude: 'Claude Code', agy: 'Antigravity', pi: 'Pi', codex: 'Codex' };
const stDiags = key => CFG.R.diags.filter(d => d.at === key);
const stClock = t => new Date(t).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });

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
  // a lock stands beside a control the page can't change now; a row whose control is only a way into the file has none
  const ctl = control(e, lock ? 'disabled' : ''), mark = lock && / disabled/.test(ctl) ? `<span class="slock" title="${ST_LOCK_WHY[lock.why]}">${mi(ST_LOCK, 12)}</span>` : '';
  return `<div class="strow ${lock ? 'locked' : ''} ${ds.length ? 'bad' : ''}"><div class="sl"><div class="sn">${label}</div>${desc ? `<div class="sd">${desc}</div>` : ''}`
    + `<div class="sm"><code>${key}</code>${stSrc(e)}${e.source === 'file' && !lock ? `<button class="rst" data-setreset="${key}" title="Take ${key} out of config.yaml, back to the default (${esc(defShown)})">Reset</button>` : ''}</div>`
    + ds.map(d => `<div class="serr" data-setline="${d.line}">config.yaml:${d.line}: ${esc(d.key)}: ${esc(d.msg)}<span> · ${esc(e.v || defShown)} applies</span></div>`).join('') + why
    + `</div><div class="sc">${mark}${ctl}</div></div>`;
}
// the switch the last write flipped slides to its new side
const stToggle = (key, on = 'true', off = 'false') => (e, dis) => `<button class="tg ${e.v === on ? 'on' : ''} ${CFG.note && CFG.note.wrote === key ? 'moved' : ''}" role="switch" aria-checked="${e.v === on}" data-setk="${key}" data-setv="${e.v === on ? off : on}" ${dis}><i></i></button>`;
const stSeg = (key, opts) => (e, dis) => `<div class="seg">${opts.map(([v, l]) => `<button class="${e.v === v ? 'on' : ''}" data-setk="${key}" data-setv="${v}" ${dis}>${l}</button>`).join('')}</div>`;
// a value the file holds that isn't among the choices is listed too, as written
const stSelect = (key, opts, unset, name = v => v) => (e, dis) => {
  const all = opts.some(([v]) => v === e.v) || !e.v ? opts : [[e.v, name(e.v)], ...opts];
  return `<span class="sel"><select data-setk="${key}" ${dis}>${unset ? `<option value="" ${e.v ? '' : 'selected'}>${unset}</option>` : ''}${all.map(([v, l]) => `<option value="${esc(v)}" ${e.v === v ? 'selected' : ''}>${esc(l)}</option>`).join('')}</select>${mi(MI.down, 10)}</span>`;
};
const stStep = (key, lo, hi, by, unit) => (e, dis) => {
  const x = +e.v, r = n => String(Math.round(n * 10) / 10);
  return `<div class="step"><button data-setk="${key}" data-setv="${r(x - by)}" ${x - by < lo ? 'disabled' : dis} title="Less">−</button><span class="mono">${esc(e.v)}${unit}</span><button data-setk="${key}" data-setv="${r(x + by)}" ${x + by > hi ? 'disabled' : dis} title="More">+</button></div>`;
};
const stInput = (key, w = 120) => (e, dis) => `<input class="sin mono" style="width:${w}px" data-setk="${key}" value="${esc(e.v)}" spellcheck="false" autocomplete="off" ${dis}>`;
const stSound = key => (e, dis) => stSelect(key, [['none', 'No sound'], ...CFG_SOUNDS.map(s => [s, s])])(e, dis) + `<button class="play" data-setplay="${esc(e.v)}" title="Play it" ${e.v === 'none' ? 'disabled' : ''}>${mi('<path d="M5 3.5v9l7-4.5z"/>', 12)}</button>`;
const stDur = (key, opts) => stSelect(key, opts.map(v => [v, v === 'off' ? 'Never' : stDurWords(v)]), null, v => stDurWords(v));
const stDurWords = v => v.replace(/(\d+)\s*([smhd])/g, (_, n, u) => `${n} ${{ s: 'second', m: 'minute', h: 'hour', d: 'day' }[u]}${n === '1' ? '' : 's'}`);
const stGroup = (title, rows, note) => `<div class="sgrp"><div class="sgh">${title}</div>${rows.join('')}${note ? `<div class="sgn">${note}</div>` : ''}</div>`;

// ----- a summary of a section the page doesn't edit -----
function stCard(title, key, line, source, body, note) {
  const src = source === 'default' ? '<span class="src d">not in config.yaml</span>' : stSrc({ source, line });
  return `<div class="scard"><div class="sch"><div class="sct"><div class="sn">${title}</div><div class="sm"><code>${key}</code>${src}</div></div>`
    + `<button class="btn" data-setline="${line || ''}" data-setkey="${key}">${line ? 'Edit in config.yaml' : 'Add in config.yaml'}</button></div>`
    + (note ? `<div class="scn">${note}</div>` : '') + `<div class="scb">${body}</div></div>`;
}
// long dotted keys get a wider key column, so each shows whole
const stKv = rows => rows.length ? `<div class="kv ${rows.some(r => r[0].length > 20) ? 'kfull' : ''}">${rows.map(([k, v, line, tag]) => `<div class="kvr" ${line ? `data-setline="${line}"` : ''}><span class="k mono">${esc(k)}</span><span class="v mono">${v}</span>${tag ? `<span class="t">${tag}</span>` : ''}${line ? `<span class="ln mono">:${line}</span>` : ''}</div>`).join('')}</div>` : '';
const stNone = t => `<div class="knone">${t}</div>`;
// a fixed key shown without a control: its value and source
function stFixed(keys) {
  return stKv(keys.map(k => { const e = cfgE(k); return [k, esc(e.v || e.defNote), e.line, e.source === 'channel' ? `channels.${esc(CFG.channel)}` : e.source === 'file' ? '' : e.defNote && e.v ? esc(e.defNote) : e.source === 'ghostty' ? 'from Ghostty' : 'default']; }));
}
function stNamed(key, show, empty) {
  const sec = cfgSection(cfgNow(), key);
  return { sec, body: sec.rows.length ? stKv(sec.rows.map(r => [r.name, show(r.node), r.line, r.source === 'channel' ? `channels.${esc(CFG.channel)}` : ''])) : stNone(empty) };
}
const stField = (node, k, alt = '') => { const n = node.kind === 'map' ? node.map[k] : null; return n ? esc(cfgText(n)) : alt; };

// ----- the sections -----
const ST_SECS = [
  ['agents', 'Agents', ['agents.default_harness', 'agents.default_mode.claude', 'agents.default_mode.agy', 'agents.default_mode.codex', 'agents.idle_stop', 'agents.auto_continue', 'agents.hide_older_models.codex', 'titles.generate', 'titles.model']],
  ['notifications', 'Notifications', ['notifications.sound.needs_you', 'notifications.sound.finished', 'notifications.sound.shell']],
  ['appearance', 'Appearance', ['ui.text_size', 'ui.usage_meters', 'sidebar.outside_processes']],
  ['terminal', 'Terminal', ['terminal.font_family', 'terminal.font_size', 'terminal.line_height', 'terminal.cursor_blink', 'terminal.copy_on_select', 'terminal.option_as_meta', 'terminal.padding_color', 'terminal.remain_on_exit', 'terminal.popup_scope', 'terminal.shell', 'terminal.scrollback', 'terminal.popup_size']],
  ['system', 'Power and storage', ['power.keep_awake', 'retention.keep', 'retention.prune_every']],
  null,
  ['profiles', 'Profiles', []],
  ['keys', 'Keys', ['keys.prefix_key']],
  ['commands', 'Scripts and popups', []],
  ['projects', 'Projects and worktrees', ['project_roots', 'editor', 'worktree.hook_timeout', 'worktree.cleanup.idle_after', 'worktree.cleanup.disposable', 'worktree.remove_on_merge']],
  null,
  ['all', 'All settings', []],
];
const ST_BODY = {
  agents: () => {
    const modes = h => CFG_DEF['agents.default_mode.' + h][1] && ({ claude: ['default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions'], agy: ['default', 'acceptEdits', 'plan', 'bypassPermissions'], codex: ['default', 'bypassPermissions'] })[h].map(m => [m, ST_MODE[m]]);
    const presets = stNamed('agents.presets', n => ['harness', 'model', 'effort'].map(f => stField(n, f)).filter(Boolean).join(' · ') || 'the defaults', 'No presets. A preset names a harness, model and effort for <code>chasm agent new --agent &lt;name&gt;</code>.');
    return stGroup('New sessions', [
      stRow('agents.default_harness', 'Default agent', '<code>chasm agent new</code> starts it when no flag, preset or calling session chooses one.', stSeg('agents.default_harness', Object.entries(ST_HARN))),
      stRow('agents.default_mode.claude', 'Claude Code starts in', 'The composer\'s Mode menu writes this key too ("Use … for new sessions").', stSelect('agents.default_mode.claude', modes('claude'), "Claude Code's own setting")),
      stRow('agents.default_mode.agy', 'Antigravity starts in', '', stSelect('agents.default_mode.agy', modes('agy'))),
      stRow('agents.default_mode.codex', 'Codex starts in', '', stSelect('agents.default_mode.codex', modes('codex'))),
    ], 'Pi has no modes. A new session\'s model and effort come from its harness\'s own settings, or from a preset: chasm has no key for them.')
      + stGroup('While they run', [
        stRow('agents.idle_stop', 'Stop idle agents after', 'Frees the memory of an agent waiting for a prompt. Its session stays open and the next prompt resumes it.', stDur('agents.idle_stop', ['off', '15m', '30m', '1h', '4h', '1d'])),
        stRow('agents.auto_continue', 'Continue after a rate limit', 'Sends a short prompt once the limit resets, unless you wrote to the session since.', stToggle('agents.auto_continue')),
        stRow('agents.hide_older_models.codex', 'Hide older Codex models', 'The model picker lists the newest version of each GPT family.', stToggle('agents.hide_older_models.codex')),
      ])
      + stGroup('Session titles', [
        stRow('titles.generate', 'Name sessions with a model', 'Until it answers, the first prompt is the title.', stToggle('titles.generate')),
        stRow('titles.model', 'Model for titles', 'A Claude alias or a full model name.', stInput('titles.model')),
      ])
      + stGroup('Presets', [stCard('Agent presets', 'agents.presets', presets.sec.line, presets.sec.source, presets.body)]);
  },
  notifications: () => stGroup('Sounds', [
    stRow('notifications.sound.needs_you', 'An agent needs you', 'It waits on your approval or your answer.', stSound('notifications.sound.needs_you')),
    stRow('notifications.sound.finished', 'An agent finished', 'A turn ended in a session you are not looking at.', stSound('notifications.sound.finished')),
    stRow('notifications.sound.shell', 'A terminal program notifies', 'A program in a terminal you can\'t see posted a notification.', stSound('notifications.sound.shell')),
  ], 'These are the sounds of macOS banners; Linux notifications are silent. Whether banners show at all is macOS\'s own setting, under System Settings › Notifications › chasm. A sound file of your own in ~/Library/Sounds is named in config.yaml.'),
  appearance: () => stGroup('Text', [
    stRow('ui.text_size', 'Text size', '⌘= and ⌘- change it from here for now; ⌘0 comes back to it. Terminals have their own size.', stStep('ui.text_size', 11, 22, 1, ' px')),
  ]) + stGroup('Status bar and sidebar', [
    stRow('ui.usage_meters', 'Plan usage meters', 'Upright bars side by side, or thin stacked bars with one percentage.', stSeg('ui.usage_meters', [['columns', 'Columns'], ['stacked', 'Stacked']])),
    stRow('sidebar.outside_processes', 'List processes chasm didn\'t start', 'A line in a worktree\'s card for each process working there that chasm didn\'t start.', stToggle('sidebar.outside_processes', 'all', 'none')),
  ]),
  terminal: () => stGroup('Font', [
    stRow('terminal.font_family', 'Font', 'Also the font of code and diffs in chats. A list of families is tried in order.', e => `<span class="ro mono">${esc(e.v)}</span><button class="btn" data-setline="${e.line || ''}" data-setkey="terminal.font_family">${e.line ? 'Edit' : 'Set'} in config.yaml</button>`),
    stRow('terminal.font_size', 'Size', '', stStep('terminal.font_size', 6, 72, 1, ' pt')),
    stRow('terminal.line_height', 'Line height', 'A multiple of the size.', stStep('terminal.line_height', 1, 3, .1, '')),
  ]) + stGroup('Behaviour', [
    stRow('terminal.copy_on_select', 'Copy on select', 'A finished mouse selection goes to the clipboard.', stToggle('terminal.copy_on_select')),
    stRow('terminal.cursor_blink', 'Blinking cursor', 'A program can still ask for one when this is off.', stToggle('terminal.cursor_blink')),
    stRow('terminal.option_as_meta', 'Option as Meta', 'Option chords reach the program as Esc-prefixed keys instead of typing characters.', stToggle('terminal.option_as_meta')),
    stRow('terminal.remain_on_exit', 'Keep a pane when its program exits', 'It shows how the program ended, and ↵ starts a shell there.', stToggle('terminal.remain_on_exit')),
    stRow('terminal.padding_color', 'Padding colour', 'What colours the space round the grid.', stSelect('terminal.padding_color', [['background', 'The terminal\'s background'], ['extend', 'Extend the edge cells'], ['extend-always', 'Always extend']])),
    stRow('terminal.popup_scope', 'Popup shell', 'One for each worktree, or one shared by all of them.', stSeg('terminal.popup_scope', [['worktree', 'Per worktree'], ['global', 'Global']])),
  ]) + stGroup('Also in config.yaml', [stCard('Shell, scrollback and popup size', 'terminal', (cfgAt(cfgNow().root, ['terminal']) || {}).line, cfgAt(cfgNow().root, ['terminal']) ? 'file' : 'default', stFixed(['terminal.shell', 'terminal.scrollback', 'terminal.popup_size']), 'They apply to terminals started afterwards.')]),
  system: () => stGroup('Power', [
    stRow('power.keep_awake', 'Keep the Mac awake while agents work', 'Only while a turn runs and waits on nothing from you. The display may sleep, and closing the lid still sleeps the machine.', stToggle('power.keep_awake', 'while_working', 'off')),
  ]) + stGroup('Storage', [
    stRow('retention.keep', 'Keep old records for', 'Receipts, delivered prompts and other records no session reads any more. Sessions and transcripts are always kept.', stDur('retention.keep', ['1d', '7d', '30d', '90d'])),
  ], `Records are pruned every <code>${esc(cfgE('retention.prune_every').v)}</code> (<code>retention.prune_every</code>).`),
  profiles: () => {
    const sec = cfgSection(cfgNow(), 'profiles'), colors = ['#7aa2f7', '#5cc8dc', '#e0af68', '#bb9af7', '#9ece6a', '#f7768e'];
    if (!sec.rows.length) return stGroup('Profiles', [stCard('Profiles', 'profiles', sec.line, sec.source, stNone('One implicit profile, <code>default</code>: agents take chasmd\'s own environment and accounts.'))]);
    const f = (r, k, alt) => stField(r.node, k, alt), roots = r => (r.node.map.roots ? r.node.map.roots.items || [r.node.map.roots] : []).map(cfgText);
    const def = sec.rows.find(r => f(r, 'default') === 'true') || sec.rows[0];
    // a project belongs to the profile whose root holds it, the longest such root
    const owner = p => { let best = null, len = -1; for (const r of sec.rows) for (const root of roots(r)) if ((p.path + '/').startsWith(root.replace(/\/?$/, '/')) && root.length > len) { best = r.name; len = root.length; } return best; };
    return stGroup('Profiles', sec.rows.map((r, i) => {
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
    return stGroup('Prefix', [stCard('Prefix key', 'keys.prefix_key', cfgE('keys.prefix_key').line, cfgE('keys.prefix_key').source, stFixed(['keys.prefix_key']))])
      + stGroup('Your bindings', tabs.map(([key, title, note]) => { const n = stNamed(key, node => node.kind === 'scalar' && node.v === 'none' ? '<span class="dim">unbound</span>' : esc(cfgText(node)), 'None of your own: the built-in keys apply.'); return stCard(title, key, n.sec.line, n.sec.source, n.body, note); }),
        'Only the bindings the file sets are listed. <button class="lnk" data-setshowkeys="1">Show keys</button> lists every key in force.');
  },
  commands: () => {
    const scripts = stNamed('scripts', n => `${stField(n, 'command')}${stField(n, 'title') ? ` <span class="dim">“${stField(n, 'title')}”</span>` : ''}`, 'No scripts. A script is a command of yours in the palette, bindable to a key.');
    const popups = stNamed('popups', n => `${stField(n, 'command')} <span class="dim">${['dir', 'size', 'paste'].map(k => stField(n, k) && `${k} ${stField(n, k)}`).filter(Boolean).join(' · ')}</span>`, 'No popups. A popup runs a command in a terminal over the window.');
    const sizes = stNamed('popup_sizes', n => esc(cfgText(n)), 'None of your own. Built in: small 40%, medium 60%, big 80%, large 92%.');
    return stGroup('Scripts and popups', [stCard('Personal scripts', 'scripts', scripts.sec.line, scripts.sec.source, scripts.body), stCard('Popups', 'popups', popups.sec.line, popups.sec.source, popups.body), stCard('Popup sizes', 'popup_sizes', sizes.sec.line, sizes.sec.source, sizes.body)]);
  },
  projects: () => {
    const top = k => cfgAt(cfgNow().root, [k]), src = k => top(k) ? 'file' : 'default';
    return stGroup('Projects', [
      stCard('Project folders', 'project_roots', cfgE('project_roots').line, cfgE('project_roots').source, stFixed(['project_roots']), 'The app offers the git repositories directly inside these.'),
      stCard('Editor', 'editor', cfgE('editor').line, cfgE('editor').source, stFixed(['editor']), 'What opens a worktree or a file at a line, and where it runs.'),
    ]) + stGroup('Worktrees', [stCard('Hooks, cleanup and removal', 'worktree', (top('worktree') || {}).line, src('worktree'), stFixed(['worktree.hook_timeout', 'worktree.cleanup.idle_after', 'worktree.cleanup.disposable', 'worktree.remove_on_merge']), 'How worktrees are made is workmux\'s configuration (<code>.workmux.yaml</code>), which Chasm never overrides.')]);
  },
  all: () => stGroup('Every fixed key, as <code>chasm config show</code> lists them', [`<div class="scard"><div class="scb">${stFixed(CFG_SCHEMA.map(s => s[0]))}</div></div>`], 'Sections keyed by your own names (presets, keys, scripts, popups, profiles) are under their own headings.'),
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
  return `<span class="sstat">${CFG.text.trim() ? 'Read ' + stClock(CFG.goodAt) : 'No file yet: every setting has its default, and the first change creates it'}</span>`;
}
function stFileView() {
  const lines = CFG.text.split('\n'), marks = {};
  for (const d of CFG.R.diags) marks[d.line] = marks[d.line] === 'e' ? 'e' : d.sev === 'err' ? 'e' : 'w';
  $('setGut').innerHTML = lines.map((_, i) => `<div class="${marks[i + 1] || ''} ${CFG.flash === i + 1 ? 'fl' : ''}">${i + 1}</div>`).join('');
  $('setHl').innerHTML = (CFG.flash ? `<div class="fl" style="top:${(CFG.flash - 1) * 18}px"></div>` : '') + Object.entries(marks).map(([l, k]) => `<div class="${k}" style="top:${(l - 1) * 18}px"></div>`).join('');
  stScrollSync();
}
function stScrollSync() { const t = $('setTxt'); $('setGut').style.transform = $('setHl').style.transform = `translateY(${-t.scrollTop}px)`; $('setCode').style.transform = `translate(${-t.scrollLeft}px, ${-t.scrollTop}px)`; }
// The panel's text is drawn by a coloured copy under the textarea, whose own text is transparent: keys, quoted
// strings, numbers and durations, the words YAML and chasm read as values, and comments.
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
// `typed`: the file panel's own text is what changed, so it keeps its text and caret
function renderSettings(typed) {
  $('setBtn').classList.toggle('on', ST.on);
  if (!ST.on) return;
  const R = CFG.R, bad = k => R.ok && R.diags.some(d => d.at === k);
  $('setPage').classList.toggle('nofile', !ST.file); $('setPage').classList.toggle('ro', !R.ok);
  $('setHead').innerHTML = `<h1>Settings</h1><button class="spath mono" data-setline="" title="Open it in your editor">${CFG_PATH}</button><span class="schan" title="Every channel reads the same file; channels.${esc(CFG.channel)} in it applies to this one only">channel <b>${esc(CFG.channel)}</b></span>${stNote()}<span class="sp"></span>`
    + `<button class="btn" data-setline="">Open config.yaml</button><button class="btn quiet" data-setact="close" title="Close settings">Done<kbd>esc</kbd></button>`;
  $('setProb').innerHTML = stProblems();
  $('setNav').innerHTML = ST_SECS.map((s, i) => !s ? '<hr>' + (i === ST_SECS.indexOf(null) ? '<div class="navh">Edited in the file</div>' : '') : `<button class="${ST.sec === s[0] ? 'on' : ''}" data-setsec="${s[0]}">${s[1]}${s[2].some(bad) ? '<i class="dot"></i>' : ''}</button>`).join('');
  const top = $('setMain').scrollTop;
  $('setMain').innerHTML = `<div class="smax">${ST_BODY[ST.sec]()}</div>`; $('setMain').scrollTop = top;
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
  hiHide(); closeMenu(); ST.on = true; if (sec && ST_BODY[sec]) ST.sec = sec; CFG.note = null; CFG.flash = null;
  $('setPage').classList.add('on'); renderSettings(); $('setMain').scrollTop = 0;
}
function setHide() { if (!ST.on) return; ST.on = false; $('setPage').classList.remove('on'); $('setBtn').classList.remove('on'); }
function closeSettings() { setHide(); $('input').focus(); }
// "Edit in config.yaml": the editor opens the file at the key's line; a key the file lacks opens it at its section
function stOpenEditor(line, key) {
  if (!line && key) { const p = key.split('.'); while (p.length && !line) { const n = cfgAt(cfgNow().root, p); line = n && n.line; p.pop(); } }
  toast('Opens config.yaml in your editor', `zed ${CFG_PATH}${line ? ':' + line : ''}`);
  if (ST.file) stReveal(line || 1);
}
// the composer's "Use … for new sessions" is the same edit
function cfgFromMode(h, mode) { cfgWrite('agents.default_mode.' + h, mode === 'bypass' ? 'bypassPermissions' : mode); }

document.addEventListener('click', e => {
  const open = e.target.closest('[data-setact="open"]'); if (open) return ST.on ? closeSettings() : openSettings();
  if (!ST.on || !e.target.closest('#setPage')) return;
  const t = e.target.closest('[data-setk],[data-setreset],[data-setline],[data-setsec],[data-setscene],[data-setchan],[data-setaway],[data-setact],[data-setplay],[data-setshowkeys]');
  if (!t || t.tagName === 'SELECT' || t.tagName === 'INPUT') return;
  const d = t.dataset;
  if (d.setk) return cfgWrite(d.setk, d.setv);
  if (d.setreset) return cfgWrite(d.setreset, null);
  if ('setline' in d) return stOpenEditor(+d.setline || null, d.setkey);
  if (d.setsec) { ST.sec = d.setsec; CFG.note = null; CFG.flash = null; renderSettings(); $('setMain').scrollTop = 0; return; }
  if (d.setscene) { CFG.scene = d.setscene; if (d.setscene === 'broken') cfgApply(CFG_SAMPLE); return cfgApply(CFG_SCENES[d.setscene][1]()); }
  if (d.setchan) { CFG.channel = d.setchan; return cfgApply(CFG.text); }
  if (d.setaway) { setConn(d.setaway === '1' ? 'reconnecting' : 'connected'); return renderSettings(); }
  if (d.setplay) return toast(`Plays ${d.setplay}`, 'The sound a banner of this kind makes');
  if (d.setshowkeys) return toast('Lists every key', '⌘ keys, then the prefix\'s');
  if (d.setact === 'close') return closeSettings();
  if (d.setact === 'file') { ST.file = !ST.file; return renderSettings(); }
});
document.addEventListener('change', e => { const d = e.target.dataset; if (ST.on && d.setk && !cfgWrite(d.setk, e.target.value === '' && e.target.tagName === 'SELECT' ? null : e.target.value.trim())) renderSettings(); });
// The file panel is the user's editor: a save reaches chasmd's watcher, which reads the file a moment later.
$('setTxt').addEventListener('input', () => { stCode(); clearTimeout(ST.typeT); ST.typeT = setTimeout(() => { CFG.scene = null; cfgApply($('setTxt').value, { typed: true }); }, 300); });
$('setTxt').addEventListener('scroll', stScrollSync);
// Settings takes the keys while it is open: esc closes it, and typing in it reaches nothing behind it.
document.addEventListener('keydown', e => {
  if ((e.metaKey || e.ctrlKey) && e.key === ',') { e.preventDefault(); e.stopPropagation(); return ST.on ? closeSettings() : openSettings(); }
  if (!ST.on || $('pal').classList.contains('on') || S.menu) return;
  const el = document.activeElement, typing = el && el.closest('#setPage') && ['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName);
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return typing ? el.blur() : closeSettings(); }
  if (typing) { e.stopPropagation(); if (e.key === 'Enter' && el.tagName === 'INPUT') el.blur(); }
}, true);
// ?settings[=section] opens the page; &scene= and &channel= pick the prototype's file and channel
window.addEventListener('load', () => {
  const q = new URLSearchParams(location.search); if (!q.has('settings')) return;
  if (q.get('channel')) CFG.channel = q.get('channel');
  if (CFG_SCENES[q.get('scene')]) { CFG.scene = q.get('scene'); cfgApply(CFG_SAMPLE); cfgApply(CFG_SCENES[CFG.scene][1]()); } else cfgApply(CFG.text);
  openSettings(q.get('settings'));
});
