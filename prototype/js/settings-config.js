// ---------- config.yaml, as chasmd reads and edits it ----------
// The settings page never holds a setting itself. This file stands in for chasmd: it reads the text of config.yaml
// for one channel (each key's value, where it comes from and the file's problems, as `chasm config show` and
// `chasm config check` report them) and edits one key's line in that text, keeping every other line, comment and
// blank. The page draws what a reading gives and asks for edits; a hand edit of the text is read the same way.
const CFG_PATH = '~/.config/chasm/config.yaml';
const CFG_SOUNDS = ['Basso', 'Blow', 'Bottle', 'Frog', 'Funk', 'Glass', 'Hero', 'Morse', 'Ping', 'Pop', 'Purr', 'Sosumi', 'Submarine', 'Tink'];

// ----- a reader for the YAML a config file holds: block and flow mappings and lists, scalars, comments -----
function cfgCut(s) {
  let q = null;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (q) { if (c === q) q = null; }
    else if ((c === '"' || c === "'") && (i === 0 || /[\s[{,:]/.test(s[i - 1]))) q = c;
    else if (c === '#' && (i === 0 || /\s/.test(s[i - 1]))) return [s.slice(0, i), s.slice(i)];
  }
  return [s, ''];
}
const CFG_KEY = /^("[^"]*"|'[^']*'|[^\s:#'"[{][^:]*?)\s*:(?:\s+(.*))?$/;
const cfgUnq = k => /^(".*"|'.*')$/.test(k) ? k.slice(1, -1) : k;
function cfgSplitFlow(s, line) {
  const out = []; let depth = 0, q = null, cur = '';
  for (const c of s) {
    if (q) { if (c === q) q = null; cur += c; continue; }
    if (c === '"' || c === "'") q = c;
    if (c === '[' || c === '{') depth++;
    if (c === ']' || c === '}') depth--;
    if (c === ',' && !depth) { out.push(cur.trim()); cur = ''; } else cur += c;
  }
  if (depth || q) throw { line, msg: 'a flow collection is not closed' };
  if (cur.trim()) out.push(cur.trim());
  return out;
}
function cfgInline(t, line) {
  if (t[0] === '[') {
    if (t.at(-1) !== ']') throw { line, msg: 'did not find expected "]"' };
    return { kind: 'list', flow: true, line, items: cfgSplitFlow(t.slice(1, -1), line).map(x => cfgInline(x, line)) };
  }
  if (t[0] === '{') {
    if (t.at(-1) !== '}') throw { line, msg: 'did not find expected "}"' };
    const map = {};
    for (const part of cfgSplitFlow(t.slice(1, -1), line)) {
      const m = CFG_KEY.exec(part); if (!m) throw { line, msg: 'did not find expected ":" in a flow mapping' };
      map[cfgUnq(m[1])] = m[2] ? cfgInline(m[2].trim(), line) : { kind: 'null', line };
    }
    return { kind: 'map', flow: true, line, map };
  }
  if (['~', 'null', 'Null', 'NULL'].includes(t)) return { kind: 'null', line };
  return { kind: 'scalar', line, v: cfgUnq(t), quoted: /^["']/.test(t) };
}
function cfgYaml(text) {
  const rows = [];
  text.split('\n').forEach((raw, i) => {
    const body = cfgCut(raw)[0].replace(/\s+$/, '');
    if (!body.trim()) return;
    if (/^ *\t/.test(raw)) throw { line: i + 1, msg: 'found a tab where indentation is expected' };
    rows.push({ line: i + 1, indent: body.search(/\S/), text: body.trim() });
  });
  let p = 0;
  const block = indent => {
    if (rows[p].text === '-' || rows[p].text.startsWith('- ')) {
      const node = { kind: 'list', line: rows[p].line, items: [] };
      while (p < rows.length && rows[p].indent === indent && (rows[p].text === '-' || rows[p].text.startsWith('- '))) {
        const r = rows[p], rest = r.text.slice(1).trim();
        if (CFG_KEY.test(rest) && rest[0] !== '{' && rest[0] !== '[') { r.indent = indent + 2; r.text = rest; node.items.push(block(indent + 2)); }
        else { p++; node.items.push(rest ? cfgInline(rest, r.line) : { kind: 'null', line: r.line }); }
      }
      return node;
    }
    const node = { kind: 'map', line: rows[p].line, map: {} };
    while (p < rows.length && rows[p].indent === indent) {
      const r = rows[p], m = CFG_KEY.exec(r.text);
      if (!m) throw { line: r.line, msg: 'could not find expected ":"' };
      const rest = (m[2] || '').trim(); p++;
      let child;
      if (rest === '' || rest[0] === '|' || rest[0] === '>') {
        if (rest) { let s = ''; while (p < rows.length && rows[p].indent > indent) s += rows[p++].text + '\n'; child = { kind: 'scalar', v: s, quoted: true }; }
        else child = p < rows.length && rows[p].indent > indent ? block(rows[p].indent) : { kind: 'null' };
      } else child = cfgInline(rest, r.line);
      child.line = r.line; node.map[cfgUnq(m[1])] = child;
    }
    if (p < rows.length && rows[p].indent > indent) throw { line: rows[p].line, msg: 'bad indentation of a mapping entry' };
    return node;
  };
  if (!rows.length) return { kind: 'map', map: {} };
  if (rows[0].indent) throw { line: rows[0].line, msg: 'bad indentation of a mapping entry' };
  const root = block(0);
  if (p < rows.length) throw { line: rows[p].line, msg: 'bad indentation of a mapping entry' };
  return root;
}
const cfgAt = (node, path) => path.reduce((n, k) => n && n.kind === 'map' ? n.map[k] : undefined, node);
const cfgText = n => !n || n.kind === 'null' ? '' : n.kind === 'scalar' ? n.v : n.kind === 'list' ? `[${n.items.map(cfgText).join(', ')}]` : `{ ${Object.entries(n.map).map(([k, v]) => `${k}: ${cfgText(v)}`).join(', ')} }`;

// ----- the fixed keys: how each is checked, and its default -----
const cfgScalar = (n, what) => { if (n.kind !== 'scalar') throw `expected ${what}`; return n.v.trim(); };
const CT = {
  bool: n => { const v = cfgScalar(n, 'true or false'); if (v !== 'true' && v !== 'false') throw 'expected true or false'; return v; },
  en: (...vs) => n => { const v = cfgScalar(n, 'one of ' + vs.join(', ')); if (!vs.includes(v)) throw `expected one of ${vs.join(', ')}`; return v; },
  dur: n => { const v = cfgScalar(n, 'a duration like 7d, 10m or 30s'); if (!/^(\d+\s*[smhd]\s*)+$/.test(v)) throw 'expected a duration like 7d, 10m or 30s'; if (!/[1-9]/.test(v)) throw 'must be longer than 0'; return v.replace(/\s+/g, ' '); },
  durOff: n => n.kind === 'scalar' && n.v.trim() === 'off' ? 'off' : CT.dur(n),
  num: (lo, hi, int) => n => { const v = cfgScalar(n, 'a number'), x = +v; if (v === '' || isNaN(x) || (int && !Number.isInteger(x))) throw `expected ${int ? 'a whole number' : 'a number'}`; if (x < lo || x > hi) throw `must be from ${lo} to ${hi}`; return String(x); },
  sound: n => { const v = cfgScalar(n, 'a macOS sound name or none'); if (v === 'none' || CFG_SOUNDS.includes(v) || /^[^./\\:][^/\\:]*\.(wav|aiff|caf)$/.test(v)) return v; throw `unknown macOS sound "${v}", expected a .wav, .aiff or .caf filename or one of ${CFG_SOUNDS.join(', ')}`; },
  model: n => { const v = cfgScalar(n, 'a model name'); if (!v || /\s/.test(v) || v[0] === '-') throw 'expected a model name without spaces'; return v; },
  str: n => cfgScalar(n, 'a string'),
  spinnerColor: n => { const v = cfgScalar(n, 'a colour name or #rrggbb').toLowerCase(); if (['green', 'accent', 'cyan', 'amber', 'purple', 'coral', 'neutral'].includes(v) || /^#[0-9a-f]{6}$/.test(v)) return v; throw 'expected green, accent, cyan, amber, purple, coral, neutral or #rrggbb'; },
  list: n => { if (n.kind === 'scalar') return `[${n.v}]`; if (n.kind !== 'list') throw 'expected a list'; return cfgText(n); },
  any: n => cfgText(n),
};
const CFG_THEME_IDS = ['default', 'catppuccin-frappe', 'catppuccin-macchiato', 'catppuccin-mocha', 'tokyo-night', 'tokyo-night-storm', 'gruvbox-dark', 'nord', 'dracula', 'rose-pine', 'rose-pine-moon', 'one-dark', 'solarized-dark', 'github-dark', 'kanagawa', 'catppuccin-latte', 'tokyo-night-day', 'gruvbox-light', 'rose-pine-dawn', 'solarized-light', 'github-light'];
// [key, check, default as `chasm config show` prints it, what stands in when the default isn't a value of the key]
const CFG_SCHEMA = [
  ['project_roots', CT.list, '[~/code]'],
  ['editor', CT.any, 'zed', 'found: Zed.app'],
  ['agents.default_harness', CT.en('claude', 'agy', 'pi', 'codex', 'opencode'), 'claude'],
  ['agents.order', CT.list, '[claude, codex, opencode, agy, pi]'],
  ['agents.default_mode.claude', CT.en('default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions'), '', "Claude Code's own"],
  ['agents.default_mode.agy', CT.en('default', 'acceptEdits', 'plan', 'bypassPermissions'), 'bypassPermissions'],
  ['agents.default_mode.codex', CT.en('default', 'bypassPermissions'), 'bypassPermissions'],
  ['agents.default_mode.opencode', CT.en('default', 'plan', 'bypassPermissions'), 'default'],
  ['agents.hide_older_models.claude', CT.bool, 'false'],
  ['agents.hide_older_models.codex', CT.bool, 'false'],
  ['agents.idle_stop', CT.durOff, '1h'],
  ['agents.idle_compact', CT.bool, 'true'],
  ['agents.auto_continue', CT.bool, 'true'],
  ['agents.direnv', CT.bool, 'true'],
  ['titles.generate', CT.bool, 'true'],
  ['titles.harness', CT.en('claude', 'codex', 'pi'), 'claude', 'first installed'],
  ['titles.model', CT.model, 'haiku'],
  ['notifications.banners', CT.en('everything', 'needs_you'), 'everything'],
  ['notifications.sound.needs_you', CT.sound, 'none'],
  ['notifications.sound.finished', CT.sound, 'none'],
  ['notifications.sound.shell', CT.sound, 'none'],
  ['ui.theme', CT.en('system', ...CFG_THEME_IDS), 'default'],
  ['ui.light_theme', CT.en(...CFG_THEME_IDS), 'catppuccin-latte'],
  ['ui.dark_theme', CT.en(...CFG_THEME_IDS), 'default'],
  ['ui.text_size', CT.num(11, 22, true), '14'],
  ['ui.project_icons', CT.bool, 'true'],
  ['ui.usage_meters', CT.en('columns', 'stacked'), 'columns'],
  ['ui.spinner', CT.en('spinner', 'pulse-bars', 'neural-matrix', 'quad-stepper', 'braille-trace', 'breathing-core', 'log-tail'), 'spinner'],
  ['ui.spinner_color', CT.spinnerColor, 'green'],
  ['ui.inactive_pane_opacity', CT.num(0, 1), '0.62'],
  ['status_bar.left', CT.list, '[connection, agents, memory, pull_request, update]'],
  ['status_bar.right', CT.list, '[usage]'],
  ['status_bar.usage.style', CT.en('columns', 'stacked'), 'columns'],
  ['sidebar.outside_processes', CT.en('all', 'none'), 'none'],
  ['sidebar.sort', CT.en('manual', 'activity'), 'manual'],
  ['sidebar.hide_project_chevrons', CT.bool, 'false'],
  ['sidebar.compact_worktrees', CT.bool, 'false'],
  ['github.show_new', CT.en('auto', 'everything', 'for_me', 'off'), 'auto'],
  ['terminal.theme', CT.en('app', 'ghostty'), 'app'],
  ['terminal.shell', CT.str, '/bin/zsh', 'your login shell'],
  ['terminal.shell_integration', CT.bool, 'true'],
  ['terminal.scrollback', CT.num(0, 1000000, true), '10000'],
  ['terminal.font_family', CT.list, 'JetBrains Mono'],
  ['terminal.font_size', CT.num(6, 72), '12'],
  ['terminal.line_height', CT.num(1, 3), '1.5'],
  ['terminal.cursor_blink', CT.bool, 'false'],
  ['terminal.copy_on_select', CT.bool, 'true'],
  ['terminal.option_as_meta', CT.bool, 'false'],
  ['terminal.padding_color', CT.en('background', 'extend', 'extend-always'), 'extend'],
  ['terminal.remain_on_exit', CT.bool, 'false'],
  ['terminal.popup_size', CT.any, 'big'],
  ['terminal.popup_scope', CT.en('worktree', 'global'), 'worktree'],
  ['devices.enabled', CT.bool, 'false'],
  ['devices.max', CT.en('auto', '1', '2', '3', '4'), 'auto'],
  ['worktree.hook_timeout', CT.dur, '10m'],
  ['worktree.cleanup.idle_after', CT.dur, '14d'],
  ['worktree.cleanup.disposable', CT.list, '[target, node_modules, .venv, dist, build, .next, …]'],
  ['worktree.remove_on_merge', CT.list, '[]'],
  ['keys.prefix_key', CT.str, 'ctrl-f'],
  ['history.hidden_sources', CT.any, '', "consult-llm's logs"],
  ['power.keep_awake', CT.en('while_working', 'off'), 'while_working'],
  ['retention.keep', CT.dur, '7d'],
  ['retention.prune_every', CT.dur, '10m'],
];
const CFG_DEF = Object.fromEntries(CFG_SCHEMA.map(s => [s[0], s]));
// sections keyed by the user's own names; a channel's entry replaces one named entry, and all of `profiles`
const CFG_OPEN = ['keys.prefix', 'keys.direct', 'keys.composer', 'scripts', 'popups', 'popup_sizes', 'profiles', 'agents.presets', 'editor', 'history.hidden_sources'];

// One reading of the file for `channel`: `ok` false when nothing of the file applies.
function cfgRead(text, channel) {
  let root;
  try { root = cfgYaml(text); } catch (e) { return { ok: false, diags: [{ sev: 'err', line: e.line, key: null, msg: 'not valid YAML: ' + e.msg }], entries: {} }; }
  const diags = [], entries = {}, chan = cfgAt(root, ['channels', channel]);
  for (const [key, check, def, defNote] of CFG_SCHEMA) {
    const path = key.split('.'), e = entries[key] = { key, v: def, source: 'default', line: null, defNote };
    // a terminal font nobody set is the one Ghostty names, when it is installed
    if (key === 'terminal.font_family') e.source = 'ghostty';
    for (const [layer, node, shown] of [['file', cfgAt(root, path), key], ['channel', cfgAt(chan, path), `channels.${channel}.${key}`]]) {
      if (!node || node.kind === 'null') continue;
      try { e.v = check(node); e.source = layer; e.line = node.line; e.form = node.kind !== 'scalar' || node.quoted; }
      catch (msg) { diags.push({ sev: 'err', line: node.line, key: shown, at: key, msg }); }
    }
  }
  const known = p => p in CFG_DEF || CFG_OPEN.includes(p), inner = p => CFG_SCHEMA.some(s => s[0].startsWith(p + '.')) || CFG_OPEN.some(o => o.startsWith(p + '.'));
  const walk = (node, pre, shown) => {
    for (const [k, child] of Object.entries(node.map)) {
      const p = pre + k;
      if (!pre && k === 'channels') { if (shown) diags.push({ sev: 'warn', line: child.line, key: shown + k, msg: 'channels inside a channel has no effect' }); continue; }
      if (known(p)) continue;
      if (inner(p) && child.kind === 'map') walk(child, p + '.', shown);
      else if (inner(p) && child.kind === 'null') continue;
      else diags.push({ sev: 'warn', line: child.line, key: shown + p, msg: 'unknown key' });
    }
  };
  walk(root, '', '');
  if (chan && chan.kind === 'map') walk(chan, '', `channels.${channel}.`);
  diags.sort((a, b) => a.line - b.line);
  return { ok: true, diags, entries, root, chan };
}
// The entries of a section keyed by the user's names, the channel's over the file's.
function cfgSection(R, key) {
  const path = key.split('.'), top = cfgAt(R.root, path), ch = cfgAt(R.chan, path);
  if (key === 'profiles') { const n = ch && ch.kind === 'map' ? ch : top; return { line: n && n.line, source: !n ? 'default' : n === ch ? 'channel' : 'file', rows: n && n.kind === 'map' ? Object.entries(n.map).map(([name, node]) => ({ name, node, line: node.line })) : [] }; }
  const rows = {};
  for (const [n, source] of [[top, 'file'], [ch, 'channel']]) if (n && n.kind === 'map') for (const [name, node] of Object.entries(n.map)) rows[name] = { name, node, source, line: node.line };
  return { line: (top && top.line) || (ch && ch.line) || null, source: top ? 'file' : ch ? 'channel' : 'default', rows: Object.values(rows) };
}

// ----- editing one key's line, as crates/chasm-config/src/edit.rs does -----
const cfgIndent = l => l.search(/\S|$/);
const cfgBlank = l => /^\s*(#.*)?$/.test(l);
const cfgLineKey = l => { const m = /^\s*("[^"]*"|'[^']*'|[^\s:#][^:]*?)\s*:(\s|$)/.exec(l); return m ? cfgUnq(m[1]) : null; };
const cfgHead = l => /^\s*("[^"]*"|'[^']*'|[^\s:#][^:]*?)\s*:/.exec(l)[0];
const cfgLines = text => { const ls = text.match(/[^\n]*\n|[^\n]+$/g) || []; if (ls.length && !ls.at(-1).endsWith('\n')) ls[ls.length - 1] += '\n'; return ls; };
const CFG_FORM = "is written in a form chasm doesn't edit";
// Walks `path` through block mappings: the line of each key found, and the range the next one is looked for in.
function cfgWalk(lines, path) {
  let lo = 0, hi = lines.length, parent = null; const found = [];
  for (let depth = 0; depth < path.length; depth++) {
    const cont = []; for (let i = lo; i < hi; i++) if (!cfgBlank(lines[i])) cont.push(i);
    const indent = cont.length ? cfgIndent(lines[cont[0]]) : null;
    const at = cont.find(i => cfgIndent(lines[i]) === indent && cfgLineKey(lines[i]) === path[depth]);
    if (at === undefined) return { found, depth, lo, hi, indent: indent ?? (parent === null ? 0 : parent + 2), end: cont.length ? cont.at(-1) + 1 : lo };
    found.push(at);
    const [inline, comment] = cfgCut(lines[at].slice(cfgHead(lines[at]).length).replace(/\n$/, '')), val = inline.trim(), label = path.slice(0, depth + 1).join('.');
    if (depth + 1 === path.length) return { found, depth: path.length, at, inline, val, comment };
    if (!['', '~', 'null', 'Null', 'NULL'].includes(val)) throw `${label} ${CFG_FORM}`;
    if (val) lines[at] = cfgHead(lines[at]) + (comment ? ' ' + comment : '') + '\n';
    const own = cfgIndent(lines[at]);
    let end = hi; for (let i = at + 1; i < hi; i++) if (!cfgBlank(lines[i]) && cfgIndent(lines[i]) <= own) { end = i; break; }
    lo = at + 1; hi = end; parent = own;
  }
}
// `text` with the scalar at `path` set to `value`: its line rewritten with its comment kept, or the missing keys
// added at the end of their section.
const CFG_LIST_EDITABLE = new Set(['agents.order', 'status_bar.left', 'status_bar.right']);
function cfgSetScalar(text, path, value) {
  const lines = cfgLines(text), w = cfgWalk(lines, path), key = path.join('.');
  if (w.depth < path.length) {
    const added = path.slice(w.depth).map((k, n) => ' '.repeat(w.indent + 2 * n) + k + (n + w.depth + 1 === path.length ? `: ${value}\n` : ':\n'));
    // a new section starts after a blank line, as the others do
    if (!w.depth && w.end && !cfgBlank(lines[w.end - 1])) added.unshift('\n');
    lines.splice(w.end, 0, ...added);
    return { text: lines.join(''), line: w.end + added.length };
  }
  const allowList = CFG_LIST_EDITABLE.has(key) && /^\[.*\]$/.test(w.val);
  if (!allowList && /^[{[|>&*!"']/.test(w.val)) throw `${key} ${CFG_FORM}`;
  // the comment stays in its column while the new value leaves room
  const gap = Math.max(1, w.inline.length - 1 - value.length);
  lines[w.at] = `${cfgHead(lines[w.at])} ${value}${w.comment ? ' '.repeat(gap) + w.comment : ''}\n`;
  return { text: lines.join(''), line: w.at + 1 };
}
// `text` without the key at `path`, and without the sections that held nothing else.
function cfgUnset(text, path) {
  const lines = cfgLines(text), w = cfgWalk(lines, path);
  if (w.depth < path.length) return { text, line: null };
  if (w.val === '' || /^[|>&*!]/.test(w.val)) throw `${path.join('.')} ${CFG_FORM}`;
  const drop = [w.at];
  for (let d = path.length - 2; d >= 0; d--) {
    const at = w.found[d], own = cfgIndent(lines[at]);
    let rest = false;
    for (let i = at + 1; i < lines.length && (cfgBlank(lines[i]) || cfgIndent(lines[i]) > own); i++) if (!drop.includes(i) && lines[i].trim()) rest = true;
    if (rest) break;
    drop.push(at);
  }
  const first = Math.min(...drop);
  for (const i of drop.sort((a, b) => b - a)) lines.splice(i, 1);
  // two blank lines left where a section was become one
  if (first > 0 && first < lines.length && !lines[first - 1].trim() && !lines[first].trim()) lines.splice(first, 1);
  return { text: lines.join(''), line: Math.max(1, Math.min(first + 1, lines.length)) };
}

// ----- the file in this prototype -----
const CFG_SAMPLE = `# chasm settings. Every key is optional; what is left out has its default.
project_roots: [~/work, ~/code]
editor: zed

agents:
  default_harness: claude
  default_mode:
    codex: bypassPermissions   # no approvals in throwaway worktrees
  idle_stop: 30m               # this laptop has 16 GB
  presets:
    reviewer: { harness: codex, model: gpt-5.5, effort: high }
    quick:
      harness: claude
      model: haiku
      effort: low

notifications:
  sound:
    needs_you: Glass
    finished: Purr

terminal:
  font_size: 13
  copy_on_select: false
  scrollback: 50000

retention:
  keep: 30d

worktree:
  cleanup:
    idle_after: 21d
  remove_on_merge: [billing-api]

keys:
  prefix:
    g: popup lazygit
    R: script restart-api
  direct:
    cmd-shift-o: popup files
    cmd-shift-d: none

scripts:
  restart-api:
    title: Restart the billing API
    command: just restart

popups:
  files:
    command: chasm-file-picker
    size: 60%
  lazygit:
    command: lazygit
    dir: worktree
    size: large

profiles:
  work:
    roots: [~/work]
    claude_dir: ~/.claude-work
    pi_dir: ~/.pi-work/agent
    codex_dir: ~/.codex-work
    env: { ANTHROPIC_BASE_URL: https://llm.example.internal }
    default: true
  hobby:
    color: "#5cc8dc"
    roots: [~/code]

channels:
  dev-settings:
    retention:
      keep: 1h                 # dev builds churn through records
    terminal:
      remain_on_exit: true
    notifications:
      sound:
        finished: none
`;
const cfgSwap = (text, pairs) => pairs.reduce((t, [a, b]) => t.replace(a, b), text);
const CFG_SCENES = {
  sample: ['Sample', () => CFG_SAMPLE],
  problems: ['Wrong values', () => cfgSwap(CFG_SAMPLE, [['keep: 30d', 'keep: forever'], ['finished: Purr', 'finished: Chime'], ['font_size: 13', 'font_size: 13\n  font_ligatures: true'], ['idle_stop: 30m  ', 'idel_stop: 30m  ']])],
  broken: ["Doesn't parse", () => cfgSwap(CFG_SAMPLE, [['idle_stop: 30m', 'idle_stop 30m']])],
  flow: ['Flow style', () => cfgSwap(CFG_SAMPLE, [['notifications:\n  sound:\n    needs_you: Glass\n    finished: Purr\n', 'notifications: { sound: { needs_you: Glass, finished: Purr } }\n'], ['keep: 30d', 'keep: "30d"']])],
  none: ['No file', () => ''],
};
// `good` is the last reading that applied: what chasmd keeps while the file doesn't read.
const CFG = { text: CFG_SAMPLE, channel: 'stable', scene: 'sample', R: null, good: null, goodAt: Date.now(), note: null, flash: null };
const cfgNow = () => CFG.R.ok ? CFG.R : CFG.good;
const cfgE = key => cfgNow().entries[key];
// chasmd's side of a save, whoever made it: read the file again and publish what it holds.
function cfgApply(text, note) {
  CFG.text = text; CFG.R = cfgRead(text, CFG.channel);
  if (CFG.R.ok) { CFG.good = CFG.R; CFG.goodAt = Date.now(); }
  CFG.note = note || null; CFG.flash = note && note.line ? note.line : null;
  // the composer's Mode menu offers each harness's default mode, the same key
  for (const h of ['claude', 'agy', 'codex']) { const e = cfgE('agents.default_mode.' + h), v = e.v === 'bypassPermissions' ? 'bypass' : e.v; if (v) S.modeDef[h] = v; else delete S.modeDef[h]; }
  // sync agents.order, themes, working indicator, opacity and sidebar sort into live state
  const ordE = cfgE('agents.order');
  if (ordE && ordE.source !== 'default') {
    const items = ordE.v.replace(/^\[|\]$/g, '').split(',').map(x => x.trim()).filter(Boolean);
    S.agentsOrder = items.length ? items : null;
  } else S.agentsOrder = null;
  const thE = cfgE('ui.theme'), ltE = cfgE('ui.light_theme'), dtE = cfgE('ui.dark_theme');
  if (thE) S.theme = thE.v || 'default';
  if (ltE) S.lightTheme = ltE.v || 'catppuccin-latte';
  if (dtE) S.darkTheme = dtE.v || 'default';
  const spE = cfgE('ui.spinner'), spcE = cfgE('ui.spinner_color'), opE = cfgE('ui.inactive_pane_opacity');
  if (spE) S.spinner = spE.v || 'spinner';
  if (spcE) S.spinnerColor = spcE.v || 'green';
  if (opE) S.inactiveOpacity = Number.isFinite(+opE.v) ? +opE.v : 0.62;
  const sortE = cfgE('sidebar.sort'), prevSort = S.sort;
  if (sortE) S.sort = sortE.v || 'manual';
  const piE = cfgE('ui.project_icons'), hcE = cfgE('sidebar.hide_project_chevrons'), cwE = cfgE('sidebar.compact_worktrees');
  const prevPi = S.projectIcons, prevHc = S.hideProjectChevrons, prevCw = S.compactWorktrees;
  if (piE) S.projectIcons = piE.v !== 'false';
  if (hcE) S.hideProjectChevrons = hcE.v === 'true';
  if (cwE) S.compactWorktrees = cwE.v === 'true';
  if (typeof applyTheme === 'function') applyTheme(S.theme, true);
  else if (typeof applyWorkingIndicator === 'function') applyWorkingIndicator();
  const sidebarChanged = (sortE && prevSort !== S.sort) || prevPi !== S.projectIcons || prevHc !== S.hideProjectChevrons || prevCw !== S.compactWorktrees;
  if (typeof render === 'function' && (sidebarChanged || (note && ['ui.usage_meters', 'status_bar.usage.style', 'status_bar.left', 'status_bar.right', 'sidebar.outside_processes', 'github.show_new', 'ui.text_size'].includes(note.wrote)))) render();
  if (typeof renderSettings === 'function') renderSettings(note && note.typed);
}
// An edit the app asks of chasmd (as Action::SetDefaultMode is today): `value` null takes the key out of the file.
// chasmd refuses what it can't write as one line's change, and reads the file back to check that only that changed.
function cfgWrite(key, value) {
  const refuse = why => { CFG.note = { err: why }; renderSettings(); return false; };
  if (S.offline) return refuse("chasmd isn't connected");
  if (!CFG.R.ok) return refuse(`${key} can't be written: the file doesn't read`);
  const e = CFG.R.entries[key];
  if (!e) return refuse(`${key}: unknown key`);
  if (e.source === 'channel') return refuse(`${key} is set elsewhere in the file, under channels.${CFG.channel}`);
  if (value !== null) {
    const str = String(value);
    const node = CFG_LIST_EDITABLE.has(key) && str.startsWith('[') ? cfgInline(str, 1) : { kind: 'scalar', v: str };
    try { CFG_DEF[key][1](node); } catch (msg) { return refuse(`${key}: ${msg}`); }
  }
  let out;
  try { out = value === null ? cfgUnset(CFG.text, key.split('.')) : cfgSetScalar(CFG.text, key.split('.'), String(value)); } catch (msg) { return refuse(msg); }
  const after = cfgRead(out.text, CFG.channel), errs = R => R.diags.filter(d => d.sev === 'err').length;
  const normList = s => String(s).replace(/\s+/g, ' ').trim();
  const took = after.ok && (value === null ? after.entries[key].source === 'default' || after.entries[key].source === 'ghostty' : normList(after.entries[key].v) === normList(value) && after.entries[key].source === 'file');
  if (!took || errs(after) > errs(CFG.R)) return refuse(`${key} ${CFG_FORM}`);
  cfgApply(out.text, { wrote: key, value, line: out.line });
  return true;
}
// Why the page can't change `key` now, or null.
function cfgLock(key) {
  if (!CFG.R.ok) return { why: 'file' };
  if (S.offline) return { why: 'away' };
  const e = cfgE(key);
  if (e.source === 'channel') return { why: 'channel' };
  try { cfgSetScalar(CFG.text, key.split('.'), 'x'); } catch { return { why: 'form' }; }
  return null;
}
CFG.R = CFG.good = cfgRead(CFG.text, CFG.channel);
