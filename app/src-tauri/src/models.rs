//! Model catalogue: what is installed, what can be downloaded, removal. The work is done by models.py, run with
//! the Python of the tuned engine; downloads and removals use the single job slot of update.rs.

use super::*;

const PY: &str = r"C:\AI\strata-tuned\terminal\.venv\Scripts\python.exe";
const HELPER: &str = include_str!("models.py");

fn helper(base: &Path, args: &[&str]) -> Result<Command, String> {
    let dir = base.join("runtime");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = dir.join("models.py");
    // written only when it changed: a download may be running from it
    if std::fs::read(&f).ok().as_deref() != Some(HELPER.as_bytes()) {
        std::fs::write(&f, HELPER).map_err(|e| format!("{}: {e}", f.display()))?;
    }
    let mut c = hidden(PY);
    c.arg("-B").arg(&f).arg(base).args(args).env("PYTHONUTF8", "1").env("PYTHONUNBUFFERED", "1");
    Ok(c)
}

/// Runs a read-only helper command and returns its JSON.
async fn query(s: &S, args: Vec<String>) -> Result<Value, String> {
    let base = s.base.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = helper(&base, &args)?.output().map_err(|e| e.to_string())?;
        if !o.status.success() {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            return Err(e.lines().last().unwrap_or("controllo non riuscito").to_string());
        }
        serde_json::from_slice(&o.stdout).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn models_overview(s: tauri::State<'_, S>) -> Result<Value, String> {
    query(s.inner(), vec!["overview".into()]).await
}

#[tauri::command]
pub async fn models_catalog(s: tauri::State<'_, S>) -> Result<Value, String> {
    query(s.inner(), vec!["catalog".into()]).await
}

#[tauri::command]
pub async fn models_search(s: tauri::State<'_, S>, text: String) -> Result<Value, String> {
    query(s.inner(), vec!["search".into(), text]).await
}

#[tauri::command]
pub async fn models_inspect(s: tauri::State<'_, S>, repo: String) -> Result<Value, String> {
    query(s.inner(), vec!["inspect".into(), repo]).await
}

/// What a removal would delete, for the confirmation.
#[tauri::command]
pub async fn models_plan(s: tauri::State<'_, S>, id: String) -> Result<Value, String> {
    in_use(&s.model.lock().unwrap(), &id)?;
    query(s.inner(), vec!["plan".into(), id]).await
}

/// The helper looks the model up again at its source: `spec` only says which one.
#[tauri::command]
pub fn models_install(s: tauri::State<'_, S>, spec: Value, name: String) -> Result<(), String> {
    let name: String = name.chars().take(90).collect();
    update::start(&s, format!("scarico {name}"), update::Kind::Work, "", move |s| {
        let c = helper(&s.base, &["install", &spec.to_string()])?;
        update::run_logged(s, c)
    })
}

fn in_use(m: &Model, id: &str) -> Result<(), String> {
    if matches!(m.status, "loading" | "ready") && m.profile.as_ref().map(|p| p.id == id).unwrap_or(false) {
        return Err("questo modello è in uso: fermalo prima di eliminarlo".into());
    }
    Ok(())
}

#[tauri::command]
pub fn models_delete(s: tauri::State<'_, S>, id: String) -> Result<(), String> {
    in_use(&s.model.lock().unwrap(), &id)?;
    update::start(&s, format!("elimino {id}"), update::Kind::Fixed, "", move |s| {
        // held until the files are gone: no load of this profile can start in between
        let m = s.model.lock().unwrap();
        in_use(&m, &id)?;
        // not through run_logged: stopping it half way would leave the model unusable but still on disk
        let o = helper(&s.base, &["delete", &id])?.output().map_err(|e| e.to_string())?;
        String::from_utf8_lossy(&o.stdout).lines().for_each(|l| update::log(s, l));
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_self_test() {
        let base = std::env::temp_dir().join(format!("strata-desk-models-{}", std::process::id()));
        helper(&base, &[]).unwrap(); // writes the script
        let o = hidden(PY).arg("-B").arg(base.join(r"runtime\models.py")).arg("--self-test").output().unwrap();
        let _ = std::fs::remove_dir_all(&base);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn active_profile_is_protected() {
        let s = new_state(std::env::temp_dir(), Settings::default());
        let p = load_profiles(Path::new(DEFAULT_BASE)).remove(0);
        let id = p.id.clone();
        let mut m = s.model.lock().unwrap();
        m.profile = Some(p);
        for (st, free) in [("off", true), ("loading", false), ("ready", false), ("error", true)] {
            m.status = st;
            assert_eq!(in_use(&m, &id).is_ok(), free, "{st}");
            assert!(in_use(&m, "another").is_ok());
        }
    }
}
