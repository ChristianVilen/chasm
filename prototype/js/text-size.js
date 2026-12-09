// ---------- text size ----------
// ⌘= (⌘+) makes the whole UI a pixel larger, ⌘- a pixel smaller and ⌘0 sets it back, like a browser's zoom, from
// anywhere but the armed prefix, a terminal included. The size is 14 by default, between 11 and 22, and is kept
// across reloads.
const TEXT = { base: 14, min: 11, max: 22, off: +localStorage.getItem('proto-text-offset') || 0 };
function textSize(off, quiet) {
  TEXT.off = Math.max(TEXT.min, Math.min(TEXT.max, TEXT.base + off)) - TEXT.base;
  localStorage.setItem('proto-text-offset', TEXT.off);
  document.documentElement.style.zoom = (TEXT.base + TEXT.off) / TEXT.base;
  dispatchEvent(new Event('resize'));
  if (!quiet) toast('Text size ' + (TEXT.base + TEXT.off), TEXT.off ? '⌘0 sets it back' : 'The configured size');
}
textSize(TEXT.off, true);
document.addEventListener('keydown', e => {
  if (!e.metaKey || e.ctrlKey || e.altKey || S.prefix) return;
  const step = e.key === '=' || e.key === '+' ? 1 : e.key === '-' ? -1 : 0;
  if (!step && e.key !== '0') return;
  e.preventDefault(); e.stopImmediatePropagation();
  textSize(step ? TEXT.off + step : 0);
}, true);
