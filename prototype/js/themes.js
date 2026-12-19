// ---------- themes & working indicators ----------
// 21 built-in colour schemes matching crates/chasm-ui/src/scheme/ verbatim
// (15 dark, 6 light), live theme picker modal with hover/arrow preview,
// cycling shortcut helper, and working-indicator style/colour resolution.

const THEMES = [
  // Dark (15)
  {
    id: 'default', name: 'Default Dark', isDark: true,
    bg: '#131417', panel: '#191a1e', panelLow: '#16171b', panel2: '#202227',
    hover: '#25272d', sel: '#2b2e36', border: '#2b2d33', edge: '#3a3d46',
    edgeHover: '#484c57', stripe: '#3a3d45', well: '#0f1013',
    text: '#d9dbe0', text2: '#b4b7bf', strong: '#eceef2', soft: '#b6bac3',
    muted: '#8d919b', faint: '#767a84',
    run: '#6fcf97', wait: '#f2b155', fail: '#ef6b73', hot: '#ff8a5c',
    merged: '#b48ef0', draft: '#8d919b', done: '#b5d86b',
    accent: '#7aa2f7', onAccent: '#0e1014', ask: '#a3adff', claude: '#d97757',
    diffAdded: '#a8e0bf', diffRemoved: '#f0a3a8', cyan: '#7fcdd8',
  },
  {
    id: 'catppuccin-frappe', name: 'Catppuccin Frappé', isDark: true,
    bg: '#303446', panel: '#292c3c', panelLow: '#2c3041', panel2: '#414559',
    hover: '#45495d', sel: '#484d62', border: '#484d62', edge: '#51576d',
    edgeHover: '#626880', stripe: '#51576d', well: '#232634',
    text: '#c6d0f5', text2: '#b5bfe2', strong: '#d1d9f7', soft: '#b5bfe2',
    muted: '#a5adce', faint: '#949cbb',
    run: '#a6d189', wait: '#e5c890', fail: '#e78284', hot: '#ef9f76',
    merged: '#ca9ee6', draft: '#a5adce', done: '#81c8be',
    accent: '#8caaee', onAccent: '#232634', ask: '#babbf1', claude: '#ef9f76',
    diffAdded: '#afd1a7', diffRemoved: '#de98a4', cyan: '#80cec6',
  },
  {
    id: 'catppuccin-macchiato', name: 'Catppuccin Macchiato', isDark: true,
    bg: '#24273a', panel: '#1e2030', panelLow: '#212335', panel2: '#363a4f',
    hover: '#3a3e54', sel: '#3f4358', border: '#3f4358', edge: '#494d64',
    edgeHover: '#5b6078', stripe: '#494d64', well: '#181926',
    text: '#cad3f5', text2: '#b8c0e0', strong: '#d5dcf7', soft: '#b8c0e0',
    muted: '#a5adcb', faint: '#939ab7',
    run: '#a6da95', wait: '#eed49f', fail: '#ed8796', hot: '#f5a97f',
    merged: '#c6a0f6', draft: '#a5adcb', done: '#8bd5ca',
    accent: '#8aadf4', onAccent: '#181926', ask: '#b7bdf8', claude: '#f5a97f',
    diffAdded: '#b0d8b0', diffRemoved: '#e39cb1', cyan: '#63cbc0',
  },
  {
    id: 'catppuccin-mocha', name: 'Catppuccin Mocha', isDark: true,
    bg: '#1e1e2e', panel: '#181825', panelLow: '#1b1b29', panel2: '#313244',
    hover: '#353749', sel: '#3a3b4e', border: '#3a3b4e', edge: '#45475a',
    edgeHover: '#585b70', stripe: '#45475a', well: '#11111b',
    text: '#cdd6f4', text2: '#bac2de', strong: '#d7def6', soft: '#bac2de',
    muted: '#a6adc8', faint: '#9399b2',
    run: '#a6e3a1', wait: '#f9e2af', fail: '#f38ba8', hot: '#fab387',
    merged: '#cba6f7', draft: '#a6adc8', done: '#94e2d5',
    accent: '#89b4fa', onAccent: '#11111b', ask: '#b4befe', claude: '#fab387',
    diffAdded: '#b1dfb8', diffRemoved: '#e8a0bd', cyan: '#6bd7ca',
  },
  {
    id: 'tokyo-night', name: 'Tokyo Night', isDark: true,
    bg: '#1a1b26', panel: '#16161e', panelLow: '#181822', panel2: '#242738',
    hover: '#292e42', sel: '#333953', border: '#30364e', edge: '#3b4261',
    edgeHover: '#545c7e', stripe: '#3b4261', well: '#0c0e14',
    text: '#c0caf5', text2: '#a9b1d6', strong: '#cdd5f7', soft: '#a9b1d6',
    muted: '#7880a8', faint: '#717aa4',
    run: '#9ece6a', wait: '#e0af68', fail: '#f7768e', hot: '#ff9e64',
    merged: '#bb9af7', draft: '#7880a8', done: '#73daca',
    accent: '#7aa2f7', onAccent: '#0c0e14', ask: '#9d7cd8', claude: '#ff9e64',
    diffAdded: '#a8cd91', diffRemoved: '#e88eab', cyan: '#a4daff',
  },
  {
    id: 'tokyo-night-storm', name: 'Tokyo Night Storm', isDark: true,
    bg: '#24283b', panel: '#1f2335', panelLow: '#212538', panel2: '#292e42',
    hover: '#2e344b', sel: '#353b56', border: '#323852', edge: '#3b4261',
    edgeHover: '#545c7e', stripe: '#3b4261', well: '#1b1e2d',
    text: '#c0caf5', text2: '#a9b1d6', strong: '#cdd5f7', soft: '#a9b1d6',
    muted: '#848cb4', faint: '#7c86b0',
    run: '#9ece6a', wait: '#e0af68', fail: '#f7768e', hot: '#ff9e64',
    merged: '#bb9af7', draft: '#848cb4', done: '#73daca',
    accent: '#7aa2f7', onAccent: '#1b1e2d', ask: '#9d7cd8', claude: '#ff9e64',
    diffAdded: '#a8cd91', diffRemoved: '#e88eab', cyan: '#a4daff',
  },
  {
    id: 'gruvbox-dark', name: 'Gruvbox Dark', isDark: true,
    bg: '#282828', panel: '#232425', panelLow: '#252626', panel2: '#32302f',
    hover: '#3c3836', sel: '#504945', border: '#3c3836', edge: '#504945',
    edgeHover: '#665c54', stripe: '#504945', well: '#1d2021',
    text: '#ebdbb2', text2: '#d5c4a1', strong: '#fbf1c7', soft: '#d5c4a1',
    muted: '#a89984', faint: '#928374',
    run: '#b8bb26', wait: '#fabd2f', fail: '#fb5643', hot: '#fe8019',
    merged: '#d3869b', draft: '#a89984', done: '#8ec07c',
    accent: '#83a598', onAccent: '#1d2021', ask: '#83a598', claude: '#fe8019',
    diffAdded: '#c6c44d', diffRemoved: '#f77b62', cyan: '#9ac78a',
  },
  {
    id: 'nord', name: 'Nord', isDark: true,
    bg: '#2e3440', panel: '#272c36', panelLow: '#2a303b', panel2: '#3b4252',
    hover: '#3f4757', sel: '#434c5e', border: '#3f4758', edge: '#434c5e',
    edgeHover: '#4c566a', stripe: '#434c5e', well: '#22262f',
    text: '#d8dee9', text2: '#b9c0cd', strong: '#eceff4', soft: '#b9c0cd',
    muted: '#989faf', faint: '#8c94a4',
    run: '#a3be8c', wait: '#ebcb8b', fail: '#d08a91', hot: '#d28b75',
    merged: '#b691b0', draft: '#989faf', done: '#8fbcbb',
    accent: '#88c0d0', onAccent: '#22262f', ask: '#81a1c1', claude: '#d28b75',
    diffAdded: '#b2c7a6', diffRemoved: '#d2a1a9', cyan: '#9dc4c3',
  },
  {
    id: 'dracula', name: 'Dracula', isDark: true,
    bg: '#282a36', panel: '#21222c', panelLow: '#242631', panel2: '#353746',
    hover: '#3c3e4f', sel: '#44475a', border: '#393b4c', edge: '#44475a',
    edgeHover: '#6272a4', stripe: '#44475a', well: '#191a21',
    text: '#f8f8f2', text2: '#d7dbe1', strong: '#ffffff', soft: '#d7dbe1',
    muted: '#b0b8cd', faint: '#7b88b1',
    run: '#50fa7b', wait: '#f1fa8c', fail: '#ff5555', hot: '#ffb86c',
    merged: '#ff79c6', draft: '#b0b8cd', done: '#8be9fd',
    accent: '#bd93f9', onAccent: '#191a21', ask: '#bd93f9', claude: '#ffb86c',
    diffAdded: '#7ff99c', diffRemoved: '#fd8381', cyan: '#a4ffff',
  },
  {
    id: 'rose-pine', name: 'Rosé Pine', isDark: true,
    bg: '#191724', panel: '#1f1d2e', panelLow: '#1c1a2a', panel2: '#26233a',
    hover: '#21202e', sel: '#403d52', border: '#302d43', edge: '#403d52',
    edgeHover: '#524f67', stripe: '#403d52', well: '#14121c',
    text: '#e0def4', text2: '#b6b3ce', strong: '#e6e5f6', soft: '#b6b3ce',
    muted: '#908caa', faint: '#7a7692',
    run: '#588ea4', wait: '#f6c177', fail: '#eb6f92', hot: '#ebbcba',
    merged: '#c4a7e7', draft: '#908caa', done: '#9ccfd8',
    accent: '#9ccfd8', onAccent: '#14121c', ask: '#d6b0d3', claude: '#ebbcba',
    diffAdded: '#7ea5ba', diffRemoved: '#e88ead', cyan: '#ebbcba',
  },
  {
    id: 'rose-pine-moon', name: 'Rosé Pine Moon', isDark: true,
    bg: '#232136', panel: '#2a273f', panelLow: '#27243b', panel2: '#393552',
    hover: '#2a283e', sel: '#44415a', border: '#3f3b56', edge: '#44415a',
    edgeHover: '#56526e', stripe: '#44415a', well: '#1b1a2a',
    text: '#e0def4', text2: '#b6b3ce', strong: '#e6e5f6', soft: '#b6b3ce',
    muted: '#908caa', faint: '#837f9a',
    run: '#519ab8', wait: '#f6c177', fail: '#eb6f92', hot: '#ea9a97',
    merged: '#c4a7e7', draft: '#908caa', done: '#9ccfd8',
    accent: '#9ccfd8', onAccent: '#1b1a2a', ask: '#d5a1c3', claude: '#ea9a97',
    diffAdded: '#79adc9', diffRemoved: '#e88ead', cyan: '#eb9d9b',
  },
  {
    id: 'one-dark', name: 'One Dark', isDark: true,
    bg: '#282c34', panel: '#21252b', panelLow: '#24282f', panel2: '#31353f',
    hover: '#393f4a', sel: '#3b3f4c', border: '#353a45', edge: '#393f4a',
    edgeHover: '#5c6370', stripe: '#393f4a', well: '#181a1f',
    text: '#b6bcc7', text2: '#a5acb8', strong: '#c3c8d1', soft: '#a2a9b6',
    muted: '#8a919e', faint: '#848b97',
    run: '#98c379', wait: '#e5c07b', fail: '#e96c77', hot: '#d19a66',
    merged: '#c678dd', draft: '#8a919e', done: '#56b6c2',
    accent: '#61afef', onAccent: '#181a1f', ask: '#61afef', claude: '#d19a66',
    diffAdded: '#a0c18f', diffRemoved: '#db828d', cyan: '#5cb9c4',
  },
  {
    id: 'solarized-dark', name: 'Solarized Dark', isDark: true,
    bg: '#002b36', panel: '#00252e', panelLow: '#002832', panel2: '#073642',
    hover: '#04313d', sel: '#123e49', border: '#16404b', edge: '#234a54',
    edgeHover: '#586e75', stripe: '#234a54', well: '#001f27',
    text: '#a9b4b4', text2: '#98a5a6', strong: '#eee8d5', soft: '#8a9a9b',
    muted: '#839496', faint: '#77888d',
    run: '#859900', wait: '#b58900', fail: '#e56664', hot: '#d67349',
    merged: '#8488ce', draft: '#839496', done: '#2aa198',
    accent: '#3895d6', onAccent: '#001f27', ask: '#da5595', claude: '#d67349',
    diffAdded: '#8fa132', diffRemoved: '#d47c7a', cyan: '#98a5a5',
  },
  {
    id: 'github-dark', name: 'GitHub Dark', isDark: true,
    bg: '#0d1117', panel: '#151b23', panelLow: '#11171e', panel2: '#212830',
    hover: '#262c36', sel: '#2a313c', border: '#2f3742', edge: '#3d444d',
    edgeHover: '#656c76', stripe: '#3d444d', well: '#010409',
    text: '#f0f6fc', text2: '#d1d7e0', strong: '#ffffff', soft: '#d1d7e0',
    muted: '#9198a1', faint: '#6e757f',
    run: '#3fb950', wait: '#d29922', fail: '#ff7b72', hot: '#f0883e',
    merged: '#d2a8ff', draft: '#9198a1', done: '#39c5cf',
    accent: '#58a6ff', onAccent: '#010409', ask: '#ab7df8', claude: '#f0883e',
    diffAdded: '#71ca80', diffRemoved: '#fb9d99', cyan: '#56d4dd',
  },
  {
    id: 'kanagawa', name: 'Kanagawa', isDark: true,
    bg: '#1f1f28', panel: '#1a1a22', panelLow: '#1c1c25', panel2: '#2a2a37',
    hover: '#223249', sel: '#2d4f67', border: '#2f2f3e', edge: '#363646',
    edgeHover: '#54546d', stripe: '#363646', well: '#16161d',
    text: '#dcd7ba', text2: '#c8c093', strong: '#e3dfc8', soft: '#c8c093',
    muted: '#a19c80', faint: '#817f74',
    run: '#98bb6c', wait: '#e6c384', fail: '#e46876', hot: '#ffa066',
    merged: '#957fb8', draft: '#a19c80', done: '#7aa89f',
    accent: '#7e9cd8', onAccent: '#16161d', ask: '#d27e99', claude: '#ffa066',
    diffAdded: '#abc382', diffRemoved: '#e28789', cyan: '#a3c3bd',
  },
  // Light (6)
  {
    id: 'catppuccin-latte', name: 'Catppuccin Latte', isDark: false,
    bg: '#eff1f5', panel: '#e6e9ef', panelLow: '#eaedf2', panel2: '#fbfbfc',
    hover: '#e0e3ea', sel: '#d8dce4', border: '#bcc0cc', edge: '#acb0be',
    edgeHover: '#9ca0b0', stripe: '#bcc0cc', well: '#dce0e8',
    text: '#4c4f69', text2: '#51546e', strong: '#3b3e52', soft: '#51546e',
    muted: '#60637b', faint: '#666980',
    run: '#2d701e', wait: '#915c13', fail: '#c40e35', hot: '#b24608',
    merged: '#8839ef', draft: '#60637b', done: '#116e73',
    accent: '#1e66f5', onAccent: '#ffffff', ask: '#4b59a7', claude: '#b74808',
    diffAdded: '#28641b', diffRemoved: '#ac0c2f', cyan: '#116a6f',
  },
  {
    id: 'tokyo-night-day', name: 'Tokyo Night Day', isDark: false,
    bg: '#e1e2e7', panel: '#d0d5e3', panelLow: '#d8dbe5', panel2: '#f7f7f8',
    hover: '#d9dce5', sel: '#d4d8e4', border: '#c4c8da', edge: '#a8aecb',
    edgeHover: '#848cb5', stripe: '#a8aecb', well: '#cbcfdf',
    text: '#243e7c', text2: '#2f4a8b', strong: '#1e3569', soft: '#3a559b',
    muted: '#425896', faint: '#4b5e93',
    run: '#485f2e', wait: '#715732', fail: '#a91d46', hot: '#8e4a00',
    merged: '#7043b1', draft: '#425896', done: '#0d6856',
    accent: '#215ba9', onAccent: '#ffffff', ask: '#874ad5', claude: '#8e4a00',
    diffAdded: '#3f5429', diffRemoved: '#94193d', cyan: '#006384',
  },
  {
    id: 'gruvbox-light', name: 'Gruvbox Light', isDark: false,
    bg: '#fbf1c7', panel: '#f2e5bc', panelLow: '#f6eac1', panel2: '#fcfbed',
    hover: '#f0e2b9', sel: '#e3d3ac', border: '#d5c4a1', edge: '#bdae93',
    edgeHover: '#a89984', stripe: '#bdae93', well: '#ebdbb2',
    text: '#3c3836', text2: '#504945', strong: '#282828', soft: '#504945',
    muted: '#665c54', faint: '#71665c',
    run: '#67620c', wait: '#8d5c10', fail: '#9d0006', hot: '#af3a03',
    merged: '#8f3f71', draft: '#665c54', done: '#3c7050',
    accent: '#076678', onAccent: '#ffffff', ask: '#076678', claude: '#af3a03',
    diffAdded: '#5c580b', diffRemoved: '#9d0006', cyan: '#426343',
  },
  {
    id: 'rose-pine-dawn', name: 'Rosé Pine Dawn', isDark: false,
    bg: '#faf4ed', panel: '#f2e9e1', panelLow: '#f6eee6', panel2: '#fffaf3',
    hover: '#f4ede8', sel: '#dfdad9', border: '#dfdad9', edge: '#cecacd',
    edgeHover: '#9893a5', stripe: '#cecacd', well: '#eae3de',
    text: '#4f4a6e', text2: '#5b5679', strong: '#464261', soft: '#666184',
    muted: '#686484', faint: '#6e6a86',
    run: '#286983', wait: '#8e5f20', fail: '#935164', hot: '#945957',
    merged: '#736287', draft: '#686484', done: '#417079',
    accent: '#286983', onAccent: '#ffffff', ask: '#5c7296', claude: '#945957',
    diffAdded: '#256179', diffRemoved: '#85495a', cyan: '#86514f',
  },
  {
    id: 'solarized-light', name: 'Solarized Light', isDark: false,
    bg: '#fdf6e3', panel: '#eee8d5', panelLow: '#f5eedb', panel2: '#fefcf7',
    hover: '#f5eedb', sel: '#dcd9c9', border: '#d3d2c4', edge: '#bec1b6',
    edgeHover: '#93a1a1', stripe: '#bec1b6', well: '#d9d7c8',
    text: '#3a484d', text2: '#445459', strong: '#073642', soft: '#4d6066',
    muted: '#4f6268', faint: '#57676a',
    run: '#566300', wait: '#836300', fail: '#b02825', hot: '#b44314',
    merged: '#5d61a8', draft: '#4f6268', done: '#1e736d',
    accent: '#1e6ca4', onAccent: '#ffffff', ask: '#d33682', claude: '#b44314',
    diffAdded: '#4c5700', diffRemoved: '#9b2321', cyan: '#1b6963',
  },
  {
    id: 'github-light', name: 'GitHub Light', isDark: false,
    bg: '#f6f8fa', panel: '#eff2f5', panelLow: '#f2f5f7', panel2: '#ffffff',
    hover: '#f3f5f8', sel: '#e0e6eb', border: '#dae0e7', edge: '#d1d9e0',
    edgeHover: '#c8d1da', stripe: '#d1d9e0', well: '#e6eaef',
    text: '#1f2328', text2: '#393f46', strong: '#191c20', soft: '#393f46',
    muted: '#59636e', faint: '#69717c',
    run: '#197834', wait: '#956400', fail: '#cb212d', hot: '#b94b00',
    merged: '#804fdc', draft: '#59636e', done: '#1a7980',
    accent: '#0969da', onAccent: '#ffffff', ask: '#bf3989', claude: '#b94b00',
    diffAdded: '#166c2f', diffRemoved: '#b41e28', cyan: '#187077',
  },
];

const THEME_BY_ID = Object.fromEntries(THEMES.map(t => [t.id, t]));

const SPINNER_STYLES = [
  ['spinner', 'Spinner'],
  ['pulse-bars', 'Pulse bars'],
  ['neural-matrix', 'Neural matrix'],
  ['quad-stepper', 'Quad stepper'],
  ['braille-trace', 'Braille trace'],
  ['breathing-core', 'Breathing core'],
  ['log-tail', 'Log tail'],
];

const SPINNER_COLORS = [
  ['green', 'Green', 'var(--run)'],
  ['accent', 'Accent', 'var(--accent)'],
  ['cyan', 'Cyan', '#5cc8dc'],
  ['amber', 'Amber', 'var(--wait)'],
  ['purple', 'Purple', 'var(--merged)'],
  ['coral', 'Coral', 'var(--hot)'],
  ['neutral', 'Neutral', 'var(--text2)'],
];

function resolveTheme(id) {
  if (id === 'system') {
    const isLight = window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches;
    const picked = isLight ? S.lightTheme : S.darkTheme;
    return THEME_BY_ID[picked] || THEME_BY_ID[isLight ? 'catppuccin-latte' : 'default'];
  }
  return THEME_BY_ID[id] || THEME_BY_ID.default;
}

function applyTheme(id, previewOnly) {
  const t = resolveTheme(id ?? S.theme);
  const root = document.documentElement;
  const st = root.style;
  const vars = {
    '--bg': t.bg,
    '--panel': t.panel,
    '--panel-low': t.panelLow,
    '--panel2': t.panel2,
    '--hover': t.hover,
    '--sel': t.sel,
    '--border': t.border,
    '--edge': t.edge,
    '--edge-hover': t.edgeHover,
    '--stripe': t.stripe,
    '--well': t.well,
    '--text': t.text,
    '--text2': t.text2,
    '--strong': t.strong,
    '--soft': t.soft,
    '--muted': t.muted,
    '--faint': t.faint,
    '--run': t.run,
    '--wait': t.wait,
    '--fail': t.fail,
    '--hot': t.hot,
    '--merged': t.merged,
    '--draft': t.draft,
    '--done': t.done,
    '--accent': t.accent,
    '--on-accent': t.onAccent,
    '--ask': t.ask,
    '--claude': t.claude,
    '--diff-added': t.diffAdded,
    '--diff-removed': t.diffRemoved,
    '--ring': `color-mix(in srgb, ${t.accent} ${t.isDark ? 22 : 28}%, transparent)`,
    '--wash': t.isDark ? '#ffffff12' : `color-mix(in srgb, ${t.text} 8%, transparent)`,
    '--wash-dark': '#00000024',
    '--popup-scrim': t.isDark ? 'rgba(0,0,0,.42)' : `color-mix(in srgb, ${t.text} 16%, transparent)`,
    '--modal-scrim': t.isDark ? 'rgba(5,6,8,.62)' : `color-mix(in srgb, ${t.text} 28%, transparent)`,
    '--lightbox-scrim': t.isDark ? 'rgba(5,6,8,.86)' : 'rgba(17,17,27,.83)',
    '--shadow': t.isDark ? 'rgba(0,0,0,.5)' : `color-mix(in srgb, ${t.text} 16%, transparent)`,
    '--scroll-edge': t.isDark ? 'rgba(0,0,0,.38)' : `color-mix(in srgb, ${t.text} 14%, transparent)`,
  };
  for (const [k, v] of Object.entries(vars)) st.setProperty(k, v);
  root.dataset.theme = t.id;
  root.dataset.themeMode = t.isDark ? 'dark' : 'light';
  if (!previewOnly && id !== undefined) S.theme = id;
  applyWorkingIndicator();
  return t;
}

function applyWorkingIndicator() {
  const root = document.documentElement;
  const t = THEME_BY_ID[root.dataset.theme] || THEME_BY_ID.default;
  const c = String(S.spinnerColor || 'green').trim().toLowerCase();
  const named = {
    green: 'var(--run)',
    accent: 'var(--accent)',
    cyan: t.cyan || '#5cc8dc',
    amber: 'var(--wait)',
    purple: 'var(--merged)',
    coral: 'var(--hot)',
    neutral: 'var(--text2)',
  };
  let resolved = named[c];
  if (!resolved && /^#[0-9a-f]{6}$/i.test(c)) resolved = c;
  if (!resolved) resolved = 'var(--run)';
  root.style.setProperty('--working', resolved);
  const op = Math.max(0, Math.min(1, Number.isFinite(+S.inactiveOpacity) ? +S.inactiveOpacity : 0.62));
  root.style.setProperty('--inactive-pane-opacity', String(op));
  root.dataset.spinner = S.spinner || 'spinner';
}

function renderSpinnerGlyph(style) {
  if (style === 'pulse-bars') return '<span class="spv spv-bars"><i></i><i></i><i></i></span>';
  if (style === 'neural-matrix') return '<span class="spv spv-matrix">' + '<i></i>'.repeat(9) + '</span>';
  if (style === 'quad-stepper') return '<span class="spv spv-quad"><i></i><i></i><i></i><i></i></span>';
  if (style === 'braille-trace') return '<span class="spv spv-braille"><i></i><i></i><i></i><i></i><i></i><i></i></span>';
  if (style === 'breathing-core') return '<span class="spv spv-core"><i></i></span>';
  if (style === 'log-tail') return '<span class="spv spv-log"><i></i><i></i><i></i></span>';
  return '<span class="spv spv-arc"></span>';
}

// ---------- live theme picker (#themedlg / #themeBody) ----------
const TP = { open: false, q: '', idx: 0, prevTheme: 'default', list: [] };

function tpFiltered() {
  const q = TP.q.trim().toLowerCase();
  return q ? THEMES.filter(t => t.name.toLowerCase().includes(q) || t.id.includes(q) || (t.isDark ? 'dark' : 'light').includes(q)) : THEMES;
}

function tpSwatch(t) {
  return `<span class="tpsw" style="background:${t.bg};border-color:${t.edge}">`
    + `<i style="background:${t.panel}"></i>`
    + `<i style="background:${t.accent}"></i>`
    + `<i style="background:${t.run}"></i>`
    + `<i style="background:${t.wait}"></i>`
    + `<i style="background:${t.fail}"></i>`
    + `</span>`;
}

function tpRenderList() {
  TP.list = tpFiltered();
  if (TP.idx >= TP.list.length) TP.idx = Math.max(0, TP.list.length - 1);
  const el = $('tpList');
  if (!el) return;
  if (!TP.list.length) {
    el.innerHTML = `<div class="empty">No theme matches “${esc(TP.q)}”.</div>`;
    return;
  }
  const dark = TP.list.filter(t => t.isDark);
  const light = TP.list.filter(t => !t.isDark);
  let i = 0;
  const row = t => {
    const k = i++, cur = t.id === TP.prevTheme, sel = k === TP.idx;
    return `<div class="prow tprow ${sel ? 'sel' : ''}" data-tp-i="${k}" data-tp-id="${t.id}">`
      + tpSwatch(t)
      + `<div class="sbody"><div class="stitle"><b>${esc(t.name)}</b><span class="pp">${esc(t.id)}</span></div></div>`
      + (cur ? '<span class="tag cur">current</span>' : '')
      + `<span class="tag c">${t.isDark ? 'Dark' : 'Light'}</span>`
      + `</div>`;
  };
  el.innerHTML = (dark.length ? `<div class="sec">Dark <span class="n">${dark.length}</span></div>` + dark.map(row).join('') : '')
    + (light.length ? `<div class="sec">Light <span class="n">${light.length}</span></div>` + light.map(row).join('') : '');
  const active = el.querySelector('.prow.sel');
  if (active) active.scrollIntoView({ block: 'nearest' });
}

function tpPreview(idx) {
  if (idx < 0 || idx >= TP.list.length) return;
  TP.idx = idx;
  const t = TP.list[idx];
  applyTheme(t.id, true);
  const el = $('tpList');
  if (el) el.querySelectorAll('.prow').forEach(r => r.classList.toggle('sel', +r.dataset.tpI === idx));
  const cur = el && el.querySelector('.prow.sel');
  if (cur) cur.scrollIntoView({ block: 'nearest' });
}

function tpClose(save) {
  if (!TP.open) return;
  TP.open = false;
  $('themedlg').classList.remove('on');
  if (save && TP.list[TP.idx]) {
    const id = TP.list[TP.idx].id;
    applyTheme(id, false);
    if (typeof cfgWrite === 'function' && CFG.R && CFG.R.ok && !S.offline) cfgWrite('ui.theme', id);
    else if (typeof renderSettings === 'function') renderSettings();
    toast('Theme set', TP.list[TP.idx].name);
  } else {
    applyTheme(TP.prevTheme, false);
  }
  if ($('input') && !ST.on) $('input').focus();
}

function openThemePicker() {
  closeMenu();
  TP.open = true;
  TP.prevTheme = S.theme || 'default';
  TP.q = '';
  const activeId = resolveTheme(TP.prevTheme).id;
  TP.list = THEMES;
  TP.idx = Math.max(0, THEMES.findIndex(t => t.id === activeId));
  $('themeBody').innerHTML = `<div class="pin"><span class="pic">${mi('<circle cx="8" cy="8" r="5.5"/><path d="M8 2.5a5.5 5.5 0 0 1 0 11z" fill="currentColor" stroke="none"/>', 14)}</span>`
    + `<input id="tpQ" placeholder="Preview a theme…" autocomplete="off" spellcheck="false"></div>`
    + `<div class="plist" id="tpList"></div>`
    + `<div class="pfoot"><span class="kh"><kbd>↑</kbd><kbd>↓</kbd>preview</span><span class="kh"><kbd>↵</kbd>save</span><span class="kh end"><kbd>esc</kbd>cancel</span></div>`;
  $('themedlg').classList.add('on');
  tpRenderList();
  const inp = $('tpQ');
  inp.value = '';
  inp.focus();
  inp.oninput = () => {
    TP.q = inp.value;
    TP.idx = 0;
    tpRenderList();
    if (TP.list[0]) applyTheme(TP.list[0].id, true);
  };
}

function stepTheme(dir) {
  const curId = resolveTheme(S.theme).id;
  const idx = Math.max(0, THEMES.findIndex(t => t.id === curId));
  const nextIdx = (idx + (dir < 0 ? -1 : 1) + THEMES.length) % THEMES.length;
  const t = THEMES[nextIdx];
  applyTheme(t.id, false);
  if (typeof CFG !== 'undefined' && CFG.R && CFG.R.ok && !S.offline && typeof cfgWrite === 'function') cfgWrite('ui.theme', t.id);
  else if (typeof renderSettings === 'function' && ST.on) renderSettings();
  toast(`Theme: ${t.name} (${nextIdx + 1} of ${THEMES.length})`, '', { id: 'theme-cycle' });
  return t;
}

document.addEventListener('mouseover', e => {
  if (!TP.open) return;
  const r = e.target.closest('#tpList .prow');
  if (r && +r.dataset.tpI !== TP.idx) tpPreview(+r.dataset.tpI);
});
document.addEventListener('click', e => {
  if (!TP.open) return;
  if (e.target === $('themedlg')) return tpClose(false);
  const r = e.target.closest('#tpList .prow');
  if (r) { TP.idx = +r.dataset.tpI; tpClose(true); }
});
document.addEventListener('keydown', e => {
  if (!TP.open) return;
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return tpClose(false); }
  if (e.key === 'ArrowDown') { e.preventDefault(); e.stopPropagation(); return tpPreview(Math.min(TP.list.length - 1, TP.idx + 1)); }
  if (e.key === 'ArrowUp') { e.preventDefault(); e.stopPropagation(); return tpPreview(Math.max(0, TP.idx - 1)); }
  if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return tpClose(true); }
}, true);

if (window.matchMedia) {
  const mq = window.matchMedia('(prefers-color-scheme: light)');
  const onSchemeChange = () => { if (S.theme === 'system') applyTheme('system', true); };
  if (mq.addEventListener) mq.addEventListener('change', onSchemeChange);
}

applyTheme(S.theme || 'default', true);
