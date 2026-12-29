// ---------- changes panel ----------
// Branch timeline rail, collapsible file tree, unified/side-by-side diff on --well, inline GitHub PR review threads,
// file viewer (3-way Markdown Rendered|Source|Diff, image zoom, floating Find & Go-to-line), and redesigned comment tray.
const CH_IC = {
  comment: '<path d="M2.5 3.5h11a1 1 0 0 1 1 1v6.2a1 1 0 0 1-1 1H6.6L3.6 14v-2.3H2.5a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"/>',
  max: '<path d="M10 2h4v4M6 14H2v-4M14 2 9.5 6.5M2 14l4.5-4.5"/>',
  restore: '<path d="M6.5 2v4.5H2M9.5 14V9.5H14M6.5 6.5 2 2M9.5 9.5 14 14"/>',
  refresh: '<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5"/>',
  down: '<path d="M4 6l4 4 4-4"/>',
  up: '<path d="M4 10l4-4 4 4"/>',
  left: '<path d="M10 3.5 5.5 8 10 12.5"/>',
  right: '<path d="M6 3.5 10.5 8 6 12.5"/>',
  copy: '<rect x="5" y="5" width="8" height="8" rx="1.5"/><path d="M3 10V3.5A1.5 1.5 0 0 1 4.5 2H11"/>',
  discard: '<path d="M3.5 6.5H10a3.2 3.2 0 1 1 0 6.4H6M6 4 3.5 6.5 6 9"/>',
};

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
 }`, wsDrop: [2], ctxGap: [
      '    // fast path: zero-weight lines still keep their slots',
      '    if total.0 == 0 { return vec![Cents(0); weights.len()]; }',
    ] },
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

// Branch commits (newest first) for the timeline rail
const CHG_COMMITS = {
  'b-round': [
    {
      sha: 'a41c9e2', subject: 'Use largest-remainder allocation in allocate()', author: 'raine', age: '14m', turn: 2,
      files: ['crates/billing/src/invoice/allocate.rs', 'crates/billing/src/invoice/mod.rs', 'crates/billing/src/money.rs', 'CHANGELOG.md'],
    },
    {
      sha: '7f3a9c2', subject: 'Add failing 3-way split regression test', author: 'raine', age: '42m', turn: 1,
      files: ['crates/billing/tests/invoice_split.rs'],
    },
    {
      sha: '3e8b104', subject: 'Document rounding invariant in CHANGELOG', author: 'raine', age: '1h', turn: 0,
      files: ['CHANGELOG.md'],
    },
  ],
};

// Inline GitHub PR review threads (human + bot, with replies, new badge, include/exclude checkbox)
const CHG_PR_THREADS = {
  'b-round': [
    {
      id: 'prt-1',
      path: 'crates/billing/src/invoice/allocate.rs',
      line: 16,
      range: '16',
      checked: true,
      isNew: true,
      comments: [
        {
          author: 'maya', bot: false, age: '12m ago',
          body: 'Watch out for negative totals (`total.0 < 0`) — casting `total.0 as u64` wraps on credit memos. Should we work in `i128` and preserve the sign?',
        },
        {
          author: 'raine', mine: true, bot: false, age: '6m ago',
          body: 'Good catch — credit memos call `allocate` with negative cents. I will switch the intermediate math to `i128` and add a negative-total test.',
        },
      ],
    },
    {
      id: 'prt-2',
      path: 'crates/billing/src/money.rs',
      line: 27,
      range: '27',
      checked: true,
      isNew: false,
      comments: [
        {
          author: 'codecov', bot: true, age: '18m ago',
          body: 'New method `Cents::display` has 0% branch coverage on the negative sign path. Consider adding a unit test for `Cents(-105).display()`.',
        },
      ],
    },
  ],
};

const CHG_SCOPE = {
  'b-round': {
    uncommitted: ['crates/billing/src/invoice/allocate.rs', 'crates/billing/tests/allocate_prop.rs', 'crates/billing/tests/snapshots/invoice__three_way.snap'],
    turns: [[], ['crates/billing/tests/invoice_split.rs'], ['crates/billing/src/invoice/allocate.rs', 'crates/billing/src/invoice/mod.rs', 'crates/billing/src/money.rs', 'crates/billing/tests/allocate_prop.rs', 'crates/billing/tests/snapshots/invoice__three_way.snap', 'CHANGELOG.md']],
  },
};

const TEST_DIR = /(^|\/)(tests?|__tests__|specs?|e2e|fixtures?|testdata|__snapshots__|snapshots|__mocks__|mocks?)\//;
const TEST_NAME = /(\.(test|spec|e2e)\.[^.\/]+$|_(tests?|spec)\.[^.\/]+$|(^|\/)test_[^\/]+\.py$|(^|\/)conftest\.py$|\.snap$)/i;
const isTestFile = p => TEST_DIR.test(p) || TEST_NAME.test(p);
const SPLIT_COLS = 56;
const CHG_DEFAULT_WIDTH_PCT = 45;

const savedChg = (() => { try { return JSON.parse(localStorage.getItem('proto-chg') || '{}'); } catch { return {}; } })();
delete savedChg.tree;

const CH = Object.assign({
  open: false, max: false,
  // Scope: 'branch' | 'uncommitted' | 'turn' | 'commit' | 'range'
  scope: 'branch', turn: 0, commitSha: null, commitRange: null, // [fromIdx, toIdx]
  byTurn: false, timelineOpen: true, tlShare: 0, widthPct: CHG_DEFAULT_WIDTH_PCT,
  pushing: false, aheadCount: 2, conflict: false, headerMoreOpen: false, baseMoreOpen: false,
  file: null, view: 'one',
  ws: false, tests: true, split: false, wrap: null, tree: true, treeShare: 0,
  closedDirs: {}, expandedGaps: {},
  tray: false, closed: {}, pick: null, draft: null, comments: {}, hold: false,
  recipientId: null, recipMenuOpen: false, lastCheckId: null,
  // File Viewer & navigation stack
  places: [], placeI: -1, viewer: null, mdMode: 'rendered', fileMode: 'file', moreOpen: false, picZoom: false,
  // Floating Find & Go-to-line
  findOpen: false, findQ: '', findI: 0, findCount: 0, findErr: '',
  sendStatus: '',
}, savedChg);

const chgSave = () => localStorage.setItem('proto-chg', JSON.stringify({
  view: CH.view, ws: CH.ws, tests: CH.tests, split: CH.split, wrap: CH.wrap, treeShare: CH.treeShare, tlShare: CH.tlShare,
}));

let chgSendStatusT = null;
const chgWt = () => curWt();

function chgLiveAgents() {
  const w = chgWt(); if (!w) return [];
  return SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft).sort((a, b) => a.ago - b.ago);
}
function chgTo() {
  const w = chgWt(); if (!w) return null;
  const agents = chgLiveAgents();
  if (CH.recipientId) {
    const picked = agents.find(s => s.id === CH.recipientId);
    if (picked) return picked;
  }
  const c = current();
  if (c && wtOf(c) === w && !c.draft) return c;
  return agents[0] || null;
}
const chgTurns = s => s ? s.msgs.map((m, i) => [m, i]).filter(([m]) => m.user !== undefined && !m.steer && !m.held) : [];

function chgCommits(w = chgWt()) {
  if (!w) return [];
  if (CHG_COMMITS[w.id]) return CHG_COMMITS[w.id];
  if (Array.isArray(w.commits) && w.commits.length) {
    return w.commits.map((c, i) => ({
      sha: c.sha, subject: c.subject, author: 'raine', age: c.age || '1d', turn: Math.max(0, w.commits.length - 1 - i), files: null,
    }));
  }
  return [];
}
function chgPrThreads(w = chgWt()) {
  if (!w) return [];
  return CHG_PR_THREADS[w.id] || [];
}
function chgAll(w) {
  if (CHG_FILES[w.id]) return CHG_FILES[w.id];
  if (!w.diff || !(w.diff[0] || w.diff[1])) {
    if (chgCommits(w).length) {
      return [{ p: 'src/lib.rs', st: 'M', patch: `@@ -12,4 +12,7 @@\n pub fn handle(req: Request) -> Response {\n     let started = Instant::now();\n+    tracing::info!(path = %req.path(), "handling request");\n+    let res = dispatch(req);\n+    tracing::debug!(ms = started.elapsed().as_millis(), "done");\n     res\n }` }];
    }
    return [];
  }
  return [{ p: 'src/lib.rs', st: 'M', patch: `@@ -40,4 +40,${4 + Math.min(w.diff[0], 4)} @@\n pub fn run(cfg: &Config) -> Result<()> {\n     let conn = connect(&cfg.url)?;\n${['+    let retries = cfg.retries.unwrap_or(3);', '+    conn.set_timeout(cfg.timeout)?;', '+    tracing::debug!(retries, "connected");', '+'].slice(0, Math.min(w.diff[0], 4)).join('\n')}\n     serve(conn)\n }` }];
}

function chgFiles() {
  const w = chgWt(); if (!w) return [];
  const all = chgAll(w), sc = CHG_SCOPE[w.id];
  if (CH.scope === 'branch') return all;
  if (CH.scope === 'uncommitted') return sc ? all.filter(f => sc.uncommitted.includes(f.p)) : all;
  if (CH.scope === 'commit') {
    const cm = chgCommits(w).find(c => c.sha === CH.commitSha);
    if (!cm) return all;
    return cm.files ? all.filter(f => cm.files.includes(f.p)) : all;
  }
  if (CH.scope === 'range' && Array.isArray(CH.commitRange)) {
    const cms = chgCommits(w);
    const lo = Math.min(CH.commitRange[0], CH.commitRange[1]), hi = Math.max(CH.commitRange[0], CH.commitRange[1]);
    const set = new Set();
    for (let i = lo; i <= hi; i++) (cms[i]?.files || []).forEach(p => set.add(p));
    return set.size ? all.filter(f => set.has(f.p)) : all;
  }
  const ts = chgTurns(chgTo()), k = ts.length - 1 - CH.turn;
  if (k < 0) return [];
  return sc && sc.turns[k] ? all.filter(f => sc.turns[k].includes(f.p)) : k === ts.length - 1 ? all : [];
}

function chgRows(f) {
  const rows = []; let o = 1, n = 1, h = -1;
  for (const l of f.patch.split('\n')) {
    const m = l.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)/);
    if (m) {
      o = +m[1]; n = +m[2]; h++;
      if (!(CH.ws && (f.wsDrop || []).includes(h)) && rows.length) {
        const gKey = f.p + ':' + h;
        if (CH.expandedGaps[gKey]) {
          const extras = f.ctxGap || ['    // expanded unchanged context line'];
          extras.forEach((line, idx) => rows.push({ k: 'ctx', h, o: Math.max(1, o - extras.length + idx), n: Math.max(1, n - extras.length + idx), t: line }));
        } else {
          rows.push({ k: 'gap', h, gKey });
        }
      }
      continue;
    }
    if (CH.ws && (f.wsDrop || []).includes(h)) { if (l[0] !== '+') o++; if (l[0] !== '-') n++; continue; }
    const k = l[0] === '+' ? 'add' : l[0] === '-' ? 'del' : 'ctx';
    rows.push({ k, h, o: k === 'add' ? null : o, n: k === 'del' ? null : n, t: l.slice(1) });
    if (k !== 'add') o++; if (k !== 'del') n++;
  }
  if (rows.length && rows[0].k === 'gap') rows.shift();
  return rows;
}
const chgStat = f => { const rs = chgRows(f); return [rs.filter(r => r.k === 'add').length, rs.filter(r => r.k === 'del').length]; };
const wsOnly = f => CH.ws && /^[+-]/m.test(f.patch.replace(/^@@.*$/gm, '')) && chgRows(f).every(r => r.k === 'gap' || r.k === 'ctx');

const onSide = (r, side) => r.k !== 'gap' && (!side || (side === 'old' ? r.o !== null : r.n !== null));
const chgLines = (rows, a, b, side) => rows.slice(a, b + 1).filter(r => onSide(r, side)).map(r => r.t);
function chgAnchor(rows, a, b, side) {
  const idx = []; for (let i = a; i <= b; i++) if (onSide(rows[i], side)) idx.push(i);
  const fi = idx[0], li = idx[idx.length - 1], rs = idx.map(i => rows[i]);
  const nn = rs.filter(r => r.n !== null).map(r => r.n), on = rs.filter(r => r.o !== null).map(r => r.o);
  const old = side === 'old' || !nn.length, nums = old ? on : nn, lo = nums[0], hi = nums[nums.length - 1];
  const gone = rs.filter(r => r.k === 'del').length;
  const note = !old ? (gone ? ` (+${gone} removed)` : '') : rs.every(r => r.k === 'del') ? ' (removed)' : ' (old file)';
  const ex = rs.map(r => `${r.k === 'add' ? '+' : r.k === 'del' ? '-' : ' '}${r.t}`);
  return { side, first: [rows[fi].o, rows[fi].n], last: [rows[li].o, rows[li].n], lines: chgLines(rows, fi, li, side), range: `${lo}${hi !== lo ? '-' + hi : ''}${note}`, ex: ex.length > 8 ? [...ex.slice(0, 7), '…'] : ex };
}
const rowAt = (rows, id) => rows.findIndex(r => r.k !== 'gap' && r.o === id[0] && r.n === id[1]);
function chgResolve(rows, A) {
  const a = rowAt(rows, A.first), b = rowAt(rows, A.last);
  if (a < 0 || b < a) return null;
  return { a, b, stale: chgLines(rows, a, b, A.side).join('\n') !== A.lines.join('\n') };
}
const covers = (rows, R, side, ri, col) => R && !R.stale && ri >= R.a && ri <= R.b && onSide(rows[ri], side) && (!col || !side || side === col);
const chgCm = () => { const w = chgWt(); return w ? (CH.comments[w.id] || (CH.comments[w.id] = [])) : []; };

function scopeTitle() {
  const w = chgWt(), base = w?.base || 'main';
  if (CH.scope === 'branch') return `Everything since ${base}`;
  if (CH.scope === 'uncommitted') return 'Uncommitted';
  if (CH.scope === 'commit') {
    const cm = chgCommits(w).find(c => c.sha === CH.commitSha);
    return cm ? `${cm.sha} · ${cm.subject}` : (CH.commitSha || 'Commit');
  }
  if (CH.scope === 'range' && Array.isArray(CH.commitRange)) {
    const n = Math.abs(CH.commitRange[1] - CH.commitRange[0]) + 1;
    return `${n} commits selected`;
  }
  const ts = chgTurns(chgTo()), k = ts.length - CH.turn;
  return CH.turn === 0 ? 'Last turn' : `Turn ${Math.max(1, k)} of ${ts.length}`;
}
const scopeName = () => {
  if (CH.scope === 'branch') return "the branch's changes";
  if (CH.scope === 'uncommitted') return 'the uncommitted changes';
  if (CH.scope === 'commit') return `commit ${CH.commitSha}`;
  if (CH.scope === 'range') return 'the selected commits';
  const ts = chgTurns(chgTo()), t = ts[ts.length - 1 - CH.turn];
  return t ? `the changes of the turn “${t[0].user.slice(0, 60)}”` : 'a turn';
};
const chgSplitFits = () => { const el = $('chg'); const w = CH.max ? el.clientWidth - 384 : el.clientWidth; return el.classList.contains('on') && w >= 2 * (8 + SPLIT_COLS) * 6.8; };
const chgSplitOn = () => CH.split && chgSplitFits();
const chgWrapOn = () => chgSplitOn() || (CH.wrap ?? $('chg').clientWidth < 600);
const chgShown = () => (chgFiles() || []).filter(f => CH.tests || !isTestFile(f.p)).sort((a, b) => a.p.localeCompare(b.p));
function chgWhere(path, A) {
  const f = chgShown().find(x => x.p === path); if (!f) return 'not in this view';
  const R = chgResolve(chgRows(f), A); return !R ? 'not in this view' : R.stale ? 'outdated' : '';
}
function fileCommentCount(path) {
  const own = chgCm().filter(c => c.path === path && c.checked !== false).length;
  const pr = chgPrThreads().filter(t => t.path === path && t.checked).length;
  return own + pr;
}

// ---------- exported hooks ----------
function maximiseChanges(on) { chgMax(on); }
function openChangesScope(scope) {
  if (!['branch', 'uncommitted', 'turn'].includes(scope)) return;
  CH.viewer = null;
  CH.moreOpen = false;
  CH.scope = scope;
  CH.turn = 0;
  chgToggle(true);
}
function openChangesForTurn(sid, turnIndex = 0) {
  if (sid && SESSIONS.some(s => s.id === sid) && S.sel[S.profile] !== sid) select(sid);
  CH.viewer = null;
  CH.scope = 'turn';
  const ts = chgTurns(chgTo());
  CH.turn = Math.max(0, Math.min(ts.length - 1, ts.length - 1 - turnIndex));
  chgToggle(true);
}
function openChangesForCommit(wid, sha) {
  const w = WORKTREES.find(x => x.id === wid);
  if (w && curWt()?.id !== wid) {
    const ag = SESSIONS.find(s => s.wt === wid && live(s));
    select(ag ? ag.id : 'wt:' + wid);
  }
  CH.viewer = null;
  CH.scope = 'commit';
  CH.commitSha = sha;
  CH.commitRange = null;
  chgToggle(true);
}
window.openChangesForTurn = openChangesForTurn;
window.openChangesForCommit = openChangesForCommit;
window.simulateRebaseConflict = (on = true) => { CH.conflict = !!on; if (CH.open) renderChg(); };

function chgResolveSample(path) {
  const sf = typeof SAMPLE_FILES !== 'undefined' ? SAMPLE_FILES[path] : null;
  const w = chgWt();
  const changed = w ? chgAll(w).find(f => f.p === path) : null;
  if (sf) return { ...sf, changed: !!(sf.changed || changed), patch: changed ? changed.patch : null, outside: /^(\/|~\/)/.test(path) };
  if (changed) {
    const lines = chgRows(changed).filter(r => r.k !== 'gap' && r.k !== 'del').map(r => r.t);
    return { kind: /\.md$/i.test(path) ? 'md' : 'code', changed: true, patch: changed.patch, content: lines.join('\n'), outside: /^(\/|~\/)/.test(path) };
  }
  const ext = (path.split('.').pop() || '').toLowerCase();
  if (/^(png|jpe?g|gif|webp|svg)$/.test(ext)) {
    return { kind: 'image', width: 960, height: 540, bytes: '42 KB', caption: path, changed: false, outside: /^(\/|~\/)/.test(path) };
  }
  if (ext === 'md') {
    return { kind: 'md', changed: false, outside: /^(\/|~\/)/.test(path), content: `# ${path.split('/').pop()}\n\nPreview of \`${path}\` in the Changes panel.\n\n- Supports Rendered, Source, and Diff view.\n- Press \`⌘F\` to find or \`⌃G\` to jump to a line.\n` };
  }
  const stem = path.split('/').pop().replace(/\..*$/, '');
  const synth = `// ${path}\n// Synthesized preview for prototype File Viewer\n\npub fn ${stem.replace(/\W+/g, '_') || 'preview'}() {\n    // Line 5: open from terminal or transcript link\n    let status = "ok";\n    let count = 3;\n    for i in 0..count {\n        println!("step {i}: {status}");\n    }\n}\n`;
  return { kind: 'code', changed: false, outside: /^(\/|~\/)/.test(path), content: synth };
}

function openFileInViewer(path, line = null, push = true) {
  if (!path) return;
  const clean = String(path).trim();
  const targetLine = line != null && Number.isFinite(+line) && +line > 0 ? Math.floor(+line) : null;
  if (push) {
    const prev = CH.places[CH.placeI];
    if (!prev || prev.path !== clean || prev.line !== targetLine) {
      CH.places = CH.places.slice(0, CH.placeI + 1);
      CH.places.push({ path: clean, line: targetLine });
      CH.placeI = CH.places.length - 1;
    }
  }
  if (typeof closeOtherBeside === 'function') closeOtherBeside('changes');
  CH.viewer = { path: clean, line: targetLine };
  CH.moreOpen = false;
  CH.picZoom = false;
  CH.findOpen = false;
  CH.findQ = '';
  const data = chgResolveSample(clean);
  if (data.kind === 'md') CH.mdMode = 'rendered';
  else CH.fileMode = 'file';
  CH.open = true;
  renderChg();
  syncPanes();
  renderMap();
  if (targetLine) requestAnimationFrame(() => chgScrollToLine(targetLine));
}
function chgNav(step) {
  const ni = CH.placeI + step;
  if (ni < 0 || ni >= CH.places.length) return;
  CH.placeI = ni;
  const pl = CH.places[ni];
  openFileInViewer(pl.path, pl.line, false);
}
function chgScrollToLine(line) {
  const d = $('chdiff'); if (!d || !line) return;
  const row = d.querySelector(`.crw[data-vline="${line}"]`) || d.querySelector(`.crw[data-nline="${line}"]`);
  if (row) {
    d.scrollTop = Math.max(0, row.offsetTop - d.clientHeight / 3);
    if (CH.viewer && CH.viewer.line !== line) {
      CH.viewer.line = line;
      d.querySelectorAll('.crw.target').forEach(x => x.classList.remove('target'));
      row.classList.add('target');
    }
  }
}
function chgGutterMarks(patch) {
  const marks = {};
  if (!patch) return marks;
  let o = 1, n = 1, sawDel = false;
  for (const l of patch.split('\n')) {
    const m = l.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)/);
    if (m) { o = +m[1]; n = +m[2]; sawDel = false; continue; }
    if (l[0] === '-') { sawDel = true; o++; }
    else if (l[0] === '+') { marks[n] = sawDel ? 'gv-mod' : 'gv-add'; n++; }
    else { if (sawDel && !marks[n]) marks[n] = 'gv-del'; sawDel = false; o++; n++; }
  }
  return marks;
}
function chgImageMarkup(path, data) {
  const zoom = CH.picZoom ? 100 : 62;
  const svgPreview = `<svg viewBox="0 0 640 360" width="${CH.picZoom ? data.width : 580}" height="${CH.picZoom ? data.height : 326}" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="${esc(data.caption || path)}">
    <rect width="640" height="360" fill="#f8fafc"/>
    <text x="32" y="42" font-family="-apple-system,sans-serif" font-size="18" font-weight="700" fill="#1e293b">${esc(data.caption || path)}</text>
    <text x="32" y="64" font-family="-apple-system,sans-serif" font-size="12" fill="#64748b">Last 14 days · stacked by product tier</text>
    <path d="M32 290 L110 250 L190 232 L270 198 L350 184 L430 156 L510 132 L608 112 L608 290 Z" fill="#6366f1" fill-opacity=".22"/>
    <path d="M32 290 L110 265 L190 254 L270 232 L350 222 L430 202 L510 188 L608 174 L608 290 Z" fill="#3b82f6" fill-opacity=".35"/>
    <path d="M32 290 L110 278 L190 272 L270 262 L350 256 L430 245 L510 238 L608 230 L608 290 Z" fill="#10b981" fill-opacity=".42"/>
    <polyline points="32,250 110,250 190,232 270,198 350,184 430,156 510,132 608,112" fill="none" stroke="#6366f1" stroke-width="2.5"/>
    <line x1="32" y1="290" x2="608" y2="290" stroke="#cbd5e1" stroke-width="1"/>
  </svg>`;
  return `<div class="ch-picture">
    <div class="ch-pic-meta"><span>${data.width}×${data.height} · ${esc(data.bytes || '—')} · ${zoom}%</span><span class="sp"></span><span>Click image to ${CH.picZoom ? 'fit' : 'zoom'}</span></div>
    <div class="ch-pic-stage ${CH.picZoom ? 'zoomed' : ''}" data-chact="picZoom">${svgPreview}</div>
  </div>`;
}
function chgFindBarHtml() {
  if (!CH.findOpen) return '';
  const isGoto = CH.findQ.startsWith(':');
  const label = CH.findErr ? CH.findErr : isGoto ? 'line' : CH.findCount ? `${CH.findI + 1}/${CH.findCount}` : CH.findQ ? '0/0' : '';
  return `<div id="chfind">
    ${mi(MI.search, 12)}
    <input id="chfindInp" value="${esc(CH.findQ)}" placeholder="Find, or :line" autocomplete="off" spellcheck="false">
    <span class="fc ${CH.findErr ? 'err' : ''}">${esc(label)}</span>
    <button type="button" data-chact="findPrev" title="Previous match (⇧⌘G)">${mi(CH_IC.up, 12)}</button>
    <button type="button" data-chact="findNext" title="Next match (⌘G)">${mi(CH_IC.down, 12)}</button>
    <button type="button" data-chact="findClose" title="Close (esc)">${mi(MI.x, 11)}</button>
  </div>`;
}
function chgClearFindMarks() {
  const d = $('chdiff'); if (!d) return;
  d.querySelectorAll('mark.ch-mark').forEach(mk => mk.replaceWith(document.createTextNode(mk.textContent)));
  d.normalize();
  const tk = d.parentElement?.querySelector('.ch-ticks');
  if (tk) tk.remove();
}
function chgApplyFind(step = 0) {
  chgClearFindMarks();
  CH.findErr = '';
  const d = $('chdiff'), fc = $('chfind')?.querySelector('.fc');
  if (!d) return;
  const q = CH.findQ;
  if (!q) { CH.findCount = 0; CH.findI = 0; if (fc) { fc.textContent = ''; fc.className = 'fc'; } return; }
  if (q.startsWith(':')) {
    const n = parseInt(q.slice(1).trim(), 10);
    if (!Number.isFinite(n) || n < 1) {
      CH.findErr = q.slice(1).trim() ? 'bad line' : 'line';
      if (fc) { fc.textContent = CH.findErr; fc.className = 'fc ' + (q.slice(1).trim() ? 'err' : ''); }
      return;
    }
    if (fc) { fc.textContent = ':' + n; fc.className = 'fc'; }
    if (step === 'go') chgScrollToLine(n);
    return;
  }
  const needle = q.toLowerCase();
  const walker = document.createTreeWalker(d, NodeFilter.SHOW_TEXT);
  const hits = [];
  let node;
  while ((node = walker.nextNode())) {
    if (!node.nodeValue || node.parentElement?.closest('#chfind,.g')) continue;
    const low = node.nodeValue.toLowerCase();
    let idx = low.indexOf(needle);
    if (idx < 0) continue;
    const parent = node.parentNode, frag = document.createDocumentFragment();
    let at = 0;
    while (idx >= 0) {
      if (idx > at) frag.append(node.nodeValue.slice(at, idx));
      const mk = document.createElement('mark');
      mk.className = 'ch-mark';
      mk.textContent = node.nodeValue.slice(idx, idx + q.length);
      frag.append(mk);
      hits.push(mk);
      at = idx + q.length;
      idx = low.indexOf(needle, at);
    }
    if (at < node.nodeValue.length) frag.append(node.nodeValue.slice(at));
    parent.replaceChild(frag, node);
  }
  CH.findCount = hits.length;
  if (!hits.length) { CH.findI = 0; if (fc) { fc.textContent = '0/0'; fc.className = 'fc err'; } return; }
  if (typeof step === 'number' && step !== 0) CH.findI = (CH.findI + step + hits.length) % hits.length;
  else CH.findI = Math.min(CH.findI, hits.length - 1);
  hits.forEach((mk, i) => mk.classList.toggle('cur', i === CH.findI));
  hits[CH.findI].scrollIntoView({ block: 'center', behavior: 'auto' });
  if (fc) { fc.textContent = `${CH.findI + 1}/${hits.length}`; fc.className = 'fc'; }
  const wrap = d.parentElement;
  if (wrap && d.scrollHeight > 0) {
    const tk = document.createElement('div'); tk.className = 'ch-ticks';
    hits.forEach((mk, i) => {
      const r = mk.getBoundingClientRect(), dr = d.getBoundingClientRect();
      const topPct = Math.max(0, Math.min(99, ((r.top - dr.top + d.scrollTop) / d.scrollHeight) * 100));
      const dot = document.createElement('div');
      dot.className = 'ch-tick' + (i === CH.findI ? ' cur' : '');
      dot.style.top = topPct + '%';
      tk.append(dot);
    });
    wrap.append(tk);
  }
}
function chgOpenFind(prefill = '') {
  CH.open = true; CH.findOpen = true;
  if (prefill !== null) CH.findQ = prefill;
  CH.findI = 0;
  renderChg();
  const inp = $('chfindInp');
  if (inp) { inp.focus(); inp.setSelectionRange(inp.value.length, inp.value.length); }
  if (CH.findQ && !CH.findQ.startsWith(':')) chgApplyFind(0);
}
function chgCloseFind() {
  CH.findOpen = false; CH.findQ = ''; CH.findCount = 0; CH.findI = 0; CH.findErr = '';
  chgClearFindMarks(); renderChg(); $('chg')?.focus();
}

// ---------- header, timeline rail, info card, diff controls ----------
function chgHeaderHtml(w) {
  const pr = w?.pr;
  const prMark = !pr ? '' : pr.checks === 'fail' ? '<span class="st-fail">✕</span>' : pr.checks === 'pending' ? '<span class="st-pend">●</span>' : '<span class="st-pass">✓</span>';
  const prPill = pr ? `<button type="button" class="ch-pill" data-chact="prOpen" title="${esc(pr.title || 'Pull request #' + pr.n)}">#${pr.n} ${prMark}</button>` : '';
  const pushPill = !w || w.main ? '' : CH.pushing
    ? `<button type="button" class="ch-pill push busy" disabled><span class="ch-pill-spin"></span>Pushing</button>`
    : CH.aheadCount > 0
      ? `<button type="button" class="ch-pill push" data-chact="push" title="Push ${CH.aheadCount} commit${CH.aheadCount === 1 ? '' : 's'} to origin">↑ ${CH.aheadCount}</button>`
      : '';
  const commits = chgCommits(w);
  const byTurnBtn = commits.length && CH.timelineOpen
    ? `<button type="button" class="ch-chip ${CH.byTurn ? 'on' : ''}" data-chact="byTurn" title="Group commits by agent turn (T)">By turn</button>`
    : '';
  const moreMenu = CH.headerMoreOpen ? `<div class="chf-menu">
    <button type="button" data-chact="tlToggle">${CH.timelineOpen ? 'Hide branch timeline' : 'Show branch timeline'}</button>
    ${commits.length ? `<button type="button" data-chact="byTurn">${CH.byTurn ? 'Show flat commit list' : 'Group commits by turn'}<kbd>T</kbd></button>` : ''}
    <button type="button" data-chact="refresh">Refresh changes</button>
    <hr>
    <button type="button" data-chact="rebase">Rebase onto ${esc(w?.base || 'main')}</button>
    <button type="button" data-chact="toggleConflict">${CH.conflict ? 'Clear rebase conflict' : 'Simulate rebase conflict'}</button>
  </div>` : '';
  return `<div class="chh">
    <div class="ch-br" title="${esc(w ? w.name : 'Changes')}">${w ? mi(MI.branch, 13) + `<span class="ch-br-nm">${esc(w.name)}</span>` : '<span class="ttl">Changes</span>'}</div>
    ${prPill}${pushPill}
    <span class="sp"></span>
    ${byTurnBtn}
    <div class="chf-more-wrap">
      <button type="button" class="ib" data-chact="hdrMore" title="More actions">${mi(MI.more, 14)}</button>
      ${moreMenu}
    </div>
    <button type="button" class="ib" data-chact="max" title="${CH.max ? 'Back beside the chat (⇧⌘↵)' : 'Maximise over the chat (⇧⌘↵)'}">${mi(CH.max ? CH_IC.restore : CH_IC.max, 13)}</button>
    <button type="button" class="ib" data-chact="close" title="Close (⌘B)">${mi(MI.x, 13)}</button>
  </div>`;
}

function chgTimelineHtml(w, s) {
  if (!w || noGit(w)) return '';
  if (!CH.timelineOpen) {
    return `<div class="ch-tl-closed" data-chact="tlToggle" title="Show branch timeline">
      <span class="chv">${mi(CH_IC.down, 11)}</span>
      <span class="tl-cl-nm">${esc(scopeTitle())}</span>
    </div>`;
  }
  const base = w.base || 'main';
  const commits = chgCommits(w);
  const ts = chgTurns(s);
  const allOn = CH.scope === 'branch';
  const uncOn = CH.scope === 'uncommitted';
  const lastOn = CH.scope === 'turn' && CH.turn === 0;
  const uncCount = CHG_SCOPE[w.id]?.uncommitted?.length ?? (w.diff && (w.diff[0] || w.diff[1]) ? 1 : 0);

  const isCommitSelected = idx => {
    if (CH.scope === 'commit') return commits[idx]?.sha === CH.commitSha;
    if (CH.scope === 'range' && Array.isArray(CH.commitRange)) {
      const lo = Math.min(CH.commitRange[0], CH.commitRange[1]), hi = Math.max(CH.commitRange[0], CH.commitRange[1]);
      return idx >= lo && idx <= hi;
    }
    return false;
  };

  let rows = '';
  // Sticky top: Everything since main (34px)
  rows += `<div class="ch-tl-row top ${allOn ? 'on' : ''}" data-chs="branch">
    <button type="button" class="tl-fold-btn" data-chact="tlToggle" title="Collapse timeline">${mi(CH_IC.down, 10)}</button>
    <span class="tl-nm">Everything since ${esc(base)}</span>
    <span class="tl-age">${commits.length + (uncCount ? 1 : 0)}</span>
  </div>`;

  // Last turn (26px)
  if (ts.length) {
    rows += `<div class="ch-tl-row ${lastOn ? 'on' : ''}" data-chs="turn">
      <span class="tl-rail-dn ${lastOn || allOn ? 'lit' : ''}"></span>
      <span class="tl-node hollow ${lastOn || allOn ? 'lit' : ''}"></span>
      <span class="tl-nm">Last turn</span>
      <span class="tl-age">T${ts.length}</span>
    </div>`;
  }

  // Uncommitted (26px + inline Commit 22px button)
  const uncLit = uncOn || allOn;
  rows += `<div class="ch-tl-row ${uncOn ? 'on' : ''}" data-chs="uncommitted">
    ${ts.length ? `<span class="tl-rail-up ${uncLit ? 'lit' : ''}"></span>` : ''}
    <span class="tl-rail-dn ${allOn ? 'lit' : ''}"></span>
    <span class="tl-node ${CH.conflict ? 'stop' : 'hollow'} ${uncLit ? 'lit' : ''}"></span>
    <span class="tl-nm">Uncommitted</span>
    ${uncCount ? `<button type="button" class="tl-inline-btn" data-chact="commit" title="Commit uncommitted changes">Commit</button>` : '<span class="tl-age">clean</span>'}
  </div>`;

  // Individual commits (26px, optionally grouped by turn; click + Shift-click range selection)
  if (CH.byTurn && commits.length) {
    const groups = new Map();
    commits.forEach((cm, idx) => {
      const k = cm.turn ?? 0;
      if (!groups.has(k)) groups.set(k, []);
      groups.get(k).push([cm, idx]);
    });
    for (const [tIdx, list] of groups.entries()) {
      const tPrompt = ts[tIdx]?.[0]?.user?.split('\n')[0] || `Turn ${tIdx + 1}`;
      rows += `<div class="ch-tl-row turn-hd" data-ch-turn="${tIdx}">
        <span class="tl-rail-up ${allOn ? 'lit' : ''}"></span>
        <span class="tl-rail-dn ${allOn ? 'lit' : ''}"></span>
        <span class="tl-nm">Turn ${tIdx + 1} · ${esc(tPrompt)}</span>
      </div>`;
      for (const [cm, idx] of list) {
        const sel = isCommitSelected(idx);
        const lit = sel || allOn;
        rows += `<div class="ch-tl-row in-turn ${sel ? 'on' : ''}" data-ch-cidx="${idx}" data-ch-sha="${esc(cm.sha)}" title="Click to view · Shift-click to select range">
          <span class="tl-rail-up ${lit ? 'lit' : ''}"></span>
          <span class="tl-rail-dn ${allOn || isCommitSelected(idx + 1) ? 'lit' : ''}"></span>
          <span class="tl-node ${lit ? 'lit' : ''}"></span>
          <span class="tl-nm">${esc(cm.subject)}</span>
          <span class="tl-sha">${esc(cm.sha)}</span>
          <span class="tl-age">${esc(cm.age)}</span>
        </div>`;
      }
    }
  } else {
    commits.forEach((cm, idx) => {
      const sel = isCommitSelected(idx);
      const lit = sel || allOn;
      rows += `<div class="ch-tl-row ${sel ? 'on' : ''}" data-ch-cidx="${idx}" data-ch-sha="${esc(cm.sha)}" title="Click to view · Shift-click to select range">
        <span class="tl-rail-up ${lit || isCommitSelected(idx - 1) ? 'lit' : ''}"></span>
        <span class="tl-rail-dn ${allOn || isCommitSelected(idx + 1) ? 'lit' : ''}"></span>
        <span class="tl-node ${lit ? 'lit' : ''}"></span>
        <span class="tl-nm">${esc(cm.subject)}</span>
        <span class="tl-sha">${esc(cm.sha)}</span>
        <span class="tl-age">${esc(cm.age)}</span>
      </div>`;
    });
  }

  // Sticky Base footer (35px + inline Rebase/Merge 22px button + … menu)
  const baseMenu = CH.baseMoreOpen ? `<div class="chf-menu" style="top:auto;bottom:calc(100% + 4px)">
    <button type="button" data-chact="rebase">Rebase onto ${esc(base)}</button>
    <button type="button" data-chact="merge">Merge ${esc(base)} into branch</button>
    <hr>
    <button type="button" data-chact="toggleConflict">${CH.conflict ? 'Clear rebase conflict' : 'Simulate rebase conflict'}</button>
  </div>` : '';
  rows += `<div class="ch-tl-row base">
    <span class="tl-rail-up"></span>
    <span class="tl-node hollow"></span>
    <span class="tl-nm">Base · <code class="mono">${esc(base)}</code></span>
    <button type="button" class="tl-inline-btn" data-chact="rebase" title="Rebase onto ${esc(base)}">Rebase</button>
    <div class="chf-more-wrap">
      <button type="button" class="tl-inline-more" data-chact="baseMore" title="Base branch actions">${mi(MI.more, 12)}</button>
      ${baseMenu}
    </div>
  </div>`;

  const tlStyle = CH.tlShare > 0 ? `style="height:${Math.round(CH.tlShare * 100)}%;max-height:none"` : '';
  return `<div class="ch-tl-wrap" id="chTlWrap" ${tlStyle}><div class="ch-tl-scroll">${rows}</div></div>
    <div class="ch-tl-line" id="chTlLine" title="Drag to resize timeline · double-click to reset"></div>`;
}

function chgInfoCardHtml(w, s) {
  if (!w || CH.scope === 'branch' || CH.scope === 'uncommitted') return '';
  if (CH.scope === 'commit') {
    const cm = chgCommits(w).find(c => c.sha === CH.commitSha);
    if (!cm) return '';
    return `<div class="ch-info-card">
      <div class="ch-info-top"><span class="ch-info-sha">${esc(cm.sha)}</span><span class="ch-info-subj">${esc(cm.subject)}</span></div>
      <div class="ch-info-meta"><span>${esc(cm.author)}</span><span>${esc(cm.age)} ago</span><span>${(cm.files || chgShown()).length} files</span></div>
    </div>`;
  }
  if (CH.scope === 'range' && Array.isArray(CH.commitRange)) {
    const cms = chgCommits(w);
    const lo = Math.min(CH.commitRange[0], CH.commitRange[1]), hi = Math.max(CH.commitRange[0], CH.commitRange[1]);
    return `<div class="ch-info-card">
      <div class="ch-info-top"><span class="ch-info-sha">${esc(cms[hi]?.sha || '')}..${esc(cms[lo]?.sha || '')}</span><span class="ch-info-subj">${hi - lo + 1} commits selected</span></div>
      <div class="ch-info-meta"><span>Shift-click commits in the timeline to adjust range</span></div>
    </div>`;
  }
  if (CH.scope === 'turn') {
    const ts = chgTurns(s), n = ts.length, k = n - CH.turn, t = ts[n - 1 - CH.turn];
    if (!t) return '';
    return `<div class="ch-info-card">
      <div class="ch-info-top"><span class="ch-info-sha">Turn ${k} of ${n}</span><span class="ch-info-subj">“${esc(t[0].user.split('\n')[0])}”</span></div>
      <div class="ch-info-meta"><span>${esc(s?.title || '')}</span></div>
    </div>`;
  }
  return '';
}

function chgControlsHtml(tests, fits, wrap) {
  const pl = n => n === 1 ? '' : 's';
  return `<span class="seg"><button class="ctl ${CH.view === 'one' ? 'on' : ''}" data-chact="one" title="One file at a time">${mi(MI.file, 13)}</button><button class="ctl ${CH.view === 'all' ? 'on' : ''}" data-chact="all" title="All files in one scroll">${mi('<rect x="2.5" y="1.5" width="11" height="5" rx="1"/><rect x="2.5" y="9.5" width="11" height="5" rx="1"/>', 13)}</button></span>`
    + `<button class="ctl ${chgSplitOn() ? 'on' : ''}" data-chact="split" ${fits ? '' : 'disabled'} title="${fits ? (CH.split ? 'Show the diff stacked' : 'Show the diff side by side') : CH.max ? 'Side by side needs a wider window' : 'Side by side needs more room: maximise the panel'}">${mi('<rect x="1.5" y="2.5" width="13" height="11" rx="1.5"/><path d="M8 2.5v11"/>', 14)}</button>`
    + `<button class="ctl ${wrap ? 'on' : ''}" data-chact="wrap" ${chgSplitOn() ? 'disabled' : ''} title="${chgSplitOn() ? 'Side by side always wraps long lines' : wrap ? 'Scroll long lines' : 'Wrap long lines'}">${mi('<path d="M2 3.5h12M2 8h9.5a2.25 2.25 0 0 1 0 4.5H8M9.5 11l-1.5 1.5L9.5 14M2 12.5h3.5"/>', 14)}</button>`
    + `<button class="ctl ${CH.ws ? 'on' : ''}" data-chact="ws" title="${CH.ws ? 'Show whitespace changes' : 'Hide whitespace changes'}">${mi('<path d="M9.5 13.5V2.5M12 2.5v11M12.5 2.5H7a3 3 0 0 0 0 6h2.5"/>', 14)}</button>`
    + (tests.length ? `<button class="ctl wide ${CH.tests ? '' : 'on'}" data-chact="tests" title="${CH.tests ? `Hide ${tests.length} test file${pl(tests.length)}` : `Show ${tests.length} hidden test file${pl(tests.length)}`}">${mi('<path d="M6 1.5h4M6.5 1.5v4.2L2.8 12.4A1.4 1.4 0 0 0 4 14.5h8a1.4 1.4 0 0 0 1.2-2.1L9.5 5.7V1.5"/><path d="M4.5 10h7"/>', 14)}${CH.tests ? '' : `<span class="bd">${tests.length}</span>`}</button>` : '');
}

// ---------- main render ----------
function renderChg() {
  const el = $('chg');
  el.tabIndex = -1;
  el.classList.toggle('on', CH.open);
  el.parentElement.classList.toggle('chmax', CH.open && CH.max);
  if (!CH.open) return;
  const w = chgWt();
  el.style.width = CH.max ? '' : CH.widthPct + '%';
  el.classList.toggle('narrow', el.clientWidth < 400);
  el.classList.toggle('fcompact', el.clientWidth < 620);
  const wrap = chgWrapOn();
  const outerDiv = '<div class="ch-outer-div" id="chOuterDiv" title="Drag to resize · double-click to reset"></div>';

  // File Viewer mode (with 3-way Markdown Rendered | Source | Diff when changed)
  if (CH.viewer) {
    const { path, line } = CH.viewer;
    const data = chgResolveSample(path);
    const slash = path.lastIndexOf('/'), dir = slash < 0 ? '' : path.slice(0, slash + 1), name = slash < 0 ? path : path.slice(slash + 1);
    const canBack = CH.placeI > 0, canFwd = CH.placeI < CH.places.length - 1;
    const chip = data.outside ? 'Outside the worktree' : !data.changed ? 'Unchanged' : '';
    const isMd = data.kind === 'md', isImg = data.kind === 'image';
    const seg = isMd
      ? `<span class="chf-seg"><button type="button" class="${CH.mdMode === 'rendered' ? 'on' : ''}" data-chact="mdRendered">Rendered</button><button type="button" class="${CH.mdMode === 'source' ? 'on' : ''}" data-chact="mdSource">Source</button>${data.changed && data.patch ? `<button type="button" class="${CH.mdMode === 'diff' ? 'on' : ''}" data-chact="mdDiff">Diff</button>` : ''}</span>`
      : (data.changed && data.patch
        ? `<span class="chf-seg"><button type="button" class="${CH.fileMode === 'file' ? 'on' : ''}" data-chact="fmFile">File</button><button type="button" class="${CH.fileMode === 'diff' ? 'on' : ''}" data-chact="fmDiff">Diff</button></span>`
        : '');
    let h = outerDiv + `
      <div class="chh chfh">
        <span class="chf-nav">
          <button type="button" class="ib" data-chact="navBack" ${canBack ? '' : 'disabled'} title="Back">${mi(CH_IC.left, 13)}</button>
          <button type="button" class="ib" data-chact="navFwd" ${canFwd ? '' : 'disabled'} title="Forward">${mi(CH_IC.right, 13)}</button>
        </span>
        <div class="chf-title" title="${esc(path)}">
          <div class="chf-name-row">
            <span class="chf-name">${esc(name)}</span>
            ${line ? `<span class="chf-line">:${line}</span>` : ''}
            ${chip ? `<span class="chf-chip">${esc(chip)}</span>` : ''}
          </div>
          ${dir ? `<span class="chf-dir">${esc(dir)}</span>` : ''}
        </div>
        ${seg}
        ${!isImg ? `<button type="button" class="chf-btn ${CH.findOpen ? 'on' : ''}" data-chact="findOpen" title="Find in file (⌘F)">Find</button>` : ''}
        <button type="button" class="chf-btn" data-chact="fvEdit" title="Open in editor">Edit</button>
        <div class="chf-more-wrap">
          <button type="button" class="ib" data-chact="fvMore" title="More actions">${mi(MI.more, 14)}</button>
          ${CH.moreOpen ? `<div class="chf-menu">
            <button type="button" data-chact="findOpen">Find in the file<kbd>⌘F</kbd></button>
            <button type="button" data-chact="fvEdit">Open in editor</button>
            <button type="button" data-chact="fvCopy">Copy path</button>
            <button type="button" data-chact="fvGoto">Go to line…<kbd>⌃G</kbd></button>
            <button type="button" data-chact="wrap">${wrap ? 'Don’t wrap long lines' : 'Wrap long lines'}</button>
            <hr>
            <button type="button" data-chact="fvReveal">Reveal</button>
            <button type="button" data-chact="fvBackToChanges">Back to changes</button>
          </div>` : ''}
        </div>
        <button type="button" class="ib" data-chact="max" title="${CH.max ? 'Back beside the chat' : 'Maximise over the chat'}">${mi(CH.max ? CH_IC.restore : CH_IC.max, 13)}</button>
        <button type="button" class="ib" data-chact="close" title="Close (⌘B)">${mi(MI.x, 13)}</button>
      </div>`;
    let body = '';
    if (isImg) body = chgImageMarkup(path, data);
    else if (isMd && CH.mdMode === 'rendered') body = `<div class="ch-md">${md(data.content || '')}</div>`;
    else if (isMd && CH.mdMode === 'diff' && data.changed && data.patch) body = chgSec({ p: path, st: 'M', patch: data.patch });
    else if (data.changed && data.patch && CH.fileMode === 'diff' && !isMd) body = chgSec({ p: path, st: 'M', patch: data.patch });
    else {
      const marks = chgGutterMarks(data.patch);
      const lang = path.split('.').pop();
      const lines = String(data.content || '').split('\n');
      body = lines.map((ln, idx) => {
        const num = idx + 1, gm = marks[num] || '', isTgt = line && num === line;
        return `<div class="crw ${gm} ${isTgt ? 'target' : ''}" data-vline="${num}"><span class="g"><span class="ln">${num}</span><span class="sg"></span></span><span class="tx">${hilite(ln, lang) || ' '}</span></div>`;
      }).join('');
    }
    const d0 = $('chdiff'), keep = d0 && CH.key === 'fv:' + path + ':' + CH.mdMode + ':' + CH.fileMode ? [d0.scrollTop, d0.scrollLeft] : [0, 0];
    CH.key = 'fv:' + path + ':' + CH.mdMode + ':' + CH.fileMode;
    h += `<div class="chdiff-wrap">${chgFindBarHtml()}<div class="chdiff ${wrap ? 'wrap' : ''}" id="chdiff">${body}</div></div>`;
    el.innerHTML = h;
    if ($('chdiff')) [$('chdiff').scrollTop, $('chdiff').scrollLeft] = keep;
    if (CH.findOpen && CH.findQ && !CH.findQ.startsWith(':')) chgApplyFind(0);
    return;
  }

  if (w && noGit(w)) {
    el.innerHTML = outerDiv + `<div class="chh"><span class="ttl">Changes</span><span class="sp"></span><button class="ib" data-chact="close" title="Close (⌃F d)">${mi(MI.x, 13)}</button></div>` + npChgEmpty(w);
    return;
  }

  const files = chgFiles(), s = chgTo(), ts = chgTurns(s), tests = files.filter(f => isTestFile(f.p)), shown = chgShown();
  if (!shown.some(f => f.p === CH.file)) CH.file = (shown[0] || {}).p || null;
  const tot = shown.reduce((a, f) => { const [x, y] = chgStat(f); return [a[0] + x, a[1] + y]; }, [0, 0]);
  const fits = chgSplitFits(), pl = n => n === 1 ? '' : 's';
  const count = shown.length < files.length ? `${shown.length} of ${files.length} files` : `${shown.length} file${pl(shown.length)}`;
  const controls = chgControlsHtml(tests, fits, wrap);

  const conflictStrip = CH.conflict ? `<div class="ch-conflict">
    ${mi(MI.warn, 13)}
    <span class="cf-msg"><b>Rebase stopped on conflict</b> · crates/billing/src/invoice/allocate.rs</span>
    <button type="button" class="cf-btn" data-chact="rebaseAbort">Abort</button>
    <button type="button" class="cf-btn pri" data-chact="rebaseContinue">Continue</button>
  </div>` : '';

  const filesBar = `<div class="chbar">
    <button class="sum" data-chact="tree" ${files.length ? '' : 'disabled'} title="${CH.tree ? 'Hide' : 'Show'} the file list">
      <span class="chv ${CH.tree ? '' : 'shut'}">${mi(CH_IC.down, 11)}</span>${count}${shown.length ? `<span class="dstat"><span class="a">+${tot[0]}</span><span class="d">−${tot[1]}</span></span>` : ''}
    </button>
    ${CH.max ? '' : controls}
  </div>`;

  const fileTreeHtml = files.length && (CH.tree || CH.max)
    ? `<div class="chtree" id="chtree" ${!CH.max && CH.treeShare > 0 ? `style="height:${Math.round(CH.treeShare * 100)}%;max-height:none"` : ''}>${chgTree(shown)}${CH.tests ? '' : `<div class="hid">${tests.length} test file${pl(tests.length)} hidden<button data-chact="tests">Show</button></div>`}</div><div class="ch-tree-line" id="chTreeLine" title="Drag to resize file list · double-click to reset"></div>`
    : '';

  const fileIdx = shown.findIndex(f => f.p === CH.file);
  const diffBar = CH.max && files.length ? `<div class="chbar">
    <span class="scope-title">${esc(scopeTitle())}</span>
    <button type="button" class="stp" data-chact="prevFile" ${fileIdx <= 0 ? 'disabled' : ''} title="Previous file">${mi(CH_IC.left, 12)}</button>
    <button type="button" class="stp" data-chact="nextFile" ${fileIdx < 0 || fileIdx >= shown.length - 1 ? 'disabled' : ''} title="Next file">${mi(CH_IC.right, 12)}</button>
    ${controls}
  </div>` : '';

  let diffContent = '';
  if (!w) diffContent = '<div class="msg">No worktree.</div>';
  else if (!files.length) diffContent = `<div class="msg">${CH.scope === 'turn' && ts.length ? 'This turn changed no files.' : 'No changes.'}</div>`;
  else if (!shown.length) diffContent = '<div class="msg">Every changed file here is a test file.</div>';
  else diffContent = CH.view === 'all' ? shown.map(chgSec).join('') : chgSec(shown.find(f => f.p === CH.file));

  const h = outerDiv
    + chgHeaderHtml(w)
    + conflictStrip
    + `<div class="ch-body">
        <div class="ch-nav-col">
          ${chgTimelineHtml(w, s)}
          ${filesBar}
          ${fileTreeHtml}
        </div>
        <div class="ch-diff-col">
          ${diffBar}
          ${chgInfoCardHtml(w, s)}
          <div class="chdiff-wrap">${chgFindBarHtml()}<div class="chdiff ${wrap ? 'wrap' : ''}" id="chdiff">${diffContent}</div></div>
          ${w ? chgTray(s) : ''}
        </div>
      </div>`;

  const key = CH.scope + ':' + CH.commitSha + ':' + CH.view + (CH.view === 'one' ? CH.file : '');
  const d0 = $('chdiff'), t0 = $('chtree');
  const keep = d0 && CH.key === key ? [d0.scrollTop, d0.scrollLeft] : [0, 0], keepT = t0 ? t0.scrollTop : 0;
  CH.key = key;
  el.innerHTML = h;
  if ($('chdiff')) [$('chdiff').scrollTop, $('chdiff').scrollLeft] = keep;
  if ($('chtree')) $('chtree').scrollTop = keepT;
  if (CH.findOpen && CH.findQ && !CH.findQ.startsWith(':')) chgApplyFind(0);
  const ta = $('chta'); if (ta && CH.draft && CH.draft.fresh) { CH.draft.fresh = false; ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
}

// ---------- redesigned comment tray (mixed user comments + PR threads + 40px recipient picker row) ----------
function chgAllItems() {
  const own = chgCm().map(c => ({ kind: 'user', id: c.id, path: c.path, range: c.A.range, text: c.text, checked: c.checked !== false, raw: c }));
  const prs = chgPrThreads().map(t => ({
    kind: 'pr', id: t.id, path: t.path, range: t.range,
    author: t.comments[0]?.author || 'reviewer', bot: !!t.comments[0]?.bot,
    isNew: !!t.isNew, text: t.comments[t.comments.length - 1]?.body || '', checked: !!t.checked, raw: t,
  }));
  return [...own, ...prs];
}

function chgTray(s) {
  const items = chgAllItems(), D = CH.draft, dw = D && chgWhere(D.path, D.A);
  if (!items.length && !dw && !CH.sendStatus) return '';
  const checkedItems = items.filter(it => it.checked);
  const total = items.length, nSend = checkedItems.length;
  const pl = total === 1 ? '' : 's';
  const away = items.filter(it => it.kind === 'user' && chgWhere(it.path, it.raw.A)).length;
  const agents = chgLiveAgents();
  const who = s ? (s.title.length > 26 ? s.title.slice(0, 25) + '…' : s.title) : 'No agent';
  const sendDisabled = !s || !nSend || !!D;
  const countLabel = nSend === total ? `${total} comment${pl}` : `${nSend} of ${total} comments`;

  let h = '<div class="chcm">';
  if (CH.tray || dw) {
    h += `<div class="cms">
      ${dw ? `<div class="cl drf"><span class="w" data-chgo="draft" title="Go to it">${esc(D.path.split('/').pop())}:${esc(D.A.range)}</span><span class="t">Unfinished comment${D.text ? ': ' + esc(D.text) : ''}</span><span class="tag">${dw}</span><button class="x" data-chact="dcancel" title="Discard draft">${mi(MI.x, 11)}</button></div>` : ''}
      ${CH.tray ? items.map(it => {
        const wh = it.kind === 'user' ? chgWhere(it.path, it.raw.A) : '';
        return `<div class="cl" data-chitem="${esc(it.id)}">
          <button type="button" class="pr-th-chk ${it.checked ? 'on' : ''}" data-chchk="${esc(it.id)}" title="Include in send (Shift-click for range)">${it.checked ? mi(MI.check, 10) : ''}</button>
          <span class="w" data-chgo="${esc(it.id)}" title="${esc(it.path)}:${esc(it.range)}">${esc(it.path.split('/').pop())}:${esc(it.range)}</span>
          ${it.kind === 'pr' ? `<span class="who">${esc(it.author)}</span>` : ''}
          <span class="t">${esc(it.text)}</span>
          ${it.isNew ? '<span class="newtag">new</span>' : ''}
          ${wh ? `<span class="tag">${wh}</span>` : ''}
          ${it.kind === 'user' ? `<button class="x" data-chdel="${esc(it.id)}" title="Remove">${mi(MI.x, 11)}</button>` : ''}
        </div>`;
      }).join('') : ''}
    </div>`;
  }
  const recipMenu = CH.recipMenuOpen && agents.length ? `<div class="ch-recip-menu">
    ${agents.map(ag => `<button type="button" class="${s && ag.id === s.id ? 'on' : ''}" data-chrecip="${esc(ag.id)}">${statusIcon(ag)}<span style="flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(ag.title)}</span>${s && ag.id === s.id ? mi(MI.check, 11) : ''}</button>`).join('')}
  </div>` : '';
  h += `<div class="bar">
    ${total ? `<button class="tog" data-chact="tray" title="${CH.tray ? 'Hide' : 'List'} comments and review threads"><span class="chv">${mi(CH.tray ? CH_IC.down : CH_IC.up, 11)}</span>${countLabel}${away && !CH.tray ? `<span class="aw">${away} out of view</span>` : ''}</button>` : ''}
    ${CH.sendStatus ? `<span class="ch-send-status">${esc(CH.sendStatus)}</span>` : ''}
    <span class="sp"></span>
    ${total ? `<div class="ch-recip-wrap">
      <button type="button" class="ch-recip-btn" data-chact="recipMenu" ${agents.length ? '' : 'disabled'} title="Choose which agent receives these comments"><span>${esc(who)}</span>${mi(CH_IC.down, 10)}</button>
      ${recipMenu}
    </div>
    <button class="btn pri send" data-chact="send" ${sendDisabled ? 'disabled' : ''} title="${D ? 'Finish or discard the comment you are editing first' : s ? `Send ${nSend} selected item${nSend === 1 ? '' : 's'} to ${esc(s.title)}` : 'No agent works in this worktree'}">Send${nSend ? ' ' + nSend : ''}</button>` : ''}
  </div></div>`;
  return h;
}

// ---------- collapsible file tree ----------
function chgTree(files) {
  let h = '', dir = null;
  for (const f of files) {
    const i = f.p.lastIndexOf('/'), d = i < 0 ? '' : f.p.slice(0, i + 1), name = f.p.slice(i + 1);
    if (d !== dir) {
      dir = d;
      if (d) {
        const shut = !!CH.closedDirs[d];
        h += `<div class="tr dir ${shut ? 'shut' : ''}" data-chdir="${esc(d)}" style="padding-left:10px" title="Click to ${shut ? 'expand' : 'collapse'} folder"><span class="dchv">${mi(CH_IC.down, 10)}</span><span class="nm">${esc(d)}</span></div>`;
      }
    }
    if (d && CH.closedDirs[d]) continue;
    const [a, x] = chgStat(f), n = fileCommentCount(f.p), wo = wsOnly(f);
    h += `<div class="tr ${f.p === CH.file ? 'on' : ''} ${wo ? 'wso' : ''}" data-chf="${esc(f.p)}" style="padding-left:${d ? 26 : 12}px" title="${esc(f.p)}"><span class="stl ${f.st}">${f.st}</span><span class="nm">${esc(name)}</span>${n ? `<span class="cc">${mi(CH_IC.comment, 11)}${n}</span>` : ''}<button type="button" class="tr-cp" data-chcp="${esc(f.p)}" title="Copy path">${mi(CH_IC.copy, 11)}</button>${wo ? '<span class="wsl">whitespace only</span>' : `<span class="dstat"><span class="a">+${a}</span><span class="d">−${x}</span></span>`}</div>`;
  }
  return h;
}

// ---------- file section, rows, inline user comments & inline PR review threads ----------
function chgSec(f) {
  if (!f) return '';
  const i = f.p.lastIndexOf('/'), [a, d] = chgStat(f), n = fileCommentCount(f.p), all = CH.view === 'all', closed = all && CH.closed[f.p];
  const head = `<div class="fh" ${all ? `data-chfold="${esc(f.p)}" title="Fold or unfold"` : ''}>
    ${all ? `<span class="chv">${mi(CH_IC.down, 11)}</span>` : ''}
    <span class="stl ${f.st}" style="font:600 11px var(--mono);color:var(--${f.st === 'A' ? 'run' : f.st === 'D' ? 'fail' : 'wait'})">${f.st}</span>
    <span class="pth"><bdi><span class="dir">${esc(f.p.slice(0, i + 1))}</span><span class="base">${esc(f.p.slice(i + 1))}</span></bdi></span>
    <span class="fh-acts">
      <button type="button" class="fh-btn danger" data-chdiscard="${esc(f.p)}" title="Discard changes in this file">${mi(CH_IC.discard, 11)}Discard</button>
      <button type="button" class="fh-btn" data-chopenfile="${esc(f.p)}" title="Open whole file">${mi(MI.file, 11)}Open file</button>
      <button type="button" class="fh-btn" data-chcp="${esc(f.p)}" title="Copy path">${mi(CH_IC.copy, 11)}</button>
    </span>
    ${n ? `<span class="cc">${mi(CH_IC.comment, 11)}${n}</span>` : ''}
    <span class="dstat"><span class="a">+${a}</span><span class="d">−${d}</span></span>
  </div>`;
  const body = wsOnly(f) ? `<div class="fnote">Only whitespace changed.<button data-chact="ws">Show whitespace</button></div>` : chgSplitOn() ? chgSbs(f) : chgUni(f);
  return `<div class="fsec ${closed ? 'closed' : ''}" data-sec="${esc(f.p)}">${head}<div class="fbd">${body}</div></div>`;
}

function chgCtx(f) {
  const rows = chgRows(f), D = CH.draft, P = CH.pick;
  const cms = chgCm().filter(c => c.path === f.p && c.id !== (D && D.edit)).map(c => ({ c, R: chgResolve(rows, c.A) })).filter(x => x.R && !x.R.stale);
  const prs = chgPrThreads().filter(t => t.path === f.p).map(t => {
    const ri = rows.findIndex(r => r.k !== 'gap' && r.n === t.line);
    return { t, ri: ri >= 0 ? ri : Math.min(rows.length - 1, 4) };
  });
  const dR = D && D.path === f.p ? chgResolve(rows, D.A) : null;
  return { f, rows, lang: f.p.split('.').pop(), cms, prs, D: dR && !dR.stale ? D : null, dR, P: P && P.path === f.p ? P : null };
}

function prThreadHtml(t, rightCls) {
  const first = t.comments[0];
  const replies = t.comments.slice(1);
  return `<div class="pr-thread ${t.checked ? '' : 'excluded'}${rightCls}" data-prt="${esc(t.id)}">
    <div class="pr-th-hd">
      <button type="button" class="pr-th-chk ${t.checked ? 'on' : ''}" data-chchk="${esc(t.id)}" title="${t.checked ? 'Exclude from send' : 'Include in send'}">${t.checked ? mi(MI.check, 10) : ''}</button>
      <span class="pr-th-author">${esc(first.mine ? 'you' : first.author)}</span>
      ${first.bot ? '<span class="pr-th-bot">bot</span>' : ''}
      <span class="pr-th-age">${esc(first.age)}</span>
      ${t.isNew ? '<span class="pr-th-new">new</span>' : ''}
      <span class="pr-th-sp"></span>
    </div>
    <div class="pr-th-body">${esc(first.body)}</div>
    ${replies.map(rp => `<div class="pr-th-reply">
      <div class="pr-th-reply-hd">
        <span class="pr-th-author">${esc(rp.mine ? 'you' : rp.author)}</span>
        ${rp.bot ? '<span class="pr-th-bot">bot</span>' : ''}
        <span class="pr-th-age">${esc(rp.age)}</span>
      </div>
      <div>${esc(rp.body)}</div>
    </div>`).join('')}
  </div>`;
}

function chgUnder(x, ri) {
  let h = '';
  const right = A => chgSplitOn() && A.side === 'new' ? ' right' : '';
  for (const { t, ri: tri } of x.prs) if (tri === ri) h += prThreadHtml(t, chgSplitOn() ? ' right' : '');
  for (const { c, R } of x.cms) if (R.b === ri) h += `<div class="cbub${right(c.A)}"><div class="at">${esc(c.path)}:${esc(c.A.range)}<button class="x" data-chdel="${c.id}" title="Remove">${mi(MI.x, 11)}</button></div><div class="bd" data-chedit="${c.id}" title="Edit">${esc(c.text)}</div></div>`;
  const D = x.D;
  if (D && x.dR.b === ri) h += `<div class="cbub draft${right(D.A)}"><div class="at">${esc(D.path)}:${esc(D.A.range)}</div><textarea id="chta" placeholder="Comment on ${D.A.lines.length === 1 ? 'this line' : 'these lines'}">${esc(D.text || '')}</textarea><div class="ft"><span>↵ ${D.edit ? 'save' : 'add'} · ⇧↵ new line · esc ${D.edit ? 'cancel' : 'drop'}</span><span class="sp"></span><button class="btn quiet" data-chact="dcancel">Cancel</button><button class="btn" data-chact="dadd">${D.edit ? 'Save' : 'Add comment'}</button><button class="btn pri" data-chact="dsend">Send</button></div></div>`;
  return h;
}

function chgRow(x, ri, col) {
  const r = x.rows[ri];
  if (r.k === 'gap') return `<div class="crw gap" data-chgap="${esc(r.gKey)}" title="Click to expand unchanged context"><span class="g"><span class="ln">⋯</span><span class="sg"></span></span><span class="tx">Expand unchanged lines</span></div>`;
  const num = col === 'old' ? r.o : col === 'new' ? r.n : r.k === 'del' ? r.o : r.n;
  const P = x.P, picked = P ? ri >= Math.min(P.anc, P.b) && ri <= Math.max(P.anc, P.b) && (!P.col || !col || P.col === col) : x.D && covers(x.rows, x.dR, x.D.A.side, ri, col);
  const marked = x.cms.some(({ c, R }) => covers(x.rows, R, c.A.side, ri, col));
  return `<div class="crw ${r.k === 'ctx' ? '' : r.k} ${picked ? 'rs' : ''} ${marked ? 'cm' : ''}" data-cf="${esc(x.f.p)}" data-cr="${ri}" ${col ? `data-col="${col}"` : ''}><span class="g"><span class="ln">${num ?? ''}</span><span class="sg">${r.k === 'add' ? '+' : r.k === 'del' ? '−' : ''}</span></span><span class="tx">${hilite(r.t, x.lang) || ' '}</span></div>`;
}
function chgUni(f) { const x = chgCtx(f); return x.rows.map((r, ri) => chgRow(x, ri) + chgUnder(x, ri)).join(''); }
function chgSbs(f) {
  const x = chgCtx(f), rows = x.rows, L = [], R = [], pad = '<div class="crw pad"><span class="g"><span class="ln"></span><span class="sg"></span></span><span class="tx"> </span></div>';
  let i = 0, out = '';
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
function chgNudge() {
  const ta = $('chta');
  if (!ta) { chgGo(CH.draft.path, CH.draft.A); return; }
  const b = ta.closest('.cbub'); b.scrollIntoView({ block: 'nearest' }); ta.focus();
  b.classList.remove('nudge'); void b.offsetWidth; b.classList.add('nudge');
}
function chgAddDraft() {
  const D = CH.draft, ta = $('chta'), text = (ta ? ta.value : D.text || '').trim(); if (!text) return false;
  if (D.edit) { const c = chgCm().find(c => c.id === D.edit); if (c) c.text = text; }
  else chgCm().push({ id: 'c' + Date.now().toString(36) + Math.random().toString(36).slice(2, 5), path: D.path, A: D.A, text, origin: scopeName(), checked: true });
  CH.draft = null; renderChg();
  return true;
}
function chgDropDraft() { CH.draft = null; renderChg(); }

function chgGo(path, A) {
  if (!chgFile(path)) { CH.scope = 'branch'; CH.turn = 0; }
  if (!CH.tests && isTestFile(path)) { CH.tests = true; chgSave(); }
  const f = chgFile(path); if (!f) return;
  if (A && !chgResolve(chgRows(f), A) && CH.ws) { CH.ws = false; chgSave(); toast('Showing whitespace changes', 'The comment is on a change that only touches whitespace.'); }
  CH.file = path; CH.closed[path] = false; CH.hold = true;
  renderChg();
  const d = $('chdiff'); if (!d) return;
  if (A) {
    const R = chgResolve(chgRows(f), A);
    if (R) {
      const el = d.querySelector(`.crw[data-cf="${CSS.escape(path)}"][data-cr="${R.a}"]`);
      if (el) d.scrollTop = el.offsetTop - 70;
    }
  }
}

function chgPrompt(items) {
  return `Review comments on ${scopeName()}:\n` + items.map(it => {
    if (it.kind === 'user') {
      const c = it.raw;
      return `\n${c.path}:${c.A.range}\n${c.A.ex.map(l => '> ' + l).join('\n')}\n${c.text}`;
    }
    const t = it.raw;
    return `\nPR review thread on ${t.path}:${t.range} (@${t.comments[0].author}):\n${t.comments.map(m => `> ${m.author}: ${m.body}`).join('\n')}`;
  }).join('\n');
}

function chgSend() {
  const s = chgTo(), items = chgAllItems().filter(it => it.checked);
  if (!s || !items.length || CH.draft) return;
  const n = items.length, um = { user: chgPrompt(items) };
  if (busy(s) || s.state === 'approval') s.queue.push(um);
  else { s.msgs.push(um); reply(s, "I'll go through the review comments and PR threads in order and come back when each is addressed.", genericSteps()); }
  const sentIds = new Set(items.filter(it => it.kind === 'user').map(it => it.id));
  CH.comments[chgWt().id] = chgCm().filter(c => !sentIds.has(c.id));
  items.filter(it => it.kind === 'pr').forEach(it => { it.raw.checked = false; it.raw.isNew = false; });
  CH.tray = false;
  CH.sendStatus = `Sent ${n} item${n === 1 ? '' : 's'} to ${s.title}`;
  clearTimeout(chgSendStatusT);
  chgSendStatusT = setTimeout(() => { CH.sendStatus = ''; if (CH.open) renderChg(); }, 4500);
  if (CH.max) CH.max = false;
  render(); renderChg(); syncPanes();
}

function chgToggle(on) {
  const next = on ?? !CH.open;
  if (next && typeof closeOtherBeside === 'function') closeOtherBeside('changes');
  CH.open = next;
  if (!CH.open) { CH.max = false; CH.moreOpen = false; CH.headerMoreOpen = false; CH.baseMoreOpen = false; CH.recipMenuOpen = false; }
  renderChg(); syncPanes(); renderMap();
  if (CH.open) $('chg')?.focus();
}
function chgMax(on) {
  CH.max = on ?? !CH.max;
  renderChg(); syncPanes(); renderMap();
}

// ---------- pointer & click interactions ----------
let chgOuterDrag = null, chgTreeDrag = null, chgTlDrag = null;
$('chg').addEventListener('mousedown', e => {
  // Outer 9px left resize divider
  if (e.target.closest('#chOuterDiv')) {
    e.preventDefault();
    const div = $('chOuterDiv'), bodyW = $('chg').parentElement.clientWidth || 1200;
    div.classList.add('drag');
    chgOuterDrag = { bodyW };
    return;
  }
  // Timeline splitter
  if (e.target.closest('#chTlLine')) {
    e.preventDefault();
    const line = $('chTlLine'), tl = $('chTlWrap');
    if (line && tl) { line.classList.add('drag'); chgTlDrag = { y0: e.clientY, h0: tl.getBoundingClientRect().height, colH: tl.parentElement.clientHeight || 600 }; }
    return;
  }
  // Tree splitter
  if (e.target.closest('#chTreeLine')) {
    e.preventDefault();
    const line = $('chTreeLine'), tr = $('chtree');
    if (line && tr) { line.classList.add('drag'); chgTreeDrag = { y0: e.clientY, h0: tr.getBoundingClientRect().height, panelH: $('chg').clientHeight || 600 }; }
    return;
  }
  // Line gutter drag-picking
  const g = e.target.closest('.crw[data-cr] .g'); if (!g || e.button !== 0) return;
  e.preventDefault();
  const rw = g.parentElement, path = rw.dataset.cf, ri = +rw.dataset.cr, col = rw.dataset.col || null;
  const D = CH.draft;
  if (e.shiftKey && D && D.path === path && (!col || !D.A.side || D.A.side === col)) {
    const rows = chgRows(chgFile(path)), anc = rowAt(rows, D.press);
    if (anc >= 0) { CH.pick = { path, anc, b: anc, col: D.A.side, keep: true }; chgPickTo(ri); return; }
  }
  if (hasText(D)) return chgNudge();
  CH.draft = null; CH.pick = { path, anc: ri, b: ri, col };
  renderChg();
  document.querySelectorAll('#chdiff .crw[data-cr]').forEach(el => el.classList.toggle('rs', el.dataset.cf === path && +el.dataset.cr === ri && (!col || el.dataset.col === col)));
});
document.addEventListener('mousemove', e => {
  if (chgOuterDrag) {
    const rect = $('chg').parentElement.getBoundingClientRect();
    const px = Math.max(320, Math.min(rect.width - 280, rect.right - e.clientX));
    CH.widthPct = (px / rect.width) * 100;
    $('chg').style.width = CH.widthPct + '%';
    return;
  }
  if (chgTlDrag) {
    const h = Math.max(69, Math.min(chgTlDrag.colH * 0.65, chgTlDrag.h0 + (e.clientY - chgTlDrag.y0)));
    CH.tlShare = h / chgTlDrag.colH;
    const tl = $('chTlWrap'); if (tl) { tl.style.height = h + 'px'; tl.style.maxHeight = 'none'; }
    return;
  }
  if (chgTreeDrag) {
    const h = Math.max(44, Math.min(chgTreeDrag.panelH * 0.65, chgTreeDrag.h0 + (e.clientY - chgTreeDrag.y0)));
    CH.treeShare = h / chgTreeDrag.panelH;
    const tr = $('chtree'); if (tr) { tr.style.height = h + 'px'; tr.style.maxHeight = 'none'; }
    return;
  }
  if (!CH.pick) return;
  const el = document.elementFromPoint(e.clientX, e.clientY)?.closest('.crw[data-cr]');
  if (el && el.dataset.cf === CH.pick.path) chgPickTo(+el.dataset.cr);
});
document.addEventListener('mouseup', () => {
  if (chgOuterDrag) { chgOuterDrag = null; $('chOuterDiv')?.classList.remove('drag'); renderChg(); return; }
  if (chgTlDrag) { chgTlDrag = null; $('chTlLine')?.classList.remove('drag'); chgSave(); return; }
  if (chgTreeDrag) { chgTreeDrag = null; $('chTreeLine')?.classList.remove('drag'); chgSave(); return; }
  if (CH.pick) chgOpenDraft(CH.pick.keep);
});
$('chg').addEventListener('dblclick', e => {
  if (e.target.closest('#chOuterDiv')) { CH.widthPct = CHG_DEFAULT_WIDTH_PCT; renderChg(); }
  else if (e.target.closest('#chTlLine')) { CH.tlShare = 0; chgSave(); renderChg(); }
  else if (e.target.closest('#chTreeLine')) { CH.treeShare = 0; chgSave(); renderChg(); }
});

$('chg').addEventListener('click', e => {
  const cp = e.target.closest('[data-chcp]');
  if (cp) { e.stopPropagation(); navigator.clipboard?.writeText(cp.dataset.chcp).catch(() => {}); toast('Copied path', cp.dataset.chcp); return; }
  const openF = e.target.closest('[data-chopenfile]');
  if (openF) { e.stopPropagation(); openFileInViewer(openF.dataset.chopenfile); return; }
  const disc = e.target.closest('[data-chdiscard]');
  if (disc) { e.stopPropagation(); toast('Discarded changes', disc.dataset.chdiscard); return; }
  const gap = e.target.closest('[data-chgap]');
  if (gap) { CH.expandedGaps[gap.dataset.chgap] = true; return renderChg(); }
  const dirEl = e.target.closest('[data-chdir]');
  if (dirEl) { const d = dirEl.dataset.chdir; CH.closedDirs[d] = !CH.closedDirs[d]; return renderChg(); }
  const chk = e.target.closest('[data-chchk]');
  if (chk) {
    e.stopPropagation();
    const id = chk.dataset.chchk, all = chgAllItems(), idx = all.findIndex(x => x.id === id);
    if (idx < 0) return;
    const next = !all[idx].checked;
    if (e.shiftKey && CH.lastCheckId) {
      const prev = all.findIndex(x => x.id === CH.lastCheckId);
      if (prev >= 0) {
        const lo = Math.min(prev, idx), hi = Math.max(prev, idx);
        for (let i = lo; i <= hi; i++) {
          if (all[i].kind === 'user') all[i].raw.checked = next;
          else all[i].raw.checked = next;
        }
        return renderChg();
      }
    }
    CH.lastCheckId = id;
    all[idx].raw.checked = next;
    return renderChg();
  }
  const recip = e.target.closest('[data-chrecip]');
  if (recip) { CH.recipientId = recip.dataset.chrecip; CH.recipMenuOpen = false; return renderChg(); }
  const cRow = e.target.closest('[data-ch-cidx]');
  if (cRow) {
    const idx = +cRow.dataset.chCidx, sha = cRow.dataset.chSha;
    if (e.shiftKey && (CH.scope === 'commit' || CH.scope === 'range')) {
      const cms = chgCommits(), anchor = CH.scope === 'range' ? CH.commitRange[0] : cms.findIndex(c => c.sha === CH.commitSha);
      if (anchor >= 0 && anchor !== idx) { CH.scope = 'range'; CH.commitRange = [anchor, idx]; return renderChg(); }
    }
    CH.scope = 'commit'; CH.commitSha = sha; CH.commitRange = null; return renderChg();
  }
  const tHd = e.target.closest('[data-ch-turn]');
  if (tHd) {
    const ts = chgTurns(chgTo());
    CH.scope = 'turn'; CH.turn = Math.max(0, ts.length - 1 - +tHd.dataset.chTurn); return renderChg();
  }
  const act = e.target.closest('[data-chact]'), sc = e.target.closest('[data-chs]'), f = e.target.closest('[data-chf]'),
    fld = e.target.closest('[data-chfold]'), del = e.target.closest('[data-chdel]'), go = e.target.closest('[data-chgo]'), ed = e.target.closest('[data-chedit]');
  if (act) {
    e.stopPropagation();
    const a = act.dataset.chact;
    if (a === 'close') return chgToggle(false);
    if (a === 'max') return chgMax();
    if (a === 'refresh') { CH.headerMoreOpen = false; renderChg(); return toast('Changes refreshed'); }
    if (a === 'tlToggle') { CH.timelineOpen = !CH.timelineOpen; CH.headerMoreOpen = false; return renderChg(); }
    if (a === 'byTurn') { CH.byTurn = !CH.byTurn; CH.headerMoreOpen = false; return renderChg(); }
    if (a === 'hdrMore') { CH.headerMoreOpen = !CH.headerMoreOpen; CH.baseMoreOpen = false; CH.recipMenuOpen = false; return renderChg(); }
    if (a === 'baseMore') { CH.baseMoreOpen = !CH.baseMoreOpen; CH.headerMoreOpen = false; return renderChg(); }
    if (a === 'recipMenu') { CH.recipMenuOpen = !CH.recipMenuOpen; return renderChg(); }
    if (a === 'prOpen') { const w = chgWt(); return toast(`PR #${w?.pr?.n}`, w?.pr?.title || 'Open on GitHub'); }
    if (a === 'push') {
      CH.pushing = true; renderChg();
      setTimeout(() => { CH.pushing = false; CH.aheadCount = 0; renderChg(); toast('Pushed to origin', chgWt()?.name || ''); }, 700);
      return;
    }
    if (a === 'commit') { toast('Committed changes', 'Created commit on ' + (chgWt()?.name || 'branch')); return; }
    if (a === 'rebase') { CH.headerMoreOpen = false; CH.baseMoreOpen = false; toast('Rebased onto ' + (chgWt()?.base || 'main'), 'Branch is up to date'); return renderChg(); }
    if (a === 'merge') { CH.baseMoreOpen = false; toast('Merged ' + (chgWt()?.base || 'main'), 'No conflicts'); return renderChg(); }
    if (a === 'toggleConflict') { CH.conflict = !CH.conflict; CH.headerMoreOpen = false; CH.baseMoreOpen = false; return renderChg(); }
    if (a === 'rebaseAbort') { CH.conflict = false; toast('Rebase aborted'); return renderChg(); }
    if (a === 'rebaseContinue') { CH.conflict = false; toast('Rebase continued', 'All commits applied'); return renderChg(); }
    if (a === 'prevFile' || a === 'nextFile') {
      const shown = chgShown(), idx = shown.findIndex(x => x.p === CH.file);
      const next = idx + (a === 'nextFile' ? 1 : -1);
      if (shown[next]) { CH.file = shown[next].p; renderChg(); }
      return;
    }
    if (a === 'tree') { CH.tree = !CH.tree; return renderChg(); }
    if (a === 'tray') { CH.tray = !CH.tray; return renderChg(); }
    if (a === 'one' || a === 'all') { CH.view = a; chgSave(); renderChg(); if (a === 'all' && CH.file) { CH.hold = true; const sec = [...$('chdiff').querySelectorAll('.fsec')].find(x => x.dataset.sec === CH.file); if (sec) $('chdiff').scrollTop = sec.offsetTop; } return; }
    if (a === 'split') { CH.split = !CH.split; chgSave(); return renderChg(); }
    if (a === 'wrap') { CH.wrap = !chgWrapOn(); CH.moreOpen = false; chgSave(); return renderChg(); }
    if (a === 'ws') { CH.ws = !CH.ws; chgSave(); return renderChg(); }
    if (a === 'tests') { CH.tests = !CH.tests; chgSave(); return renderChg(); }
    if (a === 'dcancel') return chgDropDraft();
    if (a === 'dadd') return chgAddDraft();
    if (a === 'dsend') { if (chgAddDraft()) chgSend(); return; }
    if (a === 'send') return chgSend();
    // File viewer actions
    if (a === 'navBack') return chgNav(-1);
    if (a === 'navFwd') return chgNav(1);
    if (a === 'mdRendered') { CH.mdMode = 'rendered'; return renderChg(); }
    if (a === 'mdSource') { CH.mdMode = 'source'; return renderChg(); }
    if (a === 'mdDiff') { CH.mdMode = 'diff'; return renderChg(); }
    if (a === 'fmFile') { CH.fileMode = 'file'; return renderChg(); }
    if (a === 'fmDiff') { CH.fileMode = 'diff'; return renderChg(); }
    if (a === 'picZoom') { CH.picZoom = !CH.picZoom; return renderChg(); }
    if (a === 'fvMore') { CH.moreOpen = !CH.moreOpen; return renderChg(); }
    if (a === 'findOpen') { CH.moreOpen = false; return chgOpenFind(''); }
    if (a === 'findClose') return chgCloseFind();
    if (a === 'findNext') return chgApplyFind(1);
    if (a === 'findPrev') return chgApplyFind(-1);
    if (a === 'fvGoto') { CH.moreOpen = false; return chgOpenFind(':'); }
    if (a === 'fvEdit' && CH.viewer) { CH.moreOpen = false; toast('Opens in your editor', CH.viewer.path + (CH.viewer.line ? ':' + CH.viewer.line : '')); return renderChg(); }
    if (a === 'fvCopy' && CH.viewer) { CH.moreOpen = false; navigator.clipboard?.writeText(CH.viewer.path).catch(() => {}); toast('Copied path', CH.viewer.path); return renderChg(); }
    if (a === 'fvReveal' && CH.viewer) { CH.moreOpen = false; toast('Revealed in Finder', CH.viewer.path); return renderChg(); }
    if (a === 'fvBackToChanges') { CH.moreOpen = false; CH.viewer = null; return renderChg(); }
    return;
  }
  if (sc) { CH.scope = sc.dataset.chs; CH.turn = 0; CH.commitSha = null; CH.commitRange = null; return renderChg(); }
  if (f) {
    CH.file = f.dataset.chf; CH.closed[CH.file] = false; CH.hold = true;
    renderChg();
    if (CH.view === 'all') { const sec = [...$('chdiff').querySelectorAll('.fsec')].find(x => x.dataset.sec === CH.file); if (sec) $('chdiff').scrollTop = sec.offsetTop; }
    return;
  }
  if (fld) { CH.closed[fld.dataset.chfold] = !CH.closed[fld.dataset.chfold]; return renderChg(); }
  if (del) { CH.comments[chgWt().id] = chgCm().filter(c => c.id !== del.dataset.chdel); return renderChg(); }
  if (go) {
    const id = go.dataset.chgo;
    if (id === 'draft' && CH.draft) return chgGo(CH.draft.path, CH.draft.A);
    const c = chgCm().find(x => x.id === id);
    if (c) return chgGo(c.path, c.A);
    const pr = chgPrThreads().find(x => x.id === id);
    if (pr) return chgGo(pr.path, null);
    return;
  }
  if (ed) {
    if (hasText(CH.draft)) return chgNudge();
    const c = chgCm().find(x => x.id === ed.dataset.chedit); if (!c) return;
    CH.draft = { path: c.path, A: c.A, press: c.A.first, text: c.text, edit: c.id, fresh: true }; return renderChg();
  }
});

$('chg').addEventListener('input', e => {
  if (e.target.id === 'chta' && CH.draft) CH.draft.text = e.target.value;
  if (e.target.id === 'chfindInp') { CH.findQ = e.target.value; CH.findI = 0; chgApplyFind(0); }
});

$('chg').addEventListener('keydown', e => {
  if (e.target.id === 'chta' && !e.metaKey && !(e.ctrlKey && e.shiftKey)) {
    e.stopPropagation();
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); chgAddDraft(); }
    else if (e.key === 'Escape') { e.preventDefault(); chgDropDraft(); }
    return;
  }
  if (e.target.id === 'chfindInp') {
    const mod = e.metaKey || e.ctrlKey;
    e.stopPropagation();
    if (e.key === 'Escape') { e.preventDefault(); chgCloseFind(); return; }
    if (e.key === 'Enter') {
      e.preventDefault();
      if (CH.findQ.startsWith(':')) chgApplyFind('go');
      else chgApplyFind(e.shiftKey ? -1 : 1);
      return;
    }
    if (mod && e.code === 'KeyG') { e.preventDefault(); chgApplyFind(e.shiftKey ? -1 : 1); return; }
    return;
  }
  if (!CH.open) return;
  const mod = e.metaKey || e.ctrlKey;
  if (mod && e.code === 'KeyF') { e.preventDefault(); e.stopPropagation(); return chgOpenFind(''); }
  if (e.ctrlKey && !e.metaKey && e.code === 'KeyG') { e.preventDefault(); e.stopPropagation(); return chgOpenFind(':'); }
  if (mod && e.code === 'KeyG' && CH.findOpen) { e.preventDefault(); e.stopPropagation(); return chgApplyFind(e.shiftKey ? -1 : 1); }
  if (!mod && !e.altKey && (e.key === 't' || e.key === 'T') && !CH.viewer && !['INPUT', 'TEXTAREA'].includes(e.target.tagName)) {
    e.preventDefault(); e.stopPropagation();
    CH.byTurn = !CH.byTurn; return renderChg();
  }
  if (e.key === 'Escape') {
    e.stopPropagation();
    if (CH.moreOpen || CH.headerMoreOpen || CH.baseMoreOpen || CH.recipMenuOpen) {
      CH.moreOpen = CH.headerMoreOpen = CH.baseMoreOpen = CH.recipMenuOpen = false;
      return renderChg();
    }
    if (CH.findOpen) return chgCloseFind();
    return chgToggle(false);
  }
});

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
document.addEventListener('click', e => { if (e.target.closest('.wth .dstat')) setTimeout(() => chgToggle(true)); }, true);
if (new URLSearchParams(location.search).has('changes')) addEventListener('load', () => { S.sel[S.profile] = '7f3a9c21'; render(); chgToggle(true); });
