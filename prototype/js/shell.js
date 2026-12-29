// ---------- simulated shell ----------
// each terminal is a long-lived element: its scrollback is the lines in .term-out, capped at 800
const termRO = new ResizeObserver(es => es.forEach(e => { const t = e.target.term; if (t.stick) t.scr.scrollTop = t.scr.scrollHeight; }));
const TERM_MOD_KEY = /Mac|iPhone|iPad/.test(navigator.platform) ? '⌘' : 'Ctrl';
const TERM_LINK_RE = /(https?:\/\/[^\s"'<>()]+|(?:[A-Za-z0-9-]+\.)*localhost:\d+(?:\/[^\s"'<>()]*)?|127\.0\.0\.1:\d+(?:\/[^\s"'<>()]*)?)|((?:[A-Za-z0-9._-]+\/)+[A-Za-z0-9._-]+\.[A-Za-z0-9]+(?::\d+(?::\d+)?)?|[A-Za-z0-9._-]+\.(?:rs|tsx?|jsx?|mjs|css|html|json|toml|ya?ml|md|sql|py|go|tf|sh|snap|png|jpe?g|svg|webp)(?::\d+(?::\d+)?)?)/g;
const isLoopbackUrl = raw => {
  try {
    const u = new URL(/^https?:\/\//i.test(raw) ? raw : 'http://' + raw);
    return /^https?:$/.test(u.protocol) && (u.hostname === 'localhost' || u.hostname === '127.0.0.1' || u.hostname === '[::1]' || u.hostname.endsWith('.localhost'));
  } catch { return false; }
};
function linkifyTermEl(root) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes = [];
  let n; while ((n = walker.nextNode())) {
    if (n.parentElement && n.parentElement.closest('.term-link')) continue;
    TERM_LINK_RE.lastIndex = 0;
    if (TERM_LINK_RE.test(n.nodeValue)) nodes.push(n);
  }
  for (const tn of nodes) {
    const txt = tn.nodeValue, frag = document.createDocumentFragment();
    let at = 0, m;
    TERM_LINK_RE.lastIndex = 0;
    while ((m = TERM_LINK_RE.exec(txt))) {
      if (m.index > at) frag.append(txt.slice(at, m.index));
      const raw = m[0];
      const a = document.createElement('span');
      if (m[1]) {
        const cleanUrl = raw.replace(/[.,;]+$/, '');
        const fullUrl = /^https?:\/\//i.test(cleanUrl) ? cleanUrl : 'http://' + cleanUrl;
        const trail = raw.slice(cleanUrl.length);
        a.className = 'term-link url';
        a.dataset.turl = fullUrl;
        a.title = `${TERM_MOD_KEY}-click to open ${isLoopbackUrl(fullUrl) ? 'in browser split' : 'URL'}: ${fullUrl}`;
        a.textContent = cleanUrl;
        frag.append(a);
        if (trail) frag.append(trail);
      } else {
        const lm = raw.match(/^(.*?)(?::(\d+)(?::\d+)?)?$/);
        const fpath = lm ? lm[1] : raw, line = lm && lm[2] ? +lm[2] : null;
        a.className = 'term-link file';
        a.dataset.tfile = fpath;
        if (line != null) a.dataset.tline = String(line);
        a.title = `${TERM_MOD_KEY}-click to open in file viewer: ${raw}`;
        a.textContent = raw;
        frag.append(a);
      }
      at = m.index + raw.length;
    }
    if (at < txt.length) frag.append(txt.slice(at));
    tn.replaceWith(frag);
  }
}
function newTerm(w) {
  const t = { id: 't' + ++termSeq, wt: w.id, dir: [], input: '', cur: 0, hist: [], hi: -1, code: 0, run: null, stick: true, top: 0, headWas: '' };
  t.el = document.createElement('div'); t.el.className = 'term-pane'; t.el.dataset.termId = t.id;
  t.el.innerHTML = '<div class="pane-head"></div><div class="term-scr"><div class="term-out"></div><div class="term-ln term-in"></div></div><div class="term-dead-foot" hidden></div>';
  t.head = t.el.children[0]; t.scr = t.el.children[1]; t.out = t.scr.firstChild; t.inp = t.scr.lastChild; t.deadFoot = t.el.children[2]; t.scr.term = t;
  t.deadFoot.addEventListener('click', e => {
    if (e.target.closest('[data-term-reopen]')) {
      e.stopPropagation();
      t.dead = false; t.code = 0; t.hist = t.hist || [];
      termInput(t); termHead(t); paneFocus(t.id);
    }
  });
  t.scr.addEventListener('scroll', () => { t.stick = t.scr.scrollHeight - t.scr.scrollTop - t.scr.clientHeight < 24; });
  t.el.addEventListener('click', e => {
    const lk = e.target.closest('.term-link');
    if (!lk || !(e.metaKey || e.ctrlKey)) return;
    e.preventDefault(); e.stopPropagation();
    if (lk.dataset.tfile) {
      const line = lk.dataset.tline ? +lk.dataset.tline : null;
      if (typeof openFileInViewer === 'function') openFileInViewer(lk.dataset.tfile, line);
    } else if (lk.dataset.turl) {
      const url = lk.dataset.turl;
      if (isLoopbackUrl(url) && typeof openBrowserUrl === 'function') openBrowserUrl(url);
      else if (isLoopbackUrl(url) && typeof toggleBrowser === 'function') toggleBrowser(url);
      else toast('Opened external link', url);
    }
  });
  t.el.addEventListener('contextmenu', e => {
    if (t.popup) return;
    e.preventDefault(); e.stopPropagation();
    const lk = e.target.closest('.term-link');
    const link = lk ? (lk.dataset.turl ? { kind: 'url', value: lk.dataset.turl } : { kind: 'file', value: lk.dataset.tfile, line: lk.dataset.tline ? +lk.dataset.tline : null }) : null;
    const sel = String(getSelection() || '');
    const selection = sel && t.el.contains(getSelection().anchorNode) ? sel : '';
    openMenu('pane', { paneId: t.id, link, selection }, null, e.clientX, e.clientY);
  });
  termRO.observe(t.scr);
  TERMS[t.id] = t; termInput(t); return t;
}
const noGit = w => w.main && w.name === 'no git';
const termWt = t => WORKTREES.find(w => w.id === t.wt);
const tc = (c, s) => `<span class="term-${c}">${esc(s)}</span>`;
function termPrompt(t) {
  if (t.global) return tc('b', ['~', ...t.dir].join('/')) + ' ' + tc(t.code ? 'r' : 'g', '❯') + ' ';
  const w = termWt(t), dirty = w.diff && (w.diff[0] || w.diff[1]);
  return `${tc('b', [projOf(w).name, ...t.dir].join('/'))} ${noGit(w) ? '' : tc('m', w.name) + (dirty ? tc('y', '*') : '') + ' '}${tc(t.code ? 'r' : 'g', '❯')} `;
}
// the title is the foreground process, as a terminal's title is; icon is always Icon::Terminal
function termHead(t) {
  const path = [t.global ? '~' : pathOf(termWt(t)), ...t.dir].join('/');
  const acts = t.popup ? `<button class="pane-btn" data-popact="hide" title="Hide, the shell keeps running (⌃F p)">${mi(MI.x, 14)}</button>` : paneActs(t.id);
  const h = `${mi(MI.term, 13)}<span class="pane-t">${esc(t.run ? t.run.cmd : 'zsh')}</span><span class="pane-p" title="${esc(path)}">${esc(path)}</span>${t.dead ? '<span class="ttag fail">failed</span>' : ''}<span class="pane-acts">${acts}</span>`;
  if (h !== t.headWas) { t.head.innerHTML = h; t.headWas = h; }
}
function termDeadDir(t) {
  if (t.dir && t.dir.length) return t.dir[t.dir.length - 1];
  const w = termWt(t);
  return t.global ? '~' : (w ? (w.name || projOf(w)?.name || 'worktree') : 'worktree');
}
function termInput(t) {
  const s = t.input, c = t.cur;
  if (t.dead) {
    t.inp.innerHTML = '';
    if (t.deadFoot) {
      t.deadFoot.hidden = false;
      t.deadFoot.innerHTML = `<span class="tdf-msg">— The shell exited. ↵ opens a shell in ${esc(termDeadDir(t))} —</span><button type="button" class="tdf-btn" data-term-reopen="${t.id}">Start new shell</button>`;
    }
    return;
  }
  if (t.deadFoot) t.deadFoot.hidden = true;
  t.inp.innerHTML = (t.run ? '' : termPrompt(t) + esc(s.slice(0, c))) + `<span class="term-cur">${esc((!t.run && s[c]) || ' ')}</span>` + (t.run ? '' : esc(s.slice(c + 1)));
  if (t.stick) t.scr.scrollTop = t.scr.scrollHeight;
}
// Terminal selection-to-chat helpers (exposed for context menu & shortcuts)
function termTargetChat(paneId) {
  const t = TERMS[paneId];
  const c = current();
  if (c && (!t || c.wt === t.wt) && !c.draft) return c;
  if (t) {
    const inWt = SESSIONS.filter(s => s.wt === t.wt && live(s) && !s.draft).sort((a, b) => a.ago - b.ago);
    if (inWt.length) return inWt[0];
  }
  return c || null;
}
function termSelectionText(paneId, fallback) {
  if (fallback) return String(fallback).trim();
  const t = TERMS[paneId];
  const sel = getSelection();
  if (sel && sel.toString().trim() && (!t || t.el.contains(sel.anchorNode))) return sel.toString().trim();
  return '';
}
function termSelectionToChat(paneId, sendNow = false, explicitText = '') {
  const text = termSelectionText(paneId, explicitText);
  if (!text) return toast('No text selected', 'No text is selected in the terminal.');
  const target = termTargetChat(paneId);
  if (!target) return toast('No chat to send to', 'Open a chat in this worktree first.');
  const snippet = '```\n' + text + '\n```';
  if (sendNow) {
    const msg = { user: snippet };
    if (busy(target) || target.state === 'approval') target.queue.push(msg);
    else { target.msgs.push(msg); if (typeof reply === 'function') reply(target, "I'll inspect that terminal output.", genericSteps()); }
    try { getSelection()?.removeAllRanges(); } catch {}
    render();
    toast(`Sent selection to ${target.title}`, busy(target) ? 'Queued until the current turn finishes' : '');
    return true;
  }
  if (S.sel[S.profile] !== target.id) select(target.id);
  const inp = $('input');
  if (inp) {
    const cur = inp.value.replace(/\s+$/, '');
    inp.value = (cur ? cur + '\n\n' : '') + snippet + '\n\n';
    inp.focus();
    inp.setSelectionRange(inp.value.length, inp.value.length);
    inp.dispatchEvent(new Event('input'));
  }
  toast(`Added selection to ${target.title}`, '');
  return true;
}
window.termSelectionToChat = termSelectionToChat;
window.termAddSelectionToChat = (paneId, txt) => termSelectionToChat(paneId, false, txt);
window.termSendSelectionToChat = (paneId, txt) => termSelectionToChat(paneId, true, txt);
window.termTargetChat = termTargetChat;
function termPrint(t, html) {
  if (!t.act && !PV.vis.includes(t.id) && TERMS[t.id]) { t.act = true; renderList(); paintTabs(); }
  const d = document.createElement('div'); d.className = 'term-ln'; d.innerHTML = html; linkifyTermEl(d); t.out.append(d);
  if (t.out.childElementCount > 800) t.out.firstChild.remove();
  if (t.stick) t.scr.scrollTop = t.scr.scrollHeight;
}
const termChanged = t => { termInput(t); termHead(t); renderList(); };
// a command that takes time is a queue of [ms to wait, line]; hold keeps it in the foreground until ⌃C
function termRun(t, cmd, steps, exit = 0, hold = false) { t.run = { cmd, q: steps, at: Date.now() + steps[0][0], exit, hold }; termChanged(t); }
// a command finishing in a shell you can't see rings its bell
function termDone(t, code) { t.run = null; t.code = code; if (!PV.vis.includes(t.id) && TERMS[t.id]) t.bell = true; termChanged(t); paintTabs(); }
const termFlag = ts => ts.some(t => t.bell) ? `<span class="tflag bell" title="A command finished">${mi(MI.bell, 11)}</span>` : ts.some(t => t.act) ? '<span class="tflag act" title="New output"></span>' : '';
function termFlush(t) { const r = t.run; if (!r) return; r.q.forEach(x => termPrint(t, x[1])); r.q = []; if (!r.hold) termDone(t, r.exit); }
setInterval(() => {
  const now = Date.now(); if (S.offline) return;
  for (const t of Object.values(TERMS)) {
    const r = t.run; if (!r) continue;
    while (r.q.length && now >= r.at) { termPrint(t, r.q.shift()[1]); r.at = now + (r.q[0] ? r.q[0][0] : 0); }
    if (!r.q.length && !r.hold) termDone(t, r.exit);
  }
}, 50);

const TKIND = { billing: 'rust', workmux: 'rust', aven: 'rust', console: 'node', blog: 'node', infra: 'tf' };
const TLS = {
  rust: ['crates/', 'migrations/', 'target/', 'tests/', 'Cargo.lock', 'Cargo.toml', 'README.md', 'rust-toolchain.toml'],
  node: ['node_modules/', 'public/', 'src/', 'index.html', 'package.json', 'pnpm-lock.yaml', 'tsconfig.json', 'vite.config.ts'],
  tf: ['environments/', 'modules/', 'staging/', 'README.md', 'main.tf', 'variables.tf', 'versions.tf'],
  plain: ['screenshots/', 'invoice-2026-11.pdf', 'notes.txt', 'release-v0.9.3.tar.gz', 'scratch.sql'],
};
const TTESTS = {
  billing: ['invoice::allocate::tests::even_split', 'invoice::allocate::tests::three_way_split_sums_to_total', 'invoice::split::tests::weights_follow_quantity', 'invoice::totals::tests::tax_rounds_half_even', 'dunning::schedule::tests::backs_off_to_cap', 'refund::tests::partial_refund_keeps_tax', 'credit::tests::credit_never_exceeds_total', 'webhooks::tests::retries_after_503', 'webhooks::tests::gone_disables_endpoint', 'usage::export::tests::csv_escapes_commas'],
  rust: ['cli::tests::rejects_unknown_flag', 'config::tests::loads_defaults', 'config::tests::merges_project_file', 'git::tests::parses_worktree_list', 'naming::tests::slugifies_branch', 'state::tests::roundtrips_snapshot', 'template::tests::renders_command'],
  node: [['src/charts/scale.test.ts', 8, 12], ['src/charts/stack.test.ts', 11, 21], ['src/auth/redirect.test.ts', 6, 9], ['src/usage/format.test.ts', 9, 7], ['src/flags/flags.test.ts', 7, 5]],
};
const TCOMPLETE = ['cargo test', 'cargo build', 'cargo run', 'clear', 'cd ', 'echo ', 'exit', 'git status', 'git log', 'git branch', 'git diff --stat', 'help', 'lazygit', 'ls', 'nvim', 'pnpm test', 'pnpm dev', 'pwd', 'terraform plan'];
const cargoLabel = (l, rest) => `<span class="term-g term-s">${l.padStart(12)}</span> ${esc(rest)}`;
function termExec(t, line) {
  const w = termWt(t), p = projOf(w), kind = TKIND[p.id] || (p.temp ? 'plain' : 'rust'), a = line.trim().split(/\s+/), cmd = a[0], sub = a[1] || '', root = t.global ? '~' : pathOf(w), crate = p.name.replace(/-api$/, '');
  const out = h => termPrint(t, h), fail = (h, code = 1) => { out(h); t.code = code; };
  const loss = LOSS[w.id] || { files: w.diff && (w.diff[0] || w.diff[1]) ? [['M', kind === 'rust' ? 'src/lib.rs' : kind === 'node' ? 'src/App.tsx' : 'main.tf', `+${w.diff[0]} −${w.diff[1]}`]] : [], ahead: [] };
  const mod = loss.files.filter(f => f[0] === 'M'), untracked = loss.files.filter(f => f[0] === '?');
  t.code = 0;
  if (cmd === 'clear') return t.out.replaceChildren();
  if (cmd === 'exit') return paneClose(t.id);
  if (cmd === 'pwd') return out(esc([root, ...t.dir].join('/')));
  if (cmd === 'echo') return out(esc(a.slice(1).join(' ')));
  if (cmd === 'help') return ['A simulated zsh. It knows:', '  ls  cd  pwd  echo  clear  exit', '  git status | log | branch | diff --stat', '  cargo test | build | run      pnpm test | dev      terraform plan', '  nvim  lazygit  htop  less  man   (hold the pane until ⌃C)', '  ⌃C interrupts, ⌃L clears, ⌃D on an empty prompt closes the pane, ↑ recalls, ⇥ completes'].forEach(l => out(esc(l)));
  if (cmd === 'cd') {
    if (!sub || sub === '~' || sub === '/') t.dir = [];
    else if (sub === '..') t.dir.pop();
    else if (!t.dir.length && TLS[kind].includes(sub.replace(/\/$/, '') + '/')) t.dir = [sub.replace(/\/$/, '')];
    else return fail(esc(`cd: no such file or directory: ${sub}`));
    return;
  }
  if (cmd === 'ls') {
    const names = t.dir.length ? (kind === 'node' ? ['App.tsx', 'main.tsx', 'routes.ts'] : kind === 'tf' ? ['main.tf', 'outputs.tf'] : ['lib.rs', 'main.rs']) : TLS[kind];
    for (let i = 0; i < names.length; i += 4) out(names.slice(i, i + 4).map(n => n.endsWith('/') ? tc('b', n.padEnd(22)) : esc(n.padEnd(22))).join(''));
    return;
  }
  if (cmd === 'git') {
    if (sub === 'status') {
      out(esc(`On branch ${w.name}`)); if (!w.main) out(esc(`Your branch is ${loss.ahead.length ? `ahead of 'origin/${w.name}' by ${loss.ahead.length} commit${loss.ahead.length === 1 ? '' : 's'}.` : `up to date with 'origin/${w.name}'.`}`)); out('');
      if (!mod.length && !untracked.length) return out('nothing to commit, working tree clean');
      if (mod.length) { out('Changes not staged for commit:'); out(esc('  (use "git add <file>..." to update what will be committed)')); mod.forEach(f => out('\t' + tc('r', 'modified:   ' + f[1]))); out(''); }
      if (untracked.length) { out('Untracked files:'); out(esc('  (use "git add <file>..." to include in what will be committed)')); untracked.forEach(f => out('\t' + tc('r', f[1]))); out(''); }
      return out(esc(mod.length ? 'no changes added to commit (use "git add" and/or "git commit -a")' : 'nothing added to commit but untracked files present (use "git add" to track)'));
    }
    if (sub === 'branch') return WORKTREES.filter(x => x.project === p.id && !x.deleted).forEach(x => out(x === w ? `* ${tc('g', x.name)}` : x.main ? esc(`  ${x.name}`) : `+ ${tc('b', x.name)}`));
    if (sub === 'log') return [[loss.ahead[0] || 'a41c9e2', w.main ? '(HEAD -> main, origin/main) ' : `(HEAD -> ${w.name}) `, 'address review comments'], [loss.ahead[1] || '7f3a9c2', '', 'add tests for the new path'], ['e19d0b4', w.main ? '' : '(origin/main, main) ', 'bump dependencies'], ['4c7a1f6', '', 'update changelog'], ['b02e8d3', '', 'tidy error messages']].forEach(([h, ref, m]) => out(tc('y', h) + ' ' + (ref ? tc('b', ref) : '') + esc(m)));
    if (sub === 'diff') {
      if (!mod.length) return;
      const w0 = Math.max(...mod.map(f => f[1].length)); let ins = 0, del = 0;
      mod.forEach(f => { const [, x, y] = /\+(\d+)(?: −(\d+))?/.exec(f[2]) || [0, 1, 0], n = +x + +(y || 0); ins += +x; del += +(y || 0); out(esc(` ${f[1].padEnd(w0)} | ${String(n).padStart(3)} `) + tc('g', '+'.repeat(Math.min(24, Math.ceil(+x / 2)))) + tc('r', '-'.repeat(Math.min(24, Math.ceil(+(y || 0) / 2))))); });
      return out(esc(` ${mod.length} file${mod.length === 1 ? '' : 's'} changed, ${ins} insertions(+), ${del} deletions(-)`));
    }
    return fail(esc(sub ? `git: '${sub}' is not a git command. See 'git --help'.` : 'usage: git [-v | --version] [-h | --help] <command> [<args>]'));
  }
  if (cmd === 'cargo') {
    if (kind !== 'rust') return fail(tc('r', 'error') + esc(`: could not find \`Cargo.toml\` in \`${root}\` or any parent directory`), 101);
    const compile = [[250, cargoLabel('Compiling', `${crate} v0.14.2 (${root})`)]];
    if (sub === 'test') {
      const tests = TTESTS[p.id] || TTESTS.rust;
      return termRun(t, line.trim(), [...compile, [1500, cargoLabel('Finished', '`test` profile [unoptimized + debuginfo] target(s) in 1.62s')], [120, cargoLabel('Running', `unittests src/lib.rs (target/debug/deps/${crate}-3f1c9a0e5d2b7c41)`)], [80, ''], [0, `running ${tests.length} tests`],
        ...tests.map((n, i) => [60 + (i * 53) % 140, esc(`test ${n} ... `) + tc('g', 'ok')]), [90, ''], [0, `test result: ${tc('g', 'ok')}. ${tests.length} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.38s`], [0, '']]);
    }
    if (sub === 'build' || sub === 'check') return termRun(t, line.trim(), [...compile, [1700, cargoLabel('Finished', '`dev` profile [unoptimized + debuginfo] target(s) in 1.94s')]]);
    if (sub === 'run') return termRun(t, line.trim(), [...compile, [1400, cargoLabel('Finished', '`dev` profile [unoptimized + debuginfo] target(s) in 1.51s')], [100, cargoLabel('Running', `\`target/debug/${crate}\``)], [500, tc('d', new Date().toISOString().slice(0, 19) + 'Z') + '  ' + tc('g', 'INFO') + esc(` ${crate}: listening on 127.0.0.1:8080`)]], 0, true);
    return fail(tc('r', 'error') + esc(`: no such command: \`${sub}\``), 101);
  }
  if (cmd === 'pnpm' || cmd === 'npm') {
    if (kind !== 'node') return fail(tc('r', ' ERR_PNPM_NO_IMPORTER_MANIFEST_FOUND ') + esc(` No package.json was found in "${root}"`));
    const head = [[150, ''], [0, esc(`> ${p.name}@4.12.0 ${sub} ${root}`)]];
    if (sub === 'test') {
      const fs = TTESTS.node, n = fs.reduce((x, f) => x + f[1], 0);
      return termRun(t, line.trim(), [...head, [0, tc('d', '> vitest run')], [0, ''], [500, ` ${tc('b', 'RUN')}  ${tc('d', 'v2.1.4 ' + root)}`], [0, ''], ...fs.map((f, i) => [140 + i * 60, ` ${tc('g', '✓')} ${esc(f[0])} ${tc('d', `(${f[1]} tests)`)} ${tc('y', f[2] + 'ms')}`]), [120, ''],
        [0, `${tc('d', ' Test Files ')} ${tc('g', `${fs.length} passed`)} ${tc('d', `(${fs.length})`)}`], [0, `${tc('d', '      Tests ')} ${tc('g', `${n} passed`)} ${tc('d', `(${n})`)}`], [0, `${tc('d', '   Duration ')} 1.84s`], [0, '']]);
    }
    if (sub === 'dev') {
      const taken = SESSIONS.some(s => s.wt === w.id && s.bg), port = taken ? 5174 : 5173;
      return termRun(t, line.trim(), [...head, [0, tc('d', '> vite')], [0, ''], ...(taken ? [[400, 'Port 5173 is in use, trying another one...']] : []), [600, `  ${tc('g', 'VITE v6.0.3')}  ${tc('d', 'ready in')} 812 ms`], [0, ''], [0, `  ${tc('g', '➜')}  ${tc('s', 'Local:')}   ${tc('b', `http://localhost:${port}/`)}`], [0, tc('d', '  ➜  Network: use --host to expose')]], 0, true);
    }
    return fail(tc('r', ' ERR_PNPM_NO_SCRIPT ') + esc(` Missing script: ${sub || 'start'}`));
  }
  if (cmd === 'terraform' && kind === 'tf' && sub === 'plan') return termRun(t, line.trim(), [[300, esc('aws_db_instance.staging: Refreshing state... [id=staging-pg]')], [700, esc('aws_secretsmanager_secret.db: Refreshing state... [id=staging/db]')], [900, ''], [0, tc('g', 'No changes.') + tc('s', ' Your infrastructure matches the configuration.')], [0, '']]);
  if (['nvim', 'vim', 'htop', 'lazygit', 'less', 'man'].includes(cmd)) return termRun(t, line.trim(), [[0, tc('d', `${cmd} runs full screen here; the prototype does not draw it. ⌃C quits.`)]], 0, true);
  fail(esc(`zsh: command not found: ${cmd}`), 127);
}
function termEnter(t) {
  const line = t.input;
  termPrint(t, termPrompt(t) + esc(line)); t.input = ''; t.cur = 0; t.hi = -1;
  if (line.trim()) { if (t.hist[t.hist.length - 1] !== line) t.hist.push(line); termExec(t, line); } else t.code = 0;
  if (TERMS[t.id]) termInput(t);
}
// Keys for the terminal that has the keyboard. ⌘ and ⌥ chords, and ⌃ chords a shell line has no use for here,
// are left to the app.
function termKey(e, t) {
  const k = e.key, ctrl = e.ctrlKey ? k.toLowerCase() : '', set = (s, c) => { t.input = s; t.cur = c; }, s = t.input, c = t.cur;
  if (e.metaKey) return false;
  // a terminal owns every ⌃ and ⌥ key; the simulated shell knows a few, the rest would reach the program
  if (e.altKey || (ctrl && !'cdlwuaekpnb'.includes(ctrl))) { e.preventDefault(); return true; }
  if (!ctrl && k.length > 1 && !['Enter', 'Backspace', 'Delete', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'Tab', 'Escape'].includes(k)) return false;
  e.preventDefault(); t.stick = true;
  if (S.offline) return true;
  if (t.dead) { if (k === 'Enter') { t.dead = false; t.code = 0; t.hist = t.hist || []; termInput(t); } return true; }
  if (t.run) { if (ctrl === 'c') { termPrint(t, '^C'); termDone(t, 130); } return true; }
  if (ctrl === 'c') { termPrint(t, termPrompt(t) + esc(s) + '^C'); set('', 0); t.code = 130; }
  else if (ctrl === 'd') { if (!s) return paneClose(t.id), true; }
  else if (ctrl === 'l') t.out.replaceChildren();
  else if (ctrl === 'u') set(s.slice(c), 0);
  else if (ctrl === 'k') set(s.slice(0, c), c);
  else if (ctrl === 'w') { const cut = s.slice(0, c).replace(/\S*\s*$/, ''); set(cut + s.slice(c), cut.length); }
  else if (ctrl === 'a' || k === 'Home') t.cur = 0;
  else if (ctrl === 'e' || k === 'End') t.cur = s.length;
  else if (k === 'Enter') return termEnter(t), true;
  else if (k === 'Backspace') { if (c) set(s.slice(0, c - 1) + s.slice(c), c - 1); }
  else if (k === 'Delete') set(s.slice(0, c) + s.slice(c + 1), c);
  else if (k === 'ArrowLeft') t.cur = Math.max(0, c - 1);
  else if (k === 'ArrowRight') t.cur = Math.min(s.length, c + 1);
  else if (ctrl === 'b') t.cur = Math.max(0, c - 1);
  else if (k === 'ArrowUp' || k === 'ArrowDown' || ctrl === 'p' || ctrl === 'n') {
    t.hi = Math.max(-1, Math.min(t.hist.length - 1, t.hi + (k === 'ArrowUp' || ctrl === 'p' ? 1 : -1)));
    const h = t.hi < 0 ? '' : t.hist[t.hist.length - 1 - t.hi]; set(h, h.length);
  }
  else if (k === 'Tab') { const m = s && TCOMPLETE.find(x => x.startsWith(s) && x !== s); if (m) set(m, m.length); }
  else if (k.length === 1) set(s.slice(0, c) + k + s.slice(c), c + 1);
  termInput(t);
  return true;
}

// A notification goes out when an agent climbs the attention ladder while it isn't on screen; the dock badge counts
// what needs you in every profile. The prototype shows the notification only with ?notify in the URL.
const ATT = new Map(), NOTIFY = new URLSearchParams(location.search).has('notify'); let attReady = false, noteT;
function watchAttention() {
  for (const s of SESSIONS.filter(x => live(x) && !x.draft && !x.snooze)) {
    const r = attnRank(s), key = r < 2 ? waitOf(s) + ':' + s.msgs.length : '', was = ATT.get(s.id); ATT.set(s.id, key);
    if (NOTIFY && attReady && key && key !== was && !onScreen(s)) osNotify(s);
  }
  attReady = true;
  const n = SESSIONS.filter(x => live(x) && !x.snooze && needsYou(x)).length, t = (n ? `(${n}) ` : '') + 'Chasm — prototype';
  if (document.title !== t) document.title = t;
  // a shell's activity and bell marks clear once you can see it
  let ch = false; for (const t of Object.values(TERMS)) if ((t.act || t.bell) && PV.vis.includes(t.id)) { t.act = t.bell = false; ch = true; }
  if (ch) { renderList(); paintTabs(); }
}
function osNotify(s) {
  const el = $('osnote'), p = PROJECTS.find(x => x.id === wtOf(s).project);
  el.innerHTML = `<div class="ap">C</div><div class="ob"><div class="oh"><span>chasm · ${esc(PROFILES[p.profile].label)}</span><span>now</span></div><div class="ot">${esc(p.name)} · ${esc(s.title)}</div><div class="om">${attnText(s)}</div></div>`;
  el.onclick = () => { el.classList.remove('on'); goSession(s); };
  el.classList.add('on'); clearTimeout(noteT); noteT = setTimeout(() => el.classList.remove('on'), 5000);
}

// simulation: agents run tool steps and stream answers whether or not the session is visible
let tick = 0;
setInterval(() => {
  const now = Date.now();
  if (tick % 8 === 7) for (const id of PV.vis) if (id.startsWith('a:')) apPaint(id.slice(2));
  if (tick % 8 === 3) watchAttention();
  if (++tick % 8 === 0) document.querySelectorAll('[data-since]').forEach(el => { const sec = (now - el.dataset.since) / 1000, t = el.dataset.min && sec < el.dataset.min ? el.dataset.bare : (el.dataset.pre || '') + (el.dataset.fmt === 'run' ? fmtRun(sec) : fmtDur(sec)); if (el.textContent !== t) el.textContent = t; });
  if (tick % 8 === 0) document.querySelectorAll('[data-ago]').forEach(el => { const t = fmtAgo(Math.floor((now - el.dataset.ago) / 60e3)); if (el.textContent !== t) el.textContent = t; });
  if (tick % 8 === 4) document.querySelectorAll('[data-until]').forEach(el => { el.textContent = fmtLeft(+el.dataset.until); });
  if (tick % 8 === 4 && !S.offline) for (const s of SESSIONS) for (const h of wakes(s)) if (h.next <= now && !busy(s) && s.state !== 'approval' && !s.queue.length) { wakeFire(s, h); render(); }
  if (tick % 8 === 4 && !S.offline) for (const s of SESSIONS) if (s.unatt && !s.unatt.taken && s.state === 'approval' && lastMsg(s).until <= now) autoDeny(s);
  if (S.offline) return;
  for (const s of SESSIONS) {
    if (s.setup) { stepSetup(s, now); continue; }
    if (!busy(s)) continue;
    const vis = onScreen(s), st = s.steps[0];
    if (s.steerAt && now - s.steerAt > 2500) { s.steerAt = null; readSteer(s); if (vis) renderMain(true); }
    if (s.stopping) { // a running command has to end before the stop lands
      if (st && st.t0) {
        if (now - st.t0 < st.ms) { if (now - s.stopping > 3000 && !s.esc) { s.esc = true; if (vis) renderMain(); } continue; }
        completeStep(s);
      }
      if (now - s.stopping > 1200 || s.esc) finishStop(s);
      continue;
    }
    if (st) {
      if (!st.t0) { st.t0 = now; if (vis) renderMain(); continue; }
      if (now - st.t0 >= st.ms) { completeStep(s); if (vis) renderMain(); continue; }
      // a streaming command's tail follows its output
      if (vis && st.tool === 'Bash' && s.harness !== 'claude' && st.out) { const n = shownLines(st, now); if (n !== st.shown) { st.shown = n; renderMain(); } }
      continue;
    }
    if (!s.pending) { finishTurn(s, vis); continue; }
    if (!vis && Math.random() > .22) continue; // background agents take a while, so they finish at different times
    if (lastMsg(s).md === undefined) { s.msgs.push({ md: '' }); if (vis) renderMain(); }
    const m = lastMsg(s), n = Math.min(s.pending.length, 2 + Math.floor(Math.random() * 5));
    if (vis && !m.md) { m.md += s.pending.slice(0, n); s.pending = s.pending.slice(n); renderMain(); continue; }
    m.md += s.pending.slice(0, n); s.pending = s.pending.slice(n); s.ctx += n * .3;
    if (!s.pending) { finishTurn(s, vis); continue; }
    if (vis) {
      const el = $('stream'), c = $('conv');
      if (el) { const stick = c.scrollHeight - c.scrollTop - c.clientHeight < 60; el.innerHTML = streaming(md(m.md)); if (stick) c.scrollTop = c.scrollHeight; }
    }
  }
}, 45);
