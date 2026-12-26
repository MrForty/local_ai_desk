'use strict';
const { invoke, Channel } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const gib = (mib) => (mib / 1024).toFixed(1);

let S = null;              // last backend state
let profiles = [];
let logNext = 0;
const LOG_MAX = 5000;
let logLines = [];          // ring buffer of strings
let logDirty = true;
let lanIp = '';
let gwModel = '';

// ---------------------------------------------------------------- tabs
document.querySelectorAll('.tabs button').forEach((b) => b.onclick = () => {
  document.querySelectorAll('.tabs button').forEach((x) => { x.classList.toggle('active', x === b); if (x === b) x.setAttribute('aria-current', 'page'); else x.removeAttribute('aria-current'); });
  document.querySelectorAll('.tab').forEach((t) => t.classList.toggle('active', t.id === 'tab-' + b.dataset.tab));
  if (b.dataset.tab === 'update') refreshUpdate();
  if (b.dataset.tab === 'library') openLibrary();
  if (b.dataset.tab === 'pc') openMachine();
  if (b.dataset.tab === 'monitor') { logDirty = true; renderLog(); drawChart(); }
});

// ---------------------------------------------------------------- models
function fmtElapsed(s) { s = Math.floor(s); return s < 60 ? `${s} s` : `${Math.floor(s / 60)}m ${s % 60}s`; }

const fmtCtx = (n) => n >= 1024 ? `${Math.round(n / 1024)}K` : String(n);

function profCard(p, cur, st, busy) {
  const active = p.id === cur && st !== 'off';
  let state = '';
  if (active) state = { loading: `<span style="color:var(--warn)">caricamento… ${fmtElapsed(S.elapsed)}</span>`, ready: '<span style="color:var(--ok)">pronto</span>', error: '<span style="color:var(--err)">errore</span>' }[st] || '';
  if (active && S.profile?.ctx) state += ` <span class="muted">· contesto ${fmtCtx(S.profile.ctx)}</span>`;
  const bad = p.missing?.length > 0;
  let btns;
  if (active && busy) btns = `<button class="btn ghost" data-stop>Ferma</button>`;
  else btns = `<button class="btn" data-load="${p.id}" ${bad ? 'disabled title="percorsi mancanti"' : loadingId ? 'disabled' : ''}>${loadingId === p.id ? 'Controllo…' : busy ? 'Passa a' : 'Carica'}</button>`;
  const ch = p.context?.choices || [];
  const sel = `<select class="ctx" data-ctx="${p.id}" title="Contesto (${esc(p.context?.arg || '')})" ${ch.length < 2 ? 'disabled' : ''}>` +
    ch.map((c) => { const e = p.context?.expected_tps?.[c]; return `<option value="${c}" ${c === p.selected_ctx ? 'selected' : ''} ${e ? `title="${esc(e)} tok/s"` : ''}>${fmtCtx(c)}${e ? ' · ' + esc(String(e).split(' ')[0]) + ' tok/s' : ''}</option>`; }).join('') + '</select>';
  const miss = bad ? `<div class="miss">Mancano: ${p.missing.map((m) => `<code>${esc(m)}</code>`).join(' ')}</div>` : '';
  return `<div class="prof ${active ? 'active' : ''}"><div class="info">
    <div class="name">${esc(p.name)}${p.group === 'uncensored' ? ' <span class="badge unc">uncensored</span>' : ''}</div>
    <div class="meta">${p.expected_tps ? `~${p.expected_tps} tok/s attesi · ` : ''}porta ${p.port} · ${esc(p.note || '')}</div>
    <div class="state">${state}</div>${miss}</div><div class="btns"><label class="ctx-l">ctx ${sel}</label>${btns}</div></div>`;
}

function renderProfiles() {
  const cur = S?.profile?.id, st = S?.status || 'off';
  const busy = st === 'loading' || st === 'ready';
  const groups = [['original', 'Originali'], ['uncensored', 'Uncensored']];
  $('profiles').innerHTML = groups.map(([g, title]) => {
    const list = profiles.filter((p) => (p.group || 'original') === g);
    return list.length ? `<h4 class="grp">${title}</h4>` + list.map((p) => profCard(p, cur, st, busy)).join('') : '';
  }).join('');
  $('profiles').querySelectorAll('[data-load]').forEach((b) => b.onclick = () => loadProfile(b.dataset.load));
  $('profiles').querySelectorAll('[data-stop]').forEach((b) => b.onclick = () => stopModel(b));
  $('profiles').querySelectorAll('[data-ctx]').forEach((s) => s.onchange = () => changeCtx(s.dataset.ctx, +s.value, s));
}

async function stopModel(b) {
  b.disabled = true; b.textContent = 'Fermo…';
  try { await invoke('stop_model'); } catch (e) { alert(e); }
  lastProfKey = '';
}

async function changeCtx(id, ctx, el) {
  const p = profiles.find((x) => x.id === id);
  const loaded = S?.profile?.id === id && (S.status === 'ready' || S.status === 'loading');
  if (loaded && ctx !== S.profile.ctx) {
    if (!confirm(`Il modello è carico con contesto ${fmtCtx(S.profile.ctx)}. Ricaricarlo con ${fmtCtx(ctx)}?`)) { el.value = p.selected_ctx; return; }
    p.selected_ctx = ctx;
    await loadProfile(id);
    return;
  }
  p.selected_ctx = ctx;
  await invoke('set_context', { id, ctx });
}

async function refreshProfiles() {
  try { profiles = await invoke('list_profiles'); lastProfKey = ''; } catch (e) { console.error(e); }
}
let lastProfKey = '';

async function runPrecheck() {
  $('precheck').innerHTML = '<span class="muted">controllo…</span>';
  let list;
  try { list = await invoke('precheck'); } catch (e) { $('precheck').textContent = String(e); return []; }
  if (!list.length) { $('precheck').innerHTML = '<span style="color:var(--ok)">Nessun Ollama / LM Studio / llama-server / altro processo LLM trovato.</span>'; return list; }
  // a program that another one of the list keeps alive goes under it: only the one on top can really be closed
  const kids = (p) => list.filter((x) => x.root === p.pid && x !== p), tops = list.filter((p) => p.root === p.pid);
  const row = (p, kid) => `<div class="pc-item ${kid ? 'kid' : ''}"><span class="k">${esc(p.kind)}</span>
    <span class="grow">${esc(p.name)} <span class="muted">pid ${p.pid} · RAM ${p.ram_mib} MiB${p.vram_mib != null ? ` · VRAM ${p.vram_mib} MiB` : ''}</span></span>
    ${kid ? '<span class="muted small">si chiude con quello sopra</span>' : p.closable ? `<button class="btn danger sm" data-kill="${p.pid}">${kids(p).length ? 'Chiudi tutto' : 'Chiudi'}</button>`
      : p.ours ? '<button class="btn ghost sm" data-ours>Ferma il modello</button>' : '<span class="muted small">avviato fuori dal programma</span>'}</div>`;
  $('precheck').innerHTML = tops.map((p) => row(p, false) + kids(p).map((x) => row(x, true)).join('')).join('');
  $('precheck').querySelectorAll('[data-kill]').forEach((b) => b.onclick = async () => {
    const p = tops.find((x) => x.pid === +b.dataset.kill), more = kids(p);
    if (!confirm(`Chiudere ${p.name} (pid ${p.pid})?` + (more.length ? `\n\nSi chiudono anche:\n${more.map((x) => `• ${x.name} (pid ${x.pid})`).join('\n')}` : ''))) return;
    b.disabled = true; b.textContent = 'Chiudo…';
    try { await invoke('kill_process', { pid: p.pid }); } catch (e) { alert(e); }
    runPrecheck();
  });
  $('precheck').querySelectorAll('[data-ours]').forEach((b) => b.onclick = async () => { await stopModel(b); runPrecheck(); });
  return list;
}
$('pc-run').onclick = runPrecheck;

async function closePort(u) {
  if (!confirm(`Chiudere ${u.name} (pid ${u.pid}, ${u.kind}) e liberare la porta ${u.port}?`)) return false;
  try { await invoke('close_port', { port: u.port, pid: u.pid }); } catch (e) { alert(e); return false; }
  return true;
}

async function runPorts() {
  $('ports').innerHTML = '<span class="muted">verifico…</span>';
  let list;
  try { list = await invoke('check_ports'); } catch (e) { $('ports').textContent = String(e); return []; }
  $('ports').innerHTML = list.map((u, i) => `<div class="pc-item"><span class="k">${u.port} · ${u.role}</span>
    <span class="grow">${u.pid ? `${esc(u.kind)} <span class="muted">${esc(u.name)} · pid ${u.pid}</span>` : '<span style="color:var(--ok)">libera</span>'}</span>
    ${u.closable ? `<button class="btn danger sm" data-port="${i}">Chiudi</button>` : ''}</div>`).join('');
  $('ports').querySelectorAll('[data-port]').forEach((b) => b.onclick = async () => { if (await closePort(list[+b.dataset.port])) $('load-error').classList.add('hidden'); runPorts(); });
  return list;
}
$('ports-run').onclick = runPorts;

let loadingId = '';        // a second click while the checks run must not start a second load
async function loadProfile(id) {
  if (loadingId) return;
  loadingId = id; renderProfiles();
  try { await loadChecked(id); } finally { loadingId = ''; renderProfiles(); }
}

async function loadChecked(id) {
  const list = await runPrecheck();
  const others = list.filter((p) => p.closable && p.root === p.pid);
  if (others.length && !confirm(`Ci sono ${others.length} processi che possono occupare GPU/RAM:\n` + others.map((p) => `• ${p.name} (${p.kind})`).join('\n') + '\n\nCaricare comunque il modello?')) return;
  $('load-error').classList.add('hidden');
  const p = profiles.find((x) => x.id === id);
  // a model left open by an earlier run holds the port; the active one is stopped by the switch itself
  const stuck = (await runPorts()).find((u) => u.port === p?.port && u.closable && !u.active);
  if (stuck) {
    const closed = await closePort(stuck);
    runPorts();
    if (!closed) return;
  }
  try { await invoke('load_model', { id, ctx: p?.selected_ctx ?? null }); } catch (e) { $('load-error').textContent = String(e); $('load-error').classList.remove('hidden'); }
}

// ---------------------------------------------------------------- state polling
async function poll() {
  try {
    S = await invoke('get_state', { since: logNext });
    for (const [n, l] of S.logs) { logLines.push(l); logNext = n + 1; }
    if (S.logs.length) { if (logLines.length > LOG_MAX) logLines.splice(0, logLines.length - LOG_MAX); logDirty = true; }
    logNext = Math.max(logNext, S.next);
    render();
  } catch (e) { console.error(e); }
  setTimeout(poll, 1000);
}

let shownErr = '';
function render() {
  const st = S.status, m = S.mon, s = S.stats;
  const pill = $('st-pill'); pill.className = 'pill ' + st;
  $('st-text').textContent = st === 'off' ? 'spento' : st === 'loading' ? `caricamento ${S.profile?.name || ''} · ${fmtElapsed(S.elapsed)}` : st === 'ready' ? `pronto · ${S.profile.name}` : `errore · ${S.profile?.name || ''}`;
  const live = s.tps_hist.length ? s.tps_hist[s.tps_hist.length - 1] : 0;
  $('top-tps').textContent = live > 0 ? live.toFixed(1) : (s.decode_tps ? s.decode_tps.toFixed(1) : '–');
  $('top-vram').textContent = m.vram_total ? `${gib(m.vram_used)}/${gib(m.vram_total)} GB` : '–';
  $('top-api').textContent = S.gw.running ? S.gw.addr : 'off';
  // written once: rewriting it every second would undo a text selection
  if (st === 'error' && S.error && shownErr !== S.error) { shownErr = S.error; $('load-error').textContent = S.error + '\n\nUltime righe del log:\n' + logLines.slice(-12).join('\n'); $('load-error').classList.remove('hidden'); }
  if (st !== 'error' && shownErr) { shownErr = ''; $('load-error').classList.add('hidden'); }
  const key = `${st}|${S.profile?.id}|${st === 'loading' ? Math.floor(S.elapsed) : ''}`;
  if (key !== lastProfKey) { lastProfKey = key; renderProfiles(); }

  // monitor tiles
  $('m-vram').textContent = m.vram_total ? `${gib(m.vram_used)} / ${gib(m.vram_total)} GB` : '–';
  $('m-vram-bar').style.width = m.vram_total ? (100 * m.vram_used / m.vram_total) + '%' : 0;
  $('m-gpu').textContent = m.gpu_name ? `${m.gpu_util}% · ${m.gpu_temp}°C` : '–';
  $('m-gpu2').textContent = m.gpu_name ? `${m.gpu_name} · ${m.gpu_power.toFixed(0)} W` : 'nvidia-smi non disponibile';
  $('m-ram').textContent = `${(m.ram_used / 2 ** 30).toFixed(1)} / ${(m.ram_total / 2 ** 30).toFixed(1)} GB`;
  $('m-ram-bar').style.width = m.ram_total ? (100 * m.ram_used / m.ram_total) + '%' : 0;
  $('m-pram').textContent = m.proc_ram ? `${(m.proc_ram / 2 ** 30).toFixed(2)} GB` : '–';
  $('m-cpu').textContent = `${m.cpu.toFixed(0)}%`;
  $('m-ctx').textContent = S.profile?.ctx && st !== 'off' ? `${fmtCtx(S.profile.ctx)} token` : '–';
  if (s.expert_slots) {
    const pct = s.expert_total ? ` (${(100 * s.expert_slots / s.expert_total).toFixed(1)}%)` : '';
    $('m-exp').textContent = `${s.expert_slots}${s.expert_total ? ' / ' + s.expert_total : ''}${pct}`;
    $('m-exp2').textContent = `${s.expert_vram_gib.toFixed(2)} GiB di VRAM` + (s.vram_free_loaded_mib ? ` · ${s.vram_free_loaded_mib} MiB liberi a modello carico` : '');
  } else { $('m-exp').textContent = '–'; $('m-exp2').textContent = ''; }
  $('m-hit').textContent = s.cache_hit_pct ? s.cache_hit_pct.toFixed(1) + '%' : (s.expert_slots && s.gen_tokens ? 'n/d' : '–');
  $('m-dec').textContent = s.decode_tps ? `${s.decode_tps.toFixed(1)} tok/s` : '–';
  const pre = s.prefill_ms ? `prefill ${s.prompt_tokens - s.prompt_reused}/${s.prompt_tokens} tok in ${s.prefill_ms} ms (${s.prefill_tps.toFixed(0)} tok/s)` : s.prompt_tokens ? `prompt ${s.prompt_tokens} tok` : '';
  $('m-pre').textContent = s.gen_tokens || s.prompt_tokens ? `${pre} · ${s.gen_tokens} generati${s.drafts ? ' · draft ' + s.drafts : ''}` : '';
  renderTokens(S.tokens);
  if ($('tab-monitor').classList.contains('active')) { renderLog(); drawChart(); }
  renderJob();
  renderServer();
  renderUpdate();
  renderLibrary();
  renderMachine();
}

// tokens since the program started: chat and gateway, as the servers report them
const fmtTok = (n) => n.toLocaleString('it-IT', { useGrouping: 'always' });
function renderTokens({ since, models }) {
  const sum = (k) => models.reduce((a, m) => a + m[k], 0), miss = sum('unreported'), n = sum('requests');
  $('m-tin').textContent = fmtTok(sum('input'));
  $('m-tin2').textContent = (sum('cached') ? `${fmtTok(sum('cached'))} già in cache · ` : '') + `dalle ${since.slice(0, 5)}`;
  $('m-tout').textContent = fmtTok(sum('output'));
  $('m-tout2').textContent = `${fmtTok(n)} ${n === 1 ? 'richiesta' : 'richieste'}` + (miss ? ` · ${fmtTok(miss)} senza conteggio` : '');
  $('m-tok').classList.toggle('hidden', models.length < 2);
  $('m-tok-rows').innerHTML = models.map((m) => `<tr><td>${esc(m.name)}</td><td>${fmtTok(m.input)}</td><td>${fmtTok(m.cached)}</td><td>${fmtTok(m.output)}</td><td>${fmtTok(m.requests)}${m.unreported ? ` (${fmtTok(m.unreported)} senza conteggio)` : ''}</td></tr>`).join('');
}

// ---------------------------------------------------------------- chart
function drawChart() {
  const c = $('chart'), ctx = c.getContext('2d');
  const w = c.clientWidth, h = c.clientHeight, dpr = devicePixelRatio || 1;
  if (c.width !== w * dpr) { c.width = w * dpr; c.height = h * dpr; }
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0); ctx.clearRect(0, 0, w, h);
  const d = S?.stats?.tps_hist || [];
  const exp = S?.profile?.expected_tps || 0;
  const max = Math.max(20, exp * 1.2, ...d) * 1.05;
  $('chart-max').textContent = exp ? `atteso ~${exp} tok/s` : '';
  ctx.strokeStyle = '#262c37'; ctx.lineWidth = 1; ctx.fillStyle = '#8a93a3'; ctx.font = '11px Segoe UI';
  for (let i = 0; i <= 4; i++) { const y = h - 16 - (h - 24) * i / 4; ctx.beginPath(); ctx.moveTo(34, y); ctx.lineTo(w, y); ctx.stroke(); ctx.fillText((max * i / 4).toFixed(0), 2, y + 4); }
  if (exp) { const y = h - 16 - (h - 24) * exp / max; ctx.setLineDash([4, 4]); ctx.strokeStyle = '#fbbf24'; ctx.beginPath(); ctx.moveTo(34, y); ctx.lineTo(w, y); ctx.stroke(); ctx.setLineDash([]); }
  if (!d.length) return;
  const N = 120, x = (i) => 34 + (w - 36) * (i + N - d.length) / (N - 1), y = (v) => h - 16 - (h - 24) * v / max;
  ctx.beginPath(); d.forEach((v, i) => i ? ctx.lineTo(x(i), y(v)) : ctx.moveTo(x(i), y(v)));
  ctx.strokeStyle = '#5eead4'; ctx.lineWidth = 2; ctx.stroke();
  ctx.lineTo(x(d.length - 1), h - 16); ctx.lineTo(x(0), h - 16); ctx.closePath(); ctx.fillStyle = 'rgba(94,234,212,.12)'; ctx.fill();
}

// ---------------------------------------------------------------- log
function renderLog() {
  if (!logDirty) return; logDirty = false;
  const q = $('log-q').value.trim().toLowerCase(), eng = $('log-eng').checked;
  let lines = logLines;
  if (!eng) lines = lines.filter((l) => !l.startsWith('[engine]'));
  if (q) lines = lines.filter((l) => l.toLowerCase().includes(q));
  const view = lines.slice(-2500);
  const qr = q ? new RegExp(q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi') : null;
  $('log').innerHTML = view.map((l) => {
    const cls = l.startsWith('[engine]') ? 'e' : l.startsWith('[desk]') ? 'd' : /error|errore|traceback|exception/i.test(l) ? 'x' : '';
    let h = esc(l); if (qr) h = h.replace(qr, (m) => `<mark>${m}</mark>`);
    return cls ? `<span class="${cls}">${h}</span>` : h;
  }).join('\n');
  if ($('log-auto').checked) $('log').scrollTop = $('log').scrollHeight;
}
$('log-q').oninput = () => { logDirty = true; renderLog(); };
$('log-eng').onchange = $('log-q').oninput;
$('log-copy').onclick = () => navigator.clipboard.writeText(logLines.join('\n'));
$('log-clear').onclick = () => { logLines = []; logDirty = true; renderLog(); };

// chat: see chat.js

// ---------------------------------------------------------------- server
let formLoaded = false;
function fillForm() {
  const st = S.settings;
  $('s-host').value = st.host; $('s-port').value = st.port; $('s-key').value = st.api_key; $('s-auto').checked = st.autostart_server;
  formLoaded = true;
}
function formSettings() {
  return { ...S.settings, host: $('s-host').value, port: +$('s-port').value || 1234, api_key: $('s-key').value.trim(), autostart_server: $('s-auto').checked };
}
$('s-gen').onclick = () => { const a = new Uint8Array(24); crypto.getRandomValues(a); $('s-key').value = 'sd-' + [...a].map((b) => b.toString(16).padStart(2, '0')).join(''); };
$('s-save').onclick = async () => { try { await invoke('save_settings', { settings: formSettings() }); } catch (e) { alert(e); } };
$('s-start').onclick = async () => { try { await invoke('save_settings', { settings: formSettings() }); await invoke('server_start'); } catch (e) { alert(e); } };
$('s-stop').onclick = async () => { try { await invoke('server_stop'); } catch (e) { alert(e); } };

let snipKey = '';
function renderServer() {
  if (!formLoaded) fillForm();
  const g = S.gw;
  $('s-stop').disabled = !g.running;
  $('s-start').textContent = g.running ? 'Riavvia' : 'Avvia';
  $('s-status').innerHTML = g.running ? `<span style="color:var(--ok)">attivo su http://${esc(g.addr)}/v1</span>` : g.error ? `<span style="color:var(--err)">${esc(g.error)}</span>` : 'fermo';
  const lanOpen = $('s-host').value === '0.0.0.0' && !$('s-key').value.trim();
  if (lanOpen) $('s-status').innerHTML += '<br><span style="color:var(--warn)">Attenzione: con 0.0.0.0 e nessuna API key chiunque nella rete locale può usare il modello. Per OpenCode e Hermes su questo PC basta 127.0.0.1.</span>';
  $('reqlog').textContent = g.reqlog.join('\n') || 'nessuna richiesta';
  const st = S.settings;
  const host = st.host === '0.0.0.0' ? (lanIp || '127.0.0.1') : st.host;
  const base = `http://${host}:${st.port}/v1`;
  const key = st.api_key || 'nessuna';
  const model = gwModel || S.profile?.id || 'qwen4';
  const k = base + key + model;
  if (k === snipKey) return; snipKey = k;
  const oc = JSON.stringify({
    $schema: 'https://opencode.ai/config.json',
    provider: { strata: { npm: '@ai-sdk/openai-compatible', name: 'Local AI Desk', options: { baseURL: base, ...(st.api_key ? { apiKey: st.api_key } : {}) }, models: { [model]: { name: S.profile?.name || model } } } },
    model: `strata/${model}`,
  }, null, 2);
  const hermes = `Provider: Custom endpoint (OpenAI-compatible)\nbase_url: ${base}\nmodel:    ${model}\napi_key:  ${st.api_key || '(qualsiasi valore, la key non è attiva)'}`;
  const env = `OPENAI_BASE_URL=${base}\nOPENAI_API_KEY=${st.api_key || 'none'}\nOPENAI_MODEL=${model}`;
  const items = [['OpenCode — opencode.json', oc], ['Hermes', hermes], ['Variabili generiche OpenAI', env], ['Test con curl', `curl ${base}/models${st.api_key ? ` -H "Authorization: Bearer ${st.api_key}"` : ''}`]];
  $('snips').innerHTML = (st.host === '0.0.0.0' ? '<p class="muted small">In LAN usa l\'IP di questo PC; potrebbe servire una regola nel Firewall di Windows per la porta.</p>' : '') +
    items.map(([t, v], i) => `<div class="snip"><div class="row"><span>${t}</span><button class="btn ghost sm" data-copy="${i}">Copia</button></div><pre>${esc(v)}</pre></div>`).join('');
  $('snips').querySelectorAll('[data-copy]').forEach((b) => b.onclick = () => { navigator.clipboard.writeText(items[+b.dataset.copy][1]); b.textContent = 'Copiato'; setTimeout(() => b.textContent = 'Copia', 1200); });
}

async function refreshGwModel() {
  // the model id Strata reports, for the agent snippets
  if (S?.status === 'ready' && S.gw.running) {
    try {
      const st = S.settings, h = st.host === '0.0.0.0' ? '127.0.0.1' : st.host;
      const r = await fetch(`http://${h}:${st.port}/v1/models`, { headers: st.api_key ? { Authorization: 'Bearer ' + st.api_key } : {} });
      const j = await r.json(); gwModel = j.data?.[0]?.id || '';
    } catch { /* gateway not reachable */ }
  } else gwModel = '';
  setTimeout(refreshGwModel, 5000);
}

// ---------------------------------------------------------------- engine updates
let U = null, uNew = null, uBusy = '', uProf = '';

async function refreshUpdate() {
  try { U = await invoke('update_overview'); } catch (e) { console.error(e); return; }
  drawUpdate();
  if (S) renderJob();
}

function benchLine(b) {
  if (!b) return '<div class="state muted">Non ancora confrontata con l\'originale.</div>';
  const d = (b.b / b.a - 1) * 100, sign = (x) => (x >= 0 ? '+' : '') + x.toFixed(1) + '%';
  const verdict = Math.abs(d) < 5 ? 'differenza minima' : d > 0 ? 'più veloce' : 'più lenta';
  const p = b.a_prompt ? ` · lettura prompt ${b.a_prompt.toFixed(0)} → ${b.b_prompt.toFixed(0)} tok/s` : '';
  return `<div class="state">A/B su ${esc(b.profile)} (${fmtCtx(b.ctx)}): ${b.a.toFixed(1)} → <b>${b.b.toFixed(1)} tok/s</b>, ${sign(d)} (${verdict})${p} <span class="muted">· ${esc(b.at)}</span></div>`;
}

function drawUpdate() {
  if (!U) return;
  const dis = S?.upd?.busy ? 'disabled' : '';
  const card = (tag, title, meta, extra, btns) => `<div class="prof ${U.active === tag ? 'active' : ''}"><div class="info"><div class="name">${title}${U.active === tag ? ' <span class="badge on">attiva</span>' : ''}</div><div class="meta">${meta}</div>${extra}</div><div class="btns">${btns}</div></div>`;
  if (!profiles.some((p) => p.id === uProf)) uProf = S?.settings?.last_profile || profiles[0]?.id || '';
  const opts = profiles.map((p) => `<option value="${esc(p.id)}" ${p.id === uProf ? 'selected' : ''}>${esc(p.id)}</option>`).join('');
  $('u-installed').innerHTML = card('', `Originale (${esc(U.stock)})`, 'build con le modifiche locali', '', U.active ? `<button class="btn" data-act="" ${dis}>Ripristina</button>` : '') +
    U.installed.map((v) => {
      const meta = [v.patch && `modifiche locali: ${v.patch}`, v.ready && !v.q4lite && 'senza motore Compact: quei profili restano sull\'originale', v.deps_changed && 'attenzione: dipendenze Python cambiate, può non avviarsi'].filter(Boolean).map(esc).join(' · ');
      const now = S?.upd?.busy && S.upd.tag === v.tag;
      const del = U.active === v.tag ? '' : `<button class="btn ghost" data-rm="${esc(v.tag)}" ${dis}>Elimina</button>`;
      const btns = now ? '' : !v.ready ? `<button class="btn" data-build="${esc(v.tag)}" ${dis}>Riprendi</button>${del}`
        : (v.q4lite ? '' : `<button class="btn ghost" data-build="${esc(v.tag)}" ${dis} title="${esc(v.q4lite_error || 'Compila solo il motore dei profili Compact')}">Aggiungi Compact</button>`) + `<select data-bprof title="Profilo del confronto">${opts}</select><button class="btn ghost" data-bench="${esc(v.tag)}" ${dis}>Confronta</button>` + (U.active === v.tag ? '' : `<button class="btn" data-act="${esc(v.tag)}" ${dis}>Attiva</button>`) + del;
      return card(v.tag, `Strata ${esc(v.tag)}`, meta, now ? '<div class="state muted">in lavorazione: i comandi sono nella barra in alto</div>' : v.ready ? benchLine(v.bench) : '<div class="state" style="color:var(--warn)">installazione incompleta: riprende da dove si era fermata</div>', btns);
    }).join('');
  if (uNew) {
    const have = new Set(U.installed.map((v) => v.tag));
    const open = new Set([...$('u-new').querySelectorAll('details[open]')].map((d) => d.dataset.tag));
    $('u-new').innerHTML = uNew.length ? uNew.map((r) => `<div class="rel"><div class="row"><b class="grow">${esc(r.tag)} <span class="muted small">${esc(r.date || '')}</span></b>${have.has(r.tag) ? '<span class="muted small">scaricata</span>' : `<button class="btn sm" data-build="${esc(r.tag)}" ${dis}>Installa</button>`}</div><details data-tag="${esc(r.tag)}" ${open.has(r.tag) ? 'open' : ''}><summary>Note della release</summary><pre class="reqlog notes">${esc(r.notes || '')}</pre></details></div>`).join('') : '<span style="color:var(--ok)">Nessuna versione più recente dell\'originale.</span>';
  }
  const on = (sel, ev, f) => document.querySelectorAll(`#tab-update ${sel}`).forEach((e) => e[ev] = () => f(e));
  on('[data-bprof]', 'onchange', (e) => { uProf = e.value; drawUpdate(); });
  on('[data-build]', 'onclick', (e) => buildVersion(e.dataset.build));
  on('[data-rm]', 'onclick', (e) => removeVersion(e.dataset.rm));
  on('[data-bench]', 'onclick', (e) => updRun('update_bench', { tag: e.dataset.bench, id: uProf }, `Confrontare l'originale con ${e.dataset.bench} sul profilo ${uProf}?\n\nIl modello viene caricato 4 volte. Se ora c'è un modello attivo viene fermato e ricaricato alla fine; nel frattempo non usare il gateway.`));
  on('[data-act]', 'onclick', async (e) => {
    const tag = e.dataset.act, v = U.installed.find((x) => x.tag === tag);
    const warn = tag && !v?.bench ? '\n\nNon è ancora stata confrontata con l\'originale: conviene farlo prima.' : '';
    if (!await updRun('update_activate', { tag }, (tag ? `Usare Strata ${tag}?` : 'Tornare alla build originale?') + warn)) return;
    if (S?.profile && (S.status === 'ready' || S.status === 'loading') && confirm('Ricaricare ora il modello con il motore scelto?')) loadProfile(S.profile.id);
  });
}

function buildVersion(tag) {
  const v = U?.installed.find((x) => x.tag === tag);
  return updRun('update_build', { tag }, v?.ready ? `Compilare il motore Compact di Strata ${tag}?\n\nServe solo ai profili Compact. Richiede alcuni minuti di CPU; il resto della versione non cambia.`
    : v ? `Riprendere l'installazione di Strata ${tag}?\n\nI file già compilati non vengono rifatti.`
    : `Scaricare e compilare Strata ${tag}?\n\nOccupa circa 2,5 GB e tiene impegnata la CPU per un quarto d'ora circa. La build attuale non viene toccata. Puoi metterla in pausa o fermarla dalla barra in alto.`);
}

const removeVersion = (tag) => updRun('update_remove', { tag }, `Eliminare Strata ${tag}?\n\nLa sua cartella viene cancellata in modo definitivo, senza passare dal Cestino. Per riaverla bisogna installarla di nuovo.`);

async function updRun(cmd, args, question) {
  if (!confirm(question)) return false;
  try { await invoke(cmd, args); } catch (e) { alert(e); return false; }
  await refreshUpdate();
  return true;
}

function renderUpdate() {
  if (S.upd.busy !== uBusy) { uBusy = S.upd.busy; refreshUpdate(); }
}
$('u-check').onclick = async () => {
  $('u-new').innerHTML = '<span class="muted">controllo…</span>';
  try { uNew = await invoke('update_check'); await refreshUpdate(); } catch (e) { $('u-new').textContent = String(e); }
};

// ---------------------------------------------------------------- boot
(async () => {
  await refreshProfiles();
  setInterval(refreshProfiles, 10000);
  lanIp = (await invoke('lan_ips'))[0] || '';
  poll();
  bootMachine();
  runPorts();
  refreshUpdate();          // an installation interrupted by an earlier run shows up at once
  refreshGwModel();
})();
