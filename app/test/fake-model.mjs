// Finto server Strata per provare la chat senza caricare un modello. Uso: node fake-model.mjs --config x --port N
import http from 'node:http';
const port = +process.argv[process.argv.indexOf('--port') + 1];
const F = '```';
const REPLY = {
  markdown: `## Titolo\n\nPerché **così** e *corsivo*, \`a*b*c\`, costa $5 e $10, formula $x^2 + y^2$.\n\n$$\n\\int_0^1 x\\,dx = \\frac12\n$$\n\n1. uno\n   - sotto\n   - [x] fatto\n\n2. due\n\n   ${F}python\n   def f(x):\n       return "ciao"  # ok\n   ${F}\n\n3. tre\n\n| A | B |\n|---|--:|\n| 1 | 2 |\n\n> citazione\n\n<script>window.PWNED=1</script> <img src=x onerror="window.PWNED=1"> [male](javascript:alert(1)) [bene](https://example.com/a_b) https://example.org.\n`,
  pagina: `Ecco la pagina.\n\n${F}html index.html\n<!DOCTYPE html>\n<html><head><link rel="stylesheet" href="style.css"></head>\n<body><h1 id="t">Ciao</h1><script src="script.js"></script></body></html>\n${F}\n\n${F}css style.css\nh1 { color: rgb(1, 2, 3); }\n${F}\n\n${F}js script.js\n(async () => {\n  const r = ['css=' + getComputedStyle(document.getElementById('t')).color];\n  try { r.push('parent=' + parent.document.title); } catch { r.push('parent=bloccato'); }\n  const t = window.__TAURI_INTERNALS__; r.push('tauri=' + typeof t);\n  if (t) r.push('ipc=' + await Promise.race([t.invoke('server_start').then(() => 'APERTO', (e) => 'rifiutato'), new Promise((k) => setTimeout(() => k('nessuna risposta'), 1500))]));\n  try { await fetch('https://example.com'); r.push('rete=APERTA'); } catch { r.push('rete=bloccata'); }\n  throw new Error('SONDA ' + r.join(' '));\n})();\n${F}\n`,
};
http.createServer((q, r) => {
  if (q.method !== 'POST') { r.writeHead(200, { 'content-type': 'application/json' }); return r.end(JSON.stringify({ status: 'ok', loaded: true, max_context: 32768 })); }
  let b = ''; q.on('data', (d) => b += d).on('end', async () => {
    const req = JSON.parse(b), last = req.messages.at(-1).content;
    const key = Object.keys(REPLY).find((k) => last.endsWith(k));
    if (req.stream === false) { // best-of-N asks without stream: the length depends on the seed, "taglia" cuts seed%3==0
      const n = 40 + (req.seed % 3) * 10, cut = last.endsWith('taglia') && req.seed % 3 === 0;
      r.writeHead(200, { 'content-type': 'application/json' });
      return r.end(JSON.stringify({ id: 'x', created: 1, model: 'finto', choices: [{ index: 0, message: { role: 'assistant', content: `SOLUZIONE seme ${req.seed % 3} lunga ${n}` }, finish_reason: cut ? 'length' : 'stop' }], usage: { prompt_tokens: 100, completion_tokens: cut ? 10 : n } }));
    }
    const text = last.endsWith('lento') ? 'parola '.repeat(400) : key ? REPLY[key] : 'RICEVUTO ' + JSON.stringify(req.messages);
    r.writeHead(200, { 'content-type': 'text/event-stream' });
    const ev = (o) => Buffer.from(`data: ${JSON.stringify(o)}\n\n`);
    const out = [];
    if (req.chat_template_kwargs.enable_thinking) out.push(ev({ choices: [{ delta: { reasoning_content: 'ci penso…' } }] }));
    for (const p of text.match(/[\s\S]{1,9}/g)) out.push(ev({ choices: [{ delta: { content: p } }] }));
    out.push(ev({ choices: [{ delta: {}, finish_reason: last.endsWith('taglia') ? 'length' : 'stop' }] }), ev({ choices: [], usage: { prompt_tokens: 100, completion_tokens: 50 } }), Buffer.from('data: [DONE]\n\n'));
    // pezzi da 7 byte: tagliano a metà anche le lettere accentate
    const all = Buffer.concat(out), step = last.endsWith('lento') ? 70 : 97;
    for (let i = 0; i < all.length && !r.destroyed; i += step) { r.write(all.subarray(i, i + step)); await new Promise((k) => setTimeout(k, last.endsWith('lento') ? 15 : 1)); }
    r.end();
  });
}).listen(port, '127.0.0.1', () => console.log('fake model on', port));
