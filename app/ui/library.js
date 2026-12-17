'use strict';
// "Libreria" tab: installed models and their space, Strata catalogue, Hugging Face search. Uses the helpers of app.js.

let L = null, lCat = null, lCatErr = '', lFind = null, lFindErr = '', lBusy = '', lSeq = -1;
const lFiles = {};          // repo -> result of the file check, or a message
const gb = (b) => `${(b / 1e9).toFixed(b < 1e10 ? 1 : 0)} GB`;
const LEVEL = { best: ['on', 'ottimale'], ok: ['mid', 'buono'], slow: ['low', 'lento'], no: ['low', 'non adatto'] };

async function refreshLibrary() {
  try { L = await invoke('models_overview'); $('l-err').classList.add('hidden'); }
  catch (e) { $('l-err').textContent = String(e); $('l-err').classList.remove('hidden'); }
  drawLibrary();
}

async function loadCatalog() {
  if (!lCat) $('l-cat').innerHTML = '<span class="muted">leggo il catalogo di Strata…</span>';
  $('l-cat-run').disabled = true;
  try { lCat = await invoke('models_catalog'); lCatErr = ''; } catch (e) { lCatErr = String(e); }
  $('l-cat-run').disabled = false;
  drawLibrary();
}

function openLibrary() {
  refreshLibrary();
  loadCatalog();            // always fresh: the list follows the Strata repository
}

function fileRow(r, i, src) {
  const [cls, word] = LEVEL[r.level], dis = S?.upd?.busy ? 'disabled' : '';
  const tags = (r.recommended ? ' <span class="badge on">consigliato</span>' : r.blocked ? '' : ` <span class="badge ${cls}">${word}</span>`) + (r.unc ? ' <span class="badge unc">uncensored</span>' : '');
  const btn = r.installed && !r.update ? '<span class="muted small">installato</span>'
    : r.update ? '<span class="small" style="color:var(--warn)">nuova versione</span>'
    : r.blocked ? '' : `<button class="btn sm" data-get="${src}" data-i="${i}" ${dis}>Scarica</button>`;
  const speed = r.blocked || !r.tps ? '' : ` · ~${r.tps} tok/s stimati`;
  return `<div class="rel row"><div class="grow lib-i"><div class="name">${esc(r.title)}${tags}</div>
    <div class="muted small">${gb(r.size)} · ${esc(r.blocked || r.fit)}${speed}</div>
    <div class="muted small lib-src">${esc(r.repo)}</div></div>${btn}</div>`;
}

function fileList(rows, src) {
  const idx = rows.map((r, i) => [r, i]);
  const good = idx.filter(([r]) => !r.blocked || r.installed), bad = idx.filter(([r]) => r.blocked && !r.installed);
  const rank = { best: 0, ok: 1, slow: 2, no: 3 };
  good.sort((a, b) => b[0].recommended - a[0].recommended || rank[a[0].level] - rank[b[0].level] || b[0].size - a[0].size);
  return (good.map(([r, i]) => fileRow(r, i, src)).join('') || '<div class="muted small">Nessun file adatto a questo PC.</div>') +
    (bad.length ? `<details class="rel" data-k="bad-${esc(src)}"><summary>Non utilizzabili qui (${bad.length})</summary>${bad.map(([r, i]) => fileRow(r, i, src)).join('')}</details>` : '');
}

// redraws keep the sections the user opened
function fill(el, html) {
  const open = new Set([...el.querySelectorAll('details[open]')].map((d) => d.dataset.k));
  el.innerHTML = html;
  el.querySelectorAll('details').forEach((d) => { d.open = open.has(d.dataset.k); });
}

function drawLibrary() {
  const dis = S?.upd?.busy ? 'disabled' : '';
  if (L) {
    const models = L.models.reduce((a, m) => a + m.bytes, 0);
    $('l-space').innerHTML = `<div class="row"><span class="grow">Modelli <b>${gb(L.total)}</b> <span class="muted small">di cui ${gb(L.shared)} di file comuni, necessari a tutti</span></span><span>Liberi <b>${gb(L.free)}</b></span></div>
      <div class="bar lib-bar" title="Disco ${esc(L.folder)}"><i style="width:${100 * L.total / L.disk}%"></i><i class="o" style="width:${100 * (L.disk - L.free - L.total) / L.disk}%"></i></div>`;
    $('l-mine').innerHTML = [...L.models].sort((a, b) => b.bytes - a.bytes).map((m) => {
      const live = S?.profile?.id === m.id && (S.status === 'ready' || S.status === 'loading');
      const del = `<button class="btn ghost sm" data-del="${esc(m.id)}" ${live ? 'disabled title="In uso: fermalo prima di eliminarlo"' : dis}>Elimina</button>`;
      return `<div class="prof ${live ? 'active' : ''}"><div class="info"><div class="name">${esc(m.name)}${m.unc ? ' <span class="badge unc">uncensored</span>' : ''}</div>
        <div class="meta">${m.partial ? '<span style="color:var(--warn)">installazione incompleta</span> · ' : ''}${gb(m.bytes)}${live ? ' · in uso' : ''}</div></div>
        <div class="btns">${m.partial ? `<button class="btn sm" data-resume="${esc(m.id)}" ${dis}>Riprendi</button>` : ''}${del}</div></div>`;
    }).join('') || (models ? '' : '<p class="muted">Nessun modello installato.</p>');
  }
  if (lCat || lCatErr) {
    const c = lCat;
    fill($('l-cat'), (lCatErr ? `<div class="small" style="color:var(--err)">${esc(lCatErr)}</div>` : '') + (c ? `<div class="muted small">Strata ${esc(c.tag)}${c.note ? ` · ${esc(c.note)}` : ''}</div>` + fileList(c.rows, 'cat') +
      (c.others.length ? `<div class="rel muted small">Strata supporta anche ${esc(c.others.join(', '))}: si installano a mano, qui non sono gestiti.</div>` : '') : ''));
  }
  if (lFindErr) $('l-hf').innerHTML = `<span style="color:var(--err)">${esc(lFindErr)}</span>`;
  else if (lFind) {
    fill($('l-hf'), lFind.length ? lFind.map((m) => {
      const f = lFiles[m.repo];
      const body = !f ? '' : typeof f === 'string' ? `<div class="muted small">${esc(f)}</div>`
        : `<div class="lib-files">${f.license ? `<div class="muted small">licenza ${esc(f.license)}</div>` : ''}${f.gated ? '<div class="small" style="color:var(--warn)">Richiede di accettare le condizioni su HuggingFace: da qui non si scarica.</div>' : f.rows.length ? fileList(f.rows, m.repo) : '<div class="muted small">Nessun file che Strata possa usare.</div>'}</div>`;
      return `<div class="rel"><div class="row"><div class="grow lib-i"><div class="name">${esc(m.repo)}</div><div class="muted small">${m.downloads.toLocaleString('it-IT')} download</div></div>
        <button class="btn ghost sm" data-look="${esc(m.repo)}">${f ? 'Chiudi' : 'Vedi i file'}</button></div>${body}</div>`;
    }).join('') : '<span class="muted">Nessun modello compatibile trovato.</span>');
  }
  const on = (sel, f) => document.querySelectorAll(`#tab-library ${sel}`).forEach((e) => e.onclick = () => f(e));
  on('[data-del]', (e) => deleteModel(e.dataset.del));
  on('[data-resume]', (e) => { const m = L.models.find((x) => x.id === e.dataset.resume); getModel(m.spec, m.name); });
  on('[data-look]', (e) => lookRepo(e.dataset.look));
  on('[data-get]', (e) => {
    const r = (e.dataset.get === 'cat' ? lCat : lFiles[e.dataset.get]).rows[+e.dataset.i];
    if (!confirm(`Scaricare ${r.title}?\n\nDa: huggingface.co/${r.repo}\nDownload: ${gb(r.size)}\nSpazio necessario durante la preparazione: ${gb(r.disk)}\n\nIl modello viene verificato, preparato per questa scheda e aggiunto ai profili.`)) return;
    getModel(r.build ? { build: r.build } : { repo: r.repo, path: r.path }, r.title);
  });
}

async function getModel(spec, name) {
  try { await invoke('models_install', { spec, name }); } catch (e) { alert(e); }
}

async function deleteModel(id) {
  let p;
  try { p = await invoke('models_plan', { id }); } catch (e) { alert(e); return; }
  const list = p.files.slice(0, 4).map((f) => `• ${f.path.split('\\').pop()} (${f.size > 1e8 ? gb(f.size) : '< 0,1 GB'})`).join('\n');
  if (!confirm(`Eliminare ${p.name}?\n\nSi liberano ${gb(p.bytes)} (${p.count} file):\n${list}${p.count > 4 ? `\n• altri ${p.count - 4} file` : ''}\n\nI file vengono cancellati in modo definitivo, senza passare dal Cestino. Per riavere il modello bisogna scaricarlo o prepararlo di nuovo.`)) return;
  try { await invoke('models_delete', { id }); } catch (e) { alert(e); }
}

async function lookRepo(repo) {
  if (lFiles[repo]) { delete lFiles[repo]; drawLibrary(); return; }
  lFiles[repo] = 'controllo la compatibilità dei file, può volerci un minuto…';
  drawLibrary();
  let r;
  try { r = await invoke('models_inspect', { repo }); } catch (e) { r = String(e); }
  if (lFiles[repo]) { lFiles[repo] = r; drawLibrary(); }
}

$('l-cat-run').onclick = loadCatalog;
$('l-find').onsubmit = async (e) => {
  e.preventDefault();
  lFind = null; lFindErr = '';
  $('l-hf').innerHTML = '<span class="muted">cerco…</span>';
  try { lFind = (await invoke('models_search', { text: $('l-q').value })).repos; } catch (x) { lFindErr = String(x); }
  drawLibrary();
};
$('l-cancel').onclick = () => { if (confirm('Annullare l\'operazione in corso? Un download interrotto riprende da dove era arrivato.')) invoke('update_cancel'); };

// called by the state polling
function renderLibrary() {
  const u = S.upd, p = u.progress;
  // a short job starts and ends between two polls: then only its log lines tell
  if (u.busy !== lBusy || (!u.busy && u.seq !== lSeq)) {
    lBusy = u.busy;
    if (!lBusy) refreshProfiles();
    if ($('tab-library').classList.contains('active')) { refreshLibrary(); if (!lBusy) loadCatalog(); }
  }
  $('l-busy').textContent = u.busy || u.error || 'Attività';
  $('l-cancel').classList.toggle('hidden', !u.busy);
  const dl = u.busy && p?.total;
  $('l-prog').classList.toggle('hidden', !dl);
  if (dl) {
    const left = p.speed > 0 ? (p.total - p.done) / p.speed : 0;
    $('l-prog-bar').style.width = 100 * p.done / p.total + '%';
    $('l-prog-t').textContent = `${(100 * p.done / p.total).toFixed(0)}% · ${(p.done / 1e9).toFixed(1)} di ${(p.total / 1e9).toFixed(1)} GB · ${(p.speed / 1e6).toFixed(0)} MB/s${left ? ` · circa ${left < 90 ? '1 minuto' : Math.round(left / 60) + ' minuti'}` : ''}`;
  }
  if (u.seq !== lSeq) { lSeq = u.seq; $('l-log').textContent = u.lines.join('\n') || 'nessuna attività'; $('l-log').scrollTop = $('l-log').scrollHeight; }
}
