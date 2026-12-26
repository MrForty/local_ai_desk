// Prova la chat nell'app vera con un modello finto. Uso: node chat-check.mjs <LocalAIDesk.exe compilato> [cartella screenshot]
// Gira in una cartella temporanea, con porte e profilo browser propri: non tocca l'app installata.
import { spawn, execSync } from 'node:child_process';
import fs from 'node:fs'; import os from 'node:os'; import path from 'node:path'; import assert from 'node:assert/strict';
const here = import.meta.dirname, exe = process.argv[2], shots = process.argv[3];
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'strata-chat-')), w = (n, t) => { const p = path.join(dir, n); fs.writeFileSync(p, t); return p; };
fs.copyFileSync(exe, path.join(dir, 'LocalAIDesk.exe'));
const cfg = w('cfg.json', JSON.stringify({ exe: process.execPath, args: ['--max-context', '32768'] }));
const prof = (id, name) => ({ id, name, exe: process.execPath, args: [path.join(here, 'fake-model.mjs'), '--config', cfg, '--port', '18099'], cwd: dir, port: 18099, context: { default: 32768, choices: [32768], arg: '--max-context' } });
w('profiles.json', JSON.stringify({ profiles: [prof('finto', 'Modello finto'), prof('finto2', 'Secondo modello')] }));
w('settings.json', JSON.stringify({ host: '127.0.0.1', port: 18098, api_key: '', last_profile: '', autostart_server: false, contexts: {}, engine: '' }));
const txt = w('nota.txt', 'Il codice è perché-42.'), bin = w('foto.bin', Buffer.from([1, 0, 2, 0]));
const stream = 'BT /F1 18 Tf 50 700 Td (Scadenza polizza 12 marzo) Tj ET';
const pdf = w('polizza.pdf', `%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>endobj\n4 0 obj<</Length ${stream.length}>>stream\n${stream}\nendstream endobj\n5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj\ntrailer<</Root 1 0 R>>`);
const start = () => spawn(path.join(dir, 'LocalAIDesk.exe'), { env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: path.join(dir, 'wv'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=19333' } });
const sleep = (ms) => new Promise((k) => setTimeout(k, ms));
let app, ws, id = 0; const wait = new Map();
async function connect() {
  let t; for (let i = 0; i < 60 && !t; i++) { await sleep(500); try { t = (await (await fetch('http://127.0.0.1:19333/json')).json()).find((x) => x.type === 'page'); } catch { /* not up yet */ } }
  assert(t, 'app non raggiungibile'); ws = new WebSocket(t.webSocketDebuggerUrl); await new Promise((k) => ws.onopen = k);
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (wait.has(d.id)) { wait.get(d.id)(d); wait.delete(d.id); } };
  await until('window.__chatTest', 'pagina caricata');
}
const cdp = (method, params = {}) => new Promise((k, no) => { wait.set(++id, (d) => d.error ? no(new Error(method + ': ' + d.error.message)) : k(d.result)); ws.send(JSON.stringify({ id, method, params })); });
const js = async (e) => { const r = await cdp('Runtime.evaluate', { expression: `(async()=>{${e}})()`, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || 'js'); return r.result.value; };
const until = async (e, what) => { for (let i = 0; i < 80; i++) { if (await js(`return !!(${e})`)) return; await sleep(150); } throw new Error('scaduto: ' + what); };
const shot = async (n) => { if (shots) fs.writeFileSync(path.join(shots, n + '.png'), Buffer.from((await cdp('Page.captureScreenshot')).data, 'base64')); };
const say = async (t) => { await js(`$('input').value=${JSON.stringify(t)};$('send').click()`); await until(`$('send').checkVisibility()`, 'risposta a ' + t); await sleep(150); };
const attach = async (...f) => { const { root } = await cdp('DOM.getDocument'); const { nodeId } = await cdp('DOM.querySelector', { nodeId: root.nodeId, selector: '#c-file' }); await cdp('DOM.setFileInputFiles', { nodeId, files: f }); };
const ok = (n) => console.log('ok', n);
const last = `[...document.querySelectorAll('.msg')].at(-1)`;
try {
  app = start(); await connect();
  await js(`window.confirm=()=>true; window.alert=(x)=>{window.ALERT=x}; document.querySelector('[data-tab=chat]').click()`);
  await js(`$('input').value='presto';$('send').click()`);
  assert.match(await js(`return $('c-note').textContent`), /Nessun modello pronto/); assert.equal(await js(`return $('input').value`), 'presto'); ok('senza modello il testo resta nel campo');
  await js(`await invoke('load_model',{id:'finto',ctx:null})`); await until(`S?.status==='ready'`, 'modello pronto');

  await say('prova markdown');
  const h = await js(`return ${last}.querySelector('.body').innerHTML`);
  assert.match(h, /Perché <strong>così<\/strong>/); assert.match(h, /<code>a\*b\*c<\/code>/); assert.match(h, /\$5 e \$10/); assert.equal((h.match(/class="katex"/g) || []).length, 2);
  assert.match(h, /<ol start="1">.*☑.*<li><p>due<\/p>.*token keyword.*<li><p>tre<\/p><\/li><\/ol>/s); assert.match(h, /text-align:right/); assert.match(h, /<blockquote>/);
  assert(!/javascript:/.test(h.replace(/\[male\]\(javascript:alert\(1\)\)/, ''))); assert.equal(await js(`return typeof window.PWNED`), 'undefined'); ok('markdown, formule, tabelle, nessun HTML eseguito');
  await shot('1-markdown');

  await js(`$('think').click()`); await say('ciao'); assert.match(await js(`return ${last}.querySelector('.think').textContent`), /ci penso…/); await js(`$('think').click()`); ok('ragionamento');

  await attach(txt, pdf, bin); await until(`document.querySelectorAll('#c-files .chip').length===2 && !$('send').disabled`, 'allegati');
  assert.match(await js(`return $('c-note').textContent`), /foto\.bin: non è un file di testo/);
  await say('leggi'); const got = await js(`return ${last}.querySelector('.body').textContent`);
  assert.match(got, /perché-42/); assert.match(got, /Scadenza polizza 12 marzo/); ok('allegati di testo e PDF arrivano al modello');

  await say('fai una pagina'); await until(`!$('c-prev').classList.contains('hidden') && $('p-errt').textContent`, 'anteprima');
  const probe = await js(`return $('p-errt').textContent`); console.log('   ', probe);
  assert.match(probe, /css=rgb\(1, 2, 3\)/); assert.match(probe, /parent=bloccato/); assert.match(probe, /rete=bloccata/); assert(!/ipc=APERTO/.test(probe));
  await sleep(1500); assert.equal(await js(`return S.gw.running`), false, 'la pagina in anteprima ha eseguito un comando');
  await js(`await invoke('server_start')`); await until(`S.gw.running`, 'controprova'); await js(`await invoke('server_stop')`); ok('anteprima: file uniti, isolata dall\'app e dalla rete');
  await shot('2-anteprima'); await js(`$('p-close').click()`);

  const n = await js(`return document.querySelectorAll('.msg').length`);
  await js(`${last}.querySelector('[data-m=again]').click()`); await sleep(300); await until(`$('send').checkVisibility()`, 'rigenera'); await sleep(200);
  assert.equal(await js(`return document.querySelectorAll('.msg').length`), n); assert.match(await js(`return ${last}.querySelector('.acts').textContent`), /2\/2/); ok('rigenera tiene entrambe le versioni');
  await js(`if(!$('c-prev').classList.contains('hidden'))$('p-close').click(); document.querySelector('.msg.user [data-m=edit]').click(); const t=document.querySelector('.edit textarea'); t.value='domanda corretta'; document.querySelector('.edit .btn').click()`);
  await sleep(300); await until(`$('send').checkVisibility()`, 'modifica'); await sleep(200);
  assert.equal(await js(`return document.querySelectorAll('.msg').length`), 2);
  await js(`document.querySelector('.msg.user [data-m=prev]').click()`); assert.equal(await js(`return document.querySelectorAll('.msg').length`), n); ok('modifica apre un ramo e il vecchio resta');

  await js(`$('input').value='vai lento';$('send').click()`); await sleep(600); await js(`$('stop').click()`); await until(`$('send').checkVisibility()`, 'ferma'); await sleep(200);
  assert.match(await js(`return ${last}.querySelector('.stats').textContent`), /interrotta/); ok('ferma');
  await say('taglia'); assert(await js(`return !!${last}.querySelector('[data-m=more]')`)); ok('continua dopo il limite di token');
  await js(`document.querySelectorAll('.cb [data-cb=save]')[0].click()`); await sleep(500);
  const saved = (await js(`return $('c-note').textContent`)).replace('Salvato in ', ''); assert.match(fs.readFileSync(saved, 'utf8'), /return "ciao"/); fs.rmSync(saved); ok('salva il codice in Download');
  await js(`$('c-hardn').value='3'; $('c-hardn').oninput(); $('c-hard').click()`); await say('difficile, taglia');
  const bo = await js(`return ${last}.querySelector('.bo summary').textContent + ' | ' + ${last}.querySelector('.body').textContent + ' | ' + ${last}.querySelectorAll('.bo details').length`);
  console.log('   ', bo); assert.match(bo, /soluzione \d di 3/); assert.match(bo, /troncata/); assert.match(bo, /seme 1 lunga 50/); assert.match(bo, /\| 2$/);
  assert.equal(await js(`return JSON.parse(localStorage.getItem('cx-cfg')).hard`), true); await js(`$('c-hard').click()`); await shot('4-compito-difficile'); ok('compito difficile: scarta la troncata, tiene la più corta, mostra le scartate');

  // token: la chat ha già contato, la risposta fermata non ha un conteggio; poi il gateway con un altro modello
  const tok = () => js(`return (await invoke('get_state',{since:0})).tokens.models`);
  let [a] = await tok(); assert.equal(a.name, 'Modello finto'); assert.equal(a.unreported, 1); assert.equal(a.input, 100 * (a.requests - 1));
  const before = a; await say('ancora'); [a] = await tok(); assert.deepEqual([a.requests, a.input, a.output], [before.requests + 1, before.input + 100, before.output + 50]);
  await js(`await invoke('server_start')`);
  const ask = (o, signal) => fetch('http://127.0.0.1:18098/v1/chat/completions', { method: 'POST', signal, headers: { 'content-type': 'application/json' }, body: JSON.stringify({ model: 'finto2', messages: [{ role: 'user', content: 'ciao' }], chat_template_kwargs: {}, ...o }) });
  await (await ask({ stream: true })).text(); await (await ask({ stream: false, seed: 1 })).text(); await (await ask({ stream: true, best_of: 3, seed: 1 })).text();
  const stop = new AbortController(), cut = await ask({ stream: true, messages: [{ role: 'user', content: 'lento' }] }, stop.signal); await cut.body.getReader().read(); stop.abort(); await sleep(1500);
  const [a2, b2] = await tok(); assert.deepEqual(a2, a, 'il cambio di modello non azzera'); assert.deepEqual([b2.name, b2.requests, b2.input, b2.output, b2.unreported], ['Secondo modello', 6, 500, 50 + 50 + 150, 1]);
  await js(`document.querySelector('[data-tab=monitor]').click()`); await sleep(1300);
  assert.equal(await js(`return $('m-tin').textContent`), (a.input + 500).toLocaleString('it-IT', { useGrouping: 'always' })); assert.match(await js(`return $('m-tout2').textContent`), /2 senza conteggio/); assert.equal(await js(`return $('m-tok-rows').rows.length`), 2);
  await shot('5-token'); await cdp('Emulation.setDeviceMetricsOverride', { width: 960, height: 620, deviceScaleFactor: 1, mobile: false }); assert(await js(`const s=$('tab-monitor'); return s.scrollWidth <= s.clientWidth + 1`), 'il monitor scorre di lato'); await cdp('Emulation.clearDeviceMetricsOverride'); await js(`await invoke('server_stop'); document.querySelector('[data-tab=chat]').click()`); ok('token contati per chat, gateway, streaming, best-of-N e richieste interrotte');

  await js(`$('clear-chat').click()`); await say('seconda chat'); await shot('3-elenco');
  assert.equal(await js(`return document.querySelectorAll('.cv').length`), 2);

  ws.close(); try { execSync(`taskkill /PID ${app.pid} /T /F`, { stdio: 'ignore' }); } catch { /* a child ended first */ } await sleep(1500); app = start(); await connect(); await sleep(800);
  assert.deepEqual(await js(`return (await invoke('get_state',{since:0})).tokens.models`), []); ok('token azzerati al riavvio');
  await js(`window.confirm=()=>true; document.querySelector('[data-tab=chat]').click()`); await until(`document.querySelectorAll('.cv').length===2`, 'conversazioni salvate');
  await js(`document.querySelectorAll('.cv-t')[1].click()`); assert((await js(`return document.querySelectorAll('.msg').length`)) > 4); ok('conversazioni ritrovate dopo il riavvio');
  await js(`$('c-q').value='perché-42'; $('c-q').oninput()`); assert.equal(await js(`return document.querySelectorAll('.cv').length`), 1);
  await js(`document.querySelector('.cv [data-a=del]').click()`); await sleep(300); await js(`$('c-q').value=''; $('c-q').oninput()`); assert.equal(await js(`return document.querySelectorAll('.cv').length`), 1); ok('ricerca ed eliminazione');
  console.log('TUTTO OK');
} catch (e) { console.error('ERRORE', e.message); await shot('errore').catch(() => {}); process.exitCode = 1; } finally {
  ws?.close(); if (app) try { execSync(`taskkill /PID ${app.pid} /T /F`, { stdio: 'ignore' }); } catch { /* already closed */ }
  await sleep(1500); fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
}
process.exit();
