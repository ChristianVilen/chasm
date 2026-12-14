// ---------- changes panel ----------
// A worktree's changes beside the panes, as chasm draws them: Branch (since its base), Uncommitted, or one turn of the
// agent comments go to, stepped with ‹ ›; a file tree, the diff, and comments on its lines sent as one prompt.
// The review controls: one file or every file in one scroll under sticky headers, side by side when the panel is wide
// enough for two columns of code, whitespace changes hidden, test files hidden.
const CHG_FILES = {
  'b-round': [
    { p: 'crates/billing/src/invoice/allocate.rs', st: 'M', patch: `@@ -1,6 +1,6 @@
 use crate::money::Cents;

-/// Split \`total\` across \`weights\`, rounding each share on its own.
+/// Split \`total\` across \`weights\` so the shares always sum to \`total\`.
 pub fn allocate(total: Cents, weights: &[u32]) -> Vec<Cents> {
     let sum: u64 = weights.iter().map(|&w| w as u64).sum();
     if sum == 0 {
@@ -9,10 +9,22 @@
         return vec![Cents(0); weights.len()];
     }
-    weights
-        .iter()
-        .map(|&w| Cents((total.0 as u64 * w as u64 / sum) as i64))
-        .collect()
+    let mut shares: Vec<(usize, i64, u64)> = weights
+        .iter()
+        .enumerate()
+        .map(|(i, &w)| {
+            let exact = total.0 as u64 * w as u64;
+            (i, (exact / sum) as i64, exact % sum)
+        })
+        .collect();
+    let mut left = total.0 - shares.iter().map(|s| s.1).sum::<i64>();
+    // hand the lost cents to the largest remainders, stable on index
+    shares.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
+    for s in shares.iter_mut().take(left as usize) { s.1 += 1; left -= 1; }
+    shares.sort_by_key(|s| s.0);
+    shares.into_iter().map(|s| Cents(s.1)).collect()
 }

 #[cfg(test)]
@@ -30,7 +42,7 @@
 mod tests {
     use super::*;
-  #[test]
-  fn even_split() {
+    #[test]
+    fn even_split() {
         assert_eq!(allocate(Cents(100), &[1, 1]), vec![Cents(50), Cents(50)]);
     }
 }`, wsDrop: [2] },
    { p: 'crates/billing/src/invoice/mod.rs', st: 'M', patch: `@@ -12,9 +12,9 @@
 impl Invoice {
     /// Each line's share of the total, by quantity.
     pub fn line_totals(&self) -> Vec<Cents> {
-       let weights: Vec<u32> = self.lines.iter().map(|l| l.qty).collect();
-       allocate(self.total, &weights)
+        let weights: Vec<u32> = self.lines.iter().map(|l| l.qty).collect();
+        allocate(self.total, &weights)
     }
 }`, wsDrop: [0] },
    { p: 'crates/billing/src/money.rs', st: 'M', patch: `@@ -20,6 +20,12 @@
 impl Cents {
     pub fn dollars(self) -> f64 {
         self.0 as f64 / 100.0
     }
+
+    /// Formats as \`12.34\`, keeping the sign of a negative amount.
+    pub fn display(self) -> String {
+        let sign = if self.0 < 0 { "-" } else { "" };
+        format!("{sign}{}.{:02}", self.0.abs() / 100, self.0.abs() % 100)
+    }
 }` },
    { p: 'crates/billing/tests/invoice_split.rs', st: 'A', patch: `@@ -0,0 +1,14 @@
+use billing::invoice::allocate;
+use billing::money::Cents;
+
+#[test]
+fn three_way_split_sums_to_total() {
+    let shares = allocate(Cents(10_000), &[1, 1, 1]);
+    assert_eq!(shares.iter().map(|c| c.0).sum::<i64>(), 10_000);
+}
+
+#[test]
+fn remainder_goes_to_the_first_lines() {
+    let shares = allocate(Cents(100), &[1, 1, 1]);
+    assert_eq!(shares, vec![Cents(34), Cents(33), Cents(33)]);
+}` },
    { p: 'crates/billing/tests/allocate_prop.rs', st: 'A', patch: `@@ -0,0 +1,11 @@
+use billing::invoice::allocate;
+use billing::money::Cents;
+use proptest::prelude::*;
+
+proptest! {
+    #[test]
+    fn shares_sum_to_total(t in 0i64..1_000_000, w in prop::collection::vec(1u32..50, 1..12)) {
+        let s: i64 = allocate(Cents(t), &w).iter().map(|c| c.0).sum();
+        prop_assert_eq!(s, t);
+    }
+}` },
    { p: 'crates/billing/tests/snapshots/invoice__three_way.snap', st: 'M', patch: `@@ -4,6 +4,6 @@
 ---
 lines:
-  - 33.33
-  - 33.33
-  - 33.33
-total: 99.99
+  - 33.34
+  - 33.33
+  - 33.33
+total: 100.00` },
    { p: 'CHANGELOG.md', st: 'M', patch: `@@ -1,5 +1,8 @@
 # Changelog

 ## Unreleased
+
+- Invoice line totals now always add up to the invoice total. A 3-way split
+  of $100.00 used to come to $99.99.

 ## 0.14.0` },
  ],
};
// which files each scope holds: the uncommitted ones, and per turn by its prompt's place in the session
const CHG_SCOPE = {
  'b-round': {
    uncommitted: ['crates/billing/src/invoice/allocate.rs', 'crates/billing/tests/allocate_prop.rs', 'crates/billing/tests/snapshots/invoice__three_way.snap'],
    turns: [[], ['crates/billing/tests/invoice_split.rs'], ['crates/billing/src/invoice/allocate.rs', 'crates/billing/src/invoice/mod.rs', 'crates/billing/src/money.rs', 'crates/billing/tests/allocate_prop.rs', 'crates/billing/tests/snapshots/invoice__three_way.snap', 'CHANGELOG.md']],
  },
};
// t3code's test-file rule (packages/shared/src/changedFileKind.ts), cut to what a worktree here holds: test and
// fixture directories, *.test.* / *.spec.* / *_test.* names, snapshots
const TEST_DIR = /(^|\/)(tests?|__tests__|specs?|e2e|fixtures?|testdata|__snapshots__|snapshots|__mocks__|mocks?)\//;
const TEST_NAME = /(\.(test|spec|e2e)\.[^.\/]+$|_(tests?|spec)\.[^.\/]+$|(^|\/)test_[^\/]+\.py$|(^|\/)conftest\.py$|\.snap$)/i;
const isTestFile = p => TEST_DIR.test(p) || TEST_NAME.test(p);
// Side by side needs two columns of code: number gutter, sign and 56 characters a side.
const SPLIT_COLS = 56;
const CH = Object.assign({ open: false, max: false, scope: 'uncommitted', turn: 0, file: null, view: 'one', ws: false, tests: true, split: false, wrap: null, tree: true, tray: false, w: 0, closed: {}, pick: null, draft: null, comments: {}, hold: false },
  JSON.parse(localStorage.getItem('proto-chg') || '{}'));
const chgSave = () => localStorage.setItem('proto-chg', JSON.stringify({ view: CH.view, ws: CH.ws, tests: CH.tests, split: CH.split, wrap: CH.wrap, tree: CH.tree, w: CH.w }));
const chgWt = () => curWt();
// comments go to the selected agent when it works in this worktree, else to the worktree's latest
function chgTo() {
  const w = chgWt(), c = current();
  if (c && wtOf(c) === w && !c.draft) return c;
  return SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft).sort((a, b) => a.ago - b.ago)[0] || null;
}
const chgTurns = s => s ? s.msgs.map((m, i) => [m, i]).filter(([m]) => m.user !== undefined && !m.steer && !m.held) : [];
// the worktree's files, or one stand-in file for a worktree the prototype has no patches for
function chgAll(w) {
  if (CHG_FILES[w.id]) return CHG_FILES[w.id];
  if (!w.diff || !(w.diff[0] || w.diff[1])) return [];
  return [{ p: 'src/lib.rs', st: 'M', patch: `@@ -40,4 +40,${4 + Math.min(w.diff[0], 4)} @@\n pub fn run(cfg: &Config) -> Result<()> {\n     let conn = connect(&cfg.url)?;\n${['+    let retries = cfg.retries.unwrap_or(3);', '+    conn.set_timeout(cfg.timeout)?;', '+    tracing::debug!(retries, "connected");', '+'].slice(0, Math.min(w.diff[0], 4)).join('\n')}\n     serve(conn)\n }` }];
}
// the files of the scope shown
function chgFiles() {
  const w = chgWt(); if (!w) return [];
  const all = chgAll(w), sc = CHG_SCOPE[w.id];
  if (CH.scope === 'branch') return all;
  if (CH.scope === 'uncommitted') return sc ? all.filter(f => sc.uncommitted.includes(f.p)) : all;
  const ts = chgTurns(chgTo()), k = ts.length - 1 - CH.turn;
  if (k < 0) return [];
  return sc && sc.turns[k] ? all.filter(f => sc.turns[k].includes(f.p)) : k === ts.length - 1 ? all : [];
}
// a patch as rows; with whitespace ignored, the hunks git -w drops are left out
function chgRows(f) {
  const rows = []; let o = 1, n = 1, h = -1;
  for (const l of f.patch.split('\n')) {
    const m = l.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)/);
    if (m) { o = +m[1]; n = +m[2]; h++; if (!(CH.ws && (f.wsDrop || []).includes(h)) && rows.length) rows.push({ k: 'gap', h }); continue; }
    if (CH.ws && (f.wsDrop || []).includes(h)) { if (l[0] !== '+') o++; if (l[0] !== '-') n++; continue; }
    const k = l[0] === '+' ? 'add' : l[0] === '-' ? 'del' : 'ctx';
    rows.push({ k, h, o: k === 'add' ? null : o, n: k === 'del' ? null : n, t: l.slice(1) });
    if (k !== 'add') o++; if (k !== 'del') n++;
  }
  if (rows.length && rows[0].k === 'gap') rows.shift();
  return rows;
}
// counted from the rows shown, so hiding whitespace changes the counts too
const chgStat = f => { const rs = chgRows(f); return [rs.filter(r => r.k === 'add').length, rs.filter(r => r.k === 'del').length]; };
const wsOnly = f => CH.ws && /^[+-]/m.test(f.patch.replace(/^@@.*$/gm, '')) && chgRows(f).every(r => r.k === 'gap' || r.k === 'ctx');

// A comment sits on lines, not on rows: its first and last line by their old and new numbers, the side it was picked
// on in side by side, and the text of its lines. It shows wherever those lines are in the diff, in any scope and with
// whitespace shown or hidden, and is outdated once their text differs.
const onSide = (r, side) => r.k !== 'gap' && (!side || (side === 'old' ? r.o !== null : r.n !== null));
const chgLines = (rows, a, b, side) => rows.slice(a, b + 1).filter(r => onSide(r, side)).map(r => r.t);
function chgAnchor(rows, a, b, side) {
  const idx = []; for (let i = a; i <= b; i++) if (onSide(rows[i], side)) idx.push(i);
  const fi = idx[0], li = idx[idx.length - 1], rs = idx.map(i => rows[i]);
  const nn = rs.filter(r => r.n !== null).map(r => r.n), on = rs.filter(r => r.o !== null).map(r => r.o);
  const old = side === 'old' || !nn.length, nums = old ? on : nn, lo = nums[0], hi = nums[nums.length - 1];
  // new-file numbers can't name removed lines, so a range that has some counts them
  const gone = rs.filter(r => r.k === 'del').length;
  const note = !old ? (gone ? ` (+${gone} removed)` : '') : rs.every(r => r.k === 'del') ? ' (removed)' : ' (old file)';
  const ex = rs.map(r => `${r.k === 'add' ? '+' : r.k === 'del' ? '-' : ' '}${r.t}`);
  return { side, first: [rows[fi].o, rows[fi].n], last: [rows[li].o, rows[li].n], lines: chgLines(rows, fi, li, side), range: `${lo}${hi !== lo ? '-' + hi : ''}${note}`, ex: ex.length > 8 ? [...ex.slice(0, 7), '…'] : ex };
}
const rowAt = (rows, id) => rows.findIndex(r => r.k !== 'gap' && r.o === id[0] && r.n === id[1]);
// where an anchor is in these rows: null when its lines aren't shown, stale when their text changed
function chgResolve(rows, A) {
  const a = rowAt(rows, A.first), b = rowAt(rows, A.last);
  if (a < 0 || b < a) return null;
  return { a, b, stale: chgLines(rows, a, b, A.side).join('\n') !== A.lines.join('\n') };
}
const covers = (rows, R, side, ri, col) => R && !R.stale && ri >= R.a && ri <= R.b && onSide(rows[ri], side) && (!col || !side || side === col);
const chgCm = () => CH.comments[chgWt().id] || (CH.comments[chgWt().id] = []);
const scopeName = () => CH.scope === 'branch' ? "the branch's changes" : CH.scope === 'uncommitted' ? 'the uncommitted changes' : (() => { const ts = chgTurns(chgTo()), t = ts[ts.length - 1 - CH.turn]; return t ? `the changes of the turn “${t[0].user.slice(0, 60)}”` : 'a turn'; })();
// Room for side by side: the panel's width against two gutters and two columns of code. Maximised, the panel takes
// the panes' room too.
const chgSplitFits = () => { const el = $('chg'); return el.classList.contains('on') && el.clientWidth >= 2 * (8 + SPLIT_COLS) * 7.25; };
const chgSplitOn = () => CH.split && chgSplitFits();
// long lines wrap in side by side, and in a narrow panel unless turned off
const chgWrapOn = () => chgSplitOn() || (CH.wrap ?? $('chg').clientWidth < 600);
const chgShown = () => (chgFiles() || []).filter(f => CH.tests || !isTestFile(f.p)).sort((a, b) => a.p.localeCompare(b.p));
// a comment or draft whose lines the diff doesn't show right now, and why
function chgWhere(path, A) {
  const f = chgShown().find(x => x.p === path); if (!f) return 'not in this view';
  const R = chgResolve(chgRows(f), A); return !R ? 'not in this view' : R.stale ? 'outdated' : '';
}

function renderChg() {
  const el = $('chg');
  el.classList.toggle('on', CH.open);
  el.parentElement.classList.toggle('chmax', CH.open && CH.max);
  if (!CH.open) return;
  const w = chgWt();
  if (!CH.w) CH.w = 480;
  el.style.width = CH.max ? '' : Math.max(320, Math.min(CH.w, innerWidth - 700)) + 'px';
  el.classList.toggle('narrow', el.clientWidth < 400);
  const files = chgFiles(), s = chgTo(), ts = chgTurns(s), tests = files.filter(f => isTestFile(f.p)), shown = chgShown();
  if (!shown.some(f => f.p === CH.file)) CH.file = (shown[0] || {}).p || null;
  const tab = (k, t) => `<button class="tab ${CH.scope === k ? 'on' : ''}" data-chs="${k}">${t}</button>`;
  let h = `<div class="chgrip" id="chgrip" title="Drag to resize"></div><div class="chh"><span class="ttl">Changes</span>${tab('branch', 'Branch')}${tab('uncommitted', 'Uncommitted')}${tab('turn', 'Turn')}<span class="sp"></span>`
    + `<button class="ib" data-chact="max" title="${CH.max ? 'Back beside the chat' : 'Maximise over the chat'}">${mi(CH.max ? '<path d="M6.5 2v4.5H2M9.5 14V9.5H14M6.5 6.5 2 2M9.5 9.5 14 14"/>' : '<path d="M10 2h4v4M6 14H2v-4M14 2 9.5 6.5M2 14l4.5-4.5"/>', 13)}</button>`
    + `<button class="ib" data-chact="refresh" title="Refresh">${mi('<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5"/>', 14)}</button><button class="ib" data-chact="close" title="Close (⌘B)">${mi(MI.x, 13)}</button></div>`;
  if (CH.scope === 'turn') {
    const n = ts.length, k = n - CH.turn, t = ts[n - 1 - CH.turn];
    h += `<div class="chturn"><button class="stp" data-chact="older" ${k <= 1 ? 'disabled' : ''} title="Older turn">‹</button><span class="n">Turn ${n ? k : 0} of ${n}</span><button class="stp" data-chact="newer" ${CH.turn <= 0 ? 'disabled' : ''} title="Newer turn">›</button>${t ? `<span class="q">“${esc(t[0].user.split('\n')[0])}”</span>` : ''}</div>`;
  }
  const tot = shown.reduce((a, f) => { const [x, y] = chgStat(f); return [a[0] + x, a[1] + y]; }, [0, 0]);
  const fits = chgSplitFits(), wrap = chgWrapOn(), pl = n => n === 1 ? '' : 's';
  const count = shown.length < files.length ? `${shown.length} of ${files.length} files` : `${shown.length} file${pl(shown.length)}`;
  h += `<div class="chbar"><button class="sum" data-chact="tree" ${files.length ? '' : 'disabled'} title="${CH.tree ? 'Hide' : 'Show'} the file list"><span class="chv ${CH.tree ? '' : 'shut'}">${mi('<path d="M4 6l4 4 4-4"/>', 11)}</span>${count}${shown.length ? `<span class="dstat"><span class="a">+${tot[0]}</span><span class="d">−${tot[1]}</span></span>` : ''}</button>`
    + `<span class="seg"><button class="ctl ${CH.view === 'one' ? 'on' : ''}" data-chact="one" title="One file at a time">${mi(MI.file, 13)}</button><button class="ctl ${CH.view === 'all' ? 'on' : ''}" data-chact="all" title="All files in one scroll">${mi('<rect x="2.5" y="1.5" width="11" height="5" rx="1"/><rect x="2.5" y="9.5" width="11" height="5" rx="1"/>', 13)}</button></span>`
    + `<button class="ctl ${chgSplitOn() ? 'on' : ''}" data-chact="split" ${fits ? '' : 'disabled'} title="${fits ? (CH.split ? 'Show the diff stacked' : 'Show the diff side by side') : CH.max ? 'Side by side needs a wider window' : 'Side by side needs more room: maximise the panel'}">${mi('<rect x="1.5" y="2.5" width="13" height="11" rx="1.5"/><path d="M8 2.5v11"/>', 14)}</button>`
    + `<button class="ctl ${wrap ? 'on' : ''}" data-chact="wrap" ${chgSplitOn() ? 'disabled' : ''} title="${chgSplitOn() ? 'Side by side always wraps long lines' : wrap ? 'Scroll long lines' : 'Wrap long lines'}">${mi('<path d="M2 3.5h12M2 8h9.5a2.25 2.25 0 0 1 0 4.5H8M9.5 11l-1.5 1.5L9.5 14M2 12.5h3.5"/>', 14)}</button>`
    + `<button class="ctl ${CH.ws ? 'on' : ''}" data-chact="ws" title="${CH.ws ? 'Show whitespace changes' : 'Hide whitespace changes'}">${mi('<path d="M9.5 13.5V2.5M12 2.5v11M12.5 2.5H7a3 3 0 0 0 0 6h2.5"/>', 14)}</button>`
    + (tests.length ? `<button class="ctl wide ${CH.tests ? '' : 'on'}" data-chact="tests" title="${CH.tests ? `Hide ${tests.length} test file${pl(tests.length)}` : `Show ${tests.length} hidden test file${pl(tests.length)}`}">${mi('<path d="M6 1.5h4M6.5 1.5v4.2L2.8 12.4A1.4 1.4 0 0 0 4 14.5h8a1.4 1.4 0 0 0 1.2-2.1L9.5 5.7V1.5"/><path d="M4.5 10h7"/>', 14)}${CH.tests ? '' : `<span class="bd">${tests.length}</span>`}</button>` : '')
    + '</div>';
  if (!w) h += '<div class="chdiff"><div class="msg">No worktree.</div></div>';
  else if (noGit(w)) { el.innerHTML = `<div class="chgrip" id="chgrip" title="Drag to resize"></div><div class="chh"><span class="ttl">Changes</span><span class="sp"></span><button class="ib" data-chact="close" title="Close (⌃F d)">${mi(MI.x, 13)}</button></div>` + npChgEmpty(w); return; }
  else if (!files.length) h += `<div class="chdiff" id="chdiff"><div class="msg">${CH.scope === 'turn' && ts.length ? 'This turn changed no files.' : 'No changes.'}</div></div>`;
  else {
    if (CH.tree) h += `<div class="chtree" id="chtree">${chgTree(shown)}${CH.tests ? '' : `<div class="hid">${tests.length} test file${pl(tests.length)} hidden<button data-chact="tests">Show</button></div>`}</div>`;
    h += `<div class="chdiff ${wrap ? 'wrap' : ''}" id="chdiff">${!shown.length ? '<div class="msg">Every changed file here is a test file.</div>' : CH.view === 'all' ? shown.map(chgSec).join('') : chgSec(shown.find(f => f.p === CH.file))}</div>`;
  }
  h += w ? chgTray(s) : '';
  // the diff keeps its place across renders of the same file or list; another file opens at its top
  const key = CH.view + (CH.view === 'one' ? CH.file : ''), d0 = $('chdiff'), t0 = $('chtree');
  const keep = d0 && CH.key === key ? [d0.scrollTop, d0.scrollLeft] : [0, 0], keepT = t0 ? t0.scrollTop : 0;
  CH.key = key;
  el.innerHTML = h;
  if ($('chdiff')) [$('chdiff').scrollTop, $('chdiff').scrollLeft] = keep;
  if ($('chtree')) $('chtree').scrollTop = keepT;
  const ta = $('chta'); if (ta && CH.draft && CH.draft.fresh) { CH.draft.fresh = false; ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
}
// The comments, folded to one row by default: they're on their lines already. Open, it lists them with any the diff
// doesn't show right now; a draft whose lines are out of view is listed too, so it can't be lost.
function chgTray(s) {
  const cm = chgCm(), D = CH.draft, dw = D && chgWhere(D.path, D.A);
  if (!cm.length && !dw) return '';
  const pl = cm.length === 1 ? '' : 's', away = cm.filter(c => chgWhere(c.path, c.A)).length;
  const who = s ? (s.title.length > 34 ? s.title.slice(0, 33) + '…' : s.title) : '';
  let h = '<div class="chcm">';
  if (CH.tray || dw) h += `<div class="cms">${dw ? `<div class="cl drf"><span class="w" data-chgo="draft" title="Go to it">${esc(D.path.split('/').pop())}:${esc(D.A.range)}</span><span class="t">Unfinished comment${D.text ? ': ' + esc(D.text) : ''}</span><span class="tag">${dw}</span></div>` : ''}${CH.tray ? cm.map(c => { const wh = chgWhere(c.path, c.A); return `<div class="cl"><span class="w" data-chgo="${c.id}" title="${esc(c.path)}:${esc(c.A.range)}">${esc(c.path.split('/').pop())}:${esc(c.A.range)}</span><span class="t">${esc(c.text)}</span>${wh ? `<span class="tag">${wh}</span>` : ''}<button class="x" data-chdel="${c.id}" title="Remove">${mi(MI.x, 11)}</button></div>`; }).join('') : ''}</div>`;
  h += `<div class="bar">${cm.length ? `<button class="tog" data-chact="tray" title="${CH.tray ? 'Hide' : 'List'} the comments"><span class="chv">${mi(CH.tray ? '<path d="M4 6l4 4 4-4"/>' : '<path d="M4 10l4-4 4 4"/>', 11)}</span>${cm.length} comment${pl}${away && !CH.tray ? `<span class="aw">${away} out of view</span>` : ''}</button><span class="sp"></span><button class="btn pri send" data-chact="send" ${s ? '' : 'disabled'} title="${s ? `Send the comment${pl} to ${esc(s.title)} as one prompt${busy(s) ? ', queued until it finishes' : ''}` : 'No agent works in this worktree'}">Send to ${s ? esc(who) : 'agent'}</button>` : ''}</div></div>`;
  return h;
}
function chgTree(files) {
  let h = '', dir = null;
  const cm = chgCm();
  for (const f of files) {
    const i = f.p.lastIndexOf('/'), d = i < 0 ? '' : f.p.slice(0, i + 1), name = f.p.slice(i + 1);
    if (d !== dir) { dir = d; if (d) h += `<div class="tr dir" style="padding-left:12px">${esc(d)}</div>`; }
    const [a, x] = chgStat(f), n = cm.filter(c => c.path === f.p).length, wo = wsOnly(f);
    h += `<div class="tr ${f.p === CH.file ? 'on' : ''} ${wo ? 'wso' : ''}" data-chf="${esc(f.p)}" style="padding-left:${d ? 26 : 12}px" title="${esc(f.p)}"><span class="stl ${f.st}">${f.st}</span><span class="nm">${esc(name)}</span>${n ? `<span class="cc">${n}</span>` : ''}${wo ? '<span class="wsl">whitespace only</span>' : `<span class="dstat"><span class="a">+${a}</span><span class="d">−${x}</span></span>`}</div>`;
  }
  return h;
}
function chgSec(f) {
  if (!f) return '';
  const i = f.p.lastIndexOf('/'), [a, d] = chgStat(f), n = chgCm().filter(c => c.path === f.p).length, all = CH.view === 'all', closed = all && CH.closed[f.p];
  const head = `<div class="fh" ${all ? `data-chfold="${esc(f.p)}" title="Fold or unfold"` : ''}>${all ? `<span class="chv">${mi('<path d="M4 6l4 4 4-4"/>', 11)}</span>` : ''}<span class="stl ${f.st}" style="font:600 11px var(--mono);color:var(--${f.st === 'A' ? 'run' : f.st === 'D' ? 'fail' : 'wait'})">${f.st}</span><span class="pth"><bdi><span class="dir">${esc(f.p.slice(0, i + 1))}</span><span class="base">${esc(f.p.slice(i + 1))}</span></bdi></span>${n ? `<span class="cc">${n}</span>` : ''}<span class="dstat"><span class="a">+${a}</span><span class="d">−${d}</span></span></div>`;
  const body = wsOnly(f) ? `<div class="fnote">Only whitespace changed.<button data-chact="ws">Show whitespace</button></div>` : chgSplitOn() ? chgSbs(f) : chgUni(f);
  return `<div class="fsec ${closed ? 'closed' : ''}" data-sec="${esc(f.p)}">${head}<div class="fbd">${body}</div></div>`;
}
// a file's rows with what each carries: the comments on it, the draft or the lines being picked
function chgCtx(f) {
  const rows = chgRows(f), D = CH.draft, P = CH.pick;
  const cms = chgCm().filter(c => c.path === f.p && c.id !== (D && D.edit)).map(c => ({ c, R: chgResolve(rows, c.A) })).filter(x => x.R && !x.R.stale);
  const dR = D && D.path === f.p ? chgResolve(rows, D.A) : null;
  return { f, rows, lang: f.p.split('.').pop(), cms, D: dR && !dR.stale ? D : null, dR, P: P && P.path === f.p ? P : null };
}
function chgUnder(x, ri) {
  let h = '';
  const right = A => chgSplitOn() && A.side === 'new' ? ' right' : '';
  for (const { c, R } of x.cms) if (R.b === ri) h += `<div class="cbub${right(c.A)}"><div class="at">${esc(c.path)}:${esc(c.A.range)}<button class="x" data-chdel="${c.id}" title="Remove">${mi(MI.x, 11)}</button></div><div class="bd" data-chedit="${c.id}" title="Edit">${esc(c.text)}</div></div>`;
  const D = x.D;
  if (D && x.dR.b === ri) h += `<div class="cbub draft${right(D.A)}"><div class="at">${esc(D.path)}:${esc(D.A.range)}</div><textarea id="chta" placeholder="Comment on ${D.A.lines.length === 1 ? 'this line' : 'these lines'}">${esc(D.text || '')}</textarea><div class="ft"><span>↵ ${D.edit ? 'save' : 'add'} · ⇧↵ new line · esc ${D.edit ? 'cancel' : 'drop'}</span><span class="sp"></span><button class="btn quiet" data-chact="dcancel">Cancel</button><button class="btn pri" data-chact="dadd">${D.edit ? 'Save' : 'Add comment'}</button></div></div>`;
  return h;
}
function chgRow(x, ri, col) {
  const r = x.rows[ri];
  if (r.k === 'gap') return `<div class="crw gap"><span class="g"><span class="ln">⋯</span><span class="sg"></span></span><span class="tx"></span></div>`;
  const num = col === 'old' ? r.o : col === 'new' ? r.n : r.k === 'del' ? r.o : r.n;
  const P = x.P, picked = P ? ri >= Math.min(P.anc, P.b) && ri <= Math.max(P.anc, P.b) && (!P.col || !col || P.col === col) : x.D && covers(x.rows, x.dR, x.D.A.side, ri, col);
  const marked = x.cms.some(({ c, R }) => covers(x.rows, R, c.A.side, ri, col));
  return `<div class="crw ${r.k === 'ctx' ? '' : r.k} ${picked ? 'rs' : ''} ${marked ? 'cm' : ''}" data-cf="${esc(x.f.p)}" data-cr="${ri}" ${col ? `data-col="${col}"` : ''}><span class="g"><span class="ln">${num ?? ''}</span><span class="sg">${r.k === 'add' ? '+' : r.k === 'del' ? '−' : ''}</span></span><span class="tx">${hilite(r.t, x.lang) || ' '}</span></div>`;
}
function chgUni(f) {
  const x = chgCtx(f);
  return x.rows.map((r, ri) => chgRow(x, ri) + chgUnder(x, ri)).join('');
}
// Side by side pairs each run of removed lines with the added run after it; context sits on both sides. A comment
// opens right under the pair of rows its last line is in, under the column it was picked in.
function chgSbs(f) {
  const x = chgCtx(f), rows = x.rows, L = [], R = [], pad = '<div class="crw pad"><span class="g"><span class="ln"></span><span class="sg"></span></span><span class="tx"> </span></div>';
  let i = 0, out = '';
  // each pair is a grid row, so a line that wraps on one side keeps the other side's line level with it
  const flush = () => { if (L.length) out += `<div class="sbs">${L.map((l, k) => l + R[k]).join('')}</div>`; L.length = R.length = 0; };
  const under = idx => { const u = idx.sort((a, b) => a - b).map(k => chgUnder(x, k)).join(''); if (u) { flush(); out += u; } };
  while (i < rows.length) {
    if (rows[i].k === 'del' || rows[i].k === 'add') {
      const ds = [], as = [];
      while (i < rows.length && rows[i].k === 'del') ds.push(i++);
      while (i < rows.length && rows[i].k === 'add') as.push(i++);
      for (let k = 0; k < Math.max(ds.length, as.length); k++) {
        L.push(ds[k] !== undefined ? chgRow(x, ds[k], 'old') : pad); R.push(as[k] !== undefined ? chgRow(x, as[k], 'new') : pad);
        under([ds[k], as[k]].filter(v => v !== undefined));
      }
      continue;
    }
    L.push(chgRow(x, i, 'old')); R.push(chgRow(x, i, 'new'));
    under([i]); i++;
  }
  flush();
  return out;
}
function chgFile(p) { return (chgFiles() || []).find(f => f.p === p); }
// Picking lines: press on a line's number and drag, or shift-press another line to extend the comment being written.
// In side by side the pick stays in the column it started in. The range stays in the hunk it started in, since lines
// past a gap aren't next to it. Letting go opens the comment under the last line.
function chgPickTo(ri) {
  const P = CH.pick, rows = chgRows(chgFile(P.path)), h = rows[P.anc].h;
  let b = Math.max(0, Math.min(rows.length - 1, ri));
  while (b > P.anc && (rows[b].k === 'gap' || rows[b].h !== h)) b--;
  while (b < P.anc && (rows[b].k === 'gap' || rows[b].h !== h)) b++;
  if (b === P.b) return;
  P.b = b;
  const lo = Math.min(P.anc, P.b), hi = Math.max(P.anc, P.b);
  document.querySelectorAll('#chdiff .crw[data-cr]').forEach(el => el.classList.toggle('rs', el.dataset.cf === P.path && +el.dataset.cr >= lo && +el.dataset.cr <= hi && (!P.col || el.dataset.col === P.col)));
}
function chgOpenDraft(keep) {
  const P = CH.pick, rows = chgRows(chgFile(P.path)), D = keep && CH.draft;
  CH.draft = { path: P.path, A: chgAnchor(rows, Math.min(P.anc, P.b), Math.max(P.anc, P.b), P.col), press: [rows[P.anc].o, rows[P.anc].n], text: D ? D.text : '', edit: D ? D.edit : null, fresh: true };
  CH.pick = null; renderChg();
}
const hasText = D => D && (D.text || '').trim();
// A draft with text in it stays until it's added or dropped: another pick brings it back into view instead.
function chgNudge() {
  const ta = $('chta');
  if (!ta) { chgGo(CH.draft.path, CH.draft.A); return; }
  const b = ta.closest('.cbub'); b.scrollIntoView({ block: 'nearest' }); ta.focus();
  b.classList.remove('nudge'); void b.offsetWidth; b.classList.add('nudge');
}
function chgAddDraft() {
  const D = CH.draft, ta = $('chta'), text = (ta ? ta.value : D.text || '').trim(); if (!text) return;
  if (D.edit) { const c = chgCm().find(c => c.id === D.edit); if (c) c.text = text; }
  else chgCm().push({ id: 'c' + Date.now().toString(36) + Math.random().toString(36).slice(2, 5), path: D.path, A: D.A, text, origin: scopeName() });
  CH.draft = null; renderChg();
}
function chgDropDraft() { CH.draft = null; renderChg(); }
// Bring a comment's lines into view: its file in a scope that has it, unfolded, tests and whitespace shown if that's
// what hides them.
function chgGo(path, A) {
  if (!chgFile(path)) { CH.scope = 'branch'; CH.turn = 0; }
  if (!CH.tests && isTestFile(path)) { CH.tests = true; chgSave(); }
  const f = chgFile(path); if (!f) return;
  if (!chgResolve(chgRows(f), A) && CH.ws) { CH.ws = false; chgSave(); toast('Showing whitespace changes', 'The comment is on a change that only touches whitespace.'); }
  CH.file = path; CH.closed[path] = false; CH.hold = true;
  renderChg();
  const R = chgResolve(chgRows(f), A), d = $('chdiff'); if (!R || !d) return;
  const el = d.querySelector(`.crw[data-cf="${CSS.escape(path)}"][data-cr="${R.a}"]`); if (el) d.scrollTop = el.offsetTop - 70;
}
// the prompt: the scope named once, then per comment where it is, the lines it is on quoted, and what it says
function chgPrompt(cm) {
  const one = cm.every(c => c.origin === cm[0].origin);
  return `Review comments on ${one ? cm[0].origin : 'your changes'}:\n` + cm.map(c => `\n${c.path}:${c.A.range}${one ? '' : `, in ${c.origin}`}\n${c.A.ex.map(l => '> ' + l).join('\n')}\n${c.text}`).join('\n');
}
// Sending hands the panel back to the chat when it was maximised, to watch the agent take the comments up.
function chgSend() {
  const s = chgTo(), cm = chgCm(); if (!s || !cm.length) return;
  const um = { user: chgPrompt(cm) };
  if (busy(s) || s.state === 'approval') s.queue.push(um); else { s.msgs.push(um); reply(s, "I'll go through the review comments in order and come back when each is addressed.", genericSteps()); }
  CH.comments[chgWt().id] = []; CH.tray = false;
  toast(`Sent ${cm.length} comment${cm.length === 1 ? '' : 's'}`, `to ${s.title}`);
  if (CH.max) chgMax(false); else renderChg();
  if (current() === s) renderMain(); renderList();
}
function chgToggle(on) { CH.open = on === undefined ? !CH.open : on; if (!CH.open) CH.max = false; CH.at = null; chgFollow(); renderChg(); syncPanes(); renderMap(); }
function chgMax(on) { CH.max = on === undefined ? !CH.max : on; if (CH.max) CH.open = true; renderChg(); syncPanes(); renderMap(); }

$('chg').addEventListener('mousedown', e => {
  if (e.target.id === 'chgrip') {
    e.preventDefault(); const x0 = e.clientX, w0 = $('chg').offsetWidth; $('chg').classList.add('drag');
    const mv = ev => { CH.w = Math.max(320, Math.min(innerWidth - 700, w0 + x0 - ev.clientX)); $('chg').style.width = CH.w + 'px'; syncPanes(); };
    const up = () => { removeEventListener('mousemove', mv); removeEventListener('mouseup', up); $('chg').classList.remove('drag'); chgSave(); renderChg(); renderMap(); };
    addEventListener('mousemove', mv); addEventListener('mouseup', up); return;
  }
  const g = e.target.closest('.crw[data-cr] .g'); if (!g || e.button !== 0) return;
  e.preventDefault();
  const row = g.parentElement, p = row.dataset.cf, ri = +row.dataset.cr, col = row.dataset.col || null, D = CH.draft;
  if (e.shiftKey && D && D.path === p) {
    const anc = rowAt(chgRows(chgFile(p)), D.press);
    if (anc >= 0) { CH.pick = { path: p, col: D.A.side && col, anc, b: anc }; chgPickTo(ri); return chgOpenDraft(true); }
  }
  if (hasText(D)) return chgNudge();
  CH.pick = { path: p, col, anc: ri, b: ri }; CH.draft = null;
  renderChg();
  const mv = ev => { const el = document.elementFromPoint(ev.clientX, ev.clientY)?.closest('.crw[data-cr]'); if (el && el.dataset.cf === p) chgPickTo(+el.dataset.cr); };
  const up = () => { removeEventListener('mousemove', mv); removeEventListener('mouseup', up); if (CH.pick) chgOpenDraft(false); };
  addEventListener('mousemove', mv); addEventListener('mouseup', up);
});
$('chg').addEventListener('click', e => {
  const t = e.target.closest('[data-chs],[data-chact],[data-chf],[data-chfold],[data-chdel],[data-chgo],[data-chedit]'); if (!t) return;
  const d = t.dataset;
  if (d.chs) { CH.scope = d.chs; CH.turn = 0; return renderChg(); }
  if (d.chf) {
    CH.file = d.chf;
    if (CH.view === 'all') { CH.closed[d.chf] = false; CH.hold = true; renderChg(); const sec = [...$('chdiff').querySelectorAll('.fsec')].find(x => x.dataset.sec === d.chf); if (sec) $('chdiff').scrollTop = sec.offsetTop; return; }
    return renderChg();
  }
  if (d.chfold) { CH.closed[d.chfold] = !CH.closed[d.chfold]; return renderChg(); }
  if (d.chdel) { CH.comments[chgWt().id] = chgCm().filter(c => c.id !== d.chdel); return renderChg(); }
  if (d.chedit) {
    if (hasText(CH.draft)) return chgNudge();
    const c = chgCm().find(c => c.id === d.chedit); CH.draft = { path: c.path, A: c.A, press: c.A.first, text: c.text, edit: c.id, fresh: true }; return renderChg();
  }
  if (d.chgo) { const c = d.chgo === 'draft' ? CH.draft : chgCm().find(c => c.id === d.chgo); return c && chgGo(c.path, c.A); }
  const a = d.chact;
  if (a === 'close') return chgToggle(false);
  if (a === 'max') return chgMax();
  if (a === 'refresh') return renderChg();
  if (a === 'older') { CH.turn++; return renderChg(); }
  if (a === 'newer') { CH.turn = Math.max(0, CH.turn - 1); return renderChg(); }
  if (a === 'tree') { CH.tree = !CH.tree; chgSave(); return renderChg(); }
  if (a === 'tray') { CH.tray = !CH.tray; return renderChg(); }
  if (a === 'one' || a === 'all') { CH.view = a; chgSave(); renderChg(); if (a === 'all' && CH.file) { CH.hold = true; const sec = [...$('chdiff').querySelectorAll('.fsec')].find(x => x.dataset.sec === CH.file); if (sec) $('chdiff').scrollTop = sec.offsetTop; } return; }
  if (a === 'split') { CH.split = !CH.split; chgSave(); return renderChg(); }
  if (a === 'wrap') { CH.wrap = !chgWrapOn(); chgSave(); return renderChg(); }
  if (a === 'ws') { CH.ws = !CH.ws; chgSave(); return renderChg(); }
  if (a === 'tests') { CH.tests = !CH.tests; chgSave(); return renderChg(); }
  if (a === 'dcancel') return chgDropDraft();
  if (a === 'dadd') return chgAddDraft();
  if (a === 'send') return chgSend();
});
$('chg').addEventListener('input', e => { if (e.target.id === 'chta' && CH.draft) CH.draft.text = e.target.value; });
$('chg').addEventListener('keydown', e => {
  if (e.target.id !== 'chta' || e.metaKey || e.ctrlKey && e.shiftKey) return;
  e.stopPropagation();
  if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); chgAddDraft(); }
  else if (e.key === 'Escape') { e.preventDefault(); chgDropDraft(); }
});
// In the all-files scroll the tree marks the file whose header is at the top. After a jump the file jumped to stays
// marked until the reader scrolls, since a short last file can't reach the top.
function chgSpy() {
  const d = $('chdiff'); if (!d || CH.view !== 'all' || CH.hold) return;
  let cur = null; for (const s of d.querySelectorAll('.fsec')) { if (s.offsetTop <= d.scrollTop + 2) cur = s.dataset.sec; else break; }
  cur = cur || (d.querySelector('.fsec') || {}).dataset?.sec;
  if (cur && cur !== CH.file) CH.file = cur;
  document.querySelectorAll('#chtree .tr[data-chf]').forEach(r => r.classList.toggle('on', r.dataset.chf === CH.file));
  const on = document.querySelector('#chtree .tr.on'); if (on) { const t = $('chtree'); if (on.offsetTop < t.scrollTop || on.offsetTop > t.scrollTop + t.clientHeight - 22) t.scrollTop = on.offsetTop - 40; }
}
$('chg').addEventListener('scroll', e => { if (e.target.id === 'chdiff') chgSpy(); }, true);
$('chg').addEventListener('wheel', e => { if (e.target.closest('#chdiff')) CH.hold = false; }, { capture: true, passive: true });
addEventListener('resize', () => { if (CH.open) renderChg(); });
// a worktree card's +/− opens its changes; the card's own click goes to the worktree first
document.addEventListener('click', e => { if (e.target.closest('.wth .dstat')) setTimeout(() => chgToggle(true)); }, true);
// ?changes opens the panel on the worktree with sample patches
if (new URLSearchParams(location.search).has('changes')) addEventListener('load', () => { S.sel[S.profile] = '7f3a9c21'; render(); chgToggle(true); });
