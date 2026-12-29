// ---------- sidebar motion engine ----------
// Mirrors crates/chasm-app/src/sidebar/{motion,ease,search_row}.rs and status_fade.rs.
// Always ON in the prototype while respecting prefers-reduced-motion: reduce.
(function () {
  const DUR = {
    GLIDE: 240,
    SELECT: 140,
    TRAIL: 140,
    ROWS: 160,
    FOCUS: 240,
    CHEVRON: 150,
    GLYPH: 200,
    POP: 460,
    RING: 600,
    TINT: 600,
    TITLE: 220,
    COUNT: 460,
    COUNT_ROLL: 260,
    COUNT_GLOW: 900,
    COUNT_LEAVE: 220,
  };
  const NEAR = 180;
  const COUNT_GAP = 6;

  const clamp01 = x => x < 0 ? 0 : x > 1 ? 1 : x;
  const easeOutCubic = t => 1 - Math.pow(1 - clamp01(t), 3);
  const easeOutQuad = t => { const r = 1 - clamp01(t); return 1 - r * r; };
  function spring(t) {
    const DAMPING = 0.67, TURN = 9.0;
    if (t >= 1) return 1;
    if (t <= 0) return 0;
    const turn = TURN * Math.sqrt(1 - DAMPING * DAMPING);
    const decay = Math.exp(-DAMPING * TURN * t);
    return 1 - decay * (Math.cos(turn * t) + (DAMPING * TURN / turn) * Math.sin(turn * t));
  }
  const popScale = s => s > 1 ? 1 + 2 * (s - 1) : 0.5 + 0.5 * s;

  const reduceMotionQuery = window.matchMedia?.('(prefers-reduced-motion: reduce)');
  const reducedMotion = () => !!(reduceMotionQuery && reduceMotionQuery.matches);

  // Draw at rest during synchronous initial page boot (matches real app Rest.holds)
  let booted = false;
  setTimeout(() => { booted = true; }, 0);

  // Input modality tracking for selection underlay (Glides / Crosses / Leaves)
  let lastInputWasKeyboard = false;
  document.addEventListener('keydown', e => {
    if (!e.metaKey && !e.ctrlKey && !e.altKey && ['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return;
    lastInputWasKeyboard = true;
  }, true);
  document.addEventListener('pointerdown', () => { lastInputWasKeyboard = false; }, true);

  // Longest Increasing Subsequence indices for FLIP lifting
  function lisSet(arr) {
    const n = arr.length;
    if (!n) return new Set();
    const tails = [], prev = new Array(n).fill(-1);
    for (let i = 0; i < n; i++) {
      let lo = 0, hi = tails.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (arr[tails[mid]] < arr[i]) lo = mid + 1; else hi = mid;
      }
      if (lo > 0) prev[i] = tails[lo - 1];
      tails[lo] = i;
    }
    const keep = new Set();
    for (let k = tails[tails.length - 1]; k !== undefined && k >= 0; k = prev[k]) keep.add(k);
    return keep;
  }

  // ---------- 1. Search-row attention count animations (search_row.rs) ----------
  const countState = {
    profile: null,
    items: [
      { was: 0, n: 0, from: 0, at: null },
      { was: 0, n: 0, from: 0, at: null },
    ],
    raf: null,
  };
  let attnCursor = { needs: -1, done: -1 };

  function countPart(c, now, span) {
    if (c.at === null) return 1;
    return clamp01((now - c.at) / span);
  }
  function countOpen(c, now) {
    if (c.n === 0) return c.from * (1 - easeOutCubic(countPart(c, now, DUR.COUNT_LEAVE)));
    return c.from + (1 - c.from) * spring(countPart(c, now, DUR.COUNT));
  }
  function countMoves(c, now) {
    return c.at !== null && countPart(c, now, DUR.COUNT_GLOW) < 1;
  }
  function countFace(c, now) {
    const open = countOpen(c, now);
    if (c.n === 0 && (open <= 0.01 || c.was === 0)) return null;
    const n = c.n === 0 ? c.was : c.n;
    const was = c.was === 0 ? n : c.was;
    const sp = spring(countPart(c, now, DUR.COUNT));
    const comes = c.was === 0 && c.n > 0;
    const rises = c.n > c.was;
    let pop = 1;
    if (comes) pop = popScale(sp);
    else if (rises) {
      const t = countPart(c, now, DUR.COUNT);
      pop = 1 + 0.2 * Math.sin(Math.PI * t) * (1 - t);
    }
    let glow = 0;
    if (rises) {
      const t = countPart(c, now, DUR.COUNT_GLOW);
      glow = Math.min(t / 0.12, 1) * (1 - t) * (1 - t);
    }
    return {
      was, n,
      roll: easeOutCubic(countPart(c, now, DUR.COUNT_ROLL)),
      open,
      opacity: c.n === 0 ? open * open : Math.min(open * 1.6, 1),
      pop,
      glow,
      leaves: c.n === 0,
    };
  }
  function countRestWidth(n) {
    const digits = String(n).length;
    return 2 + 14 + 12 + 5 + Math.ceil(digits * 7.6);
  }
  function renderAttentionCounts(now) {
    const host = $('attnCounts');
    if (!host) return false;
    const faces = countState.items.map(c => countFace(c, now));
    let html = '';
    const configs = [
      {
        id: 'attention-needs-you', cls: 'needs', tone: 'var(--wait)',
        icon: '<svg class="ac-ic" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.6 13.4 3.5v4.2c0 3.1-2.2 5.5-5.4 6.7-3.2-1.2-5.4-3.6-5.4-6.7V3.5z" fill="currentColor" fill-opacity=".16"/><path d="M5.7 8 7.4 9.7 10.5 6.4"/></svg>',
        tip: n => `${n} ${n === 1 ? 'agent is' : 'agents are'} waiting on an approval, an answer or a failure. Click for the next one`,
      },
      {
        id: 'attention-done', cls: 'done', tone: 'var(--done)',
        icon: '<svg class="ac-ic" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M5.5 8.2 7.2 9.9 10.6 6.3"/></svg>',
        tip: n => `${n} ${n === 1 ? 'agent' : 'agents'} finished a turn you haven\'t read. Click for the next one`,
      },
    ];
    let countsTotalWidth = 0;
    faces.forEach((face, i) => {
      if (!face) return;
      const cfg = configs[i];
      const full = countRestWidth(face.was) + (countRestWidth(face.n) - countRestWidth(face.was)) * face.roll;
      const w = Math.max(0, full * face.open);
      const gap = COUNT_GAP * Math.min(face.open, 1);
      countsTotalWidth += w + gap;
      const needs = i === 0;
      const borderPct = needs ? (30 + 40 * face.glow) : (60 * face.glow);
      const bgPct = needs ? (14 + 7 * face.glow) : (7 * face.glow);
      const borderStyle = needs
        ? `color-mix(in srgb, ${cfg.tone} ${borderPct.toFixed(1)}%, transparent)`
        : (face.glow > 0.005 ? `color-mix(in srgb, ${cfg.tone} ${borderPct.toFixed(1)}%, var(--border))` : 'var(--border)');
      const bgStyle = (needs || face.glow > 0.005)
        ? `color-mix(in srgb, ${cfg.tone} ${bgPct.toFixed(1)}%, transparent)`
        : 'transparent';
      const shadowStyle = face.glow > 0.005
        ? `0 0 10px 1px color-mix(in srgb, ${cfg.tone} ${(26 * face.glow).toFixed(1)}%, transparent)`
        : 'none';
      const popTransform = Math.abs(face.pop - 1) > 0.002 ? `transform:scale(${face.pop.toFixed(3)})` : '';
      let numHtml;
      if (face.was === face.n || face.roll >= 1) {
        numHtml = `<span class="ac-num">${face.n}</span>`;
      } else {
        const way = face.n > face.was ? 1 : -1;
        const gone = face.roll, left = 1 - face.roll;
        numHtml = `<span class="ac-num roll">`
          + `<span class="ac-cur" style="transform:translateY(${(way * 12 * left).toFixed(2)}px);opacity:${gone.toFixed(3)}">${face.n}</span>`
          + `<span class="ac-old" style="transform:translateY(${(-way * 12 * gone).toFixed(2)}px);opacity:${(left * left).toFixed(3)}">${face.was}</span>`
          + `</span>`;
      }
      html += `<button id="${cfg.id}" class="attn-pill ${cfg.cls}${face.leaves ? ' leaving' : ''}" data-attn="${needs ? 'needs' : 'done'}" title="${esc(cfg.tip(face.n))}" style="width:${w.toFixed(2)}px;margin-left:${gap.toFixed(2)}px;opacity:${face.opacity.toFixed(3)};border-color:${borderStyle};background:${bgStyle};box-shadow:${shadowStyle};${face.leaves ? 'pointer-events:none;' : ''}"><span class="ac-inner"><span class="ac-g" style="${popTransform}">${cfg.icon}</span>${numHtml}</span></button>`;
    });
    host.innerHTML = html;
    updateSearchFieldLayout(countsTotalWidth);
    return countState.items.some(c => countMoves(c, now));
  }

  function updateSearchFieldLayout(countsWidth = 0) {
    const row = $('searchRow'), inp = $('q'), kbd = $('searchKbd');
    if (!row || !inp) return;
    const room = (row.clientWidth || 260) - countsWidth;
    if (kbd) kbd.hidden = room < 140 + 8 + 15 + 10;
    inp.placeholder = room >= 140 ? 'Search sessions' : 'Search';
  }

  function updateAttentionCounts(needs, done) {
    const now = performance.now();
    const still = !booted || reducedMotion();
    const next = [needs, done];
    if (countState.profile !== S.profile || still) {
      countState.profile = S.profile;
      countState.items = next.map(n => ({ was: n, n, from: n > 0 ? 1 : 0, at: null }));
      if (countState.raf) { cancelAnimationFrame(countState.raf); countState.raf = null; }
      renderAttentionCounts(now);
      return;
    }
    let changed = false;
    for (let i = 0; i < 2; i++) {
      const c = countState.items[i];
      if (c.n !== next[i]) {
        countState.items[i] = { was: c.n, n: next[i], from: countOpen(c, now), at: now };
        changed = true;
      }
    }
    if (changed || countState.raf) {
      if (countState.raf) cancelAnimationFrame(countState.raf);
      const tick = () => {
        if (renderAttentionCounts(performance.now())) countState.raf = requestAnimationFrame(tick);
        else countState.raf = null;
      };
      if (renderAttentionCounts(now)) countState.raf = requestAnimationFrame(tick);
    } else {
      renderAttentionCounts(now);
    }
  }

  function cycleAttention(kind) {
    const all = profSessions().filter(s => live(s) && !s.snooze && !s.draft);
    const list = kind === 'needs'
      ? all.filter(needsYou)
      : all.filter(s => !needsYou(s) && waitOf(s) === 'done');
    if (!list.length) return;
    const curId = S.sel[S.profile];
    const idx = list.findIndex(s => s.id === curId);
    const nextIdx = idx >= 0 ? (idx + 1) % list.length : ((attnCursor[kind] + 1) % list.length);
    attnCursor[kind] = nextIdx;
    select(list[nextIdx].id);
  }

  document.addEventListener('click', e => {
    const btn = e.target.closest('[data-attn]');
    if (!btn) return;
    e.stopPropagation(); e.preventDefault();
    cycleAttention(btn.dataset.attn);
  });

  window.addEventListener('resize', () => {
    const host = $('attnCounts');
    updateSearchFieldLayout(host ? host.offsetWidth : 0);
  });

  // ---------- 2. Selection highlight underlay (motion.rs) ----------
  const lit = {
    selKey: null,
    rect: null,
    from: null, // { rect, at, way }
    raf: null,
  };
  let prevActiveWt = null;

  function ensureUnderlay() {
    const list = $('list');
    if (!list) return null;
    let u = list.querySelector(':scope > .sel-underlay');
    if (!u) {
      u = document.createElement('div');
      u.className = 'sel-underlay';
      u.setAttribute('aria-hidden', 'true');
      list.prepend(u);
    }
    return u;
  }

  function rectInList(el, list) {
    if (!el || !list) return null;
    const lr = list.getBoundingClientRect();
    const er = el.getBoundingClientRect();
    if (er.width === 0 && er.height === 0) return null;
    return {
      left: er.left - lr.left + list.scrollLeft,
      top: er.top - lr.top + list.scrollTop,
      width: er.width,
      height: er.height,
    };
  }

  function mix(a, b, t) { return a + (b - a) * t; }

  function paintUnderlay(now) {
    const u = ensureUnderlay();
    if (!u || !lit.rect) { if (u) u.innerHTML = ''; return false; }
    const at = lit.rect;
    const styleOf = (r, op) =>
      `left:${r.left.toFixed(1)}px;top:${r.top.toFixed(1)}px;width:${r.width.toFixed(1)}px;height:${r.height.toFixed(1)}px;opacity:${op.toFixed(3)}`;
    if (!lit.from) {
      u.innerHTML = `<div class="sel-pill" style="${styleOf(at, 1)}"></div>`;
      return false;
    }
    const t = easeOutCubic((now - lit.from.at) / DUR.SELECT);
    if (t >= 1) {
      lit.from = null;
      u.innerHTML = `<div class="sel-pill" style="${styleOf(at, 1)}"></div>`;
      return false;
    }
    const fr = lit.from.rect;
    if (lit.from.way === 'glides') {
      const cur = {
        left: mix(fr.left, at.left, t),
        top: mix(fr.top, at.top, t),
        width: mix(fr.width, at.width, t),
        height: mix(fr.height, at.height, t),
      };
      u.innerHTML = `<div class="sel-pill" style="${styleOf(cur, 1)}"></div>`;
    } else if (lit.from.way === 'crosses') {
      u.innerHTML = `<div class="sel-pill" style="${styleOf(fr, 1 - t)}"></div>`
        + `<div class="sel-pill" style="${styleOf(at, t)}"></div>`;
    } else {
      // leaves: new instant at 1.0, old fades out
      u.innerHTML = `<div class="sel-pill" style="${styleOf(fr, 1 - t)}"></div>`
        + `<div class="sel-pill" style="${styleOf(at, 1)}"></div>`;
    }
    return true;
  }

  function currentUnderlayRect(now) {
    if (!lit.from || lit.from.way !== 'glides' || !lit.rect) return lit.rect;
    const t = easeOutCubic((now - lit.from.at) / DUR.SELECT);
    const fr = lit.from.rect, at = lit.rect;
    return {
      left: mix(fr.left, at.left, t),
      top: mix(fr.top, at.top, t),
      width: mix(fr.width, at.width, t),
      height: mix(fr.height, at.height, t),
    };
  }

  function updateUnderlay() {
    const list = $('list');
    if (!list) return;
    const selEl = list.querySelector('.fa.sel:not(.multi-sel)');
    const newKey = selEl ? (selEl.dataset.mkey || selEl.dataset.sel || selEl.dataset.gowin || null) : null;
    const newRect = selEl ? rectInList(selEl, list) : null;
    const now = performance.now();
    if (!newRect || !newKey) {
      lit.selKey = null; lit.rect = null; lit.from = null;
      if (lit.raf) { cancelAnimationFrame(lit.raf); lit.raf = null; }
      paintUnderlay(now);
      return;
    }
    if (lit.selKey && lit.selKey !== newKey && lit.rect && booted && !reducedMotion()) {
      const fromRect = currentUnderlayRect(now) || lit.rect;
      const way = !lastInputWasKeyboard
        ? 'leaves'
        : Math.abs(fromRect.top - newRect.top) <= NEAR ? 'glides' : 'crosses';
      lit.from = { rect: fromRect, at: now, way };
    }
    lit.selKey = newKey;
    lit.rect = newRect;
    if (lit.raf) cancelAnimationFrame(lit.raf);
    const tick = () => {
      if (paintUnderlay(performance.now())) lit.raf = requestAnimationFrame(tick);
      else lit.raf = null;
    };
    if (paintUnderlay(now)) lit.raf = requestAnimationFrame(tick);
  }

  // ---------- 3. Hover fill trail (TRAIL = 140ms, cubic ease-out) ----------
  let lastHoveredRow = null;
  function spawnTrail(row) {
    if (!row || reducedMotion() || row.classList.contains('sel') || !document.body.contains(row)) return;
    const existing = row.querySelector(':scope > .hover-trail');
    if (existing) existing.remove();
    const trail = document.createElement('div');
    trail.className = 'hover-trail';
    row.prepend(trail);
    const start = performance.now();
    const step = () => {
      const t = (performance.now() - start) / DUR.TRAIL;
      if (t >= 1 || !trail.parentNode || row.matches(':hover') || row.classList.contains('sel')) {
        trail.remove();
        return;
      }
      trail.style.opacity = (1 - easeOutCubic(t)).toFixed(3);
      requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }
  document.addEventListener('pointerover', e => {
    const list = $('list');
    if (!list || !list.contains(e.target)) {
      if (lastHoveredRow) { spawnTrail(lastHoveredRow); lastHoveredRow = null; }
      return;
    }
    const row = e.target.closest('.fa');
    if (row === lastHoveredRow) return;
    if (lastHoveredRow) spawnTrail(lastHoveredRow);
    lastHoveredRow = row;
    if (row) {
      const existing = row.querySelector(':scope > .hover-trail');
      if (existing) existing.remove();
    }
  });
  document.addEventListener('pointerleave', () => {
    if (lastHoveredRow) { spawnTrail(lastHoveredRow); lastHoveredRow = null; }
  });

  // ---------- 4. Chevron turn memory (CHEVRON = 150ms, quad ease-out) ----------
  const chevAngles = new Map(); // key -> { open, angle, from, at }
  function animateChevrons() {
    const list = $('list');
    if (!list) return;
    const now = performance.now();
    const still = reducedMotion();
    list.querySelectorAll('[data-chev-key]').forEach(svgEl => {
      const key = svgEl.dataset.chevKey;
      const open = svgEl.dataset.chevOpen === '1';
      const target = open ? 90 : 0;
      const prev = chevAngles.get(key);
      if (!prev || still) {
        chevAngles.set(key, { open, angle: target, from: target, at: null });
        svgEl.style.transform = `rotate(${target}deg)`;
        return;
      }
      if (prev.open === open && prev.at === null) {
        svgEl.style.transform = `rotate(${target}deg)`;
        return;
      }
      let from = prev.angle;
      if (prev.open !== open) {
        if (prev.at !== null) {
          const p = clamp01((now - prev.at) / DUR.CHEVRON);
          from = prev.from + ((prev.open ? 90 : 0) - prev.from) * easeOutQuad(p);
        }
        chevAngles.set(key, { open, angle: from, from, at: now });
      }
      const st = chevAngles.get(key);
      const step = () => {
        if (!document.body.contains(svgEl)) return;
        const p = clamp01((performance.now() - st.at) / DUR.CHEVRON);
        const ang = st.from + (target - st.from) * easeOutQuad(p);
        st.angle = ang;
        svgEl.style.transform = `rotate(${ang.toFixed(2)}deg)`;
        if (p < 1) requestAnimationFrame(step);
        else { st.at = null; st.angle = target; svgEl.style.transform = `rotate(${target}deg)`; }
      };
      requestAnimationFrame(step);
    });
  }

  // ---------- 5. Status glyph crossfade, pop, ring, row tint, title crossfade ----------
  const sessionSnap = new Map(); // id -> { glyphKey, glyphHtml, tone, title, titled, wt }
  const activeStatus = new Map(); // id -> { fromHtml, toKey, tone, at, pops, rings, tintAt, tintTone }
  const activeTitle = new Map(); // id -> { fromTitle, toTitle, at }

  const WORKING_KEYS = new Set(['running', 'setup', 'queued']);
  const TINT_TONES = {
    done: 'var(--done)',
    approve: 'var(--wait)',
    ask: 'var(--ask)',
    failed: 'var(--fail)',
    limited: 'var(--wait)',
    interrupted: 'var(--wait)',
  };

  function noteSessionChanges() {
    const now = performance.now();
    const still = reducedMotion();
    const prof = profSessions();
    for (const s of prof) {
      const k = waitOf(s);
      const title = isUntitled(s) ? 'New session' : s.title;
      const titled = !isUntitled(s);
      const prev = sessionSnap.get(s.id);
      if (prev && booted && !still) {
        if (prev.title !== title && prev.titled) {
          activeTitle.set(s.id, { fromTitle: prev.title, toTitle: title, at: now });
        }
        const moved = prev.wt && prev.wt !== s.wt;
        if (prev.glyphKey !== k || moved) {
          const fromWorking = WORKING_KEYS.has(prev.glyphKey);
          const tone = TINT_TONES[k] || null;
          const pops = fromWorking && !!tone;
          const rings = pops && k !== 'done';
          const prevAct = activeStatus.get(s.id);
          const keptTint = prevAct && prevAct.tintAt && (now - prevAct.tintAt) < DUR.TINT
            ? { tintAt: prevAct.tintAt, tintTone: prevAct.tintTone } : null;
          activeStatus.set(s.id, {
            fromHtml: prev.glyphHtml,
            toKey: k,
            tone: tone || 'var(--accent)',
            at: now,
            pops,
            rings,
            tintAt: (moved || pops) ? now : (keptTint ? keptTint.tintAt : null),
            tintTone: (moved || pops) ? (tone || 'var(--accent)') : (keptTint ? keptTint.tintTone : null),
          });
        }
      }
      sessionSnap.set(s.id, {
        glyphKey: k,
        glyphHtml: statusIcon(s),
        tone: TINT_TONES[k] || 'var(--muted)',
        title,
        titled,
        wt: s.wt,
      });
    }
  }

  function applyStatusAndTitleAnimations() {
    if (reducedMotion()) return;
    const list = $('list');
    if (!list) return;
    const now = performance.now();

    // Status glyph crossfade + pop + ring + row tint
    for (const [sid, st] of activeStatus.entries()) {
      const maxDur = Math.max(st.rings ? DUR.RING : st.pops ? DUR.POP : DUR.GLYPH, st.tintAt ? DUR.TINT : 0);
      if (now - st.at >= maxDur && (!st.tintAt || now - st.tintAt >= DUR.TINT)) {
        activeStatus.delete(sid);
        continue;
      }
      const row = list.querySelector(`.fa[data-sel="${sid}"]`);
      if (!row) continue;

      // Row tint decay (TINT = 600ms, quad ease-out, starting at 20%)
      if (st.tintAt && now - st.tintAt < DUR.TINT) {
        const tint = document.createElement('div');
        tint.className = 'status-tint-layer';
        tint.style.background = st.tintTone;
        row.prepend(tint);
        const stepTint = () => {
          if (!document.body.contains(tint)) return;
          const p = (performance.now() - st.tintAt) / DUR.TINT;
          if (p >= 1) { tint.remove(); return; }
          tint.style.opacity = (0.2 * (1 - easeOutQuad(p))).toFixed(3);
          requestAnimationFrame(stepTint);
        };
        requestAnimationFrame(stepTint);
      }

      // Glyph crossfade + pop + ring
      const glyphDur = st.rings ? DUR.RING : st.pops ? DUR.POP : DUR.GLYPH;
      if (now - st.at < glyphDur) {
        const tic = row.querySelector('.l1 > .tic');
        if (tic) {
          const newHtml = tic.innerHTML;
          tic.classList.add('glyph-anim');
          tic.innerHTML = `<span class="gl-old">${st.fromHtml}</span><span class="gl-new">${newHtml}</span>${st.rings ? '<span class="gl-ring"></span>' : ''}`;
          const oldEl = tic.querySelector('.gl-old');
          const newEl = tic.querySelector('.gl-new');
          const ringEl = tic.querySelector('.gl-ring');
          if (ringEl) ringEl.style.borderColor = st.tone;
          const stepGlyph = () => {
            if (!document.body.contains(tic)) return;
            const elapsed = performance.now() - st.at;
            if (elapsed >= glyphDur) {
              tic.classList.remove('glyph-anim');
              tic.innerHTML = newHtml;
              return;
            }
            const gt = easeOutQuad(elapsed / DUR.GLYPH);
            oldEl.style.opacity = (1 - gt).toFixed(3);
            newEl.style.opacity = gt.toFixed(3);
            if (st.pops) {
              const sc = popScale(spring(clamp01(elapsed / DUR.POP)));
              newEl.style.transform = `scale(${sc.toFixed(3)})`;
            }
            if (ringEl) {
              const rt = clamp01(elapsed / DUR.RING);
              const wide = 1.1 + 0.5 * easeOutCubic(rt);
              const side = 14 * wide;
              const off = 14 * ((1 - wide) / 2);
              ringEl.style.width = side.toFixed(2) + 'px';
              ringEl.style.height = side.toFixed(2) + 'px';
              ringEl.style.top = off.toFixed(2) + 'px';
              ringEl.style.left = off.toFixed(2) + 'px';
              ringEl.style.opacity = (0.7 * (1 - rt)).toFixed(3);
            }
            requestAnimationFrame(stepGlyph);
          };
          requestAnimationFrame(stepGlyph);
        }
      }
    }

    // Title crossfade (TITLE = 220ms, cubic ease-out, old fades out by 50%)
    for (const [sid, tt] of activeTitle.entries()) {
      if (now - tt.at >= DUR.TITLE) { activeTitle.delete(sid); continue; }
      const row = list.querySelector(`.fa[data-sel="${sid}"]`);
      const titleEl = row && row.querySelector('.ftt');
      if (!titleEl) continue;
      titleEl.classList.add('title-xfade');
      titleEl.innerHTML = `<span class="tt-new">${esc(tt.toTitle)}</span><span class="tt-old">${esc(tt.fromTitle)}</span>`;
      const newSpan = titleEl.querySelector('.tt-new');
      const oldSpan = titleEl.querySelector('.tt-old');
      const stepTitle = () => {
        if (!document.body.contains(titleEl)) return;
        const p = (performance.now() - tt.at) / DUR.TITLE;
        if (p >= 1) {
          titleEl.classList.remove('title-xfade');
          titleEl.textContent = tt.toTitle;
          activeTitle.delete(sid);
          return;
        }
        const t = easeOutCubic(p);
        newSpan.style.opacity = t.toFixed(3);
        oldSpan.style.opacity = Math.max(0, 1 - 2 * t).toFixed(3);
        requestAnimationFrame(stepTitle);
      };
      requestAnimationFrame(stepTitle);
    }
  }

  // ---------- 6. Snapshot / Diff / FLIP / Fold / Focus / Compact Morph ----------
  let beforeSnap = null;
  const activeGlides = new WeakMap();

  function captureBefore() {
    noteSessionChanges();
    const list = $('list');
    if (!booted || !list || reducedMotion() || !list.children.length) {
      beforeSnap = null;
      return;
    }
    const items = new Map();
    const orderByParent = new Map();
    const listRect = list.getBoundingClientRect();
    list.querySelectorAll('[data-mkey]').forEach(el => {
      if (el.classList.contains('m-exiting')) return;
      const key = el.dataset.mkey;
      const parentKey = el.parentElement?.closest('[data-mkey]')?.dataset.mkey || '__root__';
      const r = el.getBoundingClientRect();
      items.set(key, {
        key,
        parentKey,
        top: r.top - listRect.top + list.scrollTop,
        height: r.height,
        html: el.outerHTML,
        nextKey: el.nextElementSibling?.dataset?.mkey || null,
        kind: el.dataset.mkind || 'row',
      });
      if (!orderByParent.has(parentKey)) orderByParent.set(parentKey, []);
      orderByParent.get(parentKey).push(key);
    });
    const foldedProjects = new Set();
    list.querySelectorAll('.fp[data-proj]').forEach(el => {
      if (el.dataset.folded === '1') foldedProjects.add(el.dataset.proj);
    });
    const activeWtEl = list.querySelector('.wtc.on[data-wt-id]');
    prevActiveWt = activeWtEl ? activeWtEl.dataset.wtId : null;
    beforeSnap = {
      profile: S.profile,
      focused: focused(),
      compact: !!S.compactWorktrees,
      items,
      orderByParent,
      foldedProjects,
    };
  }

  function animateHeight(el, fromH, toH, fromOp, toOp, dur, onDone) {
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      el.style.overflow = '';
      el.style.height = '';
      el.style.opacity = '';
      el.style.marginTop = '';
      el.style.marginBottom = '';
      if (onDone) onDone();
    };
    el.style.overflow = 'hidden';
    el.style.height = fromH + 'px';
    el.style.opacity = String(fromOp);
    if (toH === 0) { el.style.marginTop = '0px'; el.style.marginBottom = '0px'; }
    const start = performance.now();
    const step = () => {
      if (finished || !document.body.contains(el)) return finish();
      const p = clamp01((performance.now() - start) / dur);
      const t = easeOutCubic(p);
      el.style.height = (fromH + (toH - fromH) * t).toFixed(2) + 'px';
      el.style.opacity = (fromOp + (toOp - fromOp) * t).toFixed(3);
      if (p < 1) requestAnimationFrame(step);
      else finish();
    };
    requestAnimationFrame(step);
    setTimeout(finish, dur + 50);
  }

  function animateGlide(el, deltaY, lifted) {
    if (Math.abs(deltaY) < 0.75) return;
    const prev = activeGlides.get(el);
    if (prev) prev.cancelled = true;
    const token = { cancelled: false };
    activeGlides.set(el, token);
    if (lifted) el.classList.add('m-lifted');
    const finish = () => {
      if (token.cancelled) return;
      token.cancelled = true;
      el.style.transform = '';
      el.classList.remove('m-lifted');
      activeGlides.delete(el);
    };
    const start = performance.now();
    el.style.transform = `translateY(${deltaY.toFixed(2)}px)`;
    const step = () => {
      if (token.cancelled || !document.body.contains(el)) {
        el.classList.remove('m-lifted');
        return;
      }
      const p = clamp01((performance.now() - start) / DUR.GLIDE);
      const left = 1 - easeOutCubic(p);
      if (p >= 1) return finish();
      el.style.transform = `translateY(${(deltaY * left).toFixed(2)}px)`;
      requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
    setTimeout(finish, DUR.GLIDE + 50);
  }

  function animateAfter() {
    const list = $('list');
    if (!list) return;
    ensureUnderlay();
    animateChevrons();
    applyStatusAndTitleAnimations();
    updateUnderlay();

    const snap = beforeSnap;
    beforeSnap = null;
    if (!snap || snap.profile !== S.profile || reducedMotion()) return;

    const focusChanged = snap.focused !== focused();
    const compactChanged = snap.compact !== !!S.compactWorktrees;
    const rowDur = focusChanged ? DUR.FOCUS : DUR.ROWS;
    const listRect = list.getBoundingClientRect();

    // Collect after elements
    const afterMap = new Map();
    const afterOrderByParent = new Map();
    list.querySelectorAll('[data-mkey]').forEach(el => {
      const key = el.dataset.mkey;
      const parentKey = el.parentElement?.closest('[data-mkey]')?.dataset.mkey || '__root__';
      const r = el.getBoundingClientRect();
      afterMap.set(key, { el, parentKey, top: r.top - listRect.top + list.scrollTop, height: r.height });
      if (!afterOrderByParent.has(parentKey)) afterOrderByParent.set(parentKey, []);
      afterOrderByParent.get(parentKey).push(key);
    });

    // 1. Folded project summary fade-in (160ms) when project transitions unfolded -> folded
    list.querySelectorAll('.fp[data-proj]').forEach(el => {
      const pid = el.dataset.proj;
      if (el.dataset.folded === '1' && !snap.foldedProjects.has(pid)) {
        el.querySelectorAll('.pips, .fsum, .npill').forEach(sub => {
          sub.style.opacity = '0';
          const start = performance.now();
          const step = ts => {
            if (!document.body.contains(sub)) return;
            const p = clamp01((ts - start) / DUR.ROWS);
            sub.style.opacity = easeOutCubic(p).toFixed(3);
            if (p < 1) requestAnimationFrame(step);
            else sub.style.opacity = '';
          };
          requestAnimationFrame(step);
        });
      }
    });

    // 2. Active worktree card frame fade (SELECT = 140ms)
    const curActiveWtEl = list.querySelector('.wtc.on[data-wt-id]');
    const curActiveWt = curActiveWtEl ? curActiveWtEl.dataset.wtId : null;
    if (prevActiveWt && prevActiveWt !== curActiveWt) {
      if (curActiveWtEl) {
        curActiveWtEl.classList.add('wtc-fade-in');
        setTimeout(() => curActiveWtEl.classList.remove('wtc-fade-in'), DUR.SELECT + 20);
      }
      const oldWtEl = list.querySelector(`.wtc[data-wt-id="${prevActiveWt}"]`);
      if (oldWtEl && !oldWtEl.classList.contains('on')) {
        oldWtEl.classList.add('wtc-fade-out');
        setTimeout(() => oldWtEl.classList.remove('wtc-fade-out'), DUR.SELECT + 20);
      }
    }

    // 3. Compact-row <-> expanded-card morph (160ms)
    if (compactChanged) {
      list.querySelectorAll('.wtc[data-mkey]').forEach(el => {
        const b = snap.items.get(el.dataset.mkey);
        if (!b) return;
        const afterH = el.getBoundingClientRect().height;
        if (Math.abs(afterH - b.height) > 1) {
          animateHeight(el, b.height, afterH, 1, 1, DUR.ROWS);
        }
      });
    }

    // 4. Entering elements (only top-most entering nodes so children don't double-animate)
    const enteringKeys = new Set();
    for (const [key, info] of afterMap) {
      if (!snap.items.has(key)) enteringKeys.add(key);
    }
    for (const key of enteringKeys) {
      const info = afterMap.get(key);
      if (enteringKeys.has(info.parentKey)) continue;
      if (info.height > 0) animateHeight(info.el, 0, info.height, 0, 1, rowDur);
    }

    // 5. Exiting elements (top-most exiting nodes whose parent still exists)
    const exitingKeys = new Set();
    for (const [key] of snap.items) {
      if (!afterMap.has(key)) exitingKeys.add(key);
    }
    for (const key of exitingKeys) {
      const b = snap.items.get(key);
      if (exitingKeys.has(b.parentKey)) continue;
      if (b.height <= 0) continue;
      const parentEl = b.parentKey === '__root__' ? list : afterMap.get(b.parentKey)?.el;
      if (!parentEl) continue;
      const tpl = document.createElement('template');
      tpl.innerHTML = b.html.trim();
      const ghost = tpl.content.firstElementChild;
      if (!ghost) continue;
      ghost.classList.add('m-exiting');
      ghost.removeAttribute('data-mkey');
      ghost.querySelectorAll('[data-mkey]').forEach(n => n.removeAttribute('data-mkey'));
      const anchor = b.nextKey && afterMap.get(b.nextKey)?.el;
      if (anchor && anchor.parentElement === parentEl) parentEl.insertBefore(ghost, anchor);
      else parentEl.appendChild(ghost);
      animateHeight(ghost, b.height, 0, 1, 0, rowDur, () => ghost.remove());
    }

    // 6. FLIP glide (GLIDE = 240ms) with LIS lifting for surviving items that reordered or moved.
    // Subtract ancestor total deltaY so children inside a gliding parent never double-translate.
    if (!focusChanged && !compactChanged) {
      const totalDy = new Map();
      for (const [parentKey, afterKeys] of afterOrderByParent) {
        const beforeKeys = snap.orderByParent.get(parentKey);
        if (!beforeKeys) continue;
        const beforeIdx = new Map(beforeKeys.map((k, i) => [k, i]));
        const surviving = afterKeys.filter(k => beforeIdx.has(k));
        if (surviving.length < 2) continue;
        const oldIndices = surviving.map(k => beforeIdx.get(k));
        const stationary = lisSet(oldIndices);
        const reordered = stationary.size < surviving.length;
        const parentDy = totalDy.get(parentKey) || 0;
        surviving.forEach((key, idx) => {
          const b = snap.items.get(key);
          const a = afterMap.get(key);
          if (!b || !a) return;
          const dy = b.top - a.top;
          totalDy.set(key, dy);
          const localDy = dy - parentDy;
          if (Math.abs(localDy) >= 1) {
            const lifted = reordered && !stationary.has(idx);
            animateGlide(a.el, localDy, lifted);
          }
        });
      }
    }
  }

  window.SidebarMotion = {
    DUR,
    captureBefore,
    animateAfter,
    updateAttentionCounts,
    updateSearchFieldLayout,
    cycleAttention,
    reducedMotion,
    spring,
    popScale,
    easeOutCubic,
    easeOutQuad,
  };
})();
