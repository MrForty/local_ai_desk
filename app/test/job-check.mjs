// Prova la barra delle attività, gli aggiornamenti e la chiusura dei processi nell'app vera. Uso: node job-check.mjs <LocalAIDesk.exe compilato> [cartella screenshot] [versione]
// Cartelle e porte proprie: non tocca l'app installata né C:\AI\strata-versions. Scarica davvero una versione di Strata e ne avvia la compilazione (circa 2 minuti).
import { spawn, execSync } from 'node:child_process';
import fs from 'node:fs'; import os from 'node:os'; import path from 'node:path'; import assert from 'node:assert/strict';
const [exe, shots, tag = 'v0.2.44'] = process.argv.slice(2), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'desk-job-')), vers = path.join(dir, 'versioni');
const w = (n, t) => { const p = path.join(dir, n); fs.mkdirSync(path.dirname(p), { recursive: true }); fs.writeFileSync(p, t); return p; };
fs.copyFileSync(exe, path.join(dir, 'LocalAIDesk.exe'));
w('profiles.json', JSON.stringify({ profiles: [] }));
w('settings.json', JSON.stringify({ host: '127.0.0.1', port: 18068, api_key: '', last_profile: '', autostart_server: false, contexts: {}, engine: '' }));
w('versioni/v0.0.9/strata-desk.json', '{"prepared": true}');
const sleep = (ms) => new Promise((k) => setTimeout(k, ms));
const ps = (c) => execSync(`powershell -NoProfile -Command "${c}"`, { encoding: 'utf8' }).trim();
const start = () => spawn(path.join(dir, 'LocalAIDesk.exe'), { env: { ...process.env, STRATA_DESK_VERSIONS: vers, WEBVIEW2_USER_DATA_FOLDER: path.join(dir, 'wv'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=19336' } });
let app, ws, id = 0; const wait = new Map();
const cdp = (method, params = {}) => new Promise((k) => { wait.set(++id, (d) => k(d.result)); ws.send(JSON.stringify({ id, method, params })); });
const js = async (e) => { const r = await cdp('Runtime.evaluate', { expression: `(async()=>{${e}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || 'js'); return r.result.value; };
const until = async (e, what, s = 40) => { for (let i = 0; i < s * 5; i++) { if (await js(`return !!(${e})`)) return; await sleep(200); } throw new Error('scaduto: ' + what); };
async function connect() {
  let t; for (let i = 0; i < 60 && !t; i++) { await sleep(500); try { t = (await (await fetch('http://127.0.0.1:19336/json')).json()).find((x) => x.type === 'page'); } catch { /* not up yet */ } }
  ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((k) => ws.onopen = k); ws.onmessage = (m) => { const d = JSON.parse(m.data); wait.get(d.id)?.(d); };
  await until(`typeof jobState === 'function' && S && U`, 'pagina');
  await js(`window.ASK=[]; window.YES=true; window.confirm=(m)=>{ASK.push(m);return YES}; window.alert=(m)=>{window.ALERT=String(m)}`);
}
const shot = async (n) => { if (shots) fs.writeFileSync(path.join(shots, n + '.png'), Buffer.from((await cdp('Page.captureScreenshot')).data, 'base64')); };
const ok = (n) => console.log('ok', n);
const buttons = () => js(`return [...document.querySelectorAll('.job-btns button')].filter((b)=>b.checkVisibility()).map((b)=>b.id.slice(4))`);
// every tab at every size: the buttons are inside the window and nothing covers them
const reachable = async (want) => {
  for (const [width, height] of [[960, 620], [1100, 700], [1320, 860], [1920, 1040], [2560, 1400]]) {
    await cdp('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
    for (const t of ['models', 'pc', 'library', 'monitor', 'chat', 'server', 'update']) {
      const bad = await js(`document.querySelector('[data-tab=${t}]').click(); await new Promise(requestAnimationFrame);
        const out = ${JSON.stringify(want)}.filter((n) => { const b = $('job-' + n), r = b.getBoundingClientRect(); return !(b.checkVisibility() && r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight && document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === b); });
        const s = document.querySelector('#tab-${t}'); return out.concat(s.scrollWidth > s.clientWidth + 1 ? ['scorre di lato'] : [])`);
      assert.deepEqual(bad, [], `${t} ${width}x${height}`);
    }
  }
  await cdp('Emulation.clearDeviceMetricsOverride');
};
let code = 1, fake;
try {
  app = start(); await connect();
  await until(`jobState()?.kind==='left'`, 'installazione interrotta segnalata'); await until(`!$('job').classList.contains('hidden')`, 'barra');
  assert.deepEqual(await buttons(), ['retry', 'remove', 'close']); await shot('1-interrotta');
  await js(`$('job-remove').click()`); await until(`S.upd.last && !S.upd.busy`, 'eliminazione'); assert(!fs.existsSync(path.join(vers, 'v0.0.9'))); await until(`jobState()?.kind==='done'`, 'esito');
  await js(`$('job-close').click()`); await until(`$('job').classList.contains('hidden')`, 'barra chiusa'); ok('installazione interrotta: segnalata all\'avvio ed eliminabile');

  await js(`buildVersion('${tag}')`); await until(`S.upd.busy && $('job-pause').checkVisibility()`, 'partita');
  await until(`S.upd.progress?.pct != null`, 'compilazione partita', 90); assert.deepEqual(await buttons(), ['log-b', 'pause', 'stop']);
  await reachable(['pause', 'stop', 'log-b']); ok('pausa e stop raggiungibili in ogni scheda e a ogni dimensione'); await shot('2-in-corso');
  await js(`$('job-log-b').click()`); await reachable(['pause', 'stop', 'log-b']); await shot('3-dettagli'); await js(`$('job-log-b').click()`);

  await js(`$('job-pause').click()`); await until(`jobState().kind==='paused' && $('job-resume').checkVisibility()`, 'pausa'); await reachable(['resume', 'stop']); await shot('4-pausa');
  const seq = await js(`return S.upd.seq`); await sleep(6000); assert.equal(await js(`return S.upd.seq`), seq, 'la compilazione è andata avanti in pausa');
  await js(`$('job-resume').click()`); await until(`S.upd.seq > ${seq + 2}`, 'ripresa', 60); ok('pausa ferma davvero la compilazione, riprendi la fa continuare');

  await js(`$('job-stop').click()`); await until(`jobState()?.kind==='stopped'`, 'stop'); assert.deepEqual(await buttons(), ['log-b', 'retry', 'remove', 'close']); await reachable(['retry', 'remove', 'close']); await shot('5-fermata');
  await js(`$('job-retry').click()`); await until(`S.upd.busy && S.upd.lines.some((l)=>/^\\[\\d+\\//.test(l))`, 'riparte', 60); assert(!(await js(`return S.upd.lines.some((l)=>/scarico/.test(l))`))); ok('stop e ripresa senza riscaricare');

  const close = () => ps(`[void](Get-Process -Id ${app.pid}).CloseMainWindow()`);
  await js(`YES=false; ASK=[]`); close(); await until(`ASK.length===1`, 'domanda alla chiusura'); await sleep(500); assert(await js(`return !!S.upd.busy`)); ok('chiudere la finestra a metà chiede conferma');
  await js(`YES=true`); close(); await new Promise((k) => app.exitCode !== null ? k() : app.once('exit', k)); await sleep(1000);
  assert.equal(ps(`@(Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'ninja|cmake|nvcc|cicc' -and $_.CommandLine -like '*${path.basename(dir)}*' }).Count`), '0', 'compilatori rimasti aperti');
  ws.close(); app = start(); await connect(); await until(`jobState()?.kind==='left' && jobState().tag==='${tag}'`, 'ritrovata'); assert.deepEqual(await buttons(), ['retry', 'remove', 'close']); ok('dopo il riavvio l\'installazione si può riprendere');

  // a stand-in for Ollama: the tray app starts its server again as soon as it ends
  for (const n of ['ollama app.exe', 'ollama.exe']) fs.copyFileSync(process.execPath, path.join(dir, n));
  const sup = w('sup.cjs', `const {spawn}=require('child_process');const go=()=>spawn(${JSON.stringify(path.join(dir, 'ollama.exe'))},['-e','setInterval(()=>{},1e9)']).on('exit',go);go()`);
  fake = spawn(path.join(dir, 'ollama app.exe'), [sup]); await sleep(1500);
  const kids = () => ps(`(Get-CimInstance Win32_Process -Filter 'ParentProcessId=${fake.pid}' | Where-Object Name -eq 'ollama.exe').ProcessId`);
  const first = kids(); assert(first); process.kill(+first); await sleep(1500); assert(kids() && kids() !== first, 'il finto Ollama non riparte'); ok('riprodotto: chiuso da solo, ollama.exe riparte con un altro pid');
  await js(`document.querySelector('[data-tab=models]').click(); await runPrecheck()`); assert.equal(await js(`return document.querySelector('[data-kill="${fake.pid}"]').textContent`), 'Chiudi tutto'); assert(!(await js(`return !!document.querySelector('[data-kill="${kids()}"]')`))); await shot('6-processi');
  await js(`window.ALERT=''; document.querySelector('[data-kill="${fake.pid}"]').click()`); await until(`!document.querySelector('[data-kill="${fake.pid}"]') && $('precheck').textContent!=='controllo…'`, 'chiuso'); await sleep(1500);
  assert.equal(await js(`return ALERT`), ''); assert.equal(ps(`@(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -like '*${path.basename(dir)}*ollama*' }).Count`), '0'); ok('chiuso davvero, non riparte');
  console.log('TUTTO OK'); code = 0;
} catch (e) { console.error('ERRORE', e); try { await shot('errore'); console.error(await js(`return [window.ALERT, S.upd.error, S.upd.lines.slice(-12)]`)); } catch { /* page gone */ } }
for (const p of [fake, app]) if (p) try { execSync(`taskkill /PID ${p.pid} /T /F`, { stdio: 'ignore' }); } catch { /* closed */ }
await sleep(1500); try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 }); } catch (e) { console.error('cartella di prova rimasta:', dir, e.code); }
process.exit(code);
