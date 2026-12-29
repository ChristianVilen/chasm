// ---------- action palette ----------
// ⌘⇧P, or ⌃F ; as tmux's command prompt, lists every command with the keys that run it now, so a command without a
// key is still one search away and every row teaches its key. Each command is named as the config file names it.
const PAL_GROUPS = ['Windows', 'Panes', 'Agents', 'Worktrees', 'View', 'Popups', 'Scripts', 'App'];
// why a command can't run where you are now; '' when it can. The palette lists it anyway, with this reason.
const whyWt = () => { const w = curWt(); return !w ? 'No worktree is selected' : w.deleted ? 'This worktree was removed' : ''; };
const whyWin = () => whyWt() || (curLayout() ? '' : 'This worktree has no window open');
const whyWins = () => whyWin() || (winsOf(curWt()).list.length < 2 ? 'This worktree has one window' : '');
const whyPanes = () => whyWin() || (leavesOf(curLayout().root).length < 2 ? 'This window has one pane' : '');
const whyTerm = () => whyWin() || (TERMS[curLayout().focus] ? '' : 'The selected pane is the chat, not a terminal');
const hasVisit = step => {
  if (typeof visits === 'undefined' || typeof visitIndex === 'undefined') return false;
  for (let i = visitIndex + step; visits[i]; i += step) {
    const { profile, w, node } = visits[i];
    if (!PROFILES[profile] || w.deleted || !WORKTREES.includes(w)) continue;
    const W = winsOf(w), tab = W.list.findIndex(L => leafNode(L.root, leafId(node)) === node);
    if (tab < 0 || (node.sid && !SESSIONS.some(s => s.id === node.sid && live(s) && !s.hidden))) continue;
    return true;
  }
  return false;
};
const tabStep = d => () => { const W = winsOf(curWt()); winGo((W.cur + d + W.list.length) % W.list.length); };
const moveProjectStep = dir => () => {
  const projs = PROJECTS.filter(p => p.profile === S.profile);
  const i = projs.findIndex(p => p.id === curProj()); if (i < 0) return;
  const j = i + dir; if (j < 0 || j >= projs.length) return;
  const ai = PROJECTS.indexOf(projs[i]), bi = PROJECTS.indexOf(projs[j]);
  [PROJECTS[ai], PROJECTS[bi]] = [PROJECTS[bi], PROJECTS[ai]];
  renderChrome(); renderList();
};
const CMDS = [
  { id: 'annotate-page', t: 'Annotate the local page', g: 'Panes', kw: 'browser region screenshot', run: () => annotatePage(), why: () => $('localPage')?.querySelector('[data-mark]:enabled') ? '' : 'Open a local page first' },
  { id: 'toggle-browser', t: 'Toggle browser preview', g: 'Panes', kw: 'web local page preview', run: () => typeof toggleBrowser === 'function' ? toggleBrowser() : $('mhead').querySelector('[data-page-toggle]')?.click() || toast('Browser preview', 'Open an agent chat to preview a local page') },
  { id: 'toggle-browser-notes', t: 'Toggle browser notes', g: 'Panes', kw: 'annotate markup comments page', run: () => typeof toggleBrowserNotes === 'function' ? toggleBrowserNotes() : toast('Browser notes', 'No browser annotations open') },
  { id: 'reopen-side-chat', t: 'Reopen side chat', g: 'Agents', run: reopenSide },
  { id: 'edit-last-prompt', t: 'Rewind to an earlier prompt…', g: 'Agents', kw: 'edit undo prompt rewind', run: () => openRewind(current()), why: () => canOpenRewind(current()) ? '' : 'No editable prompt here' },
  { id: 'open-project', t: 'Open project…', g: 'Windows', kw: 'folder directory repo add', run: () => typeof openLauncher === 'function' ? openLauncher('project') : openLauncher() },
  { id: 'switch-project', t: 'Switch project…', g: 'Windows', kw: 'jump project picker', run: () => openPicker() },
  { id: 'last-project', t: 'Last project', g: 'Windows', kw: 'previous recent back', run: () => { if (S.prevProj && PROJECTS.some(p => p.id === S.prevProj && p.profile === S.profile)) jump(S.prevProj); else toast('No previous project'); } },
  { id: 'move-project-up', t: 'Move project up', g: 'Windows', kw: 'reorder sidebar', run: moveProjectStep(-1) },
  { id: 'move-project-down', t: 'Move project down', g: 'Windows', kw: 'reorder sidebar', run: moveProjectStep(1) },
  { id: 'new-shell-tab', t: 'New shell window', g: 'Windows', kw: 'terminal tab create', run: newWindow, why: whyWt },
  { id: 'new-agent-tab', t: 'New agent window', g: 'Windows', kw: 'session tab create claude', run: () => newAgent(), why: whyWt },
  { id: 'new-shell-in', t: 'New shell window in…', g: 'Windows', kw: 'terminal tab worktree project', run: () => openLauncher(null, false, 'term') },
  { id: 'new-agent-in', t: 'Open agent in project…', g: 'Windows', kw: 'session tab worktree project new', run: () => openLauncher() },
  { id: 'choose-window', t: 'Choose a window', g: 'Windows', kw: 'tree switch tab jump', run: () => openPicker(true) },
  { id: 'next-tab', t: 'Next window', g: 'Windows', kw: 'tab', run: tabStep(1), why: whyWins },
  { id: 'prev-tab', t: 'Previous window', g: 'Windows', kw: 'tab', run: tabStep(-1), why: whyWins },
  { id: 'last-tab', t: 'Last window', g: 'Windows', kw: 'tab recent toggle back', run: () => winGo(winsOf(curWt()).prev), why: () => whyWin() || (winsOf(curWt()).prev === winsOf(curWt()).cur || !winsOf(curWt()).list[winsOf(curWt()).prev] ? 'No window was selected before this' : '') },
  { id: 'rename-tab', t: 'Rename window', g: 'Windows', kw: 'tab title', run: renameWin, why: whyWin },
  { id: 'close-tab', t: 'Close window', g: 'Windows', kw: 'tab kill', run: () => dropWin(curWt(), winsOf(curWt()).cur), why: whyWin },
  { id: 'navigate-back', t: 'Back', g: 'Windows', run: () => navigate(-1), why: () => hasVisit(-1) ? '' : 'No previous chat or terminal.' },
  { id: 'navigate-forward', t: 'Forward', g: 'Windows', run: () => navigate(1), why: () => hasVisit(1) ? '' : 'No next chat or terminal.' },
  { id: 'split-right', t: 'Split right', g: 'Panes', kw: 'shell vertical beside', run: () => paneSplit('row'), why: whyWin },
  { id: 'split-down', t: 'Split down', g: 'Panes', kw: 'shell horizontal below', run: () => paneSplit('col'), why: whyWin },
  { id: 'split-agent-right', t: 'Split right with an agent', g: 'Panes', kw: 'vertical beside', run: () => newAgent('row'), why: whyWin },
  { id: 'split-agent-down', t: 'Split down with an agent', g: 'Panes', kw: 'horizontal below', run: () => newAgent('col'), why: whyWin },
  { id: 'next-pane', t: 'Next pane', g: 'Panes', kw: 'cycle focus', run: () => paneCycle(1), why: whyPanes },
  { id: 'prev-pane', t: 'Previous pane', g: 'Panes', kw: 'cycle focus', run: () => paneCycle(-1), why: whyPanes },
  { id: 'swap-prev', t: 'Swap with the previous pane', g: 'Panes', kw: 'move reorder', run: () => paneSwapStep(-1), why: whyPanes },
  { id: 'swap-next', t: 'Swap with the next pane', g: 'Panes', kw: 'move reorder', run: () => paneSwapStep(1), why: whyPanes },
  ...[['left', -1, 0, 'to the left'], ['down', 0, 1, 'below'], ['up', 0, -1, 'above'], ['right', 1, 0, 'to the right']].map(([d, x, y, side]) => (
    { id: 'swap-' + d, t: `Swap with the pane ${side}`, g: 'Panes', kw: 'move reorder', run: () => paneSwapDir(x, y), why: whySwap(x, y, side) })),
  { id: 'rotate-panes', t: 'Rotate panes', g: 'Panes', kw: 'move reorder shift cycle', run: paneRotate, why: whyPanes },
  ...[['left', -1, 0], ['down', 0, 1], ['up', 0, -1], ['right', 1, 0]].flatMap(([d, x, y]) => [
    { id: 'focus-' + d, t: `Focus the pane ${d === 'down' ? 'below' : d === 'up' ? 'above' : 'to the ' + d}`, g: 'Panes', kw: 'move select ' + d, run: () => paneDir(x, y), why: whyPanes },
    { id: 'resize-' + d, t: `Move the divider ${d}`, g: 'Panes', kw: 'resize grow shrink ' + d, run: () => paneGrow(x, y), why: whyPanes }]),
  { id: 'toggle-zoom', t: () => curLayout()?.zoom ? 'Unzoom pane' : 'Zoom pane', g: 'Panes', kw: 'maximise fullscreen', run: () => paneAct('zoom', curLayout().focus), why: whyPanes },
  { id: 'close-pane', t: 'Close pane', g: 'Panes', kw: 'kill', run: () => paneClose(curLayout().focus), why: () => whyWin() || (curLayout().focus === 'chat' ? 'The chat pane closes with its window' : '') },
  { id: 'close-terminal', t: 'Close terminal', g: 'Panes', kw: 'shell kill', run: () => paneClose(curLayout().focus), why: whyTerm },
  { id: 'toggle-popup', t: 'Popup shell', g: 'Panes', kw: 'scratch floating terminal', run: popShell, why: () => curWt() ? '' : 'A popup shell opens in a worktree, and this selection has none.' },
  { id: 'next-attention', t: 'Next agent that needs you', g: 'Agents', kw: 'attention waiting approval finished', run: nextAttention, why: () => SESSIONS.some(s => live(s) && !s.draft && !s.snooze && attnRank(s) < 2) ? '' : 'No agent is waiting or finished unread' },
  { id: 'rename-session', t: 'Rename session', g: 'Agents', kw: 'title name agent', run: () => renameSession(), why: () => current() ? '' : 'No session is shown to rename.' },
  { id: 'copy-session-link', t: 'Copy session link', g: 'Agents', kw: 'url share deep link', run: () => { const s = current(); if (!s) return; const url = `chasm://session/${s.id}`; navigator.clipboard?.writeText(url).catch(() => {}); toast('Copied session link', url); }, why: () => current() ? '' : 'No session is shown.' },
  { id: 'copy-debug-info', t: 'Copy session debug info', g: 'Agents', kw: 'bug report diagnostics ids paths transcript', run: () => copyDebugInfo(), why: () => S.offline ? "chasmd isn't connected; it knows the session's details." : current() ? '' : 'No session is shown.' },
  { id: 'show-history', t: 'Show history', g: 'Agents', kw: 'past sessions archive browse', run: () => openHistory() },
  { id: 'search', t: 'Search past sessions', g: 'Agents', kw: 'history resume continue transcript', run: openSearch },
  { id: 'focus-composer', t: 'Focus composer', g: 'Agents', kw: 'input prompt type message', run: () => $('input')?.focus(), why: () => current() ? '' : 'No session is open.' },
  { id: 'attach-files', t: 'Attach files…', g: 'Agents', kw: 'image upload file picker', run: () => typeof openAttachPicker === 'function' ? openAttachPicker() : $('attachFile')?.click(), why: () => current() ? '' : 'No session is open.' },
  { id: 'stop-turn', t: 'Stop turn', g: 'Agents', kw: 'cancel abort interrupt', run: () => stop(current()), why: () => current() && busy(current()) ? '' : 'No turn is running.' },
  { id: 'fork-session', t: 'Fork session', g: 'Agents', kw: 'branch duplicate split conversation', run: () => { const s = current(); const f = fork(s, s.msgs.length - 1); select(f.id); toast('Forked session', s.title); }, why: () => current() && current().msgs.length ? '' : 'No session to fork.' },
  { id: 'hand-over', t: 'Hand over to another agent…', g: 'Agents', kw: 'transfer switch harness claude codex pi agy', run: () => openMenu('handover', current().id, $('composer')), why: () => current() ? '' : 'No session is open.' },
  { id: 'choose-model', t: 'Choose model…', g: 'Agents', kw: 'opus sonnet haiku gpt', run: () => openMenu('model', current().id, $('composer')), why: () => current() ? '' : 'No session is open.' },
  { id: 'choose-mode', t: 'Choose mode…', g: 'Agents', kw: 'permission plan auto bypass', run: () => openMenu('mode', current().id, $('composer')), why: () => current() ? '' : 'No session is open.' },
  { id: 'choose-agent', t: 'Choose agent…', g: 'Agents', kw: 'harness claude codex pi agy', run: () => openMenu('handover', current().id, $('composer')), why: () => current() ? '' : 'No session is open.' },
  { id: 'choose-effort', t: 'Choose effort…', g: 'Agents', kw: 'thinking reasoning low medium high', run: () => openMenu('effort', current().id, $('composer')), why: () => current() ? '' : 'No session is open.' },
  { id: 'toggle-read', t: () => current()?.done ? 'Mark as read' : 'Mark as unread', g: 'Agents', kw: 'seen finished done', run: () => { const s = current(); s.done = !s.done; renderList(); }, why: () => current() ? '' : 'No session is open.' },
  { id: 'snooze-session', t: 'Snooze session…', g: 'Agents', kw: 'mute defer later', run: () => openMenu('row', current().id, $('mhead')), why: () => current() ? '' : 'No session is open.' },
  { id: 'wake-session', t: 'Wake session', g: 'Agents', kw: 'unsnooze', run: () => { current().snooze = null; renderList(); }, why: () => current()?.snooze ? '' : 'This session is not snoozed.' },
  { id: 'stop-agent', t: 'Stop agent process', g: 'Agents', kw: 'kill runtime free memory', run: () => stopAgent(current()), why: () => current() && !current().off ? '' : 'Agent process is not running.' },
  { id: 'archive-session', t: 'Archive session', g: 'Agents', kw: 'hide close keep', run: () => archive(current()), why: () => current() ? '' : 'No session is open.' },
  { id: 'restore-session', t: 'Restore archived session…', g: 'Agents', kw: 'unarchive', run: () => openMenu('archived', null, $('archivedBtn')), why: () => typeof archivedList === 'function' && archivedList().length ? '' : 'No archived sessions.' },
  { id: 'next-line', t: 'Next sidebar line', g: 'Worktrees', kw: 'down agent worktree', run: () => stepRow(1) },
  { id: 'prev-line', t: 'Previous sidebar line', g: 'Worktrees', kw: 'up agent worktree', run: () => stepRow(-1) },
  { id: 'open-branch', t: 'Open branch or PR…', g: 'Worktrees', kw: 'branch pr checkout worktree github', run: () => typeof openBranchPicker === 'function' ? openBranchPicker('open') : toast('Open branch or PR…') },
  { id: 'move-to-worktree', t: 'Move to worktree…', g: 'Worktrees', kw: 'branch transfer move conversation', run: () => typeof openBranchPicker === 'function' ? openBranchPicker('move') : toast('Move to worktree…') },
  { id: 'new-worktree', t: 'New worktree', g: 'Worktrees', kw: 'branch create', run: newWorktreeDraft, why: () => !curWt() && !PROJECTS.some(p => p.id === curProj()) ? 'No project to create a worktree in.' : curWt() && noGit(curWt()) ? npNoWt(curWt()) : '' },
  { id: 'set-up-git', t: 'Set up git in this folder', g: 'Worktrees', kw: 'init repository create', run: () => npSetUpGit(projOf(curWt())), why: () => { const w = curWt(); return !w || !noGit(w) ? 'This project is a git repository already' : projOf(w).home ? 'Home stays a plain folder: Chasm never sets up git there' : ''; } },
  { id: 'remove-worktree', t: 'Remove worktree…', g: 'Worktrees', kw: 'delete branch', run: () => openRemove(curWt().id), why: () => { const w = curWt(); return !w ? 'No worktree is selected to remove.' : w.main ? 'The main worktree can\'t be removed.' : w.deleted ? 'The selected worktree is no longer listed.' : ''; } },
  { id: 'clean-up-worktrees', t: 'Clean up worktrees…', g: 'Worktrees', kw: 'remove stale merged prune disk space delete', run: () => openClean() },
  { id: 'recently-removed', t: 'Recently removed…', g: 'Worktrees', kw: 'restore deleted worktree snapshot undo', run: () => openRemoved() },
  { id: 'open-in-editor', t: () => curWt() && noGit(curWt()) ? 'Open folder in editor' : 'Open worktree in editor', g: 'Worktrees', kw: 'zed code vscode', run: () => toast('Opens in your editor', pathOf(curWt())), why: () => curWt() ? '' : 'No worktree is selected to open.' },
  { id: 'reveal-in-finder', t: 'Reveal in Finder', g: 'Worktrees', kw: 'explorer folder open path', run: () => toast('Revealed in Finder', pathOf(curWt())), why: () => curWt() ? '' : 'No worktree is selected.' },
  { id: 'rebase-worktree', t: 'Rebase worktree', g: 'Worktrees', kw: 'git rebase base main', run: () => toast('Rebasing worktree', `${curWt().name} onto ${curWt().base || 'main'}`), why: () => !curWt() || curWt().main ? 'Select a branch worktree to rebase.' : '' },
  { id: 'merge-worktree', t: 'Merge worktree', g: 'Worktrees', kw: 'git merge main', run: () => toast('Merging worktree', `${curWt().name} into ${curWt().base || 'main'}`), why: () => !curWt() || curWt().main ? 'Select a branch worktree to merge.' : '' },
  { id: 'merge-and-remove-worktree', t: 'Merge and remove worktree', g: 'Worktrees', kw: 'git merge delete cleanup', run: () => toast('Merged and removed', curWt().name), why: () => !curWt() || curWt().main ? 'Select a branch worktree to merge and remove.' : '' },
  { id: 'copy-branch-name', t: 'Copy branch name', g: 'Worktrees', kw: 'git branch clipboard', run: () => { const n = curWt().name; navigator.clipboard?.writeText(n).catch(() => {}); toast('Copied branch name', n); }, why: () => curWt() ? '' : 'No worktree is selected.' },
  { id: 'close-project', t: 'Close project', g: 'Worktrees', kw: 'shutdown stop project', run: () => closeProject(PROJECTS.find(p => p.id === curProj())), why: () => PROJECTS.some(p => p.id === curProj()) ? '' : 'No project selected.' },
  { id: 'rename-project', t: 'Rename project', g: 'Worktrees', kw: 'display name alias label', run: () => { const p = PROJECTS.find(x => x.id === curProj()); if (typeof renameProject === 'function') renameProject(p); else toast('Rename project', projLabel(p)); }, why: () => PROJECTS.some(p => p.id === curProj()) ? '' : 'No project selected.' },
  { id: 'find', t: 'Find in chat or terminal', g: 'View', kw: 'search transcript text', run: openFind, why: () => current() ? '' : 'No session is open' },
  { id: 'toggle-changes', t: () => CH.open ? 'Hide changes' : 'Show changes', g: 'View', kw: 'diff review files', run: () => chgToggle() },
  { id: 'maximise-changes', t: () => CH.max ? 'Put changes beside the tabs' : 'Maximise changes', g: 'View', kw: 'diff review full', run: () => typeof maximiseChanges === 'function' ? maximiseChanges() : chgMax() },
  { id: 'toggle-sidebar', t: () => S.sidebarHidden ? 'Show sidebar' : 'Hide sidebar', g: 'View', kw: 'panel left rail collapse', run: () => typeof toggleSidebar === 'function' ? toggleSidebar() : (S.sidebarHidden = !S.sidebarHidden, document.body.classList.toggle('sidebar-hidden', S.sidebarHidden)) },
  { id: 'toggle-focus', t: () => focused() ? 'Show all projects' : 'Focus on this project', g: 'View', kw: 'sidebar filter', run: () => setFocus(!focused()), why: () => focused() || PROJECTS.some(p => p.id === curProj()) ? '' : 'No project is in view to focus on.' },
  { id: 'select-theme', t: 'Select theme…', g: 'View', kw: 'color dark light appearance', run: () => typeof openThemePicker === 'function' ? openThemePicker() : toast('Theme picker', 'Select a theme in Settings') },
  { id: 'next-theme', t: 'Next theme', g: 'View', kw: 'cycle color dark light', run: () => typeof stepTheme === 'function' ? stepTheme(1) : toast('Next theme') },
  { id: 'previous-theme', t: 'Previous theme', g: 'View', kw: 'cycle color dark light', run: () => typeof stepTheme === 'function' ? stepTheme(-1) : toast('Previous theme') },
  { id: 'terminal-select-all', t: 'Select all in terminal', g: 'View', kw: 'copy scrollback', run: () => toast('Selected all terminal output'), why: whyTerm },
  { id: 'terminal-clear', t: 'Clear terminal', g: 'View', kw: 'cls reset', run: () => paneAct('clear', curLayout().focus), why: whyTerm },
  { id: 'find-next', t: 'Find next', g: 'View', kw: 'search match result', run: () => runFind(1) },
  { id: 'find-prev', t: 'Find previous', g: 'View', kw: 'search match result', run: () => runFind(-1) },
  { id: 'text-larger', t: 'Larger text', g: 'View', kw: 'font size zoom bigger increase', run: () => toast('Text size up') },
  { id: 'text-smaller', t: 'Smaller text', g: 'View', kw: 'font size zoom decrease', run: () => toast('Text size down') },
  { id: 'text-reset', t: 'Reset text size', g: 'View', kw: 'font size zoom default', run: () => toast('Text size reset') },
  { id: 'popup files', t: 'Files', g: 'Popups', kw: 'picker tmux-file-picker fzf open file', run: () => typeof openFilePicker === 'function' ? openFilePicker() : popPick(), why: () => curWt() ? '' : 'A popup opens in a worktree, and this selection has none.' },
  { id: 'script:test', t: 'Run tests', g: 'Scripts', kw: 'script cargo test npm test', run: () => toast('Running script: test', 'scripts/test'), why: whyWt },
  { id: 'script:dev', t: 'Start dev server', g: 'Scripts', kw: 'script dev server watch', run: () => toast('Running script: dev', 'scripts/dev'), why: whyWt },
  { id: 'script:lint', t: 'Run lint & format', g: 'Scripts', kw: 'script clippy eslint fmt', run: () => toast('Running script: lint', 'scripts/lint'), why: whyWt },
  { id: 'stop-process', t: 'Stop process…', g: 'App', kw: 'kill job server port memory cpu', run: () => palSub('stop'), keep: true, why: () => S.offline ? "chasmd isn't connected; nothing can be stopped now." : palJobs().length ? '' : 'Nothing chasm can stop is running.' },
  { id: 'open-port', t: 'Open port…', g: 'App', kw: 'browser localhost server url', run: () => palSub('open'), keep: true, why: () => palJobs().some(j => j.ports.length) ? '' : 'Nothing listens on a port.' },
  { id: 'watches', t: 'Watches…', g: 'App', kw: 'watch poll condition trigger wake', run: () => palSub('watches'), keep: true },
  { id: 'wakeups', t: 'Wake-ups…', g: 'App', kw: 'timer schedule reminder wake', run: () => palSub('wakeups'), keep: true },
  { id: 'automations-list', t: 'Automations…', g: 'App', kw: 'schedule cron jobs unattended list', run: () => palSub('automations'), keep: true },
  { id: 'open-device', t: 'Open device…', g: 'App', kw: 'ios simulator iphone ipad device', run: () => palSub('devices'), keep: true },
  { id: 'show-processes', t: 'Show processes', g: 'App', kw: 'memory cpu resources', run: () => openProcs() },
  { id: 'automations', t: 'Automations', g: 'App', kw: 'schedule scheduled cron runs jobs unattended', run: () => typeof openAutomationPage === 'function' ? openAutomationPage() : openAutos() },
  { id: 'switch-profile', t: 'Switch profile…', g: 'App', kw: 'work hobby account', run: openProfMenu, hide: () => !multi() },
  { id: 'last-profile', t: 'Last profile', g: 'App', kw: 'previous switch account', run: () => setProfile(S.lastProfile), hide: () => !multi(), why: () => S.lastProfile && S.lastProfile !== S.profile ? '' : 'No previous profile.' },
  { id: 'show-diagnostics', t: 'Show diagnostics', g: 'App', kw: 'health doctor status check daemon', run: () => typeof openDiagnostics === 'function' ? openDiagnostics() : toast('Diagnostics') },
  { id: 'copy-support-info', t: 'Copy support info', g: 'App', kw: 'bug report version diagnostic', run: () => { const info = `Chasm prototype · profile=${S.profile} · conn=${S.conn}`; navigator.clipboard?.writeText(info).catch(() => {}); toast('Copied support info', info); } },
  { id: 'reveal-logs', t: 'Reveal logs in Finder', g: 'App', kw: 'log file debug', run: () => toast('Revealed in Finder', '~/Library/Logs/chasm') },
  { id: 'open-daemon-log', t: 'Open daemon log', g: 'App', kw: 'chasmd log tail', run: () => toast('Opened daemon log', '~/Library/Logs/chasm/chasmd.log') },
  { id: 'reveal-data-folder', t: 'Reveal data folder', g: 'App', kw: 'sqlite application support', run: () => toast('Revealed in Finder', '~/Library/Application Support/chasm') },
  { id: 'reveal-crash-reports', t: 'Reveal crash reports', g: 'App', kw: 'ips panic crash', run: () => toast('Revealed in Finder', '~/Library/Logs/DiagnosticReports') },
  { id: 'add-project-root', t: 'Add project root…', g: 'App', kw: 'roots directory folder profile', run: () => typeof openRootSheet === 'function' ? openRootSheet() : toast('Add project root…') },
  { id: 'check-for-updates', t: 'Check for updates…', g: 'App', kw: 'update version upgrade', run: () => typeof checkForUpdates === 'function' ? checkForUpdates() : toast('Up to date') },
  { id: 'whats-new', t: "What's new…", g: 'App', kw: 'changelog release notes', run: () => typeof openUpdateSheet === 'function' ? openUpdateSheet('whats-new') : toast("What's new") },
  { id: 'toggle-banners', t: () => S.banners ? 'Disable notification banners' : 'Enable notification banners', g: 'App', kw: 'alerts mute notifications', run: () => { S.banners = !S.banners; toast(S.banners ? 'Notification banners enabled' : 'Notification banners disabled'); } },
  { id: 'show-keys', t: 'Show keys', g: 'App', kw: 'shortcuts keybindings help cheatsheet card', run: () => typeof openHintCard === 'function' ? openHintCard() : toast('Lists every key') },
  { id: 'show-settings', t: 'Settings…', g: 'App', kw: 'preferences config options sounds notifications default mode', run: () => openSettings() },
  { id: 'open-config', t: 'Open config file', g: 'App', kw: 'settings keys keybindings rebind yaml preferences', run: () => toast('Opens config.yaml in your editor', '~/.config/chasm/config.yaml') },
];
// While chasmd is away, every command that changes the layout or an agent waits for it; the app's own (the changes
// panel, focus, processes, ports, the editor, the config file, popups) and the prototype's extras don't.
const CHASMD_AWAY = "chasmd isn't connected; the layout can't change now.";
const OWN = ['toggle-popup', 'popup files', 'open-branch', 'move-to-worktree', 'watches', 'wakeups', 'automations-list', 'open-device', 'switch-profile', 'last-profile', 'toggle-focus', 'toggle-sidebar', 'toggle-changes', 'maximise-changes', 'show-processes', 'open-port', 'stop-process', 'copy-debug-info', 'copy-session-link', 'copy-branch-name', 'open-in-editor', 'reveal-in-finder', 'open-config', 'show-settings', 'show-history', 'find', 'automations', 'recently-removed', 'set-up-git', 'search', 'next-line', 'prev-line', 'select-theme', 'next-theme', 'previous-theme', 'show-diagnostics', 'copy-support-info', 'reveal-logs', 'open-daemon-log', 'reveal-data-folder', 'reveal-crash-reports', 'add-project-root', 'check-for-updates', 'whats-new', 'toggle-banners', 'toggle-browser', 'toggle-browser-notes', 'terminal-select-all', 'focus-composer', 'show-keys', 'find-next', 'find-prev', 'text-larger', 'text-smaller', 'text-reset'];
CMDS.forEach(c => { if (OWN.includes(c.id)) return; const w = c.why; c.why = () => S.offline ? CHASMD_AWAY : w ? w() : ''; });
const palTitle = c => typeof c.t === 'function' ? c.t() : c.t;
// Stop process… and Open port… open a second list in the palette: the profile's jobs, or their ports
const palJobs = () => jobs().filter(j => !['runtime', 'shell'].includes(j.role) && projOf(WORKTREES.find(w => w.id === j.wt)).profile === S.profile);
function palSubRows() {
  const where = j => { const w = WORKTREES.find(x => x.id === j.wt); return projOf(w).name + ' › ' + w.name; };
  if (PAL.sub === 'stop') return palJobs().sort((a, b) => !!b.runaway - !!a.runaway || b.mb - a.mb).map(j => ({ id: 'stop-process', sub: true, g: 'App', t: 'Stop ' + j.cmd, kw: where(j), info: `${fmtCpu(j.cpu)} · ${fmtMem(j.mb)}`, det: `${where(j)} · ${j.tree.length > 1 ? `${j.tree.length} processes, group ${j.pid}` : 'pid ' + j.pid}`, run: () => { stopJob(j.pid); render(); } }));
  if (PAL.sub === 'open') return palJobs().flatMap(j => j.ports.map(x => ({
    id: 'open-port', sub: true, g: 'App', port: ':' + x.port, t: j.cmd, kw: x.port + ' ' + where(j), info: where(j),
    run: (ext) => {
      if (x.http) return toast(ext ? `Opened http://localhost:${x.port} externally` : `Opened http://localhost:${x.port}`, ext ? 'in the default browser (⇧↵)' : 'in browser preview');
      navigator.clipboard?.writeText(`localhost:${x.port}`).catch(() => {}); toast('Copied', `localhost:${x.port}`);
    },
  })));
  if (PAL.sub === 'watches') return [
    { id: 'watch-ci', sub: true, g: 'App', t: 'CI checks on PR #492', kw: 'github actions build', info: 'every 60s · billing-api', run: () => toast('Opened watch', 'CI checks on PR #492') },
    { id: 'watch-deploy', sub: true, g: 'App', t: 'Staging health check', kw: 'deploy http 200', info: 'every 2m · infra', run: () => toast('Opened watch', 'Staging health check') },
  ];
  if (PAL.sub === 'wakeups') {
    const all = SESSIONS.flatMap(s => (s.hbeats || []).map(h => ({ s, h })));
    return all.length ? all.map(({ s, h }) => ({ id: 'wake-' + h.name, sub: true, g: 'App', t: h.prompt || h.name, kw: s.title, info: `${tHM(h.next)} · ${s.title}`, run: () => select(s.id) }))
      : [{ id: 'wake-none', sub: true, g: 'App', t: 'No wake-ups scheduled', info: '', why: () => 'Ask an agent to set a wake-up with chasm agent wakeup add' }];
  }
  if (PAL.sub === 'automations') {
    const list = typeof AUTOS !== 'undefined' ? AUTOS : [];
    return list.map(a => ({ id: 'auto-' + a.name, sub: true, g: 'App', t: a.name, kw: a.cadence || 'manual', info: a.paused ? 'Paused' : (a.cadence || 'Manual'), run: () => typeof openAutomationPage === 'function' ? openAutomationPage(a.name) : openAutos() }));
  }
  if (PAL.sub === 'devices') return [
    { id: 'dev-16pro', sub: true, g: 'App', t: 'iPhone 16 Pro', kw: 'ios 18.2 simulator', info: 'iOS 18.2 · Booted', run: () => toast('Opened device', 'iPhone 16 Pro (iOS 18.2)') },
    { id: 'dev-16', sub: true, g: 'App', t: 'iPhone 16', kw: 'ios 18.2 simulator', info: 'iOS 18.2 · Shutdown', run: () => toast('Booting device…', 'iPhone 16 (iOS 18.2)') },
    { id: 'dev-ipad', sub: true, g: 'App', t: 'iPad Air 11-inch (M2)', kw: 'ipados 18.2 simulator', info: 'iPadOS 18.2 · Shutdown', run: () => toast('Booting device…', 'iPad Air 11-inch (M2)') },
  ];
  return [];
}
function palSub(k) { PAL.sub = k; PAL.i = 0; $('palQ').value = ''; renderPal(); $('palQ').focus(); }

// The built-in keys, as chasm-config's tables have them: after the prefix, and without it. The prototype runs these
// keys through its own handlers; a key the config file sets runs through runCmd.
// No built-in key needs Shift. A bare key acts on a shell, a first makes it an agent's; r and m stay on for repeated
// h j k l. Rare commands are in the palette. "a c" is a sequence: a, then c. ⌃F ⌃F sends ⌃F to the pane.
const KEYS_PREFIX = [['c', 'new-shell-tab'], ['ctrl-i', 'new-shell-in'], ['a c', 'new-agent-tab'], ['a a', 'new-agent-tab'], ['a i', 'new-agent-in'], ['a v', 'split-agent-right'], ['a s', 'split-agent-down'], ['a n', 'new-worktree'], ['v', 'split-right'], ['%', 'split-right'], ['s', 'split-down'], ['"', 'split-down'], ['n', 'next-tab'], ['b', 'prev-tab'], ['tab', 'last-tab'], ['w', 'choose-window'], [',', 'rename-tab'], ['q', 'close-tab'], ['&', 'close-tab'], ['x', 'close-pane'], ['h', 'focus-left'], ['j', 'focus-down'], ['k', 'focus-up'], ['l', 'focus-right'], ['left', 'focus-left'], ['down', 'focus-down'], ['up', 'focus-up'], ['right', 'focus-right'], ['o', 'next-pane'], ['z', 'toggle-zoom'], ['r h', 'resize-left'], ['r l', 'resize-right'], ['r k', 'resize-up'], ['r j', 'resize-down'], ['m h', 'swap-left'], ['m j', 'swap-down'], ['m k', 'swap-up'], ['m l', 'swap-right'], ['m b', 'swap-prev'], ['m n', 'swap-next'], ['m u', 'move-project-up'], ['m d', 'move-project-down'], ['{', 'swap-prev'], ['}', 'swap-next'], ['p', 'toggle-popup'], ['ctrl-p', 'switch-profile'], ['ctrl-o', 'toggle-focus'], ['ctrl-s', 'toggle-sidebar'], ['ctrl-e', 'maximise-changes'], ['ctrl-j', 'switch-project'], ['ctrl-l', 'last-project'], ['ctrl-a', 'archive-session'], ['ctrl-x', 'remove-worktree'], ['ctrl-w', 'clean-up-worktrees'], ['$', 'rename-session'], ['t', 'select-theme'], ['f', 'popup files'], ['space', 'next-attention'], ['e', 'open-in-editor'], ['d', 'toggle-changes'], [':', 'command-palette']];
const KEYS_DIRECT = [['shift-cmd-m', 'annotate-page'], ['shift-cmd-p', 'command-palette'], ['shift-cmd-b', 'maximise-changes'], ['shift-cmd-j', 'switch-project'], ['ctrl-cmd-s', 'toggle-sidebar'], ['cmd-d', 'split-right'], ['shift-cmd-d', 'split-down'], ['ctrl-cmd-h', 'focus-left'], ['ctrl-cmd-j', 'focus-down'], ['ctrl-cmd-k', 'focus-up'], ['ctrl-cmd-l', 'focus-right'], ['cmd-]', 'navigate-forward'], ['cmd-[', 'navigate-back'], ['alt-cmd-]', 'next-pane'], ['alt-cmd-[', 'prev-pane'], ['ctrl-cmd-z', 'toggle-zoom'], ['shift-cmd-enter', 'toggle-zoom'], ['ctrl-cmd-n', 'next-tab'], ['ctrl-cmd-p', 'prev-tab'], ['cmd-t', 'new-agent-tab'], ['cmd-w', 'close-terminal'], ['cmd-\\', 'split-agent-right'], ['shift-cmd-\\', 'split-agent-down'], ['alt-shift-cmd-left', 'swap-left'], ['alt-shift-cmd-down', 'swap-down'], ['alt-shift-cmd-up', 'swap-up'], ['alt-shift-cmd-right', 'swap-right'], ['ctrl-shift-cmd-left', 'resize-left'], ['ctrl-shift-cmd-down', 'resize-down'], ['ctrl-shift-cmd-up', 'resize-up'], ['ctrl-shift-cmd-right', 'resize-right'], ['shift-cmd-]', 'next-tab'], ['shift-cmd-[', 'prev-tab'], ['alt-cmd-t', 'new-shell-tab'], ['shift-cmd-t', 'reopen-side-chat'], ['cmd-i', 'new-agent-in'], ['shift-cmd-i', 'new-shell-in'], ['shift-cmd-w', 'close-tab'], ['shift-cmd-r', 'rename-tab'], ['cmd-p', 'choose-window'], ['cmd-b', 'toggle-changes'], ['shift-cmd-a', 'next-attention'], ['cmd-,', 'open-config'], ['cmd-/', 'show-keys'], ['cmd-g', 'find-next'], ['shift-cmd-g', 'find-prev'], ['cmd-=', 'text-larger'], ['cmd-+', 'text-larger'], ['cmd--', 'text-smaller'], ['cmd-0', 'text-reset'], ['cmd-o', 'open-in-editor'], ['cmd-f', 'find'], ['cmd-n', 'new-worktree'], ['alt-cmd-p', 'switch-profile'], ['alt-cmd-f', 'toggle-focus'], ['alt-cmd-a', 'automations'], ['alt-cmd-j', 'next-line'], ['alt-cmd-k', 'prev-line'], ['alt-down', 'next-line'], ['alt-up', 'prev-line']];
const PANE_KEYS = ['cmd-v', 'cmd-c', 'cmd-x', 'cmd-a', 'cmd-z', 'shift-cmd-z'];

// chasm-config's key syntax: modifiers joined by '-', then one key. Returns its one spelling, or throws the message.
function keyParse(k) {
  const bad = `expected a key like ctrl-f or cmd-shift-e, not ${JSON.stringify(k)}`;
  if (!k || k.trim() !== k || /\s/.test(k)) throw bad;
  let mods = '', last = k;
  if (k.endsWith('-')) { mods = k.slice(0, -1).replace(/-+$/, ''); last = '-'; } else if (k.includes('-')) { const i = k.lastIndexOf('-'); mods = k.slice(0, i); last = k.slice(i + 1); }
  const m = { ctrl: 0, alt: 0, shift: 0, cmd: 0 };
  for (const x of mods ? mods.split('-') : []) {
    const n = { ctrl: 'ctrl', control: 'ctrl', alt: 'alt', option: 'alt', shift: 'shift', cmd: 'cmd', super: 'cmd' }[x];
    if (!n) throw bad; m[n] = 1;
  }
  if (!last || ([...last].length > 1 && !/^[a-z0-9]+$/i.test(last))) throw bad;
  return ['ctrl', 'alt', 'shift', 'cmd'].filter(x => m[x]).map(x => x + '-').join('') + ([...last].length > 1 ? last.toLowerCase() : last);
}
const keyCanon = k => { try { return keyParse(k); } catch { return k; } };
// how chasm draws a key: ⌃⌥⇧⌘ then the key; a bare letter as typed, with a modifier as a capital
function keyShow(k) {
  const c = keyCanon(k), parts = c.split('-'), last = c.endsWith('-') ? '-' : parts.pop(), has = m => parts.includes(m);
  const letter = [...last].length === 1, bare = has('shift') && letter && !has('ctrl') && !has('alt') && !has('cmd');
  const name = { space: 'Space', tab: '⇥', enter: '↩', escape: 'Esc', left: '←', right: '→', up: '↑', down: '↓' }[last] || (letter && (parts.length) ? last.toUpperCase() : last);
  return (has('ctrl') ? '⌃' : '') + (has('alt') ? '⌥' : '') + (has('shift') && !bare ? '⇧' : '') + (has('cmd') ? '⌘' : '') + name;
}
// a key event in that spelling: a shifted symbol is the symbol, a shifted letter is shift- and the letter
function keyOf(e) {
  let k = e.key;
  if (e.metaKey && /^Bracket/.test(e.code)) k = e.code === 'BracketLeft' ? '[' : ']';
  if ((e.altKey || e.ctrlKey) && /^Key[A-Z]$/.test(e.code)) k = e.code[3].toLowerCase();
  else if ((e.altKey || e.ctrlKey) && /^Digit\d$/.test(e.code)) k = e.code[5];
  k = { ' ': 'space', Tab: 'tab', Enter: 'enter', Escape: 'escape', ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down' }[k] || k;
  const letter = /^[a-z]$/i.test(k), shift = e.shiftKey && (letter || k.length > 1);
  return (e.ctrlKey ? 'ctrl-' : '') + (e.altKey ? 'alt-' : '') + (shift ? 'shift-' : '') + (e.metaKey ? 'cmd-' : '') + (letter ? k.toLowerCase() : k);
}

// The config file, as chasmd reads it: `keys` over the built-in tables, each problem a diagnostic with its line.
// ?keys loads this one, which rebinds some keys and gets some wrong.
const KEYS_DEMO = `editor: zed
popups:
  files:
    command: tmux-file-picker
keys:
  prefix:
    y: choose-window
    w: none
    b: toggle-chnages
    g: popup lazygit
  direct:
    cmd-e: toggle-changes
    cmd-shift-e: maximise-changes
    cmd-o: none
    ctrl-l: next-attention
    ctrl-f: search
    cmd-j k: focus-up
    shift-cmd-e: open-in-editor
`;
const NAMES = [...new Set([...KEYS_PREFIX, ...KEYS_DIRECT].map(([, n]) => n).concat(CMDS.map(c => c.id)))].filter(n => !n.startsWith('popup '));
// edit distance, to suggest the command a misspelt name meant
function lev(a, b) { const d = [...Array(b.length + 1).keys()]; for (let i = 1; i <= a.length; i++) { let p = d[0]; d[0] = i; for (let j = 1; j <= b.length; j++) { const t = d[j]; d[j] = Math.min(d[j] + 1, d[j - 1] + 1, p + (a[i - 1] !== b[j - 1])); p = t; } } return d[b.length]; }
function keysRead(text) {
  const K = { prefixKey: 'ctrl-f', prefix: {}, direct: {}, src: {}, popups: {}, diags: [] }, popups = new Set();
  const diag = (sev, line, key, msg) => K.diags.push({ sev, line, key, msg });
  let top = '', sec = '', pop = '', seen = {};
  text.split('\n').forEach((raw, n) => {
    const line = n + 1, s = raw.replace(/\s+#.*$/, ''), ind = s.search(/\S/); if (ind < 0) return;
    const m = s.trim().match(/^("[^"]*"|[^:]+):\s*(.*)$/); if (!m) return;
    const key = m[1].replace(/^"|"$/g, ''), val = m[2];
    if (ind === 0) { top = key; sec = ''; return; }
    if (top === 'popups' && ind === 2) { pop = key; K.popups[key] = {}; return popups.add(key); }
    if (top === 'popups' && ind === 4 && pop && (key === 'command' || key === 'title')) return void (K.popups[pop][key] = val.trim().replace(/^"(.*)"$/, '$1'));
    if (top !== 'keys') return;
    if (ind === 2) { sec = key; if (key === 'prefix_key') K.prefixKey = val.trim() === 'none' ? null : val; else if (key !== 'prefix' && key !== 'direct' && key !== 'composer') diag('warn', line, `keys.${key}`, 'unknown key'); return; }
    if (ind !== 4 || !sec || !val) return;
    const shown = `keys.${sec}.${key}`, direct = sec === 'direct';
    let c; try { c = keyParse(key); } catch (e) { return diag('err', line, shown, e); }
    let b = val.trim();
    if (b.startsWith('popup ')) { const name = b.slice(6).trim().split(/\s+/)[0]; if (!popups.has(name)) return diag('err', line, shown, `no popup named ${JSON.stringify(name)}`); }
    else if (b !== 'none' && !NAMES.includes(b)) {
      const near = NAMES.map(x => [lev(b, x), x]).sort((p, q) => p[0] - q[0])[0];
      return diag('err', line, shown, `expected a command, \`popup <name>\` or \`none\`, not ${JSON.stringify(b)}` + (near[0] <= 3 ? `; did you mean ${near[1]}?` : ''));
    }
    if (sec === 'composer') return; // the composer's keys aren't in the palette
    if (direct && K.prefixKey && c === keyCanon(K.prefixKey)) return diag('err', line, shown, `is the prefix key; bind it under keys.prefix, or change keys.prefix_key`);
    if (direct && b !== 'none' && PANE_KEYS.includes(c)) diag('warn', line, shown, 'hides the key a terminal or the composer uses itself');
    else if (direct && b !== 'none' && !c.includes('cmd-') && c.includes('alt-')) diag('warn', line, shown, `doesn't work while a terminal has focus, which keeps ⌥ keys; a key with cmd does`);
    else if (direct && b !== 'none' && !c.includes('cmd-') && c.includes('ctrl-')) diag('warn', line, shown, `takes ${keyShow(c)} from terminals and the composer; a key with cmd doesn't`);
    const was = seen[sec + ' ' + c];
    if (was) diag('warn', line, shown, `is the same key as ${was.shown} (line ${was.line}); this line wins`);
    seen[sec + ' ' + c] = { shown, line };
    K[sec][c] = b; K.src[sec + ' ' + c] = line;
  });
  return K;
}
let KEYS = keysRead('');
if (new URLSearchParams(location.search).has('keys')) KEYS = keysRead(KEYS_DEMO);
// the bindings in force: the built-ins the file didn't name, then the file's, `none` left out
function keysBound(sec) {
  // without a prefix its keys have no effect, though the file's stay for when it is back
  if (sec === 'prefix' && !KEYS.prefixKey) return [];
  const user = KEYS[sec], base = (sec === 'prefix' ? KEYS_PREFIX : KEYS_DIRECT).filter(([k]) => !(keyCanon(k) in user)).map(([k, n]) => ({ k, n }));
  return base.concat(Object.entries(user).filter(([, n]) => n !== 'none').map(([k, n]) => ({ k, n, line: KEYS.src[sec + ' ' + k] })));
}
// a command's keys, direct ones first: each { show: [caps], line } where line is set when the config file bound it
function keysFor(id) {
  const pre = KEYS.prefixKey && keyShow(KEYS.prefixKey);
  return [...keysBound('direct').filter(b => b.n === id).map(b => ({ show: [keyShow(b.k)], line: b.line })),
    ...keysBound('prefix').filter(b => b.n === id).map(b => ({ show: [pre, keyShow(b.k)], line: b.line }))];
}
// the built-in keys of a command that the file unbound or gave to another command
function keysLost(id) {
  const pre = KEYS.prefixKey && keyShow(KEYS.prefixKey), out = [];
  for (const [sec, tab] of [['direct', KEYS_DIRECT], ['prefix', KEYS_PREFIX]].filter(([sec]) => sec === 'direct' || KEYS.prefixKey))
    for (const [k, n] of tab) { const c = keyCanon(k); if (n === id && c in KEYS[sec] && KEYS[sec][c] !== id) out.push({ show: sec === 'prefix' ? pre + ' ' + keyShow(k) : keyShow(k), line: KEYS.src[sec + ' ' + c], to: KEYS[sec][c] }); }
  return out;
}
// runs what a key the file bound names; the built-in keys keep their own handlers
function runCmd(name) {
  if (name === 'command-palette') return palOpen();
  // the prototype has one popup, the file picker, which every `popup <name> <args>` opens
  const c = CMDS.find(x => x.id === (name.startsWith('popup ') ? 'popup files' : name)); if (!c) return;
  const why = c.why && c.why(); if (why) return toast(palTitle(c), why);
  c.run();
}
// a key the file bound (or unbound), or a built-in key with no handler of its own; true when it was taken
const KEYS_UNHANDLED = ['annotate-page', 'reopen-side-chat', 'new-shell-tab', 'switch-project', 'navigate-back', 'navigate-forward', 'next-pane', 'prev-pane', 'toggle-changes', 'command-palette', 'open-in-editor', 'automations', 'clean-up-worktrees', 'remove-worktree', 'switch-profile', 'toggle-focus', 'swap-prev', 'swap-next', 'swap-left', 'swap-down', 'swap-up', 'swap-right'];
function keysTake(e, sec) {
  const c = keyOf(e); let b = KEYS[sec][c];
  if (sec === 'direct' && b == null) b = {
    'ctrl-PageUp': 'navigate-back', 'ctrl-PageDown': 'navigate-forward',
    'ctrl-shift-PageUp': 'prev-pane', 'ctrl-shift-PageDown': 'next-pane',
    'ctrl-shift-m': 'annotate-page', 'ctrl-shift-b': 'toggle-changes', 'ctrl-shift-p': 'command-palette',
    'ctrl-shift-s': 'search', 'ctrl-shift-f': 'find', 'ctrl-shift-t': 'new-agent-tab',
    'ctrl-shift-n': 'new-shell-tab', 'ctrl-shift-o': 'choose-window'
  }[c];
  if (b == null) b = keysBound(sec).find(x => keyCanon(x.k) === c && KEYS_UNHANDLED.includes(x.n))?.n;
  if (!b || b === 'annotate-page' && !$('localPage')?.querySelector('[data-mark]:enabled')) return false;
  e.preventDefault(); if (b !== 'none') runCmd(b);
  return true;
}

// The banner under the tab strip, as chasm's: one line on how bad it is, then each problem as file:line: key: message
function renderCfgBan() {
  const D = [...KEYS.diags].sort((a, b) => (a.sev === 'err' ? 0 : 1) - (b.sev === 'err' ? 0 : 1) || a.line - b.line), el = $('cfgban');
  const on = D.length && !S.cfgDismissed; el.classList.toggle('on', !!on); if (!on) return;
  const err = D.some(d => d.sev === 'err'); el.classList.toggle('err', err);
  el.innerHTML = `<span class="dot"></span><div class="bd"><div class="msg">${err ? 'Some settings in config.yaml are wrong and keep their previous values.' : 'Some settings in config.yaml may not apply as meant.'}</div>`
    + `<div class="dl">${D.map(d => `<div class="${d.sev === 'err' ? 'e' : ''}" data-cfgline="${d.line}">config.yaml:${d.line}: ${d.sev === 'warn' ? 'warning: ' : ''}${esc(d.key)}: ${esc(d.msg)}</div>`).join('')}</div></div>`
    + `<div class="acts"><button class="btn" data-act="cfgOpen">Open config.yaml</button><button class="btn" data-act="cfgDismiss">Dismiss</button></div>`;
}
document.addEventListener('click', e => {
  const l = e.target.closest('[data-cfgline]'); if (l) return toast('Opens config.yaml in your editor', `~/.config/chasm/config.yaml:${l.dataset.cfgline}`);
  if (e.target.closest('[data-act="cfgOpen"]')) return toast('Opens config.yaml in your editor', '~/.config/chasm/config.yaml');
  if (e.target.closest('[data-act="cfgDismiss"]')) { S.cfgDismissed = true; renderCfgBan(); }
});

// Recents are the commands last run from the palette, not by key: a command run by its key is one you already know.
const PAL = { i: 0, rows: [], recent: (() => { try { return JSON.parse(localStorage.getItem('proto-pal-recent')) || []; } catch { return []; } })() };
// word-prefix matching, left edge only, so rows don't swap places as you type: every query word starts a word of the
// title, or else of the config name or the keywords. A title match outranks a hidden one.
function palMatch(c, q) {
  if (!q) return { score: 0, hl: [] };
  const title = palTitle(c), tl = title.toLowerCase(), words = [...tl.matchAll(/[a-z0-9]+/g)], hidden = (c.id + ' ' + (c.kw || '')).toLowerCase().split(/[\s-]+/);
  let score = 0; const hl = [];
  for (const t of q.toLowerCase().split(/\s+/).filter(Boolean)) {
    if (c.id.startsWith(t) && t.length > 2 && t.includes('-')) { score += 3; continue; }
    const w = words.find(w => w[0].startsWith(t) && !hl.some(h => h[0] === w.index));
    if (w) { score += w.index === 0 ? 4 : 3; hl.push([w.index, t.length]); continue; }
    if (hidden.some(h => h.startsWith(t))) { score += 1; continue; }
    return null;
  }
  return { score, hl };
}
function palKeys(c) {
  const ks = keysFor(c.id);
  if (!ks.length) return '<span class="nokey">no key</span>';
  return ks.slice(0, 2).map(k => `<span class="seq ${k.line ? 'mine' : ''}">${k.show.length > 1 ? `<span class="pre">${esc(k.show[0])}</span>` : ''}<kbd>${esc(k.show[k.show.length - 1])}</kbd></span>`).join('');
}
function palRow(c, j, m, grouped) {
  const why = c.why ? c.why() : '', title = palTitle(c);
  let t = esc(title);
  if (m && m.hl.length) { let out = '', at = 0; for (const [i, n] of [...m.hl].sort((a, b) => a[0] - b[0])) { out += esc(title.slice(at, i)) + `<b>${esc(title.slice(i, i + n))}</b>`; at = i + n; } t = out + esc(title.slice(at)); }
  const portCol = c.port ? `<span class="pal-port mono">${esc(c.port)}</span>` : '';
  return `<div class="prow ${j === PAL.i ? 'sel' : ''} ${why ? 'dis' : ''}" data-pal="${j}">${portCol}<span class="pt">${t}</span>${grouped ? '' : `<span class="pg">${c.g}</span>`}${why ? `<span class="why">${esc(why)}</span>` : c.info ? `<span class="pk info">${esc(c.info)}</span>` : `<span class="pk">${palKeys(c)}</span>`}</div>`;
}
function renderPal() {
  const q = $('palQ').value.trim(), why = c => !!(c.why && c.why());
  let h = '';
  const subHeads = { stop: 'Stop which process?', open: 'Open which port? (⇧↵ opens in external browser)', watches: 'Active watches', wakeups: 'Scheduled wake-ups', automations: 'Automations', devices: 'Open device' };
  if (PAL.sub) {
    const hits = palSubRows().map((c, n) => ({ c, n, m: palMatch(c, q) })).filter(x => x.m).sort((a, b) => b.m.score - a.m.score || a.n - b.n);
    PAL.rows = hits.map(x => x.c);
    h = hits.length ? `<div class="sec">${subHeads[PAL.sub] || 'Choose'}</div>` + hits.map((x, j) => palRow(x.c, j, x.m, true)).join('') : '';
  } else if (!q) {
    const rec = PAL.recent.map(id => CMDS.find(c => c.id === id)).filter(Boolean);
    PAL.rows = [...rec, ...PAL_GROUPS.flatMap(g => CMDS.filter(c => c.g === g && !rec.includes(c) && !(c.hide && c.hide())).sort((a, b) => Number(why(a)) - Number(why(b))))];
    let j = 0;
    if (rec.length) h += '<div class="sec">Recent</div>' + rec.map(c => palRow(c, j++, null, false)).join('');
    for (const g of PAL_GROUPS) { const cs = PAL.rows.slice(j).filter(c => c.g === g); if (!cs.length) continue; h += `<div class="sec">${g}</div>` + cs.map(c => palRow(c, j++, null, true)).join(''); }
  } else {
    const hits = CMDS.map((c, n) => ({ c, n, m: palMatch(c, q) })).filter(x => x.m && !(x.c.hide && x.c.hide())).sort((a, b) => why(a.c) - why(b.c) || b.m.score - a.m.score || a.n - b.n);
    PAL.rows = hits.map(x => x.c); h = hits.map((x, j) => palRow(x.c, j, x.m, false)).join('');
  }
  PAL.i = Math.max(0, Math.min(PAL.i, PAL.rows.length - 1));
  $('palList').innerHTML = h || `<div class="empty">No command matches. Commands are named as in config.yaml's keys, like split-right.</div>`;
  if (h) $('palList').querySelectorAll('.prow').forEach(r => r.classList.toggle('sel', +r.dataset.pal === PAL.i));
  $('palList').querySelector('.prow.sel')?.scrollIntoView({ block: 'nearest' });
  renderPalDet();
}
// detail bar is omitted in favor of inline muted reasons on disabled rows
function renderPalDet() {
  const det = $('palDet'); if (det) det.innerHTML = '';
}
function palOpen() {
  if (S.prefix) setPrefix(false);
  PAL.from = document.activeElement; PAL.i = 0; PAL.sub = null; $('palQ').value = ''; $('pal').classList.add('on'); renderPal(); $('palQ').focus();
}
function palClose(back = true) { $('pal').classList.remove('on'); if (back && PAL.from && PAL.from.isConnected && PAL.from !== document.body) PAL.from.focus(); }
function palRun(j, shift) {
  const c = PAL.rows[j]; if (!c) return;
  if (c.why && c.why()) {
    const r = $('palList').querySelector(`[data-pal="${j}"]`);
    if (r) { r.classList.remove('refused'); void r.offsetWidth; r.classList.add('refused'); setTimeout(() => r.classList.remove('refused'), 420); }
    return;
  }
  if (!c.sub) { PAL.recent = [c.id, ...PAL.recent.filter(x => x !== c.id)].slice(0, 5); localStorage.setItem('proto-pal-recent', JSON.stringify(PAL.recent)); }
  if (c.keep) return c.run(shift);
  palClose(); c.run(shift);
}
$('palQ').addEventListener('input', () => { PAL.i = 0; renderPal(); });
$('palQ').addEventListener('keydown', e => {
  e.stopPropagation();
  const down = e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n'), up = e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p');
  if (e.key === 'Escape') { e.preventDefault(); if (PAL.sub) { PAL.sub = null; PAL.i = 0; $('palQ').value = ''; return renderPal(); } return palClose(); }
  if (down || up) { e.preventDefault(); PAL.i = (PAL.i + (down ? 1 : -1) + PAL.rows.length) % Math.max(1, PAL.rows.length); return renderPal(); }
  if (e.key === 'Enter') { e.preventDefault(); return palRun(PAL.i, e.shiftKey); }
});
$('palList').addEventListener('click', e => { const r = e.target.closest('[data-pal]'); if (r) palRun(+r.dataset.pal, e.shiftKey); });
$('pal').addEventListener('mousedown', e => { if (e.target === $('pal')) { e.preventDefault(); palClose(); } });

renderCfgBan();
if (new URLSearchParams(location.search).has('palette')) addEventListener('load', palOpen);
