// ---------- agy availability ----------
// chasm checks agy when it starts: missing, older than it supports, or fine
const agyOk = () => S.agyBin === 'ok';
const agyWhy = () => S.agyBin === 'old' ? 'agy 1.4.2 is older than 1.5.5, the oldest version chasm runs' : "agy isn't installed";
const agyFix = () => S.agyBin === 'old' ? 'Update agy' : 'Install the Antigravity CLI';
// A harness can't start in a profile when the profile's directory for it doesn't exist (chasm never creates one, so a
// typo doesn't look like a lost login), or, for agy, when the profile turns it off or agy itself can't run.
const HDIR = { claude: 'CLAUDE_CONFIG_DIR', codex: 'CODEX_HOME', pi: 'PI_CODING_AGENT_DIR' }, HBIN = { claude: 'claude', codex: 'codex', pi: 'pi' };
const harnWhy = (h, k = S.profile) => {
  const P = PROFILES[k];
  if (h === 'agy') return !P.agy ? `agy is off in the ${P.label} profile` : agyOk() ? '' : agyWhy();
  return P.missing === h ? `${hname(h)}'s directory ${P.env[HDIR[h]]} doesn't exist` : '';
};
const harnFix = (h, k = S.profile) => {
  const P = PROFILES[k];
  if (h === 'agy') return !P.agy ? `Turn it on under profiles.${k} in config.yaml` : agyFix();
  return `Sign in once with ${HDIR[h]}=${P.env[HDIR[h]]} ${HBIN[h]}, or fix the path in config.yaml`;
};
const harnOk = (h, k) => !harnWhy(h, k);
const harnTip = (h, k) => `${harnWhy(h, k)}. ${harnFix(h, k)}.`;
// a project starts its next agent with the harness it used last; Claude Code until it has used another, or when that
// one can't run in the profile
const defHarness = w => { const h = (w && projOf(w).lastHarness) || 'claude', list = availHarnesses(); return harnOk(h) ? h : list.find(x => harnOk(x)) || list[0] || 'claude'; };
