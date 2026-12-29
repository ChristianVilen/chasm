// ---------- global motion primitives ----------
// Matches crates/chasm-ui/src/{spin,fade,scroll_edges,tokens}.rs:
// - 7 working indicator styles with exact periods and 16x16 geometry
// - scroll-edge shadows (12px depth, scaling over first 12px of scroll + 120ms ease-out fade)
// - reduced-motion support

(function () {
  const DEPTH = 12;
  const SLACK = 0.5;
  const reducedMotion = () => window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  // Exact 7 working indicator styles matching crates/chasm-ui/src/spin.rs
  function workingGlyph(style, cls = '', title = 'Working') {
    const st = style || (typeof S !== 'undefined' && S.spinner) || 'spinner';
    const extra = cls ? ' ' + cls : '';
    const tAttr = title ? ` title="${esc(title)}"` : '';
    let svg = '';
    if (st === 'pulse-bars') {
      svg = '<svg viewBox="0 0 16 16" fill="currentColor">'
        + '<rect class="pb-bar pb-1" x="2.45" y="2.5" width="2.3" height="11" rx="1.15"/>'
        + '<rect class="pb-bar pb-2" x="6.85" y="2.5" width="2.3" height="11" rx="1.15"/>'
        + '<rect class="pb-bar pb-3" x="11.25" y="2.5" width="2.3" height="11" rx="1.15"/>'
        + '</svg>';
    } else if (st === 'neural-matrix') {
      const coords = [3.4, 8.0, 12.6];
      let dots = '';
      for (let r = 0; r < 3; r++) {
        for (let c = 0; c < 3; c++) {
          const delay = -Math.round(((r + c) / 4) * 0.65 * 1300);
          dots += `<circle cx="${coords[c]}" cy="${coords[r]}" r="1.4" style="animation-delay:${delay}ms"/>`;
        }
      }
      svg = `<svg viewBox="0 0 16 16" fill="currentColor">${dots}</svg>`;
    } else if (st === 'quad-stepper') {
      const cells = [[3.0, 3.0], [8.8, 3.0], [8.8, 8.8], [3.0, 8.8]];
      const rects = cells.map(([x, y], i) =>
        `<rect x="${x}" y="${y}" width="4.2" height="4.2" rx="1.15" style="animation-delay:${-Math.round((3 - i) * 275)}ms"/>`
      ).join('');
      svg = `<svg viewBox="0 0 16 16" fill="currentColor">${rects}</svg>`;
    } else if (st === 'braille-trace') {
      const dots = [[5.4, 3.3], [10.6, 3.3], [10.6, 8.0], [10.6, 12.7], [5.4, 12.7], [5.4, 8.0]];
      const circles = dots.map(([cx, cy], i) =>
        `<circle cx="${cx}" cy="${cy}" r="1.6" style="animation-delay:${-Math.round((5 - i) * 167)}ms"/>`
      ).join('');
      svg = `<svg viewBox="0 0 16 16" fill="currentColor">${circles}</svg>`;
    } else if (st === 'breathing-core') {
      svg = '<svg viewBox="0 0 16 16" fill="none">'
        + '<circle class="bc-ring" cx="8" cy="8" r="6" stroke="currentColor" stroke-width="1.5"/>'
        + '<circle class="bc-halo" cx="8" cy="8" r="4.7" fill="currentColor"/>'
        + '<circle class="bc-core" cx="8" cy="8" r="2.6" fill="currentColor"/>'
        + '</svg>';
    } else if (st === 'log-tail') {
      svg = '<svg viewBox="0 0 16 16" fill="currentColor" data-log-tail="1">'
        + '<rect class="lt-line" x="2.2" y="2.5" width="10.5" height="1.8" rx="0.9" opacity="0.35"/>'
        + '<rect class="lt-line" x="2.2" y="7.1" width="6.0" height="1.8" rx="0.9" opacity="0.60"/>'
        + '<rect class="lt-line" x="2.2" y="11.7" width="8.5" height="1.8" rx="0.9" opacity="1"/>'
        + '</svg>';
    } else {
      svg = '<svg viewBox="0 0 16 16" fill="none">'
        + '<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.75" stroke-opacity="0.22"/>'
        + '<path d="M8 2.5a5.5 5.5 0 0 1 5.5 5.5" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/>'
        + '</svg>';
    }
    return `<span class="wglyph wg-${esc(st)}${extra}"${tAttr} aria-hidden="true">${svg}</span>`;
  }

  // Exact log-tail 2100ms animation driver (matches spin.rs: 3 lines typing in on row 3 and scrolling up)
  const LT_WIDTHS = [10.5, 6.0, 8.5];
  const LT_YS = [3.4, 8.0, 12.6];
  const LT_OPS = [0.35, 0.60, 1.0];
  let ltRaf = null;
  function tickLogTails(now) {
    const svgs = document.querySelectorAll('svg[data-log-tail="1"]');
    if (!svgs.length || reducedMotion()) {
      ltRaf = null;
      return;
    }
    const t = (now % 2100) / 2100;
    const s = t * 3.0;
    const k = Math.floor(s) % 3;
    const f = s - Math.floor(s);
    const q = Math.max(0, Math.min(1, (f - 0.6) / 0.4));
    const sc = q * q * (3.0 - 2.0 * q);
    svgs.forEach(svg => {
      const rects = svg.children;
      for (let i = 0; i < 3 && i < rects.length; i++) {
        const full = LT_WIDTHS[(k + i) % 3];
        const w = i === 2 ? full * Math.min(1.0, f / 0.55) : full;
        const y = LT_YS[i] - 4.6 * sc;
        const nextOp = i > 0 ? LT_OPS[i - 1] : 0.0;
        const op = LT_OPS[i] + (nextOp - LT_OPS[i]) * sc;
        const r = rects[i];
        r.setAttribute('width', w < 0.05 ? '0' : w.toFixed(2));
        r.setAttribute('y', (y - 0.9).toFixed(2));
        r.setAttribute('opacity', (y + 0.9 > 0 && w >= 0.05 ? op : 0).toFixed(3));
      }
    });
    ltRaf = requestAnimationFrame(tickLogTails);
  }
  function ensureLogTailLoop() {
    if (!ltRaf && !reducedMotion() && document.querySelector('svg[data-log-tail="1"]')) {
      ltRaf = requestAnimationFrame(tickLogTails);
    }
  }

  // Global scroll-edge shadows matching crates/chasm-ui/src/scroll_edges.rs
  const tracked = new WeakMap();
  const activeLayers = new Set();

  function updateEdges(entry) {
    const { el, layer, top, bot, left, right, opts } = entry;
    if (!document.body.contains(el)) {
      layer.remove();
      activeLayers.delete(entry);
      return;
    }
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0 || getComputedStyle(el).visibility === 'hidden') {
      layer.style.display = 'none';
      return;
    }
    layer.style.display = 'block';
    layer.style.left = r.left + 'px';
    layer.style.top = r.top + 'px';
    layer.style.width = r.width + 'px';
    layer.style.height = r.height + 'px';
    const br = getComputedStyle(el).borderRadius;
    if (br) layer.style.borderRadius = br;

    const reachY = Math.min(DEPTH, r.height / 2);
    const reachX = Math.min(DEPTH, r.width / 2);
    const pastTop = el.scrollTop;
    const pastBot = Math.max(0, el.scrollHeight - el.clientHeight - el.scrollTop);
    const pastLeft = el.scrollLeft;
    const pastRight = Math.max(0, el.scrollWidth - el.clientWidth - el.scrollLeft);

    const calc = (enabled, past, reach) =>
      (!enabled || past <= SLACK) ? 0 : Math.min(1, (past - SLACK) / Math.max(SLACK, reach - SLACK));

    top.style.opacity = calc(opts.top, pastTop, reachY).toFixed(3);
    bot.style.opacity = calc(opts.bottom, pastBot, reachY).toFixed(3);
    left.style.opacity = calc(opts.left, pastLeft, reachX).toFixed(3);
    right.style.opacity = calc(opts.right, pastRight, reachX).toFixed(3);
  }

  function attachScrollEdges(el, options = {}) {
    if (!el || tracked.has(el)) {
      if (el && tracked.has(el)) updateEdges(tracked.get(el));
      return;
    }
    const opts = {
      top: options.top !== false,
      bottom: options.bottom !== false,
      left: options.left !== false,
      right: options.right !== false,
      zIndex: options.zIndex || null,
    };
    const layer = document.createElement('div');
    layer.className = 'se-layer';
    layer.setAttribute('aria-hidden', 'true');
    if (opts.zIndex) layer.style.zIndex = String(opts.zIndex);
    const top = document.createElement('i'); top.className = 'se-t';
    const bot = document.createElement('i'); bot.className = 'se-b';
    const left = document.createElement('i'); left.className = 'se-l';
    const right = document.createElement('i'); right.className = 'se-r';
    layer.append(top, bot, left, right);
    const modal = el.closest('.scrim, .peek');
    (modal || document.body).appendChild(layer);
    if (modal && !opts.zIndex) layer.style.zIndex = '20';

    const entry = { el, layer, top, bot, left, right, opts };
    tracked.set(el, entry);
    activeLayers.add(entry);

    let raf = 0;
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(() => { raf = 0; updateEdges(entry); });
    };
    el.addEventListener('scroll', schedule, { passive: true });
    if (typeof ResizeObserver !== 'undefined') {
      new ResizeObserver(schedule).observe(el);
    }
    const mo = new MutationObserver(schedule);
    mo.observe(el, { childList: true, subtree: true });
    schedule();
  }

  function refreshScrollEdges() {
    activeLayers.forEach(updateEdges);
  }

  const AUTO_SELECTORS = ['.list', '.conv', '.hilist', '.hiprev', '.setmain', '.chdiff', '.chtree'];
  function wireDefaultScrollEdges() {
    AUTO_SELECTORS.forEach(sel => {
      document.querySelectorAll(sel).forEach(el => attachScrollEdges(el));
    });
  }

  window.addEventListener('resize', refreshScrollEdges, { passive: true });
  document.addEventListener('DOMContentLoaded', () => {
    wireDefaultScrollEdges();
    ensureLogTailLoop();
  });
  window.addEventListener('load', () => {
    wireDefaultScrollEdges();
    refreshScrollEdges();
    ensureLogTailLoop();
  });

  // Observe DOM additions for log-tail indicators
  if (typeof MutationObserver !== 'undefined') {
    const bodyObs = new MutationObserver(() => { ensureLogTailLoop(); });
    document.addEventListener('DOMContentLoaded', () => {
      bodyObs.observe(document.body, { childList: true, subtree: true });
    });
  }

  window.ChasmMotion = {
    workingGlyph,
    attachScrollEdges,
    refreshScrollEdges,
    reducedMotion,
  };
})();
