// Runs in the app, asked through its debugger: the elements that React has
// on the screen, each with where it was written. It only reads.
(function () {
  var hook = globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__;
  var ui = globalThis.nativeFabricUIManager;
  if (!hook || !hook.getFiberRoots || !hook.renderers) return '{"why":"hook"}';
  if (!ui || !ui.measure) return '{"why":"architecture"}';
  var out = [], places = new Map(), stacks = [], seen = new Map(), cut = false;
  function name(type) {
    if (!type) return null;
    if (typeof type === 'string') return type;
    return type.displayName || type.name || name(type.render) || name(type.type) || null;
  }
  // Where the element was written. What makes elements comes first in the
  // stack, below a line that is always the same.
  function stack(fiber) {
    var from = fiber._debugStack;
    from = from && (typeof from === 'string' ? from : from.stack);
    if (!from) return null;
    var line = String(from).split('\n').slice(2, 3).join('').trim().slice(0, 1000);
    if (!places.has(line)) { places.set(line, stacks.length); stacks.push(line); }
    return places.get(line);
  }
  function text(props) {
    var held = props && props.children;
    if (typeof held === 'number') held = String(held);
    if (Array.isArray(held) && held.every(function (h) { return typeof h === 'string' || typeof h === 'number'; })) held = held.join('');
    return typeof held === 'string' ? held.slice(0, 200) : undefined;
  }
  function visit(fiber, parent) {
    for (; fiber; fiber = fiber.sibling) {
      if (out.length >= 5000) { cut = true; return; }
      var host = fiber.tag === 5, called = name(fiber.elementType || fiber.type), at = parent;
      if (called && (host || fiber.tag !== 3)) {
        var frame = null, props = fiber.memoizedProps || {}, source = fiber._debugSource;
        if (host) {
          try {
            ui.measure(fiber.stateNode.node, function (x, y, w, h, left, top) { frame = [left, top, w, h]; });
          } catch (e) {}
        }
        at = out.length;
        seen.set(fiber, at);
        if (fiber.alternate) seen.set(fiber.alternate, at);
        var owner = fiber._debugOwner;
        out.push({
          in: parent === null ? undefined : parent,
          name: String(called).slice(0, 200),
          host: host,
          frame: frame || undefined,
          text: host ? text(props) : undefined,
          id: typeof props.testID === 'string' ? props.testID.slice(0, 200) : undefined,
          by: seen.has(owner) ? seen.get(owner) : undefined,
          owner: owner ? String(name(owner.type) || owner.name || '').slice(0, 200) : undefined,
          stack: source ? undefined : stack(fiber),
          source: source ? [String(source.fileName), source.lineNumber || 0, source.columnNumber || 0] : undefined
        });
      }
      if (fiber.child) visit(fiber.child, at);
    }
  }
  hook.renderers.forEach(function (_, id) {
    hook.getFiberRoots(id).forEach(function (root) { visit(root.current.child, null); });
  });
  return JSON.stringify({ parts: out, stacks: stacks, cut: cut });
})()
