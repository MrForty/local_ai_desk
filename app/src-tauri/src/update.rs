//! Strata engine updates. Every version lives in its own folder, VERSIONS\<tag>; STOCK (the tuned clone) is
//! only read. Activating a version changes one setting: prepare_run() then points the derived run config at
//! that folder, so going back is the same switch.

use super::*;

const STOCK: &str = r"C:\AI\strata-tuned";
const REPO_URL: &str = "https://github.com/Niko1221/Strata.git";
const RELEASES_API: &str = "https://api.github.com/repos/Niko1221/Strata/releases?per_page=15";
const INFO: &str = "strata-desk.json";
const BUILD_BAT: &str = include_str!("build-engine.bat");
/// An installed version is about 2.5 GB, the build needs some more while it runs.
const NEEDED: u64 = 5 << 30;

/// STRATA_DESK_VERSIONS overrides it, for tests.
static VERSIONS: LazyLock<PathBuf> = LazyLock::new(|| std::env::var("STRATA_DESK_VERSIONS").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(r"C:\AI\strata-versions")));

/// What the user may do with a job while it runs.
#[derive(Default, Clone, Copy, PartialEq)]
pub enum Kind {
    /// pause and stop
    #[default]
    Work,
    /// stop only: it owns the model slot and a pause would spoil the measure
    Bench,
    /// neither: stopping half way would leave a mess
    Fixed,
}

#[derive(Default)]
pub struct Upd {
    /// what is running ("" = idle)
    busy: String,
    /// what ran last, until the user dismisses it
    last: String,
    kind: Kind,
    /// engine version the job is about, "" for other jobs
    tag: String,
    pid: u32,
    cancel: bool,
    paused: bool,
    error: String,
    since: Option<Instant>,
    lines: VecDeque<String>,
    /// download in progress: {done, total, speed} in bytes
    progress: Value,
    /// lines ever logged, so the UI knows when to redraw
    seq: u64,
}

pub fn status(s: &App) -> Value {
    let u = s.upd.lock().unwrap();
    json!({"busy": u.busy, "last": u.last, "tag": u.tag, "error": u.error, "cancelled": u.cancel, "paused": u.paused, "lines": u.lines, "seq": u.seq, "progress": u.progress,
        "can_pause": u.kind == Kind::Work, "can_stop": u.kind != Kind::Fixed, "elapsed": u.since.map(|t| t.elapsed().as_secs())})
}

pub fn running(s: &App) -> bool {
    !s.upd.lock().unwrap().busy.is_empty()
}

pub fn benching(s: &App) -> bool {
    let u = s.upd.lock().unwrap();
    !u.busy.is_empty() && u.kind == Kind::Bench
}

fn log_path(s: &App) -> PathBuf {
    s.base.join("runtime").join("activity.log")
}

pub fn log(s: &App, line: &str) {
    let line = line.trim_end();
    if line.is_empty() {
        return;
    }
    if let Some(p) = line.strip_prefix("@p ") {
        s.upd.lock().unwrap().progress = serde_json::from_str(p).unwrap_or_default();
        return;
    }
    push_log(s, format!("[update] {line}"));
    // kept on disk too: after a failure the window may be closed before anyone reads it
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(log_path(s)) {
        let _ = writeln!(f, "{} {line}", now_hms());
    }
    let mut u = s.upd.lock().unwrap();
    if let Some(p) = ninja_progress(line) {
        u.progress = p;
    }
    u.seq += 1;
    u.lines.push_back(line.to_string());
    if u.lines.len() > 200 {
        u.lines.pop_front();
    }
}

/// "[12/340] Building CXX object ..." as a progress.
fn ninja_progress(line: &str) -> Option<Value> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[(\d+)/(\d+)\] ").unwrap());
    let c = RE.captures(line)?;
    let (n, m) = (c[1].parse::<f64>().ok()?, c[2].parse::<f64>().ok().filter(|m| *m > 0.0)?);
    Some(json!({"pct": 100.0 * n / m, "text": format!("compilazione, file {n} di {m}")}))
}

/// The line of a failed command that says why, for the message: "codice 3" alone helps nobody.
fn reason(lines: &VecDeque<String>) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(fatal|error|errore|out of memory|no space)\b").unwrap());
    // the first error of the last command: the following ones are its consequences
    let from = lines.iter().rposition(|l| l.starts_with(STEP)).map(|i| i + 1).unwrap_or(0);
    lines.iter().skip(from).find(|l| RE.is_match(l)).map(|l| l.chars().take(300).collect())
}

/// Starts the line that announces a command in the log.
const STEP: &str = "> ";

fn step(s: &App, text: &str) {
    log(s, &format!("{STEP}{text}"));
    s.upd.lock().unwrap().progress = json!({"text": text});
}

/// Tags come from the network and end up in paths and git arguments: only vN.N.N is accepted.
fn valid_tag(t: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^v\d{1,5}(\.\d{1,5}){1,3}$").unwrap());
    RE.is_match(t)
}

fn version_key(t: &str) -> Vec<u32> {
    t.trim_start_matches('v').split('.').filter_map(|x| x.parse().ok()).collect()
}

/// Folder of a built version; None for "" (the original build) and for anything not completely built.
pub fn engine_dir(tag: &str) -> Option<PathBuf> {
    let d = VERSIONS.join(tag);
    (valid_tag(tag) && read_info(tag)["built"] == true && d.join(r"build-sm89\strata.exe").exists()).then_some(d)
}

fn read_info(tag: &str) -> Value {
    std::fs::read_to_string(VERSIONS.join(tag).join(INFO)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}))
}

fn write_info(tag: &str, v: &Value) -> Result<(), String> {
    std::fs::write(VERSIONS.join(tag).join(INFO), serde_json::to_string_pretty(v).unwrap()).map_err(|e| e.to_string())
}

/// `p` moved from STOCK to `dir`, None when it is not inside STOCK.
fn moved(p: &str, dir: &Path) -> Option<String> {
    let (head, rest) = (p.get(..STOCK.len())?, p.get(STOCK.len()..)?);
    (head.replace('/', "\\").eq_ignore_ascii_case(STOCK) && rest.starts_with(['\\', '/'])).then(|| format!("{}{rest}", dir.display()))
}

/// Points a derived config and its profile at the engine in `dir`. The Python environment, the model files and
/// the log stay where they are. False (nothing changed) when `dir` has no build of this profile's engine.
pub fn retarget(cfg: &mut Value, run: &mut Profile, dir: &Path) -> bool {
    let there = |p: &str| moved(p, dir).filter(|x| Path::new(x).exists());
    let (Some(exe), Some(cwd)) = (cfg["exe"].as_str().and_then(there), there(&run.cwd)) else { return false };
    cfg["exe"] = Value::from(exe);
    if let Some(c) = cfg["cwd"].as_str().and_then(there) {
        cfg["cwd"] = Value::from(c);
    }
    run.cwd = cwd;
    true
}

// ---------------------------------------------------------------- jobs

/// Claims the single job slot and runs `job` on a thread.
pub fn start(s: &S, what: String, kind: Kind, tag: &str, job: impl FnOnce(&S) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    {
        let mut u = s.upd.lock().unwrap();
        if !u.busy.is_empty() {
            return Err(format!("operazione già in corso: {}", u.busy));
        }
        *u = Upd { busy: what.clone(), last: what.clone(), kind, tag: tag.into(), since: Some(Instant::now()), seq: u.seq + 1, ..Default::default() };
    }
    let _ = std::fs::create_dir_all(s.base.join("runtime"));
    let _ = std::fs::write(log_path(s), format!("{} {what}\n", chrono::Local::now().format("%d/%m/%Y %H:%M:%S")));
    let s = s.clone();
    std::thread::spawn(move || {
        let r = job(&s);
        let msg = match &r {
            Ok(()) => "completato".to_string(),
            Err(_) if cancelled(&s).is_err() => "fermato".to_string(),
            Err(e) => format!("errore: {e}"),
        };
        log(&s, &msg);
        let mut u = s.upd.lock().unwrap();
        u.busy.clear();
        u.paused = false;
        u.cancel &= r.is_err(); // finished before the stop reached it
        u.progress = Value::Null;
        u.error = r.err().unwrap_or_default();
    });
    Ok(())
}

fn cancelled(s: &App) -> Result<(), String> {
    if s.upd.lock().unwrap().cancel { Err("annullato".into()) } else { Ok(()) }
}

fn log_lines(s: S, r: impl Read + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut br = BufReader::new(r);
        let mut buf = Vec::new();
        while br.read_until(b'\n', &mut buf).map(|n| n > 0).unwrap_or(false) {
            // git redraws its progress with \r: the last state is enough
            log(&s, String::from_utf8_lossy(&buf).trim_end().rsplit('\r').next().unwrap_or(""));
            buf.clear();
        }
    })
}

/// Runs a command, its output going to the update log.
pub fn run_logged(s: &S, mut cmd: Command) -> Result<(), String> {
    cancelled(s)?;
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let paused = {
        let mut u = s.upd.lock().unwrap();
        u.pid = child.id();
        u.paused
    };
    let readers = [child.stdout.take().map(|o| log_lines(s.clone(), o)), child.stderr.take().map(|e| log_lines(s.clone(), e))];
    if cancelled(s).is_err() {
        let _ = kill_tree(child.id()); // cancelled between the check above and the spawn
    } else if paused {
        suspend_tree(child.id(), true); // paused between two commands
    }
    let st = child.wait().map_err(|e| e.to_string())?;
    s.upd.lock().unwrap().pid = 0;
    for r in readers.into_iter().flatten() {
        let _ = r.join();
    }
    cancelled(s)?;
    if st.success() {
        return Ok(());
    }
    Err(reason(&s.upd.lock().unwrap().lines).unwrap_or_else(|| format!("comando terminato con codice {}", st.code().unwrap_or(-1))))
}

/// Tries `cmd` up to 3 times: for downloads, which a short network fault or a long pause can break.
fn run_retried(s: &S, cmd: impl Fn() -> Command) -> Result<(), String> {
    for wait in [3, 10] {
        let Err(e) = run_logged(s, cmd()) else { return Ok(()) };
        cancelled(s)?;
        log(s, &format!("non riuscito ({e}): riprovo tra {wait} secondi"));
        for _ in 0..wait * 4 {
            cancelled(s)?;
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    run_logged(s, cmd())
}

fn git(dir: &Path, args: &[&str]) -> Command {
    let mut c = hidden("git");
    c.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0");
    c
}

fn git_out(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let o = git(dir, args).output().map_err(|e| format!("git: {e}"))?;
    if o.status.success() { Ok(o.stdout) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

/// Downloads `tag` into its folder and carries over the local changes of the tuned clone when they still fit.
fn prepare(s: &S, tag: &str, dir: &Path) -> Result<Value, String> {
    let (stock, d) = (Path::new(STOCK), dir.to_string_lossy().to_string());
    if dir.exists() {
        // left by an interrupted download: nothing in it was ever usable
        log(s, "riparto da zero: download precedente incompleto");
        std::fs::remove_dir_all(dir).map_err(|e| format!("{d}: {e}"))?;
    }
    // the history comes from the local clone (read only), so only the new commits are downloaded
    step(s, "preparo la cartella");
    let mut c = hidden("git");
    c.args(["clone", "--no-checkout", "--no-tags", STOCK, &d]);
    run_logged(s, c)?;
    run_logged(s, git(dir, &["remote", "set-url", "origin", REPO_URL]))?;
    step(s, &format!("scarico {tag} da GitHub"));
    let r = format!("refs/tags/{tag}");
    let refspec = format!("{r}:{r}");
    run_retried(s, || git(dir, &["fetch", "--no-tags", "origin", &refspec]))?;
    run_logged(s, git(dir, &["checkout", "--detach", &r]))?;

    let diff = git_out(stock, &["diff", "--binary", "HEAD"])?;
    let mut patch = "nessuna";
    if !diff.is_empty() {
        step(s, "applico le modifiche locali");
        let f = dir.join(".git").join("strata-desk-local.patch");
        std::fs::write(&f, &diff).map_err(|e| e.to_string())?;
        patch = "applicate";
        if let Err(e) = run_logged(s, git(dir, &["apply", "--3way", &f.to_string_lossy()])) {
            cancelled(s)?;
            log(s, &format!("modifiche locali non applicabili ({e}): continuo con i sorgenti ufficiali"));
            run_logged(s, git(dir, &["reset", "--hard", &r]))?;
            patch = "non applicabili a questa versione";
        }
    }
    let req = |p: &Path| std::fs::read_to_string(p.join(r"terminal\requirements.txt")).unwrap_or_default().replace('\r', "");
    // ponytail: the Python environment of the tuned clone is shared; give each version its own when requirements really change
    let info = json!({"prepared": true, "patch": patch, "deps_changed": req(stock) != req(dir)});
    write_info(tag, &info)?;
    Ok(info)
}

fn free_space(dir: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks.iter().filter(|d| dir.starts_with(d.mount_point())).max_by_key(|d| d.mount_point().as_os_str().len()).map(|d| d.available_space())
}

/// Installs a version, or goes on from where an earlier try stopped. On a version already built without the Compact
/// engine it builds that one only: the rest is up to date.
fn build(s: &S, tag: &str) -> Result<(), String> {
    let dir = VERSIONS.join(tag);
    for d in [VERSIONS.as_path(), Path::new(r"C:\AI\tmp")] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    if let Some(f) = free_space(&VERSIONS).filter(|f| *f < NEEDED) {
        return Err(format!("spazio insufficiente: servono {} GB liberi, ce ne sono {:.1}", NEEDED >> 30, f as f64 / (1u64 << 30) as f64));
    }
    let mut info = read_info(tag);
    if info["prepared"] != true {
        info = prepare(s, tag, &dir)?;
    }
    let t = Instant::now();
    let bat = VERSIONS.join("build-engine.bat");
    std::fs::write(&bat, BUILD_BAT).map_err(|e| e.to_string())?;
    let run = |jobs: &str| {
        step(s, "compilo");
        let mut c = hidden("cmd");
        c.args(["/d", "/c"]).arg(&bat).arg(&dir).arg(jobs);
        run_logged(s, c)
    };
    if let Err(e) = run("6") {
        cancelled(s)?;
        // six compilers at once can run out of memory next to a loaded model; what is compiled already stays
        log(s, &format!("compilazione non riuscita ({e}): riprovo con meno processi insieme"));
        run("2")?;
    }
    if !dir.join(r"build-sm89\strata.exe").exists() {
        return Err("la build non ha prodotto strata.exe".into());
    }
    log(s, &format!("compilato in {} min", t.elapsed().as_secs() / 60));
    info["built"] = json!(true);
    let compact = dir.join(r"build-q4lite-sm89\strata-q4-lite.exe").exists();
    info["q4lite"] = json!(compact);
    info["q4lite_error"] = if compact { Value::Null } else { json!(reason(&s.upd.lock().unwrap().lines)) };
    write_info(tag, &info)
}

// ---------------------------------------------------------------- A/B benchmark

const PROMPTS: [&str; 3] = [
    "Write a complete Python module implementing an LRU cache with TTL, thread safety and unit tests. Code only.",
    "Scrivi una spiegazione dettagliata di come funziona la memoria virtuale in un sistema operativo moderno.",
    "Write a TypeScript library for parsing and formatting CSV files with quoted fields, with examples. Code only.",
];

fn median(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

/// One figure for an engine: the median of each prompt, then their geometric mean. Prompts run at very different
/// speeds, so a median over all of them together would hang on a single sample.
fn score(v: &[Vec<f64>; 3]) -> f64 {
    v.iter().map(|x| median(x)).product::<f64>().cbrt()
}

/// (decode tok/s, prompt tok/s) of one request, as the server reports them.
fn ask(s: &S, port: u16, prompt: &str, max: u32) -> Result<(f64, f64), String> {
    let body = json!({"model": "bench", "messages": [{"role": "user", "content": prompt}], "temperature": 0, "max_tokens": max, "stream": false,
        "chat_template_kwargs": {"enable_thinking": false}});
    let req = s.http.post(format!("http://127.0.0.1:{port}/v1/chat/completions")).header(header::CONTENT_TYPE, "application/json").body(body.to_string()).timeout(Duration::from_secs(300));
    let (ok, txt) = tauri::async_runtime::block_on(async move {
        let r = req.send().await.map_err(|e| e.to_string())?;
        Ok::<_, String>((r.status().is_success(), r.text().await.map_err(|e| e.to_string())?))
    })?;
    if !ok {
        return Err(txt);
    }
    let v: Value = serde_json::from_str(&txt).map_err(|e| e.to_string())?;
    let dec = v["timings"]["predicted_per_second"].as_f64().filter(|x| *x > 0.0).ok_or("il server non riporta i tok/s")?;
    Ok((dec, v["timings"]["prompt_per_second"].as_f64().unwrap_or(0.0)))
}

/// One load of the profile on one engine: a warm-up, the decode prompts, one long prompt.
fn bench_load(s: &S, p: &Profile, size: u64, tag: &str, dec: &mut [Vec<f64>; 3], pre: &mut Vec<f64>) -> Result<(), String> {
    let name = if tag.is_empty() { "originale" } else { tag };
    cancelled(s)?;
    log(s, &format!("A/B: carico {} con Strata {name}", p.id));
    let run = prepare_run(&s.base, p, size, engine_dir(tag).as_deref())?;
    stop_model_inner(s); // status is "off" from here, so a "ready" below is the new load
    let port = run.port;
    let s2 = s.clone();
    std::thread::spawn(move || load_model_blocking(s2, run, size));
    let t = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(500));
        cancelled(s)?;
        let (st, err) = {
            let m = s.model.lock().unwrap();
            (m.status, m.error.clone())
        };
        match st {
            "ready" => break,
            "error" => return Err(format!("{name}: {err}")),
            _ if t.elapsed() > Duration::from_secs(900) => return Err(format!("{name}: caricamento troppo lento")),
            _ => {}
        }
    }
    ask(s, port, "Conta da 1 a 100.", 200)?;
    for _ in 0..3 {
        for (q, out) in PROMPTS.iter().zip(dec.iter_mut()) {
            cancelled(s)?;
            let d = ask(s, port, q, 500)?.0;
            log(s, &format!("A/B: {name}: {d:.1} tok/s"));
            out.push(d);
        }
    }
    cancelled(s)?;
    let long: String = (0..400).map(|i| format!("Riga {i}: il valore misurato dal sensore {} è {}.\n", i * 7 % 31, i * 37 % 101)).collect();
    let r = ask(s, port, &format!("{long}\nQual è il valore della riga 250?"), 30)?.1;
    log(s, &format!("A/B: {name}: lettura di un prompt lungo {r:.0} tok/s"));
    pre.push(r);
    Ok(())
}

/// The profile and context loaded and ready now, for reload() after a job that needs the card.
pub fn loaded(s: &App) -> Option<(String, u64)> {
    let m = s.model.lock().unwrap();
    m.profile.clone().filter(|_| m.status == "ready").map(|p| (p.id, m.ctx))
}

/// Loads again what loaded() returned. Prepared again: the job may have rewritten the derived config of this profile.
pub fn reload(s: &S, was: Option<(String, u64)>) {
    let Some((id, ctx)) = was else { return };
    let engine = s.settings.lock().unwrap().engine.clone();
    if let Some(Ok(run)) = load_profiles(&s.base).into_iter().find(|x| x.id == id).map(|x| prepare_run(&s.base, &x, ctx, engine_dir(&engine).as_deref())) {
        log(s, &format!("ricarico {id}"));
        let s = s.clone();
        std::thread::spawn(move || load_model_blocking(s, run, ctx));
    }
}

fn bench(s: &S, p: &Profile, size: u64, tag: &str) -> Result<(), String> {
    let was = loaded(s);
    let (mut da, mut pa, mut db, mut pb) = (<[Vec<f64>; 3]>::default(), vec![], <[Vec<f64>; 3]>::default(), vec![]);
    // A B B A: a drift of the PC during the test weighs the same on both
    let r = (|| {
        bench_load(s, p, size, "", &mut da, &mut pa)?;
        bench_load(s, p, size, tag, &mut db, &mut pb)?;
        bench_load(s, p, size, tag, &mut db, &mut pb)?;
        bench_load(s, p, size, "", &mut da, &mut pa)
    })();
    stop_model_inner(s);
    reload(s, was);
    r?;
    let (a, b) = (score(&da), score(&db));
    log(s, &format!("A/B: originale {a:.1} tok/s, {tag} {b:.1} tok/s ({:+.1}%)", (b / a - 1.0) * 100.0));
    let mut info = read_info(tag);
    info["bench"] = json!({
        "profile": p.id, "ctx": size, "at": chrono::Local::now().format("%d/%m/%Y %H:%M").to_string(),
        "a": a, "b": b, "a_all": da, "b_all": db, "a_prompt": median(&pa), "b_prompt": median(&pb),
    });
    write_info(tag, &info)
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub async fn update_overview(s: tauri::State<'_, S>) -> Result<Value, String> {
    let active = s.settings.lock().unwrap().engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut tags: Vec<String> = std::fs::read_dir(VERSIONS.as_path()).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|t| valid_tag(t)).collect();
        tags.sort_by_key(|t| std::cmp::Reverse(version_key(t)));
        let installed: Vec<Value> = tags
            .iter()
            .map(|t| {
                let mut i = read_info(t);
                i["tag"] = json!(t);
                i["ready"] = json!(engine_dir(t).is_some());
                i
            })
            .collect();
        let stock = git_out(Path::new(STOCK), &["describe", "--tags", "--always"]).map(|o| String::from_utf8_lossy(&o).trim().to_string()).unwrap_or_default();
        // a version whose folder is gone is not active any more: the load falls back to the original build
        let active = if engine_dir(&active).is_some() { active } else { String::new() };
        json!({"stock": stock, "active": active, "installed": installed})
    })
    .await
    .map_err(|e| e.to_string())
}

/// Releases newer than the original build, newest first. curl.exe ships with Windows; the app's HTTP client has no TLS.
#[tauri::command]
pub async fn update_check() -> Result<Vec<Value>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let o = hidden("curl.exe").args(["-fsSL", "--max-time", "20", "--retry", "2", "-A", "strata-desk", RELEASES_API]).output().map_err(|e| e.to_string())?;
        if !o.status.success() {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            // GitHub answers 60 anonymous requests an hour
            return Err(if e.contains("403") || e.contains("429") { "GitHub ha raggiunto il limite di richieste per questa ora: riprova più tardi".into() } else { format!("GitHub non raggiungibile: {e}") });
        }
        let all: Vec<Value> = serde_json::from_slice(&o.stdout).map_err(|e| e.to_string())?;
        let base = String::from_utf8_lossy(&git_out(Path::new(STOCK), &["describe", "--tags", "--abbrev=0"])?).trim().to_string();
        Ok(newer(&all, &base))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn newer(all: &[Value], base: &str) -> Vec<Value> {
    let base = version_key(base);
    let mut v: Vec<(Vec<u32>, Value)> = all
        .iter()
        .filter(|r| r["draft"] != true && r["prerelease"] != true)
        .filter_map(|r| {
            let t = r["tag_name"].as_str().filter(|t| valid_tag(t))?;
            let k = version_key(t);
            (k > base).then(|| (k, json!({"tag": t, "date": r["published_at"].as_str().and_then(|d| d.get(..10)), "notes": r["body"]})))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|x| x.1).collect()
}

#[tauri::command]
pub fn update_build(s: tauri::State<'_, S>, tag: String) -> Result<(), String> {
    if !valid_tag(&tag) {
        return Err("versione non valida".into());
    }
    let ready = engine_dir(&tag).is_some();
    if ready && read_info(&tag)["q4lite"] == true {
        return Err("versione già installata".into());
    }
    let what = if ready { format!("aggiungo il motore Compact a Strata {tag}") } else { format!("installo Strata {tag}") };
    start(&s, what, Kind::Work, &tag.clone(), move |s| build(s, &tag))
}

/// Deletes an installed or interrupted version. Never the active one, nor the one the loaded model runs on.
#[tauri::command]
pub fn update_remove(s: tauri::State<'_, S>, tag: String) -> Result<(), String> {
    if !valid_tag(&tag) {
        return Err("versione non valida".into());
    }
    let dir = VERSIONS.join(&tag);
    if s.settings.lock().unwrap().engine == tag && engine_dir(&tag).is_some() {
        return Err("è la versione attiva: attivane prima un'altra".into());
    }
    {
        let m = s.model.lock().unwrap();
        if matches!(m.status, "loading" | "ready") && m.profile.as_ref().is_some_and(|p| Path::new(&p.cwd).starts_with(&dir)) {
            return Err("il modello caricato usa questa versione: fermalo prima".into());
        }
    }
    start(&s, format!("elimino Strata {tag}"), Kind::Fixed, "", move |_| {
        // not usable from here on, whatever happens to the rest
        let _ = std::fs::remove_file(dir.join(INFO));
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))
    })
}

#[tauri::command]
pub fn update_bench(s: tauri::State<'_, S>, tag: String, id: String) -> Result<(), String> {
    let dir = engine_dir(&tag).ok_or("versione non compilata")?;
    let p = load_profiles(&s.base).into_iter().find(|p| p.id == id).ok_or("profilo sconosciuto")?;
    let mut cfg = read_config(&p).ok_or("config non leggibile")?;
    let c = resolve_context(&p, Some(&cfg));
    if !retarget(&mut cfg, &mut p.clone(), &dir) {
        return Err("questa versione non ha il motore usato dal profilo".into());
    }
    let size = s.settings.lock().unwrap().contexts.get(&id).copied().filter(|x| c.choices.contains(x)).unwrap_or(c.default);
    start(&s, format!("confronto originale e {tag}"), Kind::Bench, "", move |s| bench(s, &p, size, &tag))
}

#[tauri::command]
pub async fn update_cancel(s: tauri::State<'_, S>) -> Result<(), String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || cancel(&s)).await.map_err(|e| e.to_string())
}

/// Also called when the app closes: a build must not go on without its window.
pub fn cancel(s: &App) {
    let pid = {
        let mut u = s.upd.lock().unwrap();
        if u.busy.is_empty() || u.kind == Kind::Fixed {
            return;
        }
        u.cancel = true;
        u.pid
    };
    if pid != 0 {
        if let Err(e) = kill_tree(pid) {
            log(s, &format!("errore: {e}"));
        }
    }
}

/// Freezes the running command and everything it started, or lets it go on: no work is lost.
#[tauri::command]
pub async fn update_pause(s: tauri::State<'_, S>, on: bool) -> Result<(), String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || pause(&s, on)).await.map_err(|e| e.to_string())?
}

fn pause(s: &App, on: bool) -> Result<(), String> {
    let pid = {
        let mut u = s.upd.lock().unwrap();
        if u.busy.is_empty() || u.kind != Kind::Work {
            return Err("nessuna operazione da mettere in pausa".into());
        }
        if u.paused == on {
            return Ok(());
        }
        u.paused = on;
        u.pid
    };
    if pid != 0 {
        suspend_tree(pid, on);
    }
    log(s, if on { "in pausa" } else { "ripreso" });
    Ok(())
}

/// The user has read how the last job ended.
#[tauri::command]
pub fn update_dismiss(s: tauri::State<'_, S>) {
    let mut u = s.upd.lock().unwrap();
    if u.busy.is_empty() {
        *u = Upd { seq: u.seq + 1, lines: std::mem::take(&mut u.lines), ..Default::default() };
    }
}

/// "" = the original build. Takes effect at the next load.
#[tauri::command]
pub fn update_activate(s: tauri::State<'_, S>, tag: String) -> Result<(), String> {
    if !tag.is_empty() && engine_dir(&tag).is_none() {
        return Err("versione non compilata".into());
    }
    {
        let mut st = s.settings.lock().unwrap();
        st.engine = tag.clone();
        save_settings_file(&s.base, &st);
    }
    log(&s, &format!("motore attivo: {}", if tag.is_empty() { "originale" } else { &tag }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_order() {
        for t in ["v0.2.33", "v1.0"] {
            assert!(valid_tag(t));
        }
        for t in ["", "0.2.33", "v0.2.33-rc1", r"v1.0\..\x", "v1.0 --upload-pack=x", "..", "v1.0\n"] {
            assert!(!valid_tag(t), "{t:?}");
        }
        assert!(version_key("v0.2.100") > version_key("v0.2.33"));
        let r = |t: &str| json!({"tag_name": t, "published_at": "2026-12-16T14:00:51Z", "body": "x"});
        let n = newer(&[r("v0.2.31"), r("v0.2.100"), r("v0.2.30"), r("nightly")], "v0.2.30");
        assert_eq!(n.iter().map(|x| x["tag"].as_str().unwrap()).collect::<Vec<_>>(), ["v0.2.100", "v0.2.31"]);
    }

    #[test]
    fn build_output_is_understood() {
        let p = ninja_progress("[12/48] Building CXX object x.obj").unwrap();
        assert_eq!((p["pct"].as_f64(), p["text"].as_str()), (Some(25.0), Some("compilazione, file 12 di 48")));
        assert!(ninja_progress("[desk] x").is_none() && ninja_progress("[1/0] x").is_none());
        let l = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<VecDeque<_>>();
        assert_eq!(reason(&l(&["fatal: old", "> compilo", "[1/2] terror.cpp", "a.hpp(9): error C2131: x", "error C3863: y", "ninja: build stopped"])).as_deref(), Some("a.hpp(9): error C2131: x"));
        assert_eq!(reason(&l(&["> compilo", "ok"])), None);
    }

    fn work(s: &S, cmd: &str) {
        let args = ["-NoProfile".to_string(), "-Command".into(), cmd.into()];
        start(s, "prova".into(), Kind::Work, "v9.9.9", move |s| {
            let mut c = hidden("powershell");
            c.args(&args);
            run_logged(s, c)
        })
        .unwrap();
    }

    /// Pause holds a job for as long as asked, stop ends it paused or not, and the state tells the page what to offer.
    #[test]
    fn job_pause_resume_stop() {
        let base = std::env::temp_dir().join(format!("strata-desk-job-{}", std::process::id()));
        let s = new_state(base.clone(), Settings::default());
        let until = |what: &str, f: &dyn Fn(&Value) -> bool| {
            let t = Instant::now();
            while !f(&status(&s)) {
                assert!(t.elapsed() < Duration::from_secs(20), "{what}: {}", status(&s));
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let n = |v: &Value| v["lines"].as_array().unwrap().iter().filter(|l| l.as_str().unwrap().starts_with("riga")).count();
        assert!(pause(&s, true).is_err(), "nothing to pause");
        work(&s, "for($i=0;$i -lt 40;$i++){ \"riga $i\"; Start-Sleep -Milliseconds 50 }");
        until("output", &|v| n(v) > 2);
        pause(&s, true).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let a = n(&status(&s));
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!((n(&status(&s)), status(&s)["paused"].as_bool()), (a, Some(true)));
        pause(&s, false).unwrap();
        until("end", &|v| v["busy"] == "");
        assert_eq!((n(&status(&s)), status(&s)["error"].as_str(), status(&s)["last"].as_str()), (40, Some(""), Some("prova")));

        work(&s, "while($true){ 'riga'; Start-Sleep -Milliseconds 50 }");
        until("output", &|v| n(v) > 2);
        pause(&s, true).unwrap();
        cancel(&s);
        until("stop", &|v| v["busy"] == "");
        let v = status(&s);
        assert_eq!((v["cancelled"].as_bool(), v["paused"].as_bool(), v["tag"].as_str()), (Some(true), Some(false), Some("v9.9.9")));

        work(&s, "'x.cpp(3): error C1: rotto'; exit 3");
        until("failure", &|v| v["busy"] == "");
        assert_eq!((status(&s)["error"].as_str(), status(&s)["cancelled"].as_bool()), (Some("x.cpp(3): error C1: rotto"), Some(false)));
        assert!(std::fs::read_to_string(log_path(&s)).unwrap().contains("rotto"), "log kept on disk");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn median_odd_even() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        // one outlier in one prompt does not move the score
        let s = score(&[vec![100.0, 100.0, 10.0], vec![200.0; 3], vec![400.0; 3]]);
        assert!((s - 200.0).abs() < 1e-6);
    }

    /// Only engine and working folder move; with no build for the profile nothing changes.
    #[test]
    fn retarget_moves_only_the_engine() {
        let d = std::env::temp_dir().join(format!("strata-desk-upd-{}", std::process::id()));
        std::fs::create_dir_all(d.join("build-sm89")).unwrap();
        std::fs::create_dir_all(d.join("terminal")).unwrap();
        std::fs::write(d.join(r"build-sm89\strata.exe"), b"").unwrap();
        for p in load_profiles(Path::new(DEFAULT_BASE)) {
            let orig = read_config(&p).unwrap();
            let (mut cfg, mut run) = (orig.clone(), p.clone());
            let done = retarget(&mut cfg, &mut run, &d);
            // a model that needs a newer engine names it directly and is never moved
            let exe = orig["exe"].as_str().unwrap();
            assert_eq!(done, exe.starts_with(STOCK) && !exe.contains("q4lite"), "{}", p.id);
            if done {
                assert!(Path::new(cfg["exe"].as_str().unwrap()).starts_with(&d));
                assert!(Path::new(&run.cwd).starts_with(&d));
                assert_eq!((&cfg["args"], &cfg["log"], &run.exe, &run.log), (&orig["args"], &orig["log"], &p.exe, &p.log));
            } else {
                assert_eq!(cfg, orig);
                assert_eq!(run.cwd, p.cwd);
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The real thing: download, build, A/B. Needs the network, the GPU and a free port 8080.
    /// cargo test --release real_update -- --ignored --nocapture   (STRATA_TEST_TAG, STRATA_TEST_PROFILE)
    #[test]
    #[ignore]
    fn real_update() {
        let tag = std::env::var("STRATA_TEST_TAG").unwrap();
        let base = std::env::temp_dir().join("strata-desk-real");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::copy(Path::new(DEFAULT_BASE).join("profiles.json"), base.join("profiles.json")).unwrap();
        let s = new_state(base, Settings::default());
        if engine_dir(&tag).is_none() {
            let r = build(&s, &tag);
            for l in &s.upd.lock().unwrap().lines {
                println!("{l}");
            }
            r.unwrap();
        }
        if let Ok(id) = std::env::var("STRATA_TEST_PROFILE") {
            let p = load_profiles(&s.base).into_iter().find(|p| p.id == id).unwrap();
            let size = resolve_context(&p, read_config(&p).as_ref()).default;
            let r = bench(&s, &p, size, &tag);
            for l in s.upd.lock().unwrap().lines.iter().filter(|l| l.starts_with("A/B")) {
                println!("{l}");
            }
            if r.is_err() {
                for (_, l) in s.logs.lock().unwrap().lines.iter().rev().take(60).rev() {
                    println!("{l}");
                }
            }
            r.unwrap();
        }
    }
}
