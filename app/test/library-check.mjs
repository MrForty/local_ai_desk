// Prova la scheda Libreria nell'app vera con modelli finti. Uso: node library-check.mjs <LocalAIDesk.exe compilato> [screenshot.png]
// Gira in una cartella temporanea (anche per i modelli: STRATA_DESK_DATA). Legge il catalogo in rete, non scarica nulla.
import { spawn, execSync } from 'node:child_process';
import fs from 'node:fs'; import os from 'node:os'; import path from 'node:path'; import assert from 'node:assert/strict';
const here = import.meta.dirname, dir = fs.mkdtempSync(path.join(os.tmpdir(), 'strata-lib-')), data = path.join(dir, 'data'), M = path.join(data, 'models', 'qwen4-35b-a3b');
const w = (p, t) => { fs.mkdirSync(path.dirname(p), { recursive: true }); fs.writeFileSync(p, t); return p; };
fs.copyFileSync(process.argv[2], path.join(dir, 'LocalAIDesk.exe'));
const ple = w(path.join(M, 'Qwen4-35B-A3B-PLE-Q4.gguf'), 'comune');
const prof = (id, port) => {
  const g = w(path.join(M, id, 'm.gguf'), 'x'.repeat(5000)), c = w(path.join(dir, id + '.json'), JSON.stringify({ exe: process.execPath, args: ['--native', g, '--ple-gguf', ple, '--max-context', '32768'] }));
  return { id, name: 'Finto ' + id, exe: process.execPath, args: [path.join(here, 'fake-model.mjs'), '--config', c, '--port', String(port)], cwd: dir, port, context: { default: 32768, choices: [32768], arg: '--max-context' } };
};
w(path.join(dir, 'profiles.json'), JSON.stringify({ profiles: [prof('uno', 18089), prof('due', 18089)] }));
w(path.join(dir, 'settings.json'), JSON.stringify({ host: '127.0.0.1', port: 18088, api_key: '', last_profile: '', autostart_server: false, contexts: {}, engine: '' }));
const app = spawn(path.join(dir, 'LocalAIDesk.exe'), { env: { ...process.env, STRATA_DESK_DATA: data, WEBVIEW2_USER_DATA_FOLDER: path.join(dir, 'wv'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=19334' } });
const sleep = (ms) => new Promise((k) => setTimeout(k, ms));
let ws, id = 0; const wait = new Map();
const cdp = (method, params = {}) => new Promise((k) => { wait.set(++id, (d) => k(d.result)); ws.send(JSON.stringify({ id, method, params })); });
const js = async (e) => { const r = await cdp('Runtime.evaluate', { expression: `(async()=>{${e}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.exception?.value || 'js'); return r.result.value; };
const until = async (e, what) => { for (let i = 0; i < 200; i++) { if (await js(`return !!(${e})`)) return; await sleep(200); } throw new Error('scaduto: ' + what); };
const ok = (n) => console.log('ok', n);
let code = 1;
try {
  let t; for (let i = 0; i < 60 && !t; i++) { await sleep(500); try { t = (await (await fetch('http://127.0.0.1:19334/json')).json()).find((x) => x.type === 'page'); } catch { /* not up yet */ } }
  ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((k) => ws.onopen = k);
  ws.onmessage = (m) => { const d = JSON.parse(m.data); wait.get(d.id)?.(d); };
  await until(`typeof openLibrary === 'function' && S`, 'pagina');
  await js(`window.ASK=[]; window.confirm=(m)=>{ASK.push(m);return true}; window.alert=(m)=>{window.ALERT=String(m)}; document.querySelector('[data-tab=library]').click()`);
  await until(`document.querySelectorAll('#l-mine .prof').length===2 && lCat`, 'elenchi');
  assert.match(await js(`return lCat.tag`), /^v\d/); assert(await js(`return document.querySelectorAll('#l-cat .rel').length > 15`)); ok('modelli installati e catalogo in linea');
  await js(`await invoke('load_model',{id:'uno',ctx:null})`); await until(`S.status==='ready'`, 'modello pronto'); await js(`await refreshLibrary()`);
  assert(await js(`return document.querySelector('[data-del=uno]').disabled`));
  assert.match(await js(`try{await invoke('models_delete',{id:'uno'});return 'eliminato'}catch(e){return String(e)}`), /in uso/); ok('il modello in uso non si può eliminare');
  if (process.argv[3]) fs.writeFileSync(process.argv[3], Buffer.from((await cdp('Page.captureScreenshot')).data, 'base64'));
  await js(`document.querySelector('[data-del=due]').click()`); await until(`L.models.length===1 && !S.upd.busy`, 'eliminazione');
  assert(!fs.existsSync(path.join(M, 'due'))); assert(fs.existsSync(ple)); assert(fs.existsSync(path.join(M, 'uno', 'm.gguf')));
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, 'profiles.json'), 'utf8')).profiles.map((p) => p.id), ['uno']);
  assert.match(await js(`return ASK.at(-1)`), /Eliminare Finto due\?[^]*definitivo/); ok('eliminazione con conferma: via i suoi file, restano quelli comuni');
  await until(`profiles.length===1`, 'scheda Modelli aggiornata');
  await js(`await invoke('models_install',{spec:{repo:'../x',path:'y.gguf'},name:'x'})`); await until(`/non valido/.test(S.upd.error + S.upd.lines.join())`, 'rifiuto'); ok('nome di repository non valido rifiutato');
  assert.equal(await js(`return window.ALERT || ''`), '');
  await js(`await invoke('stop_model')`); console.log('TUTTO OK'); code = 0;
} catch (e) { console.error(e); try { console.error(await js(`return [window.ALERT, S.upd, L]`)); } catch { /* page gone */ } }
try { execSync(`taskkill /PID ${app.pid} /T /F`, { stdio: 'ignore' }); } catch { /* already closed */ }
await sleep(800); fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 400 });
process.exit(code);
