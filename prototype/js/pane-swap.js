// ---------- swapping and rotating panes ----------
// swap-prev / swap-next trade places with the next pane in reading order (wrapping), swap-left/down/up/right with the
// pane that moving focus there would reach, rotate-panes moves every pane on one place. The active pane goes with its
// content, so the focus follows it. Each is blocked as the app words it when there is nothing to trade with.
const nodesOf = n => n.k === 'split' ? [...nodesOf(n.a), ...nodesOf(n.b)] : [n];
const refill = (n, q) => { if (n.k !== 'split') return q.shift(); n.a = refill(n.a, q); n.b = refill(n.b, q); return n; };
function paneReorder(order) {
  const L = curLayout(), at = nodesOf(L.root);
  L.root = refill(L.root, order(at)); L.zoom = false; syncPanes(); renderList();
}
function paneSwapWith(id) {
  const L = curLayout(), ids = leavesOf(L.root), a = ids.indexOf(L.focus), b = ids.indexOf(id);
  if (a < 0 || b < 0 || a === b) return;
  paneReorder(ns => { ns = ns.slice(); [ns[a], ns[b]] = [ns[b], ns[a]]; return ns; });
}
const paneSwapStep = d => { const L = curLayout(), ids = leavesOf(L.root); paneSwapWith(ids[(ids.indexOf(L.focus) + d + ids.length) % ids.length]); };
const paneSwapDir = (dx, dy) => { const to = paneNear(dx, dy); if (to) paneSwapWith(to); };
const paneRotate = () => paneReorder(ns => [ns[ns.length - 1], ...ns.slice(0, -1)]);
const whySwap = (dx, dy, side) => () => whyPanes() || (paneNear(dx, dy) ? '' : `No pane ${side} to swap with`);
