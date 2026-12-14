// ---------- popups ----------
// The popup remembers where the keyboard was, so a picker's output lands there and closing goes back to it: the
// composer gets @paths as an agent's file mentions, a shell gets escaped paths.
let POP = null;
const POPSH = {};
function popOrigin() { const t = termHasKeys(); return t ? { t } : { chat: true, at: $('input').selectionStart ?? $('input').value.length }; }
function popOpen(o) {
  POP = o; o.from = o.from || popOrigin();
  if (document.activeElement !== document.body) document.activeElement.blur();
  $('popup').classList.add('on');
}
function popBack(from) {
  if (from.t && TERMS[from.t.id]) return paneFocus(from.t.id);
  const i = $('input'); i.focus(); i.setSelectionRange(from.at, from.at);
}
function popClose() { const o = POP; POP = null; $('popup').classList.remove('on'); $('popupBox').replaceChildren(); if (o.t) o.t.el.classList.remove('kb'); popBack(o.from); }
// A hidden shell keeps its scrollback. Global shells follow the profile.
const popupParams = new URLSearchParams(location.search);
const globalPopup = popupParams.get('popup_scope') === 'global';
const popupKey = w => globalPopup ? 'profile:' + S.profile : w.id;
function popupSize(shell) {
  const size = shell ? popupParams.get('popup_size') || 'big' : 'medium';
  const preset = { small: 40, medium: 60, big: 80, large: 92 }[size];
  const dim = (v, unit, cell, floor) => {
    if (/^([1-9]\d?|100)%$/.test(v)) return parseInt(v) + unit;
    if (/^[1-9]\d{0,2}$/.test(v)) return v * cell + 'px';
    return 'max(' + floor * cell + 'px, ' + (preset || 60) + unit + ')';
  };
  const [x, y = x] = size.split('x'), box = $('popupBox');
  box.style.width = 'min(100vw, ' + dim(x, 'vw', 7.2, 60) + ')';
  box.style.height = 'min(100vh, ' + dim(y, 'vh', 18, 16) + ')';
}
function popShell() {
  const w = curWt(); if (!w || w.deleted) return toast('No terminal here', 'A popup shell opens in the worktree, and this session has none');
  const key = popupKey(w);
  const t = POPSH[key] || (POPSH[key] = Object.assign(newTerm(w), { popup: true, global: globalPopup, popupKey: key }));
  popupSize(true);
  popOpen({ kind: 'term', t }); $('popupBox').append(t.el); t.el.classList.add('kb'); t.stick = true; termHead(t); termInput(t);
}
const popHide = () => popClose();
function popKill(t) { delete POPSH[t.popupKey]; delete TERMS[t.id]; popClose(); }
document.addEventListener('mousedown', e => { if (POP && e.target === $('popup')) { e.preventDefault(); POP.kind === 'pick' ? popClose() : popHide(); } });
document.addEventListener('click', e => { if (e.target.closest('[data-popact="hide"]')) popHide(); });

// A stand-in for `chasm-file-picker`: fzf over the worktree's files with a bat preview. Tab marks several, Enter
// inserts them and the popup closes because the program exited.
const PFILES = {
  billing: ['Cargo.toml', 'README.md', 'crates/billing/src/lib.rs', 'crates/billing/src/invoice/mod.rs', 'crates/billing/src/invoice/allocate.rs', 'crates/billing/src/invoice/split.rs', 'crates/billing/src/invoice/totals.rs', 'crates/billing/src/dunning/schedule.rs', 'crates/billing/src/refund.rs', 'crates/billing/src/credit.rs', 'crates/billing/src/webhooks/mod.rs', 'crates/billing/src/webhooks/retry.rs', 'crates/billing/src/usage/export.rs', 'crates/billing/tests/invoice_split.rs', 'crates/api/src/main.rs', 'crates/api/src/routes/usage.rs', 'crates/api/src/routes/webhooks.rs', 'migrations/20260914_invoice_lines.sql', '.github/workflows/ci.yml', 'rust-toolchain.toml'],
  rust: ['Cargo.toml', 'README.md', 'src/main.rs', 'src/cli.rs', 'src/config.rs', 'src/git.rs', 'src/naming.rs', 'src/state.rs', 'src/template.rs', 'tests/cli.rs', '.github/workflows/ci.yml'],
  node: ['package.json', 'README.md', 'index.html', 'vite.config.ts', 'tsconfig.json', 'src/main.tsx', 'src/App.tsx', 'src/charts/scale.ts', 'src/charts/scale.test.ts', 'src/charts/stack.ts', 'src/charts/stack.test.ts', 'src/usage/UsagePage.tsx', 'src/usage/format.ts', 'src/usage/format.test.ts', 'src/auth/redirect.ts', 'src/flags/flags.ts'],
  tf: ['README.md', 'main.tf', 'variables.tf', 'versions.tf', 'modules/network/main.tf', 'modules/db/main.tf', 'environments/staging/main.tf'],
};
function pickFiles(w) { const p = projOf(w); return PFILES[p.id] || PFILES[TKIND[p.id] || 'rust']; }
function pickPreview(path) {
  const stem = path.split('/').pop().replace(/\..*$/, ''), ext = path.split('.').pop(), camel = stem.replace(/[_-](\w)/g, (_, c) => c.toUpperCase());
  const src = ext === 'rs' ? `use crate::prelude::*;\n\n/// Totals for one ${stem} run, in cents.\npub fn ${stem.replace(/\W/g, '_')}(input: &Input) -> Result<Output> {\n    let total: i64 = input.lines.iter().map(|l| l.amount).sum();\n    tracing::debug!(total, "${stem}");\n    Ok(Output { total })\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn sums_every_line() {\n        let out = ${stem.replace(/\W/g, '_')}(&Input::fixture()).unwrap();\n        assert_eq!(out.total, 1200);\n    }\n}`
    : /^tsx?$/.test(ext) ? `import { describe, expect, it } from 'vitest';\n\n// ${stem} keeps the chart's numbers and labels in step\nexport function ${camel}(values: number[], max = 100): number[] {\n  const top = Math.max(...values, 1);\n  return values.map(v => Math.round((v / top) * max));\n}\n\nexport const ${camel}Label = (n: number) => \`\${n}%\`;`
    : ext === 'toml' ? `[package]\nname = "${stem}"\nversion = "0.4.2"\nedition = "2024"\n\n[dependencies]\nserde = { version = "1", features = ["derive"] }\ntokio = { version = "1", features = ["full"] }\ntracing = "0.1"`
    : ext === 'md' ? `# ${stem}\n\nRun the tests with \`cargo test\`.\n\n## Layout\n\n- crates/   the libraries\n- migrations/   SQL, applied in order`
    : ext === 'sql' ? `ALTER TABLE invoice_lines\n  ADD COLUMN allocated_cents BIGINT NOT NULL DEFAULT 0;\n\nCREATE INDEX invoice_lines_invoice_id\n  ON invoice_lines (invoice_id);`
    : `# ${path}\n\nresource "example" "${stem}" {\n  name = "${stem}"\n}`;
  const lang = ext === 'rs' ? 'rust' : /^tsx?$/.test(ext) ? 'ts' : '';
  return hilite(src, lang).split('\n').map((l, i) => `<span class="ln">${i + 1}</span>${l}`).join('\n');
}
function popupFailure() {
  popOpen({ kind: 'failure' }); popupSize(false);
  $('popupBox').innerHTML = '<div class="pane-head">files</div><div class="term-scr">chasm-file-picker: command not found</div><div class="pane-head">files exited with status 127. Press any key to close.</div>';
}
function popPick() {
  const w = curWt(); if (!w || w.deleted) return toast('No files here', 'The file picker lists the worktree, and this session has none');
  popupSize(false);
  popOpen({ kind: 'pick', w, files: pickFiles(w), q: '', i: 0, marked: new Set() }); renderPick();
}
// fzf's fuzzy match: the query's letters in order; tighter and earlier matches rank first, ties keep list order
function pickMatch(f, q) {
  if (!q) return { f, at: [], score: 0 };
  const lf = f.toLowerCase(), lq = q.toLowerCase(); let best = null;
  for (let s = lf.indexOf(lq[0]); s >= 0; s = lf.indexOf(lq[0], s + 1)) {
    const at = [s]; let i = s + 1;
    for (const ch of lq.slice(1)) { i = lf.indexOf(ch, i); if (i < 0) break; at.push(i++); }
    if (at.length < lq.length) break;
    const score = at[at.length - 1] - at[0] + at[0] / 100;
    if (!best || score < best.score) best = { f, at, score };
  }
  return best;
}
function renderPick() {
  const P = POP, hits = P.files.map((f, n) => Object.assign(pickMatch(f, P.q) || { miss: 1 }, { n })).filter(m => !m.miss).sort((a, b) => a.score - b.score || a.n - b.n);
  P.hits = hits; P.i = Math.max(0, Math.min(P.i, hits.length - 1));
  const row = (m, j) => { const on = j === P.i, mk = P.marked.has(m.f); return `<div class="fzf-row ${on ? 'on' : ''}" data-pick="${j}"><span class="ptr">${on ? '▌' : ' '}</span><span class="mk">${mk ? '▍' : ' '}</span>${[...m.f].map((c, k) => m.at.includes(k) ? `<b>${esc(c)}</b>` : esc(c)).join('')}</div>`; };
  const cur = hits[P.i];
  $('popupBox').innerHTML = `<div class="pane-head">${mi(MI.term, 13)}<span class="pane-t">chasm-file-picker</span><span class="pane-p">${esc(pathOf(P.w))}</span><span class="pane-p" style="flex:none">${P.from.chat ? 'inserts @paths into the composer' : 'inserts paths into the shell'}</span></div>`
    + `<div class="fzf"><div class="fzf-l"><div class="fzf-q"><span class="term-b">&gt;</span> ${esc(P.q)}<span class="term-cur" style="background:var(--text)"> </span></div>`
    + `<div class="fzf-info">  ${hits.length}/${P.files.length}${P.marked.size ? ` (${P.marked.size})` : ''} ─────────</div>`
    + `<div class="fzf-list">${hits.map(row).join('')}</div></div><div class="fzf-p">${cur ? pickPreview(cur.f) : ''}</div></div>`;
}
function pickKey(e) {
  const P = POP, k = e.key, c = e.ctrlKey ? k.toLowerCase() : '';
  if (e.metaKey || ['Shift', 'Control', 'Alt', 'Meta'].includes(k)) return;
  e.preventDefault();
  if (k === 'Escape' || c === 'c' || c === 'g') return popClose();
  if (k === 'Enter') {
    const sel = P.marked.size ? [...P.marked] : P.hits[P.i] ? [P.hits[P.i].f] : [], from = P.from;
    popClose(); if (!sel.length) return;
    if (from.chat) {
      const i = $('input'), at = from.at, s = sel.map(f => '@' + f).join(' ') + ' ';
      i.value = i.value.slice(0, at) + s + i.value.slice(at); i.setSelectionRange(at + s.length, at + s.length); i.dispatchEvent(new Event('input'));
    } else {
      const t = from.t, s = sel.map(f => /[^\w./-]/.test(f) ? `'${f}'` : f).join(' ') + ' ';
      t.input = t.input.slice(0, t.cur) + s + t.input.slice(t.cur); t.cur += s.length; termInput(t);
    }
    return;
  }
  if (k === 'ArrowDown' || c === 'n' || c === 'j') P.i++;
  else if (k === 'ArrowUp' || c === 'p' || c === 'k') P.i--;
  else if (k === 'Tab') { const m = P.hits[P.i]; if (m) P.marked.has(m.f) ? P.marked.delete(m.f) : P.marked.add(m.f); P.i += e.shiftKey ? -1 : 1; }
  else if (k === 'Backspace') { P.q = P.q.slice(0, -1); P.i = 0; }
  else if (c === 'u') { P.q = ''; P.i = 0; }
  else if (!c && k.length === 1) { P.q += k; P.i = 0; }
  renderPick();
}
document.addEventListener('mousedown', e => { const r = POP && POP.kind === 'pick' && e.target.closest('[data-pick]'); if (r) { e.preventDefault(); POP.i = +r.dataset.pick; renderPick(); } });
