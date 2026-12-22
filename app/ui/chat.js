// Chat di Local AI Desk: conversazioni salvate (IndexedDB), allegati, markdown, anteprima del codice.
// Riconoscimento delle formule, regole del markdown e anteprima nella barra laterale sono adattati dall'app
// ufficiale Strata (github.com/Niko1221/Strata, MIT, Copyright (c) 2026 Niko1221 and the Strata contributors):
// vedi vendor/LICENZE.txt.
// Usa da app.js: $, esc, invoke, Channel, S, fmtCtx.
'use strict';
(() => {
// ---------------------------------------------------------------- markdown
const FENCE = /^(\s*)(`{3,}|~{3,})([^`]*)$/;
const ITEM = /^(\s*)([-*+]|\d{1,9}[.)])(\s+)(.*)$/;
const HR = /^\s{0,3}([-*_])(\s*\1){2,}\s*$/;
const HEAD = /^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$/;
const TABLE_SEP = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;
const indent = (l) => l.match(/^ */)[0].length;
const isSpace = (c) => c === undefined || /\s/.test(c);

function findClose(text, from, close, oneLine) {
  for (let i = from; i < text.length; i++) {
    if (oneLine && text[i] === '\n') return -1;
    if (text[i] === '\\' && close[0] === '$') { i++; continue; }
    if (text.startsWith(close, i)) return i;
  }
  return -1;
}

// Replaces math with put(html). "$5 and $10" is money, not a formula.
function cutMath(text, put) {
  if (!/\$|\\\(|\\\[/.test(text)) return text;
  let out = '';
  for (let i = 0; i < text.length;) {
    const c = text[i], n = text[i + 1];
    let open = 0, end = -1, display = false;
    if (c === '\\' && (n === '(' || n === '[')) { open = 2; display = n === '['; end = findClose(text, i + 2, display ? '\\]' : '\\)', !display); }
    else if (c === '\\') { out += c + (n ?? ''); i += 2; continue; }
    else if (c === '$' && n === '$') { open = 2; display = true; end = findClose(text, i + 2, '$$', false); if (end < 0) { out += '$$'; i += 2; continue; } }
    else if (c === '$' && !isSpace(n)) {
      open = 1; end = findClose(text, i + 1, '$', true);
      if (end <= i + 1 || isSpace(text[end - 1]) || /\d/.test(text[end + 1] || '')) end = -1;
    }
    if (end > i + open - 1 && open && text.slice(i + open, end).trim()) { out += put(math(text.slice(i + open, end), display)); i = end + open; continue; }
    out += c; i++;
  }
  return out;
}

function math(tex, display) {
  try { return window.katex.renderToString(tex.trim(), { displayMode: display, throwOnError: false }); } catch { return `<code>${esc(tex)}</code>`; }
}

function displayBlock(lines, at) {
  const first = lines[at].trim(), open = first.startsWith('$$') ? '$$' : first.startsWith('\\[') ? '\\[' : '';
  if (!open) return null;
  const close = open === '$$' ? '$$' : '\\]', body = [];
  for (let j = at; j < lines.length && j < at + 60; j++) {
    const t = j === at ? first.slice(2) : lines[j].trim(), end = t.indexOf(close);
    if (end >= 0) { if (t.slice(end + 2).trim()) return null; body.push(t.slice(0, end)); return { tex: body.join('\n'), used: j - at + 1 }; }
    body.push(t);
  }
  return null;
}

function inline(t) {
  const st = [], put = (h) => `\u0001${st.push(h) - 1}\u0001`;
  const link = (url, label) => put(`<a href="${esc(url)}" title="${esc(url)}">`) + label + put('</a>');
  t = t.replace(/\u0001/g, '').replace(/(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)/g, (_, q, c) => put(`<code>${esc(c.trim() || c)}</code>`));
  t = cutMath(t, put);
  t = t.replace(/\\([\\`*_{}[\]()#+\-.!|~>$])/g, (_, c) => put(esc(c)));
  // pictures are never fetched on their own: a remote one becomes a link
  t = t.replace(/!\[([^\]]*)\]\(([^\s)]+)[^)]*\)/g, (_, a, u) => /^data:image\/(png|jpe?g|gif|webp);base64,/i.test(u) ? put(`<img src="${esc(u)}" alt="${esc(a)}">`) : /^https?:/i.test(u) ? link(u, a || 'immagine') : a);
  t = t.replace(/\[([^\]\n]+)\]\(([^\s)]+(?:\([^\s)]*\)[^\s)]*)?)(?:\s+"[^"]*")?\)/g, (m, l, u) => /^(https?:|mailto:)/i.test(u) ? link(u, l) : m);
  t = t.replace(/https?:\/\/[^\s<>"'\u0001]+[^\s<>"'\u0001.,;:!?)\]*_]/g, (u) => link(u, put(esc(u))));
  t = esc(t)
    .replace(/\*\*(?=\S)([\s\S]+?)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^\w*])\*(?=[^\s*])([^*\n]+?)\*(?![*\w])/g, '$1<em>$2</em>')
    .replace(/(^|[^\w])_(?=[^\s_])([^_\n]+?)_(?!\w)/g, '$1<em>$2</em>')
    .replace(/~~(?=\S)(.+?)~~/g, '<del>$1</del>')
    .replace(/&lt;br\s*\/?&gt;/gi, '<br>');
  return t.replace(/\u0001(\d+)\u0001/g, (_, i) => st[i]);
}

const startsBlock = (ls, i) => FENCE.test(ls[i]) || HEAD.test(ls[i]) || HR.test(ls[i]) || /^\s*>/.test(ls[i]) || (ITEM.test(ls[i]) && ls[i].match(ITEM)[4] !== '') ||
  (ls[i].includes('|') && i + 1 < ls.length && TABLE_SEP.test(ls[i + 1])) || !!displayBlock(ls, i);
const cells = (r) => r.trim().replace(/\\\|/g, '\u0002').replace(/^\||\|$/g, '').split('|').map((s) => s.trim().replace(/\u0002/g, '|'));

function parse(ls, ctx, depth = 0) {
  const out = []; let i = 0, m;
  const n = ls.length;
  while (i < n) {
    const line = ls[i];
    if (!line.trim()) { i++; continue; }
    if ((m = line.match(FENCE))) {
      const close = new RegExp(`^\\s*${m[2][0]}{${m[2].length},}\\s*$`), cut = new RegExp(`^ {0,${m[1].length}}`), body = [];
      let closed = !ctx.live; i++;
      while (i < n) { if (close.test(ls[i])) { closed = true; i++; break; } body.push(ls[i++].replace(cut, '')); }
      out.push(codeBlock(m[3].trim(), body.join('\n'), closed, ctx)); continue;
    }
    if ((m = displayBlock(ls, i))) { out.push(`<div class="mathb">${math(m.tex, true)}</div>`); i += m.used; continue; }
    if ((m = line.match(HEAD))) { const h = Math.min(m[1].length + 1, 5); out.push(`<h${h}>${inline(m[2])}</h${h}>`); i++; continue; }
    if (HR.test(line)) { out.push('<hr>'); i++; continue; }
    if (line.includes('|') && i + 1 < n && TABLE_SEP.test(ls[i + 1])) {
      const al = cells(ls[i + 1]).map((s) => /^:-+:$/.test(s) ? ' style="text-align:center"' : /-:$/.test(s) ? ' style="text-align:right"' : '');
      const row = (r, t) => `<tr>${cells(r).map((c, k) => `<${t}${al[k] || ''}>${inline(c)}</${t}>`).join('')}</tr>`;
      const head = row(line, 'th'); let body = ''; i += 2;
      while (i < n && ls[i].includes('|')) body += row(ls[i++], 'td');
      out.push(`<div class="tw"><table><thead>${head}</thead><tbody>${body}</tbody></table></div>`); continue;
    }
    if (/^\s*>/.test(line) && depth < 12) {
      const q = []; while (i < n && /^\s*>/.test(ls[i])) q.push(ls[i++].replace(/^\s*> ?/, ''));
      out.push(`<blockquote>${parse(q, ctx, depth + 1).join('')}</blockquote>`); continue;
    }
    if ((m = line.match(ITEM)) && depth < 12) {
      const base = m[1].length, ord = /\d/.test(m[2]), start = parseInt(m[2], 10), items = [];
      const same = (l) => { const x = l.match(ITEM); return x && x[1].length < base + 2 && /\d/.test(x[2]) === ord && !HR.test(l) ? x : null; };
      const skipBlank = (j) => { while (j < n && !ls[j].trim()) j++; return j; };
      while (i < n && (m = same(ls[i]))) {
        const cut = new RegExp(`^ {0,${m[1].length + m[2].length + Math.min(m[3].length, 4)}}`), it = [m[4]]; i++;
        let fence = FENCE.test(m[4]);
        while (i < n) {
          const l = ls[i];
          if (!fence) {
            if (!l.trim()) { const j = skipBlank(i); if (j < n && indent(ls[j]) >= base + 2) { while (i < j) { it.push(''); i++; } continue; } break; }
            if (indent(l) < base + 2 && startsBlock(ls, i)) break;
          }
          const c = l.replace(cut, ''); if (FENCE.test(c)) fence = !fence;
          it.push(c); i++;
        }
        const task = !ord && it[0].match(/^\[([ xX])\]\s+(.*)$/); if (task) it[0] = task[2];
        items.push(`<li${task ? ' class="task"' : ''}>${task ? `<span class="tick">${task[1] === ' ' ? '☐' : '☑'}</span>` : ''}${parse(it, ctx, depth + 1).join('')}</li>`);
        const j = skipBlank(i); if (j < n && same(ls[j])) i = j;
      }
      out.push(ord ? `<ol start="${start}">${items.join('')}</ol>` : `<ul>${items.join('')}</ul>`); continue;
    }
    let p = line.trimStart(); i++;
    while (i < n && ls[i].trim() && !startsBlock(ls, i)) { p = p.replace(/( {2,}|\\)$/, '<br>') + '\n' + ls[i++].trimStart(); }
    out.push(`<p>${inline(p)}</p>`);
  }
  return out;
}
const mdParse = (text, live) => { const ctx = { live, codes: [] }; return { html: parse(String(text).replace(/\r\n?/g, '\n').replace(/^\t+/gm, (t) => '    '.repeat(t.length)).split('\n'), ctx), codes: ctx.codes }; };

// ---------------------------------------------------------------- code blocks
const EXT = { javascript: 'js', typescript: 'ts', python: 'py', markdown: 'md', bash: 'sh', shell: 'sh', powershell: 'ps1', batch: 'bat', rust: 'rs', csharp: 'cs', kotlin: 'kt', ruby: 'rb', yaml: 'yml', text: 'txt', plaintext: 'txt', docker: 'dockerfile' };
const ALIAS = { sh: 'bash', zsh: 'bash', shell: 'bash', console: 'bash', ps1: 'powershell', pwsh: 'powershell', bat: 'batch', cmd: 'batch', rs: 'rust', 'c++': 'cpp', h: 'c', hpp: 'cpp', golang: 'go', kt: 'kotlin', vue: 'markup', htm: 'markup', jsonc: 'json', jsonl: 'json', mjs: 'javascript', patch: 'diff', tex: 'latex' };
const hlCache = new Map();
function highlight(code, lang) {
  const g = window.Prism?.languages[ALIAS[lang] || lang];
  if (typeof g !== 'object' || code.length > 150000) return esc(code);
  const k = lang + '\n' + code;
  let h = hlCache.get(k);
  if (h === undefined) { h = Prism.highlight(code, g, lang); if (hlCache.size > 200) hlCache.clear(); hlCache.set(k, h); }
  return h;
}
function codeBlock(info, code, closed, ctx) {
  let lang = (info.match(/^[^\s:{,]+/) || [''])[0].toLowerCase();
  let name = (info.slice(lang.length).match(/[\w.-]+\.\w{1,8}/) || [''])[0];
  if (/\.\w+$/.test(lang)) { name = info.split(/\s/)[0]; lang = lang.split('.').pop(); }
  const i = ctx.codes.push({ lang, name, code, closed }) - 1, lines = code.split('\n').length;
  // while a long block is still being written, plain text: highlighting it again on every token would cost too much
  const body = closed || code.length < 12000 ? highlight(code, lang) : esc(code);
  return `<div class="cb" data-i="${i}"><div class="cb-h"><span>${esc(name || lang || 'testo')}${lines > 3 ? ` <small>${lines} righe</small>` : ''}</span>
    <span class="cb-a">${kindOf(lang) ? `<button data-cb="view">${closed ? 'Anteprima' : 'Segui'}</button>` : ''}<button data-cb="save">Salva</button><button data-cb="copy">Copia</button></span></div><pre><code>${body}</code></pre></div>`;
}
const kindOf = (lang) => ({ html: 'html', htm: 'html', svg: 'svg', md: 'md', markdown: 'md' }[lang] || '');

// Redraws only the blocks that changed, so a long answer stays smooth and a selection in the finished part survives.
function paintMd(el, text, live) {
  const { html, codes } = mdParse(text, live), old = el._h || [];
  html.forEach((h, i) => {
    if (h === old[i]) return;
    const d = document.createElement('div'); d.innerHTML = h;
    if (el.children[i]) el.children[i].replaceWith(d); else el.appendChild(d);
  });
  while (el.children.length > html.length) el.lastChild.remove();
  el._h = html;
  return codes;
}

// ---------------------------------------------------------------- storage
const idb = new Promise((ok, no) => {
  const r = indexedDB.open('strata-desk-chat', 1);
  r.onupgradeneeded = () => r.result.createObjectStore('convs', { keyPath: 'id' });
  r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error);
});
async function tx(mode, f) {
  const t = (await idb).transaction('convs', mode), r = f(t.objectStore('convs'));
  return new Promise((ok, no) => { t.oncomplete = () => ok(r.result); t.onerror = t.onabort = () => no(t.error); });
}
async function save(c) {
  if (!convs.includes(c)) return; // not sent yet, or deleted meanwhile
  try { await tx('readwrite', (s) => s.put(c)); } catch (e) { note('Conversazione non salvata: ' + e, true); }
}

// ponytail: all conversations are kept in memory; load them one by one if they ever reach hundreds of MB
let convs = [];
let C = newConv();          // open conversation
let run = null;             // { c, node } while an answer is being written
let files = [];             // attachments waiting to be sent
let P = null;               // open preview
const cfg = { temp: 0.7, maxtok: 8192, think: false, sys: '', auto: true, list: true, hard: false, hardN: 3, ...JSON.parse(localStorage.getItem('cx-cfg') || '{}') };
const saveCfg = () => localStorage.setItem('cx-cfg', JSON.stringify(cfg));

// A conversation is a tree: editing a message or asking again adds a sibling, so no answer is ever lost.
function newConv() { return { id: crypto.randomUUID(), title: '', created: Date.now(), updated: Date.now(), nodes: {}, leaf: null }; }
function addNode(c, parent, role, extra) {
  const n = { id: crypto.randomUUID(), parent, role, content: '', at: Date.now(), ...extra };
  c.nodes[n.id] = n; c.leaf = n.id; c.updated = n.at;
  return n;
}
function pathTo(c, id) { const p = []; for (let n = c.nodes[id]; n; n = c.nodes[n.parent]) p.unshift(n); return p; }
const siblings = (c, n) => Object.values(c.nodes).filter((x) => x.parent === n.parent);
function tip(c, id) { for (;;) { const k = Object.values(c.nodes).filter((x) => x.parent === id); if (!k.length) return id; id = k[k.length - 1].id; } }

const wire = (n) => n.role !== 'user' || !n.files?.length ? n.content
  : n.files.map((f) => `<file name="${f.name.replace(/"/g, "'")}">\n${f.text}\n</file>`).join('\n\n') + (n.content ? '\n\n' + n.content : '');
const estTok = (s) => Math.ceil(s.length / 3.3);

// ---------------------------------------------------------------- conversation list
function group(t) {
  const d = new Date(); d.setHours(0, 0, 0, 0);
  const days = (d - t) / 864e5;
  return days <= 0 ? 'Oggi' : days <= 1 ? 'Ieri' : days <= 7 ? 'Ultimi 7 giorni' : 'Precedenti';
}
function drawList() {
  const q = $('c-q').value.trim().toLowerCase();
  const list = convs.filter((c) => !q || c.title.toLowerCase().includes(q) || Object.values(c.nodes).some((n) => n.content.toLowerCase().includes(q))).sort((a, b) => b.updated - a.updated);
  let g = '';
  $('c-convs').innerHTML = list.map((c) => {
    const h = group(c.updated), head = h !== g ? `<h4 class="grp">${h}</h4>` : ''; g = h;
    return `${head}<div class="cv ${c === C ? 'on' : ''}" data-id="${c.id}"><button class="cv-t" title="${esc(c.title)}">${run?.c === c ? '<i class="live"></i>' : ''}${esc(c.title)}</button><button class="ib" data-a="ren" title="Rinomina" aria-label="Rinomina">✎</button><button class="ib" data-a="del" title="Elimina" aria-label="Elimina">✕</button></div>`;
  }).join('') || `<p class="muted small">${q ? 'Nessun risultato.' : 'Le conversazioni compaiono qui e restano su questo PC.'}</p>`;
}
$('c-convs').onclick = async (e) => {
  const row = e.target.closest('.cv'); if (!row) return;
  const c = convs.find((x) => x.id === row.dataset.id), a = e.target.closest('[data-a]')?.dataset.a;
  if (a === 'del') {
    if (!confirm(`Eliminare «${c.title}»? Non si può annullare.`)) return;
    if (run?.c === c) invoke('chat_stop');
    convs = convs.filter((x) => x !== c);
    try { await tx('readwrite', (s) => s.delete(c.id)); } catch (err) { note('Non eliminata: ' + err, true); }
    if (c === C) open(newConv()); else drawList();
  } else if (a === 'ren') {
    const t = row.querySelector('.cv-t'), inp = document.createElement('input'); inp.value = c.title; inp.className = 'cv-in';
    t.replaceWith(inp); inp.focus(); inp.select();
    let done = false;
    const end = (ok) => { if (done) return; done = true; if (ok && inp.value.trim()) { c.title = inp.value.trim(); save(c); } drawList(); drawHead(); };
    inp.onblur = () => end(true); inp.onkeydown = (k) => { if (k.key === 'Enter') end(true); if (k.key === 'Escape') end(false); };
  } else if (e.target.closest('.cv-t')) open(c);
};
$('c-q').oninput = drawList;

function open(c) { C = c; closePreview(); drawList(); drawMsgs(); $('input').focus(); }
$('clear-chat').onclick = () => open(newConv());
$('c-toggle').onclick = () => { cfg.list = !cfg.list; saveCfg(); layout(); };
$('c-set').onclick = () => { $('c-settings').classList.toggle('hidden'); };
function layout() { $('tab-chat').classList.toggle('nolist', !cfg.list); $('tab-chat').classList.toggle('withprev', !!P); }

// ---------------------------------------------------------------- messages
const els = new Map();      // node id -> element, for the messages on screen
function drawHead() {
  $('c-title').textContent = C.title || 'Nuova chat';
  const last = C.leaf && pathTo(C, C.leaf).reverse().find((n) => n.st?.ctx), max = S?.status === 'ready' ? S.profile?.ctx : 0;
  $('c-ctx').textContent = last ? `contesto ${last.st.ctx.toLocaleString('it')}${max ? ` / ${fmtCtx(max)} (${Math.round(100 * last.st.ctx / max)}%)` : ' token'}` : '';
  $('c-ctx').classList.toggle('warn', !!(last && max && last.st.ctx > max * 0.85));
  $('c-export').disabled = !C.leaf;
}
function drawMsgs() {
  els.clear(); $('msgs').innerHTML = '';
  const p = C.leaf ? pathTo(C, C.leaf) : [];
  if (!p.length) $('msgs').innerHTML = '<div class="empty muted">Scrivi un messaggio, oppure trascina qui file di testo, codice o PDF.</div>';
  for (const n of p) $('msgs').appendChild(msgEl(C, n));
  toEnd(); drawHead();
}
function msgEl(c, n) {
  const d = document.createElement('div'); d.className = 'msg ' + n.role; d.dataset.id = n.id;
  d.innerHTML = `<div class="who">${n.role === 'user' ? 'tu' : esc(n.model || 'modello')}</div><div class="fl"></div><details class="think hidden"><summary></summary><div></div></details><div class="body"></div><details class="bo hidden"><summary></summary><div></div></details><div class="err hidden"></div><div class="foot"><span class="acts"></span><span class="stats"></span></div>`;
  els.set(n.id, d); fill(c, n);
  return d;
}
function fill(c, n) {
  const d = els.get(n.id); if (!d) return;
  const q = (s) => d.querySelector(s), live = run?.node === n;
  if (n.role === 'user') {
    q('.body').textContent = n.content; q('.body').classList.toggle('hidden', !n.content);
    q('.fl').innerHTML = (n.files || []).map((f, i) => `<button class="chip" data-f="${i}" title="Mostra il testo letto">${esc(f.name)} <small>~${estTok(f.text).toLocaleString('it')} token</small></button>`).join('');
  } else {
    d._codes = paintMd(q('.body'), n.content, live);
    q('.body').classList.toggle('cursor', live && !!n.content);
    const t = q('.think'); t.classList.toggle('hidden', !n.reasoning);
    if (n.reasoning) {
      if (t._live !== (live && !n.content)) { t._live = live && !n.content; t.open = t._live; }
      t.firstChild.textContent = n.thinkMs ? `Ragionamento · ${(n.thinkMs / 1000).toFixed(1)} s` : 'Ragionamento';
      t.lastChild.textContent = n.reasoning;
    }
  }
  const bo = q('.bo'), B = n.bestOf; bo.classList.toggle('hidden', !B || live);
  if (B && !live && bo._n !== B) {
    bo._n = B; const why = (x) => x.finish_reason === 'length' ? 'troncata' : `${x.tokens} token`, rest = B.candidates.filter((_, i) => i + 1 !== B.chosen);
    bo.firstChild.textContent = `Compito difficile: tenuta la soluzione ${B.chosen} di ${B.n} (la più corta non troncata) · ${B.candidates.map(why).join(', ')}`;
    bo.lastChild.innerHTML = rest.map((x) => `<details><summary>Scartata · ${why(x)} · ${x.seconds} s</summary><pre></pre></details>`).join('');
    bo.lastChild.querySelectorAll('pre').forEach((p, j) => { p.textContent = rest[j].content || ''; });
  }
  q('.err').textContent = n.err || ''; q('.err').classList.toggle('hidden', !n.err);
  if (live) { q('.acts').innerHTML = ''; if (n.content || n.reasoning) q('.stats').textContent = ''; return; }
  const sib = siblings(c, n), at = sib.indexOf(n);
  q('.acts').innerHTML = (sib.length > 1 ? `<button data-m="prev" ${at ? '' : 'disabled'} aria-label="Versione precedente">‹</button><span>${at + 1}/${sib.length}</span><button data-m="next" ${at < sib.length - 1 ? '' : 'disabled'} aria-label="Versione successiva">›</button>` : '') +
    '<button data-m="copy">Copia</button>' + (n.role === 'user' ? '<button data-m="edit">Modifica</button>' : '<button data-m="again">Rigenera</button>') +
    (n.st?.finish === 'length' ? '<button data-m="more" class="hot">Continua</button>' : '');
  const s = n.st;
  q('.stats').innerHTML = !s ? '' : `${s.tps ? `<b>${s.tps.toFixed(1)} tok/s</b>` : ''}<span>primo token ${s.ttft.toFixed(2)} s</span><span>${s.toks} token${s.est ? ' (stimati)' : ''}</span><span>${s.dur.toFixed(1)} s</span>${s.finish === 'length' ? '<span class="warn">limite di token raggiunto</span>' : ''}${n.stopped ? '<span>interrotta</span>' : ''}`;
}

const nearEnd = () => $('msgs').scrollHeight - $('msgs').scrollTop - $('msgs').clientHeight < 90;
const toEnd = () => { $('msgs').scrollTop = $('msgs').scrollHeight; };
$('msgs').onscroll = () => $('c-down').classList.toggle('hidden', nearEnd());
$('c-down').onclick = toEnd;

const copy = (b, text) => { navigator.clipboard.writeText(text); const t = b.textContent; b.textContent = 'Copiato'; setTimeout(() => b.textContent = t, 1200); };
async function download(name, text) {
  try { note('Salvato in ' + await invoke('save_download', { name, text })); } catch (e) { note('Non salvato: ' + e, true); }
}
const fileName = (b) => b.name || (b.lang === 'html' ? 'pagina' : 'codice') + '.' + (EXT[b.lang] || (/^\w{1,8}$/.test(b.lang) ? b.lang : 'txt'));

$('tab-chat').addEventListener('click', (e) => {
  const a = e.target.closest('a[href]');
  if (a) { e.preventDefault(); invoke('open_url', { url: a.getAttribute('href') }).catch((x) => note(x, true)); return; }
  const el = e.target.closest('.msg'); if (!el) return;
  const n = C.nodes[el.dataset.id], cb = e.target.closest('[data-cb]'), m = e.target.closest('[data-m]'), f = e.target.closest('[data-f]');
  if (f) return showPreview({ text: n.files[+f.dataset.f].text, title: n.files[+f.dataset.f].name });
  if (cb) {
    const i = +cb.closest('.cb').dataset.i, b = el._codes[i];
    if (cb.dataset.cb === 'copy') copy(cb, b.code);
    if (cb.dataset.cb === 'save') download(fileName(b), b.code);
    if (cb.dataset.cb === 'view') showPreview({ node: n.id, i });
    return;
  }
  if (!m) return;
  const act = m.dataset.m;
  if (act === 'copy') return copy(m, n.content);
  if (run) return note('Attendi la fine della risposta in corso, oppure fermala.', true);
  if (act === 'prev' || act === 'next') { const s = siblings(C, n); C.leaf = tip(C, s[s.indexOf(n) + (act === 'next' ? 1 : -1)].id); save(C); closePreview(); drawMsgs(); }
  if (act === 'again') generate(C, n.parent);
  if (act === 'more') send('Continua esattamente da dove ti sei interrotto.', []);
  if (act === 'edit') editMsg(el, n);
});
function editMsg(el, n) {
  const b = el.querySelector('.body'), w = document.createElement('div'); w.className = 'edit';
  w.innerHTML = '<textarea rows="4"></textarea><div class="row"><button class="btn sm">Invia</button><button class="btn ghost sm">Annulla</button></div>';
  const t = w.querySelector('textarea'), [ok, no] = w.querySelectorAll('button');
  t.value = n.content; b.classList.add('hidden'); b.after(w); t.focus();
  no.onclick = () => { w.remove(); fill(C, n); };
  ok.onclick = () => {
    if (!ready() || (!t.value.trim() && !n.files?.length)) return;
    generate(C, addNode(C, n.parent, 'user', { content: t.value.trim(), files: n.files }).id);
  };
}

// ---------------------------------------------------------------- sending
let noteT = 0;
function note(msg, bad) { const n = $('c-note'); n.textContent = String(msg); n.classList.toggle('bad', !!bad); n.classList.remove('hidden'); clearTimeout(noteT); noteT = setTimeout(() => n.classList.add('hidden'), bad ? 9000 : 4000); }
function ready() {
  if (run) { note('C\'è già una risposta in corso.', true); return false; }
  if (S?.status !== 'ready') { note(S?.status === 'loading' ? 'Il modello si sta ancora caricando.' : 'Nessun modello pronto: caricane uno dalla scheda Modelli.', true); return false; }
  return true;
}
function send(text, atts) {
  if (!text && !atts.length) return false;
  if (!ready()) return false;
  const size = estTok(text) + atts.reduce((a, f) => a + estTok(f.text), 0);
  if (S.profile.ctx && size > S.profile.ctx) { note(`Gli allegati sono troppo grandi: circa ${size.toLocaleString('it')} token, il contesto caricato è ${fmtCtx(S.profile.ctx)}.`, true); return false; }
  if (!convs.includes(C)) convs.push(C);
  if (!C.title) C.title = (text || atts[0].name).replace(/\s+/g, ' ').slice(0, 60);
  generate(C, addNode(C, C.leaf, 'user', { content: text, files: atts }).id);
  return true;
}
function submit() {
  if (send($('input').value.trim(), files)) { $('input').value = ''; files = []; drawFiles(); grow(); }
}

async function generate(c, parent) {
  if (!ready()) return;
  const messages = pathTo(c, parent).filter((n) => n.content || n.files?.length).map((n) => ({ role: n.role, content: wire(n) }));
  if (cfg.sys.trim()) messages.unshift({ role: 'system', content: cfg.sys.trim() });
  const node = addNode(c, parent, 'assistant', { model: S.profile.name, reasoning: '' });
  run = { c, node }; busy(); save(c); drawList();
  if (c === C) drawMsgs();
  const body = { model: S.profile.id, messages, stream: true, stream_options: { include_usage: true }, temperature: cfg.temp, max_tokens: cfg.maxtok, chat_template_kwargs: { enable_thinking: cfg.think } };
  let chunks = 0, usage = null, first = 0, finish = '', raf = 0, saved = performance.now(), bo = null;
  const bestOf = cfg.hard ? +cfg.hardN || 3 : 0;
  const t0 = performance.now();
  const paint = () => { raf = 0; const stick = nearEnd(); fill(c, node); if (c === C) { livePreview(node); if (stick) toEnd(); } };
  const wait = setInterval(() => { if (first) return clearInterval(wait); const s = els.get(node.id)?.querySelector('.stats'); if (!s) return; const el = (performance.now() - t0) / 1000;
    s.textContent = !bestOf ? `leggo il messaggio… ${el.toFixed(0)} s` : !bo ? `compito difficile… ${el.toFixed(0)} s`
      : `soluzione ${bo.k}/${bo.n} · ${el.toFixed(0)} s` + (bo.done ? ` · attesa stimata ancora ~${Math.max(0, Math.round(bo.seconds / bo.done * bo.n - el))} s` : ''); }, 500);
  const ch = new Channel();
  ch.onmessage = (data) => {
    let j; try { j = JSON.parse(data); } catch { return; }
    if (j.error) node.err = j.error.message || String(j.error);
    if (j.usage) usage = j.usage;
    if (j.best_of_progress) bo = j.best_of_progress;
    if (j.best_of) node.bestOf = j.best_of;
    const x = j.choices?.[0]; if (!x) return;
    const r = x.delta?.reasoning_content || x.delta?.reasoning || '', t = x.delta?.content || '', now = performance.now();
    if (r || t) { first ||= now; chunks++; }
    if (t && node.reasoning && !node.thinkMs) node.thinkMs = now - first;
    node.reasoning += r; node.content += t;
    if (x.finish_reason) finish = x.finish_reason;
    if (now - saved > 3000) { saved = now; save(c); }
    raf ||= requestAnimationFrame(paint);
  };
  try { await invoke('chat', { body, bestOf: bestOf || null, onEvent: ch }); } catch (e) { if (String(e) === 'annullato') node.stopped = true; else node.err = String(e); }
  clearInterval(wait); cancelAnimationFrame(raf);
  const end = performance.now(), toks = usage?.completion_tokens ?? chunks, gen = (end - first) / 1000;
  if (first) node.st = { ttft: (first - t0) / 1000, tps: gen > 0.05 ? Math.max(toks - 1, 0) / gen : 0, toks, est: !usage, dur: (end - t0) / 1000, finish, ctx: usage ? usage.prompt_tokens + usage.completion_tokens : 0 };
  else if (!node.err && !node.stopped) node.err = 'Il modello non ha risposto.';
  c.updated = Date.now();
  run = null; busy(); paint(); save(c); drawList(); if (c === C) drawHead();
}
function busy() { $('send').classList.toggle('hidden', !!run); $('stop').classList.toggle('hidden', !run); }

$('send').onclick = submit;
$('stop').onclick = () => invoke('chat_stop');
const grow = () => { const t = $('input'); t.style.height = 'auto'; t.style.height = Math.min(t.scrollHeight + 2, innerHeight * 0.35) + 'px'; };
$('input').oninput = grow;
$('input').onkeydown = (e) => { if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); submit(); } };
document.addEventListener('keydown', (e) => {
  if (!$('tab-chat').classList.contains('active')) return;
  if (e.key === 'Escape' && run) invoke('chat_stop');
  if (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === 'n') { e.preventDefault(); open(newConv()); }
});

// ---------------------------------------------------------------- attachments
async function pdfText(buf) {
  const pdf = await import('./vendor/pdf.min.mjs');
  pdf.GlobalWorkerOptions.workerSrc = new URL('vendor/pdf.worker.min.mjs', document.baseURI).href;
  const task = pdf.getDocument({ data: buf, isEvalSupported: false }), doc = await task.promise, out = [];
  for (let i = 1; i <= doc.numPages; i++) {
    const t = await (await doc.getPage(i)).getTextContent();
    out.push(`--- pagina ${i} ---\n` + t.items.map((x) => (x.str ?? '') + (x.hasEOL ? '\n' : '')).join(''));
  }
  await task.destroy();
  if (out.join('').replace(/--- pagina \d+ ---|\s/g, '').length < 20) throw new Error('il PDF è una scansione senza testo, il modello non può leggerlo');
  return out.join('\n\n');
}
async function readFile(f) {
  if (f.size > 50 * 2 ** 20) throw new Error('supera i 50 MB');
  if (/^image\/(?!svg)/.test(f.type)) throw new Error('i modelli caricati non leggono le immagini');
  const buf = new Uint8Array(await f.arrayBuffer());
  if (/\.pdf$/i.test(f.name) || f.type === 'application/pdf') return pdfText(buf);
  if (buf[0] === 0xff && buf[1] === 0xfe) return new TextDecoder('utf-16le').decode(buf);
  if (buf.subarray(0, 8192).includes(0)) throw new Error('non è un file di testo né un PDF');
  try { return new TextDecoder('utf-8', { fatal: true }).decode(buf); } catch { return new TextDecoder('windows-1252').decode(buf); }
}
async function attach(list) {
  for (const f of list) {
    const slot = { name: f.name, text: '', busy: true }; files.push(slot); drawFiles();
    try { slot.text = await readFile(f); delete slot.busy; } catch (e) { files = files.filter((x) => x !== slot); note(`${f.name}: ${e.message || e}`, true); }
    drawFiles();
  }
  $('input').focus();
}
function drawFiles() {
  $('c-files').innerHTML = files.map((f, i) => `<span class="chip"><button data-v="${i}">${esc(f.name)} <small>${f.busy ? 'lettura…' : `~${estTok(f.text).toLocaleString('it')} token`}</small></button><button data-x="${i}" aria-label="Togli ${esc(f.name)}">✕</button></span>`).join('');
  $('send').disabled = files.some((f) => f.busy);
}
$('c-files').onclick = (e) => {
  const x = e.target.closest('[data-x]'), v = e.target.closest('[data-v]');
  if (x) { files.splice(+x.dataset.x, 1); drawFiles(); }
  else if (v && !files[+v.dataset.v].busy) showPreview({ text: files[+v.dataset.v].text, title: files[+v.dataset.v].name });
};
$('c-attach').onclick = () => $('c-file').click();
$('c-file').onchange = (e) => { attach([...e.target.files]); e.target.value = ''; };
$('input').onpaste = (e) => { const f = [...e.clipboardData.files]; if (f.length) { e.preventDefault(); attach(f); } };
const drop = $('tab-chat');
// on the whole window: a file dropped outside the chat must not make the webview open it in place of the app
window.addEventListener('dragover', (e) => { e.preventDefault(); drop.classList.toggle('drop', !!e.dataTransfer?.types.includes('Files')); });
window.addEventListener('dragleave', (e) => { if (!e.relatedTarget) drop.classList.remove('drop'); });
window.addEventListener('drop', (e) => { e.preventDefault(); drop.classList.remove('drop'); if (drop.classList.contains('active') && e.dataTransfer.files.length) attach([...e.dataTransfer.files]); });

// ---------------------------------------------------------------- preview
// The page runs in a sandbox with an opaque origin: it cannot read the app, and connect-src 'none' keeps it from
// calling the app's commands or sending data out. Scripts and styles from https CDNs do work.
const CSP = "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' https: blob:; style-src 'unsafe-inline' https:; img-src data: blob: https:; font-src data: https:; media-src data: blob: https:; worker-src blob:; connect-src 'none'; form-action 'none'";
const HOOK = `<script>(()=>{const s=m=>parent.postMessage({cxErr:String(m).slice(0,500)},'*');addEventListener('error',e=>s(e.message?e.message+(e.lineno?' (riga '+e.lineno+')':''):'risorsa non caricata: '+(e.target.src||e.target.href||'')),true);addEventListener('unhandledrejection',e=>s(e.reason))})()<\/script>`;
function buildDoc(html, codes) {
  const pick = (lang, ref) => { const l = codes.filter((b) => lang.includes(b.lang)), f = ref.split(/[\\/]/).pop(); return l.find((b) => b.name === f) || (l.length === 1 ? l[0] : null); };
  // a page split over several blocks: its local style.css and script.js come from the other blocks of the answer
  html = html.replace(/<link\b[^>]*\bhref=["'](?!https?:|\/\/|data:)([^"']+\.css)["'][^>]*>/gi, (m, r) => { const b = pick(['css'], r); return b ? `<style>${b.code}</style>` : m; })
    .replace(/<script\b([^>]*)\bsrc=["'](?!https?:|\/\/|data:)([^"']+)["']([^>]*)>\s*<\/script>/gi, (m, a, r, z) => {
      const b = pick(['js', 'javascript'], r); if (!b) return m;
      const code = b.code.replace(/<\/script/gi, '<\\/script');
      // an inline script ignores defer: run it when the page is ready, as the file would
      return /\bdefer\b/.test(a + z) ? `<script type="module">${code}</script>` : `<script${/type=["']module/.test(a + z) ? ' type="module"' : ''}>${code}</script>`;
    });
  const dt = html.match(/^\s*<!doctype[^>]*>/i)?.[0] || '<!doctype html>';
  // same line as the doctype, so the line numbers of the errors stay right
  return dt + `<meta http-equiv="Content-Security-Policy" content="${CSP}">` + HOOK + html.replace(/^\s*<!doctype[^>]*>/i, '');
}

function showPreview(p, auto) {
  P = { ...p, auto, mode: '', shown: null };
  $('c-prev').classList.remove('hidden'); layout(); drawPreview();
}
function closePreview() { if (P?.node && run?.node.id === P.node) run.noAuto = true; P = null; $('c-prev').classList.add('hidden'); $('p-body').innerHTML = ''; layout(); }
function source() {
  if (P.node) { const codes = els.get(P.node)?._codes || [], b = codes[P.i]; return b && { ...b, codes, title: b.name || fileName(b) }; }
  const lang = /\.(\w+)$/.exec(P.title)?.[1].toLowerCase() || '';
  return { lang, code: P.text, closed: true, codes: [], title: P.title, name: P.title };
}
function drawPreview() {
  const b = P && source(); if (!b) return;
  const kind = kindOf(b.lang), mode = P.mode || (kind && b.closed ? 'view' : 'code');
  const key = mode + b.closed + b.code; if (key === P.shown) return;
  P.shown = key;
  $('p-title').textContent = b.title + (b.closed ? '' : ' · in scrittura…');
  $('p-seg').classList.toggle('hidden', !kind);
  $('p-view').classList.toggle('on', mode === 'view'); $('p-code').classList.toggle('on', mode === 'code');
  const box = $('p-body');
  if (mode === 'code') {
    let pre = box.querySelector(':scope > pre');
    if (!pre) { box.innerHTML = '<pre><code></code></pre>'; pre = box.firstChild; }
    const stick = !b.closed && pre.scrollHeight - pre.scrollTop - pre.clientHeight < 90;
    pre.firstChild.innerHTML = b.closed || b.code.length < 12000 ? highlight(b.code, b.lang) : esc(b.code);
    if (stick) pre.scrollTop = pre.scrollHeight;
    setErr('');
    return;
  }
  setErr(''); box.innerHTML = '';
  if (kind === 'md') { const d = document.createElement('div'); d.className = 'msg assistant doc'; d.innerHTML = '<div class="body"></div>'; paintMd(d.firstChild, b.code, false); d.querySelectorAll('.cb-a').forEach((x) => x.remove()); box.appendChild(d); return; }
  const f = document.createElement('iframe'); f.title = 'Anteprima'; f.setAttribute('sandbox', 'allow-scripts allow-pointer-lock'); f.referrerPolicy = 'no-referrer';
  f.srcdoc = buildDoc(kind === 'svg' ? `<!doctype html><style>body{margin:0;height:100vh;display:grid;place-items:center}svg{max-width:100%;max-height:100vh}</style>${b.code}` : b.code, b.codes);
  box.appendChild(f);
}
// during the answer: follow the open block, and open a complete page by itself
function livePreview(node) {
  const codes = els.get(node.id)?._codes || [];
  if (cfg.auto && run && !run.noAuto && (!P || P.auto)) {
    const i = codes.findLastIndex((b) => b.lang === 'svg' || (b.lang === 'html' && /<!doctype\s+html|<html[\s>]/i.test(b.code)));
    if (i >= 0 && !(P?.node === node.id && P.i === i)) return showPreview({ node: node.id, i }, true);
  }
  // the css and js blocks often come after the page: draw it again once the answer is complete
  if (P?.node === node.id && !run && codes.length > 1) P.shown = null;
  if (P?.node === node.id) drawPreview();
}
let lastErr = '';
function setErr(m) { lastErr = m; $('p-err').classList.toggle('hidden', !m); $('p-errt').textContent = m; }
window.addEventListener('message', (e) => { const f = $('p-body').querySelector('iframe'); if (f && e.source === f.contentWindow && typeof e.data?.cxErr === 'string' && !lastErr) setErr(e.data.cxErr); });
$('p-fix').onclick = () => send(`L'anteprima della pagina dà questo errore:\n\n${lastErr}\n\nCorreggilo e riscrivi il file completo.`, []);
$('p-close').onclick = closePreview;
$('p-view').onclick = () => { P.mode = 'view'; drawPreview(); };
$('p-code').onclick = () => { P.mode = 'code'; drawPreview(); };
$('p-reload').onclick = () => { P.shown = null; drawPreview(); };
$('p-copy').onclick = (e) => copy(e.target, source().code);
$('p-save').onclick = () => { const b = source(); download(fileName(b), b.code); };
$('p-grip').onpointerdown = (e) => {
  const g = e.target, p = $('c-prev'); g.setPointerCapture(e.pointerId); p.classList.add('drag');
  g.onpointermove = (m) => { const r = p.getBoundingClientRect(); p.style.width = Math.max(300, Math.min(r.right - m.clientX, p.parentElement.clientWidth - 380)) + 'px'; };
  g.onpointerup = g.onpointercancel = () => { g.onpointermove = null; p.classList.remove('drag'); };
};

// ---------------------------------------------------------------- settings and export
for (const [id, k] of [['sys', 'sys'], ['temp', 'temp'], ['maxtok', 'maxtok'], ['think', 'think'], ['c-auto', 'auto'], ['c-hard', 'hard'], ['c-hardn', 'hardN']]) {
  const e = $(id), box = e.type === 'checkbox';
  if (box) e.checked = cfg[k]; else e.value = cfg[k];
  e.oninput = () => { cfg[k] = box ? e.checked : typeof cfg[k] === 'number' ? (+e.value || (k === 'temp' ? 0 : 8192)) : e.value; saveCfg(); $('temp-v').textContent = cfg.temp; };
}
$('temp-v').textContent = cfg.temp;
$('c-export').onclick = () => {
  const t = pathTo(C, C.leaf).map((n) => `## ${n.role === 'user' ? 'Tu' : n.model || 'Modello'}\n\n${(n.files || []).map((f) => `*Allegato: ${f.name}*\n\n`).join('')}${n.content}`).join('\n\n');
  download(C.title.replace(/[\\/:*?"<>|]+/g, ' ').trim().slice(0, 60) + '.md', `# ${C.title}\n\n${t}\n`);
};

// ---------------------------------------------------------------- boot
window.__chatTest = { mdParse, buildDoc, inline };
layout(); drawMsgs(); drawList(); busy();
setInterval(drawHead, 3000);
tx('readonly', (s) => s.getAll()).then((l) => { convs = l.concat(convs); drawList(); }, (e) => note('Conversazioni salvate non leggibili: ' + e, true));
})();
