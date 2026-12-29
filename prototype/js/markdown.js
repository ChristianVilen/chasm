// ---------- markdown ----------
const mdImgExt = /\.(png|jpe?g|gif|webp|avif|bmp|tiff?|svg)$/i;
function decodeFileHref(href) {
  let raw = href.replace(/^&lt;|&gt;$/g, '').replaceAll('&amp;', '&').replaceAll('&quot;', '"');
  if (/^file:\/\//i.test(raw)) {
    raw = raw.replace(/^file:\/\//i, '');
    try { raw = decodeURIComponent(raw); } catch {}
  }
  return raw;
}
function sessionMentionHtml(id, turn, label) {
  const s = typeof SESSIONS !== 'undefined' ? SESSIONS.find(x => x.id === id) : null;
  const text = label || (s ? s.title : `session ${id.slice(0, 7)}`);
  const icon = typeof mi === 'function' && typeof MI !== 'undefined' ? mi(MI.agent, 11) : '';
  const suffix = turn ? `<span class="mt">#${esc(turn)}</span>` : '';
  return `<a class="seschip" data-session-link="${esc(id)}"${turn ? ` data-session-turn="${esc(turn)}"` : ''} title="${esc(`Open chasm://session/${id}${turn ? '#' + turn : ''}`)}">${icon}<span>${esc(text)}</span>${suffix}</a>`;
}
function inline(t) {
  const cards = [];
  const text = esc(t).replace(/`([^`]+)`|(!?)\[([^\]]*)\]\(([^)]+)\)|\*\*([^*]+)\*\*|(chasm:\/\/session\/([A-Za-z0-9_-]+)(?:#(\d+))?)|\b([0-9a-f]{7,40})\b/g,
    (all, code, image, label, href, bold, chasmUrl, chasmId, chasmTurn, sha) => {
      if (code) {
        if (/^[0-9a-f]{7,40}$/.test(code) && /[a-f]/.test(code) && /\d/.test(code)) {
          return `<a class="commit-sha" data-commit-sha="${code}" title="Commit ${code} · click to copy"><code>${code}</code></a>`;
        }
        return `<code>${code}</code>`;
      }
      if (sha) {
        if (/[a-f]/.test(sha) && /\d/.test(sha)) {
          return `<a class="commit-sha" data-commit-sha="${sha}" title="Commit ${sha} · click to copy">${sha}</a>`;
        }
        return sha;
      }
      if (bold) return `<b>${bold}</b>`;
      if (chasmUrl) return sessionMentionHtml(chasmId, chasmTurn, '');
      const rawHref = href.replace(/^&lt;|&gt;$/g, '');
      const cm = rawHref.match(/^chasm:\/\/session\/([A-Za-z0-9_-]+)(?:#(\d+))?$/);
      if (cm) return sessionMentionHtml(cm[1], cm[2], label && label !== rawHref ? label.replaceAll('&amp;', '&') : '');
      if (/^(https?:|mailto:)/i.test(rawHref)) return `<a href="${rawHref}">${label}</a>`;
      if (/^(?!blob:|file:)[\w+-]+:|^\/\//i.test(rawHref)) return label;
      const path = decodeFileHref(rawHref);
      const pathEsc = esc(path);
      const cleanPath = path.split(/[?#]/)[0];
      const name = cleanPath.split('/').pop();
      const file = mediaFiles.get(name), url = file ? mediaURL(file) : pathEsc;
      if (videoPath.test(cleanPath)) {
        cards.push(mediaChips([{name:label || name, url, type:'video/', size:file?.size}]));
        return image || all === esc(t) ? '' : `<a data-video="${url}" title="${pathEsc}">${label}</a>`;
      }
      if (mdImgExt.test(cleanPath) || imagePath.test(cleanPath)) {
        const attrs = `data-picture="${url}" title="${pathEsc}"`;
        if (!image) return `<a ${attrs}>${label}</a>`;
        cards.push(`<button class="media-inline" ${attrs}><img src="${url}" alt="${label || pathEsc}"></button>`);
        return '';
      }
      return `<a data-local-file="${pathEsc}" title="${pathEsc}">${label || pathEsc}</a>`;
    });
  return text + cards.join('');
}
// minimal syntax highlighting for fenced code: comments, strings, numbers, keywords, types and calls
const KW = {
  rust: 'as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while',
  ts: 'as async await break case catch class const continue default else export extends false finally for from function if implements import in instanceof interface let new null of return switch this throw true try type typeof undefined var void while yield',
  sh: 'case do done elif else esac export fi for function if in local return then until while',
  py: 'and as async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield',
};
const LANG = { rust: 'rust', rs: 'rust', ts: 'ts', tsx: 'ts', js: 'ts', jsx: 'ts', javascript: 'ts', typescript: 'ts', sh: 'sh', bash: 'sh', zsh: 'sh', shell: 'sh', py: 'py', python: 'py' };
const PRIM = /^(?:[iu](?:8|16|32|64|128|size)|f32|f64|bool|char|str|string|number|boolean|void)$/;
function hilite(code, lang) {
  const l = LANG[lang]; if (!l) return esc(code);
  const kw = new Set(KW[l].split(' ')), hash = l === 'sh' || l === 'py';
  const re = new RegExp([hash ? '#[^\\n]*' : '\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?\\*\\/', l === 'rust' ? '"(?:\\\\.|[^"\\\\])*"' : '"(?:\\\\.|[^"\\\\])*"|\'(?:\\\\.|[^\'\\\\])*\'|`(?:\\\\.|[^`\\\\])*`', '\\b\\d[\\d_]*(?:\\.\\d+)?\\w*', '[A-Za-z_]\\w*!?'].map(x => `(${x})`).join('|'), 'g');
  let out = '', at = 0, m;
  while ((m = re.exec(code))) {
    out += esc(code.slice(at, m.index)); at = re.lastIndex;
    const [t, c, s, n, id] = m, span = k => `<span class="tk-${k}">${esc(t)}</span>`;
    if (c) out += span('c'); else if (s) out += span('s'); else if (n) out += span('n');
    else if (kw.has(id)) out += span('k');
    else if (id.endsWith('!') || /^\s*(?:\(|::<)/.test(code.slice(at))) out += span('f');
    else if (/^[A-Z]/.test(id) || PRIM.test(id)) out += span('t');
    else out += esc(t);
  }
  return out + esc(code.slice(at));
}
function md(src) {
  const L = src.split('\n'); let out = '', i = 0;
  const copyIcon = typeof mi === 'function' && typeof MI !== 'undefined' ? mi(MI.copy, 12) : 'Copy';
  while (i < L.length) {
    const l = L[i];
    if (l.startsWith('```')) {
      const lang = l.slice(3).trim(); const buf = []; i++;
      while (i < L.length && !L[i].startsWith('```')) buf.push(L[i++]);
      i++; out += `<pre>${lang ? `<span class="lang">${esc(lang)}</span>` : ''}<button class="cpy" data-copycode title="Copy code">${copyIcon}</button><code>${hilite(buf.join('\n'), lang.toLowerCase())}</code></pre>`;
    } else if (/^#{1,3} /.test(l)) { const n = l.startsWith('### ') ? 3 : l.startsWith('## ') ? 2 : 1; out += `<h${n}>${inline(l.replace(/^#+ /, ''))}</h${n}>`; i++; }
    else if (/^(- |\d+\. )/.test(l)) {
      const ol = /^\d/.test(l); let items = '';
      while (i < L.length && /^(- |\d+\. )/.test(L[i])) items += `<li>${inline(L[i++].replace(/^(- |\d+\. )/, ''))}</li>`;
      out += ol ? `<ol>${items}</ol>` : `<ul>${items}</ul>`;
    } else if (l.startsWith('|')) {
      const rows = []; while (i < L.length && L[i].startsWith('|')) rows.push(L[i++]);
      out += '<div class="tbl">' + rows.filter(r => !/^\|[\s|-]+\|$/.test(r)).map((r, k) =>
        `<div class="tr${k ? '' : ' h'}">${r.slice(1, -1).split('|').map(c => `<div class="td">${inline(c.trim())}</div>`).join('')}</div>`).join('') + '</div>';
    } else if (l.startsWith('> ')) {
      const qbuf = [];
      while (i < L.length && (L[i].startsWith('> ') || L[i] === '>')) qbuf.push(L[i++].replace(/^> ?/, ''));
      out += `<blockquote><button class="cpy" data-copyquote title="Copy quote">${copyIcon}</button><p>${qbuf.map(ql => inline(ql)).join('<br>')}</p></blockquote>`;
    } else if (!l.trim()) i++;
    else { const buf = []; while (i < L.length && L[i].trim() && !/^(```|#{1,3} |- |\d+\. |\||> )/.test(L[i])) buf.push(L[i++]); out += `<p>${inline(buf.join(' '))}</p>`; }
  }
  return out;
}
