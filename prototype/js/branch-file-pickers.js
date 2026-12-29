// ---------- 760px Branch/PR Picker (#branchdlg) & Native File Picker (#filedlg) ----------
const BP = { on: false, mode: 'open', q: '', i: 0, items: [] };
const FP = { on: false, q: '', i: 0, items: [] };

const BP_BRANCHES = [
  { kind: 'pr', name: 'feat/invoice-rounding', pr: 492, title: 'Fix banker rounding on multi-currency splits', author: 'raine', ahead: 3, ago: '18m' },
  { kind: 'pr', name: 'fix/webhook-retry-backoff', pr: 489, title: 'Cap exponential backoff at 5 minutes', author: 'mira', ahead: 2, ago: '2h' },
  { kind: 'pr', name: 'chore/rust-1-86', pr: 485, title: 'Bump MSRV to 1.86 and fix clippy lints', author: 'alex', ahead: 5, ago: '1d' },
  { kind: 'branch', name: 'main', note: 'default branch', ago: '12m' },
  { kind: 'branch', name: 'feat/stripe-v3-webhooks', note: 'origin/feat/stripe-v3-webhooks · 4 commits ahead', ago: '4h' },
  { kind: 'branch', name: 'fix/tax-vat-eu', note: 'local branch · 1 commit ahead', ago: '1d' },
  { kind: 'branch', name: 'spike/postgres-listen', note: 'origin/spike/postgres-listen', ago: '3d' },
];

const FP_RECENT = [
  { path: 'crates/billing/src/invoice/allocate.rs', line: 142, group: 'recent' },
  { path: 'crates/billing/tests/allocate_split.rs', line: 38, group: 'recent' },
  { path: 'crates/billing/src/webhooks/deliver.rs', line: 89, group: 'recent' },
];
const FP_CHANGED = [
  { path: 'crates/billing/src/invoice/allocate.rs', status: 'M', stat: '+21 −6', group: 'changed' },
  { path: 'crates/billing/tests/allocate_split.rs', status: 'M', stat: '+18', group: 'changed' },
  { path: 'crates/billing/tests/allocate_prop.rs', status: 'A', stat: '+64', group: 'changed' },
  { path: 'crates/billing/src/tax/vat.rs', status: 'M', stat: '+12 −3', group: 'changed' },
  { path: 'crates/billing/Cargo.toml', status: 'M', stat: '+2 −1', group: 'changed' },
];
const FP_ALL = [
  ...FP_CHANGED.map(x => x.path),
  'crates/billing/src/lib.rs',
  'crates/billing/src/main.rs',
  'crates/billing/src/webhooks/deliver.rs',
  'crates/billing/src/webhooks/worker.rs',
  'crates/billing/src/tax/rates.rs',
  'crates/billing/src/currency/mod.rs',
  'README.md',
  'Justfile',
];

function openBranchPicker(mode = 'open') {
  if (typeof closeMenu === 'function') closeMenu();
  BP.on = true; BP.mode = mode; BP.q = ''; BP.i = 0;
  $('branchdlg').classList.add('on');
  renderBranchPicker();
  $('bpQ')?.focus();
}
function closeBranchPicker() {
  BP.on = false;
  $('branchdlg').classList.remove('on');
  $('input')?.focus();
}
function renderBranchPicker() {
  if (!BP.on) return;
  const q = BP.q.trim(), ql = q.toLowerCase();
  const matches = BP_BRANCHES.filter(b => !ql || fz(b.name + ' ' + (b.title || '') + ' ' + (b.pr ? '#' + b.pr : ''), ql));
  const prs = matches.filter(b => b.kind === 'pr');
  const branches = matches.filter(b => b.kind === 'branch');
  const exact = BP_BRANCHES.some(b => b.name.toLowerCase() === ql);
  const items = [...prs, ...branches];
  if (q && !exact) items.push({ kind: 'create', name: q.replace(/\s+/g, '-') });
  BP.items = items;
  BP.i = Math.max(0, Math.min(BP.i, Math.max(0, items.length - 1)));

  let idx = 0;
  const rowHtml = it => {
    const j = idx++, sel = j === BP.i ? ' sel' : '';
    if (it.kind === 'create') {
      return `<div class="prow${sel}" data-bp="${j}"><span class="bp-ic">+</span><span class="pt">Create branch <code class="mono">${esc(it.name)}</code></span><span class="pg">New worktree</span></div>`;
    }
    if (it.kind === 'pr') {
      return `<div class="prow${sel}" data-bp="${j}"><span class="bp-pr">#${it.pr}</span><span class="pt">${esc(it.title)} <span class="bp-br mono">${esc(it.name)}</span></span><span class="pg">${esc(it.author)} · ${it.ago}</span></div>`;
    }
    return `<div class="prow${sel}" data-bp="${j}"><span class="bp-ic">⎇</span><span class="pt mono">${esc(it.name)}</span><span class="pg">${esc(it.note)} · ${it.ago}</span></div>`;
  };

  let listHtml = '';
  if (prs.length) listHtml += '<div class="sec">Open pull requests</div>' + prs.map(rowHtml).join('');
  if (branches.length) listHtml += '<div class="sec">Branches</div>' + branches.map(rowHtml).join('');
  if (q && !exact) listHtml += '<div class="sec">New branch</div>' + rowHtml(items[items.length - 1]);
  if (!listHtml) listHtml = '<div class="empty">No matching branch or pull request.</div>';

  const ph = BP.mode === 'move' ? 'Move this conversation to a worktree or branch…' : 'Open a branch or pull request…';
  const verb = BP.mode === 'move' ? 'move here' : 'open worktree';
  const hadInp = $('bpQ');
  if (!hadInp) {
    $('branchBody').innerHTML = `<div class="pin"><span class="pic">${mi('<circle cx="5" cy="4" r="1.8"/><circle cx="11" cy="4" r="1.8"/><circle cx="5" cy="12" r="1.8"/><path d="M5 5.8v4.4M11 5.8c0 2.6-6 1.8-6 4.4"/>', 15)}</span><input id="bpQ" placeholder="${ph}" autocomplete="off" spellcheck="false"></div>`
      + `<div class="plist" id="bpList"></div>`
      + `<div class="pfoot"><span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>${verb}</span><span class="kh end"><kbd>esc</kbd>close</span></div>`;
    $('bpQ').oninput = e => { BP.q = e.target.value; BP.i = 0; renderBranchPicker(); };
  } else {
    hadInp.placeholder = ph;
  }
  $('bpList').innerHTML = listHtml;
  $('bpList').querySelector('.prow.sel')?.scrollIntoView({ block: 'nearest' });
}
function bpChoose(j) {
  const it = BP.items[j];
  if (!it) return;
  closeBranchPicker();
  if (it.kind === 'create') toast(BP.mode === 'move' ? 'Moved to new branch' : 'Created worktree', it.name);
  else if (it.kind === 'pr') toast(BP.mode === 'move' ? `Moved to PR #${it.pr}` : `Opened PR #${it.pr}`, it.name);
  else toast(BP.mode === 'move' ? 'Moved to worktree' : 'Opened branch', it.name);
}

// ----- Native File Picker (#filedlg, 760px, Top 13%) -----
function openFilePicker() {
  if (typeof closeMenu === 'function') closeMenu();
  FP.on = true; FP.q = ''; FP.i = 0;
  $('filedlg').classList.add('on');
  renderFilePicker();
  $('fpQ')?.focus();
}
function closeFilePicker() {
  FP.on = false;
  $('filedlg').classList.remove('on');
  $('input')?.focus();
}
function fpParseQuery(raw) {
  const m = /^(.*?):(\d+)$/.exec(raw.trim());
  return m ? { q: m[1].trim(), line: +m[2] } : { q: raw.trim(), line: null };
}
function renderFilePicker() {
  if (!FP.on) return;
  const { q, line } = fpParseQuery(FP.q);
  const items = [];
  let listHtml = '';
  if (!q) {
    const rec = FP_RECENT.map(f => ({ ...f, kind: 'recent' }));
    const chg = FP_CHANGED.map(f => ({ ...f, kind: 'changed' }));
    items.push(...rec, ...chg);
    FP.items = items;
    FP.i = Math.max(0, Math.min(FP.i, Math.max(0, items.length - 1)));
    let idx = 0;
    const row = it => {
      const j = idx++, sel = j === FP.i ? ' sel' : '';
      const parts = it.path.split('/'), base = parts.pop(), dir = parts.join('/');
      const badge = it.status ? `<span class="fp-st ${it.status === 'A' ? 'a' : 'm'}">${it.status}</span>` : '';
      const right = it.stat ? `<span class="pg mono">${esc(it.stat)}</span>` : it.line ? `<span class="pg mono">:${it.line}</span>` : '';
      return `<div class="prow${sel}" data-fp="${j}">${badge}<span class="pt"><b>${esc(base)}</b> <span class="fp-dir mono">${esc(dir)}</span></span>${right}</div>`;
    };
    listHtml = '<div class="sec">Recently opened</div>' + rec.map(row).join('')
      + '<div class="sec">Changed in this worktree</div>' + chg.map(row).join('');
  } else {
    const uniq = [...new Set(FP_ALL)];
    const hits = uniq.filter(p => fz(p, q)).map(path => {
      const ch = FP_CHANGED.find(x => x.path === path);
      return { path, status: ch?.status, stat: ch?.stat, line };
    });
    FP.items = hits;
    FP.i = Math.max(0, Math.min(FP.i, Math.max(0, hits.length - 1)));
    listHtml = hits.length ? hits.map((it, j) => {
      const sel = j === FP.i ? ' sel' : '';
      const parts = it.path.split('/'), base = parts.pop(), dir = parts.join('/');
      const badge = it.status ? `<span class="fp-st ${it.status === 'A' ? 'a' : 'm'}">${it.status}</span>` : '';
      const right = line ? `<span class="pg mono">:${line}</span>` : it.stat ? `<span class="pg mono">${esc(it.stat)}</span>` : '';
      return `<div class="prow${sel}" data-fp="${j}">${badge}<span class="pt"><b>${esc(base)}</b> <span class="fp-dir mono">${esc(dir)}</span></span>${right}</div>`;
    }).join('') : '<div class="empty">No files match. Append <code>:line</code> to jump to a line.</div>';
  }

  if (!$('fpQ')) {
    $('fileBody').innerHTML = `<div class="pin"><span class="pic">${mi(MI.file, 15)}</span><input id="fpQ" placeholder="Open file in worktree… (append :line to jump)" autocomplete="off" spellcheck="false"></div>`
      + `<div class="plist" id="fpList"></div>`
      + `<div class="pfoot"><span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>open file</span><span class="kh"><kbd>:line</kbd>jump</span><span class="kh end"><kbd>esc</kbd>close</span></div>`;
    $('fpQ').oninput = e => { FP.q = e.target.value; FP.i = 0; renderFilePicker(); };
  }
  $('fpList').innerHTML = listHtml;
  $('fpList').querySelector('.prow.sel')?.scrollIntoView({ block: 'nearest' });
}
function fpChoose(j) {
  const it = FP.items[j];
  if (!it) return;
  const { line } = fpParseQuery(FP.q);
  const at = line || it.line;
  closeFilePicker();
  toast('Opened file in editor', `${it.path}${at ? ':' + at : ''}`);
}

document.addEventListener('click', e => {
  if (BP.on) {
    if (e.target === $('branchdlg')) return closeBranchPicker();
    const r = e.target.closest('[data-bp]');
    if (r) return bpChoose(+r.dataset.bp);
  }
  if (FP.on) {
    if (e.target === $('filedlg')) return closeFilePicker();
    const r = e.target.closest('[data-fp]');
    if (r) return fpChoose(+r.dataset.fp);
  }
});
document.addEventListener('keydown', e => {
  if (BP.on) {
    const down = e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n'), up = e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p');
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return closeBranchPicker(); }
    if ((down || up) && BP.items.length) { e.preventDefault(); e.stopPropagation(); BP.i = (BP.i + (down ? 1 : -1) + BP.items.length) % BP.items.length; return renderBranchPicker(); }
    if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return bpChoose(BP.i); }
  }
  if (FP.on) {
    const down = e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n'), up = e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p');
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return closeFilePicker(); }
    if ((down || up) && FP.items.length) { e.preventDefault(); e.stopPropagation(); FP.i = (FP.i + (down ? 1 : -1) + FP.items.length) % FP.items.length; return renderFilePicker(); }
    if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return fpChoose(FP.i); }
  }
}, true);
