// Prova la scheda «Questo PC» come su un PC nuovo: nessuna cartella C:\AI, LOCALAPPDATA e APPDATA in una cartella di prova.
// Uso: node machine-check.mjs <LocalAIDesk.exe compilato> <cartella di prova> [modello da preparare]
// La cartella resta (Strata installato, modelli): riusarla salta i download già fatti. Scarica davvero Strata (~64 MB) e il motore (~0,5 GB).
import { spawn, execSync } from 'node:child_process';
import fs from 'node:fs'; import path from 'node:path'; import assert from 'node:assert/strict';
const [exe, root, model] = process.argv.slice(2), dir = path.join(root, 'app');
fs.mkdirSync(dir, { recursive: true }); fs.copyFileSync(exe, path.join(dir, 'LocalAIDesk.exe'));
const env = { ...process.env, LOCALAPPDATA: path.join(root, 'local'), APPDATA: path.join(root, 'roaming'), STRATA_DESK_STOCK: path.join(root, 'nessuno'),
  WEBVIEW2_USER_DATA_FOLDER: path.join(root, 'wv'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=19335' };
const app = spawn(path.join(dir, 'LocalAIDesk.exe'), { env });
const sleep = (ms) => new Promise((k) => setTimeout(k, ms));
let ws, id = 0; const wait = new Map();
const cdp = (method, params = {}) => new Promise((k) => { wait.set(++id, (d) => k(d.result)); ws.send(JSON.stringify({ id, method, params })); });
const js = async (e) => { const r = await cdp('Runtime.evaluate', { expression: `(async()=>{${e}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || 'js'); return r.result.value; };
const until = async (e, what, s = 40) => { for (let i = 0; i < s * 5; i++) { if (await js(`return !!(${e})`)) return; await sleep(200); } throw new Error('scaduto: ' + what); };
const job = async (what, s) => { await until(`S.upd.busy`, what + ' partito', 10); let last = ''; for (let i = 0; i < s; i++) { const l = await js(`return S.upd.busy ? (S.upd.lines.at(-1)||'') : null`); if (l === null) return; if (l !== last) console.log('  ', l.slice(0, 150)); last = l; await sleep(1000); } throw new Error('scaduto: ' + what); };
const ok = (n) => console.log('ok', n);
let code = 1;
try {
  let t; for (let i = 0; i < 60 && !t; i++) { await sleep(500); try { t = (await (await fetch('http://127.0.0.1:19335/json')).json()).find((x) => x.type === 'page'); } catch { /* not up */ } }
  ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((k) => ws.onopen = k);
  ws.onmessage = (m) => { const d = JSON.parse(m.data); wait.get(d.id)?.(d); };
  await until(`typeof PC !== "undefined" && PC && (profiles.length || document.querySelector('#tab-pc.active'))`, 'scheda Questo PC aperta da sola');
  assert(await js(`return document.querySelector('[data-tab=library]').classList.contains('hidden') && document.querySelector('[data-tab=update]').classList.contains('hidden')`));
  assert(fs.existsSync(path.join(root, 'local', 'StrataDesk', 'profiles.json'))); ok('PC nuovo: cartella propria, Libreria e Aggiornamenti nascoste');
  await js(`window.ASK=[]; window.confirm=(m)=>{ASK.push(m);return true}; window.alert=(m)=>{window.ALERT=String(m)}`);
  if (!(await js(`return PC.strata`))) { await js(`document.querySelector('#pc-setup').click()`); await job('installazione di Strata', 900); }
  assert.equal(await js(`return S.upd.error`), ''); await js(`await openMachine()`);
  const d = await js(`return PC.detect`); assert(d?.gpu && d.pick, JSON.stringify(await js(`return PC`)).slice(0, 600));
  console.log('   rilevato:', d.gpu.name, d.gpu.vram_gb, 'GB, RAM', d.ram, '· consigliato', d.pick.model); ok('Strata installato e PC rilevato');
  if (model) {
    if (!(await js(`return profiles.length`))) { await js(`document.querySelector('[data-inst="${model}"]').click()`); await job('preparazione ' + model, 7200); }
    assert.equal(await js(`return S.upd.error`), ''); await until(`profiles.length === 1`, 'profilo');
    const p = await js(`return profiles[0]`); console.log('   profilo', p.id, p.missing); assert.deepEqual(p.missing, []); ok('modello preparato e profilo creato');
    await js(`await invoke('load_model',{id:profiles[0].id,ctx:null})`); await until(`S.status==='ready' || S.status==='error'`, 'caricamento', 900);
    assert.equal(await js(`return S.status`), 'ready', await js(`return S.error + '\\n' + logLines.slice(-15).join('\\n')`));
    const body = JSON.stringify({ messages: [{ role: 'user', content: 'Rispondi solo: ciao' }], max_tokens: 20, chat_template_kwargs: { enable_thinking: false } });
    const r = (await (await fetch('http://127.0.0.1:8080/v1/chat/completions', { method: 'POST', headers: { 'content-type': 'application/json' }, body })).json()).choices[0].message.content;
    console.log('   risposta:', r); ok('il modello si carica e risponde');
    await js(`await invoke('stop_model')`);
  }
  assert.equal(await js(`return window.ALERT || ''`), ''); console.log('TUTTO OK'); code = 0;
} catch (e) { console.error(e); try { console.error(await js(`return [window.ALERT, S.upd.error, S.upd.lines.slice(-20)]`)); } catch { /* page gone */ } }
try { execSync(`taskkill /PID ${app.pid} /T /F`, { stdio: 'ignore' }); } catch { /* closed */ }
process.exit(code);
