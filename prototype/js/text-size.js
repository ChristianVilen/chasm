// ---------- text size ----------
// ⌘= (⌘+) makes the whole UI a pixel larger, ⌘- a pixel smaller and ⌘0 sets it back, from
// anywhere but the armed prefix, a terminal included. Scales via root font-size / --scale
// rather than documentElement.style.zoom so 1px borders and radii stay crisp.
const TEXT = { base: 14, min: 11, max: 22, off: +localStorage.getItem('proto-text-offset') || 0 };
function textSize(off, quiet) {
  TEXT.off = Math.max(TEXT.min, Math.min(TEXT.max, TEXT.base + off)) - TEXT.base;
  localStorage.setItem('proto-text-offset', TEXT.off);
  const scale = (TEXT.base + TEXT.off) / TEXT.base;
  const root = document.documentElement;
  root.style.zoom = '';
  root.style.setProperty('--scale', String(scale));
  root.style.fontSize = (16 * scale) + 'px';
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
