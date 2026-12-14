// ---------- markdown ----------
function inline(t) {
  const cards = [];
  const text = esc(t).replace(/`([^`]+)`|(!?)\[([^\]]*)\]\(([^)]+)\)|\*\*([^*]+)\*\*/g,
    (all, code, image, label, href, bold) => {
      if (code) return `<code>${code}</code>`;
      if (bold) return `<b>${bold}</b>`;
      const path = href.replace(/^&lt;|&gt;$/g, '');
      if (/^(https?:|mailto:)/i.test(path)) return `<a href="${path}">${label}</a>`;
      if (/^(?!blob:|file:)[\w+-]+:|^\/\//i.test(path)) return label;
      const name = path.split('/').pop().replaceAll('&amp;', '&').replaceAll('&quot;', '"');
      const file = mediaFiles.get(name), url = file ? mediaURL(file) : path;
      if (videoPath.test(path)) {
        cards.push(mediaChips([{name:label || name, url, type:'video/', size:file?.size}]));
        return image || all === esc(t) ? '' : `<a data-video="${url}" title="${path}">${label}</a>`;
      }
      if (imagePath.test(path)) {
        const attrs = `data-picture="${url}" title="${path}"`;
        if (!image) return `<a ${attrs}>${label}</a>`;
        cards.push(`<button class="media-inline" ${attrs}><img src="${url}" alt="${label || path}"></button>`);
        return '';
      }
      return `<a data-local-file="${path}" title="${path}">${label || path}</a>`;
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
  while (i < L.length) {
    const l = L[i];
    if (l.startsWith('```')) {
      const lang = l.slice(3).trim(); const buf = []; i++;
      while (i < L.length && !L[i].startsWith('```')) buf.push(L[i++]);
      i++; out += `<pre>${lang ? `<span class="lang">${esc(lang)}</span>` : ''}<code>${hilite(buf.join('\n'), lang.toLowerCase())}</code></pre>`;
    } else if (/^#{2,3} /.test(l)) { const n = l.startsWith('###') ? 3 : 2; out += `<h${n}>${inline(l.replace(/^#+ /, ''))}</h${n}>`; i++; }
    else if (/^(- |\d+\. )/.test(l)) {
      const ol = /^\d/.test(l); let items = '';
      while (i < L.length && /^(- |\d+\. )/.test(L[i])) items += `<li>${inline(L[i++].replace(/^(- |\d+\. )/, ''))}</li>`;
      out += ol ? `<ol>${items}</ol>` : `<ul>${items}</ul>`;
    } else if (l.startsWith('|')) {
      const rows = []; while (i < L.length && L[i].startsWith('|')) rows.push(L[i++]);
      out += '<div class="tbl">' + rows.filter(r => !/^\|[\s|-]+\|$/.test(r)).map((r, k) =>
        `<div class="tr${k ? '' : ' h'}">${r.slice(1, -1).split('|').map(c => `<div class="td">${inline(c.trim())}</div>`).join('')}</div>`).join('') + '</div>';
    } else if (l.startsWith('> ')) { out += `<blockquote><p>${inline(l.slice(2))}</p></blockquote>`; i++; }
    else if (!l.trim()) i++;
    else { const buf = []; while (i < L.length && L[i].trim() && !/^(```|#{2,3} |- |\d+\. |\||> )/.test(L[i])) buf.push(L[i++]); out += `<p>${inline(buf.join(' '))}</p>`; }
  }
  return out;
}
