# Local AI Desk 1.0.0

App desktop per Windows (Tauri 2: backend in Rust, interfaccia HTML/JS/CSS) che carica, confronta e serve modelli AI locali: Qwen4-35B-A3B e NemoChonk sul motore Strata, Muse Glimmer su llama.cpp.

## Avvio e installazione
- Avvia `C:\AI\qwen-studio\LocalAIDesk.exe`, oppure il collegamento **Local AI Desk** sul Desktop.
- In alternativa usa l'installer `dist\Local AI Desk_1.0.0_x64-setup.exe`, che installa solo per l'utente corrente. La copia installata legge comunque `profiles.json` e `settings.json` da `C:\AI\qwen-studio`.
- Requisiti: Windows 11, WebView2 (già presente), Strata in `C:\AI\strata-tuned` e i modelli in `C:\AI\Strata-data`.

## File
| File | Cosa contiene |
|---|---|
| `profiles.json` | i profili: comando, cartella di lavoro, variabili d'ambiente, porta, log, tok/s attesi e blocco `context` |
| `settings.json` | host, porta e API key del gateway, ultimo profilo, avvio automatico del gateway, contesto scelto per ogni profilo |
| `runtime\<id>-<ctx>.json` | i config derivati che l'app genera a ogni caricamento (si possono cancellare) |
| `app\` | i sorgenti (`src-tauri\src\main.rs` e `ui\`) |

I launcher `C:\AI\run-qwen4-*.bat` e i config in `C:\AI\strata-tuned\terminal` non vengono mai modificati.

## Profili
I profili sono divisi in **Originali** (IQ3_XXS, Compact, Balanced) e **Uncensored** (id `unc-*`, con badge). L'app rilegge `profiles.json` ogni 10 s e segnala in rosso i percorsi che mancano (exe, cwd, config, file del modello).

- **Carica / Passa a / Ferma**: il cambio di modello chiude l'intero albero di processi (prima chi li ha avviati, così nessuno riparte), avvia il nuovo modello senza finestra console e aspetta che `/health` dica che è caricato. Se la porta 8080 è già occupata, il caricamento si ferma con un errore.
- **Pre-check**: cerca Ollama, LM Studio, llama-server e gli altri processi che occupano la VRAM. «Chiudi» chiede sempre conferma e non tocca mai un processo Strata avviato da altri.
- **Chiusura di Ollama, LM Studio e llama-server**: `ollama app.exe` riavvia `ollama.exe` appena questo si chiude, con un nuovo pid. Il Pre-check raggruppa i processi sotto il programma che li tiene aperti e «Chiudi tutto» lo ferma per primo. Poi controlla per 3 secondi che nulla riparta; se succede, o se Windows rifiuta la chiusura, l'app lo dice.
- **Porte**: «Verifica porte» mostra chi occupa la porta del motore (8080) e quella del gateway (1234). «Chiudi» compare solo per i modelli avviati da Local AI Desk, anche rimasti aperti dopo un crash: si riconoscono perché `server.py` usa un config in `runtime\`. Gli altri processi, compresi gli Strata avviati dai `.bat`, vengono solo mostrati. Se al caricamento la porta è tenuta da un modello rimasto aperto, l'app propone di chiuderlo e poi prosegue.
- Chiudendo la finestra viene fermato anche il modello.

Fino al 21/12/2026 l'app si chiamava Strata Desk: exe, sorgenti e collegamento precedenti sono in `dist\pre-rename`. Restano con il vecchio nome l'identificatore `local.stratadesk.app` (conserva le chat salvate) e la cartella `%LOCALAPPDATA%\StrataDesk` usata sugli altri PC.

### Modelli di riserva e cambio automatico
Il gateway carica il profilo indicato nel campo `model` (id o alias), quindi in OpenCode basta scegliere il modello.
- `muse-glimmer` (alias `muse`, `muse-glimmer-1.5`): llama-server tramite il ponte `C:\AI\muse-test\desk\server.py`. Dettagli in `C:\AI\muse-test\README.md`. Il monitor non mostra le statistiche di richiesta, perché llama-server scrive un log diverso. L'interruttore del ragionamento nella chat non ha effetto.
- `nemochonk-compact` (alias `nemochonk`): vuole circa 25 GB di RAM libera. Dettagli in `C:\AI\nemochonk-test\README.md`.

## Contesto
Per ogni profilo c'è un menu (32K / 64K / 128K / 256K) che mostra solo le taglie previste. Il tooltip riporta i tok/s attesi, dove sono noti.

Il contesto è un argomento del motore, scritto nel config JSON che `server.py` riceve con `--config`: `--max-context` per `strata.exe`, `--max-ctx` per `strata-q4-lite.exe`. A ogni caricamento l'app:
1. copia il config originale in `runtime\<id>-<ctx>.json`;
2. imposta il contesto scelto (lo sostituisce o lo aggiunge, senza duplicarlo; vale sia per `args` sia per `args_written`);
3. toglie le flag indicate in `remove_args`, insieme al loro valore;
4. aggiunge `extra_args` (senza duplicati) ed `extra_env` della taglia scelta;
5. avvia `server.py --config` su quella copia.

Schema del blocco nel profilo:
```json
"context": {
  "default": 131072,
  "choices": [32768, 65536, 131072, 262144],
  "arg": "--max-context",
  "extra_args": {"131072": ["--kv-grow"], "262144": ["--kv-resident", "32768"]},
  "extra_env": {},
  "remove_args": {"262144": ["--kv-grow"]},
  "expected_tps": {"131072": "~98 a pieno contesto"}
}
```
Se il blocco manca, il default è il valore scritto nel config ed è anche l'unica scelta. La scelta viene ricordata per ogni profilo. Se cambi il contesto mentre quel modello è carico, l'app chiede conferma e lo ricarica.

Impostazioni attuali:
| Profili | Flag | Taglie | Extra |
|---|---|---|---|
| iq3xxs, unc-heretic, unc-sc117 | `--max-context` | 32K–256K | `--kv-grow`; a 256K `--kv-resident 32768` al posto di `--kv-grow` |
| balanced, unc-balanced | `--max-context` | 32K–128K | `--kv-grow` |
| compact, unc-compact | `--max-ctx` | 32K–128K | nessuno (K/V elastica di serie) |

### Margine di RAM
Nei config di IQ3_XXS, Heretic, SC117 e dei due Balanced, `env` contiene `STRATA_RESIDENT_HEADROOM_GIB=4`: la copia in RAM degli expert lascia liberi 4 GB invece degli 8 di serie. Con poca RAM libera, gli 8 GB costringevano il motore a leggere gli expert dall'SSD durante i prompt lunghi (IQ3_XXS a 256K, prompt da 51K token, circa 9,5 GB disponibili al motore, due prove per valore: da 1.293-1.322 a 2.972 tok/s). Se al motore restano solo 5-6 GB, il margine a 4 GB peggiora invece i prompt lunghi (circa 1.340 tok/s contro 2.400) ma migliora la generazione (circa 137 tok/s contro 93). Sul Balanced non cambia nulla di misurabile. Backup dei config precedenti: `.bak-headroom`.

## Monitor
Si aggiorna ogni secondo e mostra:
- VRAM, GPU (uso, temperatura, potenza), RAM di sistema, RAM dell'albero di processi del modello, CPU;
- contesto attivo, expert in VRAM, hit rate della cache degli expert, prefill e tok/s dell'ultima richiesta;
- token in ingresso e token generati da quando il programma è aperto, sommando chat e richieste dei client esterni (anche in streaming e con best-of-N), con il dettaglio per modello quando se ne usa più di uno. Il conteggio riparte da zero a ogni avvio del programma, non al cambio di modello. I valori sono quelli riportati dai server: una richiesta interrotta prima della fine compare come «senza conteggio». I confronti A/B e la messa a punto non sono inclusi;
- grafico dei tok/s degli ultimi 2 minuti;
- log completo (stdout del server più il log dell'engine), con ricerca, autoscroll e copia; il buffer tiene 5000 righe.

Il motore q4-lite (Compact) non scrive nel log l'hit rate della cache, quindi quel riquadro mostra «n/d».

## Chat
Sorgenti in `ui\chat.js` e `ui\chat.css`; parti adattate dall'app ufficiale Strata (MIT, vedi `ui\vendor\LICENZE.txt`).
- **Conversazioni** salvate in IndexedDB nel profilo WebView2 dell'app, con ricerca, rinomina, eliminazione ed esportazione in Markdown. Ogni conversazione è un albero: «Modifica» e «Rigenera» aggiungono una versione (frecce ‹ ›) e non cancellano le altre.
- **Allegati**: testo, codice e PDF con testo (pulsante, trascinamento o incolla). Il contenuto viene inserito nel messaggio, con la stima dei token. Le immagini no: i profili attuali non hanno il lettore di immagini.
- **Anteprima** di HTML, SVG e Markdown di fianco alla chat, aperta da sola per le pagine complete. Unisce i blocchi CSS e JS della stessa risposta. Gira in un iframe isolato con `connect-src 'none'`: non può chiamare i comandi dell'app né inviare dati; carica script e stili solo da https. Gli errori della pagina compaiono sotto, con «Chiedi la correzione».
- Markdown con tabelle, formule (KaTeX) e codice colorato (Prism). «Salva» scrive in Download senza sovrascrivere.
- Sotto ogni risposta: tok/s, tempo al primo token, token e durata; in alto il contesto occupato. Tasti: Invio, Shift+Invio, Esc (ferma), Ctrl+N.
- Prova automatica con un modello finto: `node app\test\chat-check.mjs <exe compilato con --features custom-protocol>`.
- **Compito difficile** (casella accanto a «Ragionamento», più il numero di soluzioni 2–8, default 3; la scelta resta salvata insieme alle altre impostazioni della chat). Genera N risposte una dopo l'altra con semi diversi, scarta quelle troncate dal limite di token e tiene la più corta; se sono tutte troncate, tiene comunque la più corta. Durante l'attesa mostra «soluzione k/N» e il tempo che resta, stimato dalle soluzioni già finite. Sotto la risposta compare quale è stata tenuta, e le altre si possono aprire. L'attesa cresce in proporzione a N. Nel test su 300 compiti di codice (`C:\AI\probe\k8\bestofn_small.txt`) le risposte giuste salgono dal 69,8% al 71,6% con N=3, al 72,2% con N=4 e al 73,7% con N=8.

## Gateway OpenAI-compatibile (scheda Server)
- Proxy di `/v1/*` verso Strata, con passthrough dello streaming SSE, CORS e log delle richieste con i tok/s di ciascuna. `/v1/models` restituisce il modello attivo e il suo `context_length`.
- Il default è `127.0.0.1:1234`, senza API key: è il caso di OpenCode e Hermes sullo stesso PC.
- `0.0.0.0` apre il gateway alla rete locale. Senza key l'interfaccia mostra un avviso; la key si passa con `Authorization: Bearer <key>` oppure `x-api-key` (401 se è errata). In LAN potrebbe servire una regola nel Firewall di Windows.

**OpenCode** (`opencode.json`; la scheda Server genera la versione con l'id esatto del modello carico):
```json
{
  "$schema": "https://opencode.ai/config.json",
  "provider": {
    "strata": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "Local AI Desk",
      "options": { "baseURL": "http://127.0.0.1:1234/v1" },
      "models": { "qwen4-35b-a3b-gsq-rco-iq3_xxs": { "name": "Qwen4 35B A3B" } }
    }
  },
  "model": "strata/qwen4-35b-a3b-gsq-rco-iq3_xxs"
}
```
**Hermes**: provider «Custom endpoint (OpenAI-compatible)», `base_url http://127.0.0.1:1234/v1`, model uguale all'id restituito da `/v1/models`, API key qualsiasi (la key non è attiva).

**Altri client**: `OPENAI_BASE_URL=http://127.0.0.1:1234/v1`, `OPENAI_API_KEY=none`.

**Best-of-N dal gateway** (spento per default: OpenCode e gli altri client non cambiano comportamento). Si attiva per singola richiesta `/v1/chat/completions` con `"best_of": N` nel body oppure con l'header `X-Best-Of: N` (2–8; i valori oltre 8 diventano 8). La regola è quella del «Compito difficile» della chat. Senza stream la risposta è il JSON della soluzione scelta, con `usage` uguale alla somma delle N e un campo `best_of` (`chosen` e, per ogni candidata, `tokens`, `finish_reason` e `seconds`). Con `stream: true` arrivano commenti SSE `: best-of k/N` che tengono viva la connessione, poi la risposta scelta in un unico chunk, il chunk finale e `usage` (se chiesto con `stream_options.include_usage`). Prova: `python app\test\bestof-check.py [modello]`.

## Libreria dei modelli (scheda Libreria)
Sorgenti in `src-tauri\src\models.rs` e `models.py` (incluso nell'exe, scritto in `runtime\`) e in `ui\library.js`.
- **Catalogo Strata**: si aggiorna ogni volta che apri la scheda, leggendo le tabelle dei modelli dall'ultima release di `Niko1221/Strata`. I sorgenti scaricati vengono solo letti, mai eseguiti. Senza rete mostra il catalogo della copia locale. «Consigliato» è il file più grande che sta tutto in VRAM.
- **Cerca su HuggingFace**: trova le versioni di Qwen4-35B-A3B, Qwen3.6-35B-A3B e Ornith 1.5. «Vedi i file» legge solo le intestazioni dei file e usa il controllo di compatibilità di Strata. Ciò che il motore non può usare, o che non sta in 16 GB di VRAM e 32 GB di RAM, resta elencato a parte con il motivo.
- **Scarica**: verifica lo spazio, scarica (un download interrotto riprende), controlla lo SHA-256, prepara il modello e aggiunge il profilo con le impostazioni misurate su questo PC: DFlash2, profilo degli expert, margine di RAM a 4 GB, contesto 128K (32K per Qwen3.6 e Ornith, che usano MTP). Se un modello richiede un motore più recente di `strata-tuned`, usa la versione più nuova installata da Aggiornamenti. I tok/s dei nuovi profili sono stime.
- **Elimina**: mostra i file e lo spazio liberato, chiede conferma e cancella in modo definitivo. Non è possibile per il modello in uso. I file usati anche da altri profili e quelli comuni (PLE, DFlash2, profilo degli expert, vocabolario MTP) non vengono toccati. `profiles.json` precedente resta in `profiles.json.bak`.
- Ogni modello scaricato sta in `C:\AI\Strata-data\models\qwen4-35b-a3b\desk\<id>`.
- Prova automatica con modelli finti: `node app\test\library-check.mjs <exe compilato>`.

## Questo PC: adattamento automatico al computer (scheda Questo PC)
Sorgenti in `src-tauri\src\machine.rs`, `machine.py` e `install.ps1` (inclusi nell'exe, scritti in `runtime\`) e in `ui\machine.js`. Il lavoro lo fa Strata stesso: rilevamento, catalogo, installazione e messa a punto sono i suoi; Local AI Desk sceglie e collega.
- **Su un PC senza Strata**: «Installa Strata» esegue l'installer ufficiale della release v0.2.33 (circa 64 MB, controlla checksum e firma, va in `%LOCALAPPDATA%\Strata`, senza permessi di amministratore e senza toccare il PATH). Le cartelle di Local AI Desk diventano `%LOCALAPPDATA%\StrataDesk` e le schede Libreria e Aggiornamenti, legate a `C:\AI\strata-tuned`, non compaiono.
- **Rilevamento**: scheda video (NVIDIA prima, AMD sperimentale), VRAM, driver, RAM, processore e disco, dal lettore di Strata.
- **Modello consigliato**: la versione ufficiale di Qwen4-35B-A3B (Unsloth o ISTA-DASLab, non le uncensored) più grande che sta tutta nella scheda, con 1,5 GiB di margine oltre ai pesi, purché la tabella PLE stia in RAM con 6 GB per il sistema. Se nessuna sta, Compact, che tiene in RAM la parte che non entra. Contesto iniziale 128K da 12 GB di VRAM in su, altrimenti 32K. **Il margine di 1,5 GiB è tarato solo su questa RTX 4060 Ti 16 GB** (`MARGIN_GIB` in `machine.py`). Le altre versioni restano scaricabili dall'elenco.
- **Scarica e prepara**: usa il launcher di Strata (`Runner.run(start=False)`): motore per la scheda (circa 0,5 GB), modello, config; il lettore di immagini resta spento perché la chat non lo usa. Poi aggiunge il profilo `pc-<modello>` a `profiles.json` (il precedente resta in `profiles.json.bak`).
- **Messa a punto**: `strata tune auto` sul config derivato del profilo, con il contesto scelto (circa 12-15 minuti, ferma e poi ricarica il modello attivo). Tiene solo un guadagno misurato, che `server.py` applica a ogni caricamento. Le messe a punto di Local AI Desk stanno in `tuning\` (`STRATA_PRESET_DIR`), quindi gli avvii dai `.bat` non cambiano. «Disattiva» / «Riattiva» usano `strata presets off` / `apply`. Non vale per i profili Compact di `strata-q4-lite`.
- Prova su un PC nuovo simulato (scarica davvero Strata e il motore): `node app\test\machine-check.mjs <exe compilato> <cartella di prova> [modello]`.

## Aggiornamenti di Strata (scheda Aggiornamenti)
- **Controlla aggiornamenti** legge le release di `Niko1221/Strata` su GitHub e mostra quelle più recenti della build originale (`C:\AI\strata-tuned`), con le note.
- **Installa** crea `C:\AI\strata-versions\<versione>`, scarica i sorgenti, prova ad applicare le modifiche locali di `strata-tuned` (se non si applicano usa i sorgenti ufficiali e lo segnala) e compila con le stesse opzioni di `build-sm89.bat` e `build-q4lite-sm89.bat`. Se si interrompe, «Riprendi» continua.
- **Barra delle attività**: installazioni, confronti, download e messe a punto compaiono in una sola barra sotto le schede, sempre visibile, con Dettagli, Pausa / Riprendi e Ferma. Un'installazione fermata o interrotta riprende da dove era arrivata, anche dopo il riavvio dell'app, oppure si elimina. Se chiudi la finestra durante un lavoro, l'app chiede conferma. Il log completo è in `runtime\activity.log`.
- **Aggiungi Compact**: compila il solo motore Compact per una versione installata che ne è priva.
- **Confronta** carica il profilo scelto 4 volte (originale, nuova, nuova, originale), con gli stessi 3 prompt ripetuti 3 volte per caricamento, e salva la media geometrica delle mediane per prompt in `strata-desk.json` nella cartella della versione.
- **Attiva / Ripristina** cambia solo `engine` in `settings.json`: al caricamento successivo il config derivato in `runtime\` punta all'altra cartella. `strata-tuned`, i suoi config e `profiles.json` non vengono mai modificati.
- Se una versione non ha il motore Compact compilato, quei profili restano sull'originale. L'ambiente Python è quello di `strata-tuned`: se `requirements.txt` cambia, la scheda lo segnala.
- **Elimina** cancella la cartella di una versione, dopo una conferma. Non è possibile per la versione attiva o in uso.
- Prova automatica con cartelle e processi finti: `node app\test\job-check.mjs <exe compilato>`.

## Prestazioni misurate su questo PC (RTX 4060 Ti 16 GB, 14/12/2026)
| Profilo | Contesto | Pronto in | Decode (codice, circa 1000–1400 token) | TTFT |
|---|---|---|---|---|
| IQ3_XXS + DFlash2 | 128K | 48 s | (chat breve 82 tok/s) | 0,41 s |
| IQ3_XXS + DFlash2 | 256K (kv-resident) | 43 s | 154 tok/s | 0,22 s |
| Compact | 64K / 128K | 38 s | 102 / 112 tok/s | 0,41 s |
| Uncensored Compact | 128K | 30–36 s | 110 tok/s (stesso valore lanciandolo dal .bat) | 0,45 s |
| Balanced + DFlash2 | 128K | 42 s | 61,5 tok/s (38,6 alla prima richiesta, a freddo) | 0,7–4,8 s |

## Test e build
```powershell
cd C:\AI\qwen-studio\app\src-tauri
cargo test --release
cargo tauri build
Copy-Item target\release\LocalAIDesk.exe C:\AI\qwen-studio\LocalAIDesk.exe -Force
Copy-Item "target\release\bundle\nsis\Local AI Desk_1.0.0_x64-setup.exe" C:\AI\qwen-studio\dist\ -Force
```
I test unitari controllano i config derivati per ogni profilo reale e ogni taglia: flag del contesto presente una sola volta, nessuna flag dell'altro motore, extra applicati senza duplicati, `remove_args` rispettato e config originale identico.

## Licenza
MIT, come Strata: vedi `LICENSE`. `app/src-tauri/src/install.ps1` è l'installer di Strata (MIT, Copyright (c) 2026 Niko1221 and the Strata contributors) e mantiene il suo avviso. Le librerie in `app/ui/vendor` hanno le proprie licenze, elencate in `LICENZE.txt`.
