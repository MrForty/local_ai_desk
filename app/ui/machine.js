'use strict';
// "Questo PC" tab: what this computer can run, the first installation, the speed tuning. Uses the helpers of app.js.

let PC = null, pcBusy = '', pcSeq = -1;
const gbs = (x) => `${Math.round(x)} GB`;

async function openMachine() {
  $('pc-scan').disabled = true;
  try { PC = await invoke('machine_overview'); } catch (e) { PC = { error: String(e), tunes: [] }; }
  $('pc-scan').disabled = false;
  drawMachine();
}

// at start: a PC without the tuned clone has no use for Libreria and Aggiornamenti; with no profile, this tab comes first
async function bootMachine() {
  await openMachine();
  if (!PC.stock) document.querySelectorAll('[data-tab=library],[data-tab=update]').forEach((b) => b.classList.add('hidden'));
  if (!profiles.length) document.querySelector('[data-tab=pc]').click();
}

function drawMachine() {
  if (!PC) return;
  const d = PC.detect, dis = S?.upd?.busy ? 'disabled' : '';
  if (!PC.strata) {
    $('pc-hw').innerHTML = `<p>Strata non è installato su questo PC. Serve per rilevare la scheda video e far girare i modelli.</p>
      <button class="btn" id="pc-setup" ${dis}>Installa Strata</button> <span class="muted small">circa 64 MB da GitHub, senza permessi di amministratore</span>`;
    $('pc-pick').innerHTML = '<span class="muted">Dopo l\'installazione qui compare il modello adatto a questo PC.</span>';
  } else if (!d) {
    $('pc-hw').innerHTML = `<span style="color:var(--err)">${esc(PC.error || 'rilevamento non riuscito')}</span>`;
    $('pc-pick').innerHTML = '';
  } else {
    const g = d.gpu;
    $('pc-hw').innerHTML = `<div class="tiles">
      <div class="tile"><label>Scheda video</label><b>${g ? esc(g.name) : 'nessuna utilizzabile'}</b><small>${g ? `${g.vram_gb} GB di VRAM · driver ${esc(g.driver || '?')}${g.vendor === 'amd' ? ' · AMD: sperimentale' : ''}` : ''}</small></div>
      <div class="tile"><label>Memoria</label><b>${gbs(d.ram)}</b><small>${esc(d.cpu || '')}</small></div>
      <div class="tile"><label>Disco libero</label><b>${d.disk != null ? gbs(d.disk) : '?'}</b><small>dove Strata tiene i modelli</small></div></div>` +
      d.others.map((o) => `<div class="muted small">${esc(o.name)}: non usata${o.problem ? ` (${esc(o.problem.split(' - ')[0])})` : ''}</div>`).join('');
    if (!d.pick) {
      $('pc-pick').innerHTML = '<span style="color:var(--warn)">Strata ha bisogno di una scheda NVIDIA o di una AMD supportata: su questo PC non c\'è.</span>';
    } else {
      const rows = d.rows, pick = rows.find((r) => r.model === d.pick.model);
      const row = (r, main) => {
        const words = [r.download ? `${r.download.toFixed(1)} GB da scaricare` : 'file già presenti', r.whole ? 'tutto in VRAM' : 'in parte in RAM, più lento',
          !r.ram_ok && 'RAM scarsa', !r.disk_ok && `spazio insufficiente (servono ${gbs(r.need_disk)})`].filter(Boolean).join(' · ');
        const btn = r.installed ? '<span class="muted small">installato</span>' : `<button class="btn ${main ? '' : 'sm'}" data-inst="${esc(r.model)}" ${r.disk_ok ? dis : 'disabled'}>${main ? 'Scarica e prepara' : 'Scarica'}</button>`;
        return `<div class="rel row"><div class="grow"><div class="name">${esc(r.model)}${r.uncensored ? ' <span class="badge unc">uncensored</span>' : ''}</div><div class="muted small">${words}</div></div>${btn}</div>`;
      };
      $('pc-pick').innerHTML = (pick ? row(pick, true) : '') +
        `<div class="muted small">${d.pick.whole ? 'Il modello più grande che sta tutto nella scheda video.' : 'Nessuna versione sta tutta nella scheda: Compact tiene in RAM la parte che non entra.'} Contesto iniziale ${fmtCtx(d.pick.context)}, cambiabile nel profilo.</div>` +
        `<details class="rel" data-k="others"><summary>Altre versioni (${rows.length - 1})</summary>${rows.filter((r) => r !== pick).map((r) => row(r, false)).join('')}</details>`;
    }
  }
  $('pc-tune').innerHTML = PC.tunes.map((t) => {
    const r = t.record, gain = r?.gain_pct != null ? `${r.gain_pct >= 0 ? '+' : ''}${(+r.gain_pct).toFixed(1)}%` : '';
    const state = !r ? '<span class="muted">mai messo a punto</span>'
      : r.outcome === 'improved' ? `${gain} (${r.before} → ${r.after} tok/s) · ${r.active ? '<span style="color:var(--ok)">attiva</span>' : 'disattivata'}`
      : r.outcome === 'default_confirmed' ? 'le impostazioni standard sono già le più veloci' : esc(r.message || r.outcome);
    const sw = r?.preset && r.outcome === 'improved' ? `<button class="btn ghost sm" data-sw="${esc(t.id)}" data-on="${r.active ? 0 : 1}" ${dis}>${r.active ? 'Disattiva' : 'Riattiva'}</button>` : '';
    return `<div class="prof"><div class="info"><div class="name">${esc(t.name)}</div><div class="meta">contesto ${fmtCtx(t.ctx)}${r ? ` · misurato il ${esc(r.at)}` : ''}</div><div class="state">${state}</div></div>
      <div class="btns">${sw}<button class="btn sm" data-tune="${esc(t.id)}" ${dis}>${r ? 'Misura di nuovo' : 'Metti a punto'}</button></div></div>`;
  }).join('') || '<p class="muted">Nessun profilo da mettere a punto.</p>';
  const on = (sel, f) => document.querySelectorAll(`#tab-pc ${sel}`).forEach((e) => e.onclick = () => f(e));
  on('#pc-setup', () => pcRun('machine_setup', {}, 'Installare Strata?\n\nScarica circa 64 MB dalla release v0.2.33 di github.com/Niko1221/Strata, controlla firma e checksum e lo mette in %LOCALAPPDATA%\\Strata. Non servono permessi di amministratore e il PATH non viene cambiato.'));
  on('[data-inst]', (e) => {
    const r = PC.detect.rows.find((x) => x.model === e.dataset.inst);
    pcRun('machine_install', { model: r.model }, `Scaricare e preparare ${r.model}?\n\nDownload: circa ${r.download.toFixed(1)} GB da Hugging Face, più il motore per questa scheda (circa 0,5 GB) se manca.\nSpazio necessario: circa ${gbs(r.need_disk)}.\n\nAlla fine il modello compare nella scheda Modelli. Un download interrotto riprende da dove era arrivato.`);
  });
  on('[data-tune]', (e) => pcRun('machine_tune', { id: e.dataset.tune }, 'Mettere a punto questo profilo?\n\nDura circa 15 minuti e usa tutta la scheda video: il modello attivo viene fermato e ricaricato alla fine. Nel frattempo non usare la chat né il gateway.'));
  on('[data-sw]', async (e) => {
    try { await invoke('machine_tune_switch', { id: e.dataset.sw, on: e.dataset.on === '1' }); } catch (x) { alert(x); }
    openMachine();
  });
}

async function pcRun(cmd, args, question) {
  if (!confirm(question)) return;
  try { await invoke(cmd, args); } catch (e) { alert(e); }
}

$('pc-scan').onclick = openMachine;
$('pc-cancel').onclick = () => { if (confirm('Annullare l\'operazione in corso?')) invoke('update_cancel'); };

// called by the state polling
function renderMachine() {
  const u = S.upd, p = u.progress;
  if (u.busy !== pcBusy) { pcBusy = u.busy; if (!pcBusy) { refreshProfiles(); openMachine(); } else drawMachine(); }
  $('pc-busy').textContent = u.busy || u.error || 'Attività';
  $('pc-cancel').classList.toggle('hidden', !u.busy);
  const pct = !u.busy || !p ? null : p.planned ? 100 * (p.runs || 0) / p.planned : p.pct;
  $('pc-prog').classList.toggle('hidden', pct == null);
  if (pct != null) {
    $('pc-prog-bar').style.width = pct + '%';
    $('pc-prog-t').textContent = p.planned ? `misura ${Math.min((p.runs || 0) + 1, p.planned)} di ${p.planned}${p.left ? ` · circa ${p.left} min` : ''}` : (p.text || `${pct.toFixed(0)}%`);
  }
  if (u.seq !== pcSeq) { pcSeq = u.seq; $('pc-log').textContent = u.lines.join('\n') || 'nessuna attività'; $('pc-log').scrollTop = $('pc-log').scrollHeight; }
}
