// ---------- agy availability ----------
// chasm checks agy when it starts: missing, older than it supports, or fine
const agyOk = () => S.agyBin === 'ok';
const agyWhy = () => S.agyBin === 'old' ? 'agy 1.4.2 is older than 1.5.5, the oldest version chasm runs' : "agy isn't installed";
const agyFix = () => S.agyBin === 'old' ? 'Update agy' : 'Install the Antigravity CLI';
const agyTip = () => `${agyWhy()}. ${agyFix()} to use it.`;
// a project starts its next agent with the harness it used last; Claude Code until it has used another, or when agy
// can't run
const defHarness = w => { const h = (w && projOf(w).lastHarness) || 'claude'; return h === 'agy' && !agyOk() ? 'claude' : h; };
