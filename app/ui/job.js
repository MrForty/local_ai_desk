'use strict';
// The bar of the background job (engine updates, model downloads, tuning, A/B): what it is doing and what can be done
// about it. It is outside the tabs, so no tab switch, redraw or window size can take its buttons away.

let jobSeq = -1, jobOpen = false, jobEnd = true, jobHidden = '';

function jobProgress(p) {
  if (!p) return [null, ''];
  if (p.total) {
    const left = p.speed > 0 ? (p.total - p.done) / p.speed : 0;
    return [100 * p.done / p.total, `${(p.done / 1e9).toFixed(1)} di ${(p.total / 1e9).toFixed(1)} GB, ${(p.speed / 1e6).toFixed(0)} MB/s${left ? `, circa ${left < 90 ? '1 minuto' : Math.round(left / 60) + ' minuti'}` : ''}`];
  }
  if (p.planned) return [100 * (p.runs || 0) / p.planned, `misura ${Math.min((p.runs || 0) + 1, p.planned)} di ${p.planned}${p.left ? `, circa ${p.left} minuti` : ''}`];
  return [p.pct ?? null, p.text || ''];
}

/// What the bar shows: a job running, how the last one ended, or a version left half installed by an earlier run.
function jobState() {
  const u = S.upd;
  if (u.busy) return { kind: u.paused ? 'paused' : 'run', name: u.busy, tag: u.tag };
  if (u.last) return { kind: u.cancelled ? 'stopped' : u.error ? 'failed' : 'done', name: u.last, tag: u.tag };
  const half = U?.installed.find((v) => !v.ready && v.tag !== jobHidden);
  return half && { kind: 'left', name: `installazione di Strata ${half.tag}`, tag: half.tag };
}

const capital = (s) => s[0].toUpperCase() + s.slice(1);

function renderJob() {
  const u = S.upd, j = jobState();
  $('job').classList.toggle('hidden', !j);
  if (!j) return;
  const live = j.kind === 'run' || j.kind === 'paused';
  const [pct, text] = live ? jobProgress(u.progress) : [null, ''];
  const word = { run: '', paused: 'in pausa', stopped: 'fermata', failed: 'non riuscita', done: 'completata', left: 'interrotta' }[j.kind];
  $('job').className = j.kind;
  const name = capital(j.name) + (word ? `: ${word}` : '');
  if ($('job-name').textContent !== name) $('job-name').textContent = name;   // a live region: spoken only when it changes
  const v = U?.installed.find((x) => x.tag === j.tag), resumable = !live && j.kind !== 'done' && !!j.tag;
  const sub = live ? [pct != null && `${pct.toFixed(0)}%`, text, u.elapsed != null && `da ${fmtElapsed(u.elapsed)}`].filter(Boolean).join(' · ')
    : j.kind === 'failed' ? u.error : resumable ? 'riprende da dove si era fermata' : j.kind === 'done' && v?.ready && !v.q4lite ? 'il motore Compact non è stato compilato: quei profili restano sull\'originale' : '';
  $('job-sub').textContent = sub; $('job-sub').title = sub;
  $('job-bar').classList.toggle('hidden', !live);
  $('job-bar').classList.toggle('wait', pct == null);
  $('job-bar').firstElementChild.style.width = pct == null ? '' : pct + '%';
  if (pct == null) $('job-bar').removeAttribute('aria-valuenow'); else $('job-bar').setAttribute('aria-valuenow', Math.round(pct));
  const show = { 'job-pause': j.kind === 'run' && u.can_pause, 'job-resume': j.kind === 'paused', 'job-stop': live && u.can_stop, 'job-retry': resumable, 'job-remove': resumable && !!v && !v.ready, 'job-close': !live, 'job-log-b': j.kind !== 'left' };
  for (const [id, on] of Object.entries(show)) $(id).classList.toggle('hidden', !on);
  $('job-retry').textContent = j.kind === 'failed' ? 'Riprova' : 'Riprendi';
  const open = jobOpen && show['job-log-b'];
  $('job-log-b').setAttribute('aria-expanded', open); $('job-log-b').textContent = open ? 'Nascondi dettagli' : 'Dettagli';
  const log = $('job-log'), was = !log.classList.contains('hidden');
  log.classList.toggle('hidden', !open);
  if (open && (u.seq !== jobSeq || !was)) {
    jobSeq = u.seq; log.textContent = u.lines.join('\n') || 'nessuna riga';
    if (jobEnd || !was) log.scrollTop = log.scrollHeight;
  }
}

/// Runs a command of the bar with its button held until the state shows the effect.
async function jobDo(id, f) {
  $(id).disabled = true;
  try { await f(); S = await invoke('get_state', { since: logNext }); } catch (e) { alert(e); }
  $(id).disabled = false;
  render();
}

// someone reading further up stays there
$('job-log').onscroll = (e) => { jobEnd = e.target.scrollTop + e.target.clientHeight > e.target.scrollHeight - 30; };
$('job-log-b').onclick = () => { jobOpen = !jobOpen; renderJob(); };
$('job-pause').onclick = () => jobDo('job-pause', () => invoke('update_pause', { on: true }));
$('job-resume').onclick = () => jobDo('job-resume', () => invoke('update_pause', { on: false }));
$('job-stop').onclick = () => {
  if (confirm(`Fermare: ${S.upd.busy}?\n\n${S.upd.can_pause ? 'Il lavoro già fatto resta: potrai riprendere.' : 'La misura in corso va persa.'}`)) jobDo('job-stop', () => invoke('update_cancel'));
};
$('job-retry').onclick = () => { const j = jobState(); if (j) buildVersion(j.tag); };
$('job-remove').onclick = () => { const j = jobState(); if (j) removeVersion(j.tag); };
$('job-close').onclick = () => {
  const j = jobState();
  if (j?.tag) jobHidden = j.tag;      // still listed, with its buttons, among the versions
  jobDo('job-close', () => invoke('update_dismiss'));
};

/// Called by the window when it is asked to close while a job runs.
function askQuit() {
  const u = S?.upd;
  invoke('quit', { yes: !u?.busy || confirm(`È in corso: ${u.busy}.\n\nChiudendo il programma si ferma.${u.tag ? ' Alla riapertura potrai riprenderla.' : ''} Chiudere?`) });
}
