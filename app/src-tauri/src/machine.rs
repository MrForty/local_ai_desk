//! "Questo PC": what this computer can run, the first installation on a PC without Strata, and the speed tuning of a
//! profile. Detection, model choice and installation are Strata's own (machine.py runs with the Python of a Strata
//! terminal); the tuning is `strata tune auto`. Jobs use the single slot of update.rs.

use super::*;

const HELPER: &str = include_str!("machine.py");
const INSTALLER: &str = include_str!("install.ps1");
/// The release this app was written against: the installer takes its terminal from here, not from "latest".
const FEED: &str = "https://github.com/Niko1221/Strata/releases/download/v0.2.33";

/// The tuned clone of this PC (STRATA_DESK_STOCK overrides it, for tests of a PC without it).
pub fn stock() -> Option<PathBuf> {
    let d = std::env::var("STRATA_DESK_STOCK").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(r"C:\AI\strata-tuned"));
    d.join(r"terminal\.venv\Scripts\python.exe").exists().then_some(d)
}

/// (python, terminal folder) of the Strata that does the work: the tuned clone, else the official install.
fn terminal() -> Option<(PathBuf, PathBuf)> {
    if let Some(d) = stock() {
        return Some((d.join(r"terminal\.venv\Scripts\python.exe"), d.join("terminal")));
    }
    let cur = PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join(r"Strata\terminal\current");
    // a drive without junctions gets a launcher folder that names the real one
    let t = std::fs::read_to_string(cur.join("current.txt")).map(|x| PathBuf::from(x.trim())).unwrap_or(cur);
    let py = t.join(r"python\python.exe");
    (py.exists() && t.join("strata.py").exists()).then_some((py, t))
}

fn write_runtime(base: &Path, name: &str, text: &str) -> Result<PathBuf, String> {
    let dir = base.join("runtime");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = dir.join(name);
    if std::fs::read(&f).ok().as_deref() != Some(text.as_bytes()) {
        std::fs::write(&f, text).map_err(|e| format!("{}: {e}", f.display()))?;
    }
    Ok(f)
}

fn helper(base: &Path, args: &[&str]) -> Result<Command, String> {
    let (py, term) = terminal().ok_or("Strata non è installato su questo PC")?;
    let f = write_runtime(base, "machine.py", HELPER)?;
    let mut c = hidden(&py.to_string_lossy());
    c.arg("-B").arg(&f).arg(&term).args(args).current_dir(&term).env("PYTHONUTF8", "1").env("PYTHONUNBUFFERED", "1").env("PYTHONNOUSERSITE", "1");
    for k in ["PYTHONHOME", "PYTHONPATH", "VIRTUAL_ENV"] {
        c.env_remove(k);
    }
    Ok(c)
}

/// Where the tunings of this app live: apart from the presets of the Strata terminal, so a start from a .bat is never changed.
pub fn preset_dir(base: &Path) -> PathBuf {
    base.join("tuning")
}

fn record_path(base: &Path, id: &str, ctx: u64) -> PathBuf {
    preset_dir(base).join(format!("desk-{id}-{ctx}.json"))
}

/// The engines tune auto knows: not the Compact build of strata-q4-lite (its context flag is --max-ctx).
fn tunable(p: &Profile, cfg: Option<&Value>) -> bool {
    resolve_context(p, cfg).arg == "--max-context"
}

fn chosen_ctx(s: &App, p: &Profile) -> u64 {
    let c = resolve_context(p, read_config(p).as_ref());
    s.settings.lock().unwrap().contexts.get(&p.id).copied().filter(|x| c.choices.contains(x)).unwrap_or(c.default)
}

#[tauri::command]
pub async fn machine_overview(s: tauri::State<'_, S>) -> Result<Value, String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (detect, error) = match helper(&s.base, &["detect"]).and_then(|mut c| c.output().map_err(|e| e.to_string())) {
            Ok(o) if o.status.success() => (serde_json::from_slice(&o.stdout).unwrap_or(Value::Null), String::new()),
            Ok(o) => (Value::Null, String::from_utf8_lossy(&o.stderr).trim().lines().last().unwrap_or("rilevamento non riuscito").to_string()),
            Err(e) => (Value::Null, e),
        };
        let tunes: Vec<Value> = load_profiles(&s.base)
            .into_iter()
            .filter(|p| tunable(p, read_config(p).as_ref()))
            .map(|p| {
                let ctx = chosen_ctx(&s, &p);
                let rec = std::fs::read_to_string(record_path(&s.base, &p.id, ctx)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
                json!({"id": p.id, "name": p.name, "ctx": ctx, "record": rec})
            })
            .collect();
        json!({"stock": stock().is_some(), "strata": terminal().is_some(), "detect": detect, "error": error, "tunes": tunes})
    })
    .await
    .map_err(|e| e.to_string())
}

/// Installs the official Strata terminal (about 64 MB, no administrator rights, PATH unchanged).
#[tauri::command]
pub fn machine_setup(s: tauri::State<'_, S>) -> Result<(), String> {
    if terminal().is_some() {
        return Err("Strata è già installato".into());
    }
    update::start(&s, "installo Strata".into(), update::Kind::Work, "", |s| {
        let f = write_runtime(&s.base, "install.ps1", INSTALLER)?;
        let mut c = hidden("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&f).env("STRATA_FEED", FEED).env("STRATA_NO_PATH", "1");
        update::run_logged(s, c)?;
        terminal().map(|_| ()).ok_or_else(|| "installazione non trovata dopo l'installer".into())
    })
}

/// Engine and model for this PC, through Strata's own launcher, then a profile for them.
#[tauri::command]
pub fn machine_install(s: tauri::State<'_, S>, model: String) -> Result<(), String> {
    if !model.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c)) || model.len() > 64 {
        return Err("nome del modello non valido".into());
    }
    update::start(&s, format!("preparo {model} per questo PC"), update::Kind::Work, "", move |s| {
        let base = s.base.to_string_lossy().to_string();
        update::run_logged(s, helper(&s.base, &["install", &base, &model])?)
    })
}

/// The status file of a tune as {"runs", "planned", "left", "message"}, for the progress line.
fn tune_progress(st: &Value) -> Value {
    json!({"runs": st["runs_done"], "planned": st["runs_planned"], "left": st["minutes_left"], "message": st["message"]})
}

/// What is kept of a finished tune: enough to show it and to switch it off and on again.
fn tune_record(st: &Value, ctx: u64) -> Option<Value> {
    let r = &st["result"];
    let outcome = r["outcome"].as_str()?;
    let preset = r["preset"]["id"].as_str().map(String::from);
    Some(json!({
        "at": chrono::Local::now().format("%d/%m/%Y %H:%M").to_string(), "ctx": ctx, "outcome": outcome, "gain_pct": r["gain_pct"],
        "before": r["base"]["decode_tok_s"], "after": r["chosen"]["decode_tok_s"], "message": r["message"], "preset": preset,
        "active": outcome == "improved",
    }))
}

/// Runs `strata <args>` of the profile's own terminal, with this app's tuning folder.
fn strata_cmd(base: &Path, run: &Profile, args: &[&str]) -> Command {
    let mut c = hidden(&run.exe);
    c.arg("strata.py").args(args).current_dir(&run.cwd).envs(&run.env).env("STRATA_PRESET_DIR", preset_dir(base)).env("PYTHONUTF8", "1").env("PYTHONUNBUFFERED", "1");
    c
}

/// The derived config the next load of this profile will use: the tuning belongs to it (model, context, engine).
fn derived(s: &App, p: &Profile, ctx: u64) -> Result<(Profile, String), String> {
    let engine = s.settings.lock().unwrap().engine.clone();
    let run = prepare_run(&s.base, p, ctx, update::engine_dir(&engine).as_deref())?;
    let cfg = config_path(&run).ok_or("il profilo non ha --config")?;
    Ok((run, cfg))
}

/// Measures the profile's settings against Strata's alternatives (about 15 minutes, the model is stopped) and keeps
/// only a measured gain. Applied at every later load by server.py.
#[tauri::command]
pub fn machine_tune(s: tauri::State<'_, S>, id: String) -> Result<(), String> {
    let p = load_profiles(&s.base).into_iter().find(|p| p.id == id).ok_or("profilo sconosciuto")?;
    if !tunable(&p, read_config(&p).as_ref()) {
        return Err("questo motore non ha impostazioni da mettere a punto".into());
    }
    update::start(&s, format!("metto a punto {}", p.name), update::Kind::Bench, "", move |s| {
        let was = update::loaded(s);
        stop_model_inner(s);
        let ctx = chosen_ctx(s, &p);
        let r = (|| {
            let (run, cfg) = derived(s, &p, ctx)?;
            std::fs::create_dir_all(preset_dir(&s.base)).map_err(|e| e.to_string())?;
            let status = s.base.join("runtime").join(format!("tune-{id}.json"));
            let _ = std::fs::remove_file(&status);
            let read = || std::fs::read_to_string(&status).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let watch = {
                let (s, done, status) = (s.clone(), done.clone(), status.clone());
                std::thread::spawn(move || {
                    while !done.load(std::sync::atomic::Ordering::SeqCst) {
                        if let Some(st) = std::fs::read_to_string(&status).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                            update::log(&s, &format!("@p {}", tune_progress(&st)));
                        }
                        std::thread::sleep(Duration::from_secs(2));
                    }
                })
            };
            let name = format!("Local AI Desk {}", p.name);
            let c = strata_cmd(&s.base, &run, &["tune", "auto", &cfg, "--mode", "quick", "--status-file", &status.to_string_lossy(), "--name", &name]);
            let res = update::run_logged(s, c);
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = watch.join();
            let st = read().unwrap_or_default();
            if let Some(rec) = tune_record(&st, ctx) {
                std::fs::write(record_path(&s.base, &id, ctx), serde_json::to_string_pretty(&rec).unwrap()).map_err(|e| e.to_string())?;
                update::log(s, &format!("risultato: {}", rec["message"].as_str().unwrap_or("")));
                if res.is_err() && rec["outcome"] != "improved" && rec["outcome"] != "default_confirmed" {
                    return Err(rec["message"].as_str().unwrap_or("messa a punto non riuscita").to_string());
                }
                return Ok(());
            }
            res
        })();
        update::reload(s, was);
        r
    })
}

/// Switches a profile's tuning off (back to the standard settings) or on again. Takes effect at the next load.
#[tauri::command]
pub async fn machine_tune_switch(s: tauri::State<'_, S>, id: String, on: bool) -> Result<(), String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let p = load_profiles(&s.base).into_iter().find(|p| p.id == id).ok_or("profilo sconosciuto")?;
        let ctx = chosen_ctx(&s, &p);
        let path = record_path(&s.base, &id, ctx);
        let mut rec: Value = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or("nessuna messa a punto salvata")?;
        let (run, cfg) = derived(&s, &p, ctx)?;
        let preset = rec["preset"].as_str().unwrap_or("").to_string();
        let args: Vec<&str> = if on { vec!["presets", "apply", &preset] } else { vec!["presets", "off", &cfg] };
        if on && preset.is_empty() {
            return Err("questa misura non ha salvato impostazioni".into());
        }
        let o = strata_cmd(&s.base, &run, &args).output().map_err(|e| e.to_string())?;
        if !o.status.success() {
            return Err(String::from_utf8_lossy(&o.stderr).trim().lines().last().unwrap_or("comando non riuscito").to_string());
        }
        rec["active"] = json!(on);
        std::fs::write(&path, serde_json::to_string_pretty(&rec).unwrap()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_self_test() {
        let base = std::env::temp_dir().join(format!("strata-desk-machine-{}", std::process::id()));
        let f = write_runtime(&base, "machine.py", HELPER).unwrap();
        let (py, _) = terminal().expect("a Strata terminal on this PC");
        let o = hidden(&py.to_string_lossy()).arg("-B").arg(&f).arg("--self-test").output().unwrap();
        let _ = std::fs::remove_dir_all(&base);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn tune_record_keeps_the_result() {
        let st = json!({"state": "done", "result": {"outcome": "improved", "gain_pct": 4.2, "base": {"decode_tok_s": 80.0}, "chosen": {"decode_tok_s": 83.4},
            "message": "faster", "preset": {"id": "abc", "name": "x"}}});
        let r = tune_record(&st, 131072).unwrap();
        assert_eq!((r["preset"].as_str(), r["active"].as_bool(), r["after"].as_f64()), (Some("abc"), Some(true), Some(83.4)));
        let same = json!({"result": {"outcome": "default_confirmed", "preset": null, "base": {}, "chosen": {}}});
        assert_eq!(tune_record(&same, 1).unwrap()["active"], false);
        assert!(tune_record(&json!({"state": "running"}), 1).is_none());
        assert_eq!(tune_progress(&json!({"runs_done": 2, "runs_planned": 5, "minutes_left": 7}))["planned"], 5);
    }

    #[test]
    fn only_strata_engine_profiles_are_tunable() {
        for p in load_profiles(Path::new(DEFAULT_BASE)) {
            let cfg = read_config(&p);
            let other = ["q4-lite", "nemochonk", "llama-server"].iter().any(|x| cfg.as_ref().and_then(|c| c["exe"].as_str()).unwrap_or("").contains(x));
            assert_eq!(tunable(&p, cfg.as_ref()), !other, "{}", p.id);
        }
    }
}
