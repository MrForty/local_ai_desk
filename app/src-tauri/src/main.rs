#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Local AI Desk: desktop front-end for the local Strata engine (model switcher, live monitor,
//! chat with speed stats, OpenAI-compatible gateway for agents).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::{body::Body, extract::{Request, State}, http::{header, HeaderValue, StatusCode}, response::Response, Router};
use bytes::Bytes;
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{ipc::Channel, Manager};

mod machine;
mod models;
mod update;

const NO_WINDOW: u32 = 0x0800_0000;
const LOG_CAP: usize = 5000;
const DEFAULT_BASE: &str = r"C:\AI\qwen-studio";

// ---------------------------------------------------------------- data

#[derive(Clone, Serialize, Deserialize)]
struct Profile {
    id: String,
    name: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    expected_tps: f64,
    exe: String,
    args: Vec<String>,
    cwd: String,
    #[serde(default)]
    env: HashMap<String, String>,
    port: u16,
    #[serde(default)]
    log: String,
    #[serde(default)]
    context: Option<Context>,
    /// Model names a client may send ("model" field) to get this profile loaded by the gateway.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    aliases: Vec<String>,
}

/// Context sizes a profile offers. The size is an argument of the ENGINE inside the run config that
/// server.py reads (--max-context for strata.exe, --max-ctx for strata-q4-lite.exe), so a load writes a
/// derived copy of that config; the original is never touched.
#[derive(Clone, Serialize, Deserialize, Default)]
struct Context {
    #[serde(default)]
    default: u64,
    #[serde(default)]
    choices: Vec<u64>,
    #[serde(default)]
    arg: String,
    #[serde(default)]
    extra_args: HashMap<String, Vec<String>>,
    #[serde(default)]
    extra_env: HashMap<String, HashMap<String, String>>,
    /// flags (with their value, if any) taken out of the derived config for a size
    #[serde(default)]
    remove_args: HashMap<String, Vec<String>>,
    /// informative tok/s per size, shown as a tooltip
    #[serde(default)]
    expected_tps: HashMap<String, Value>,
}

fn remove_arg(args: &mut Vec<Value>, flag: &str) {
    while let Some(i) = args.iter().position(|a| a.as_str() == Some(flag)) {
        let n = if args.get(i + 1).and_then(|x| x.as_str()).map(|x| !x.starts_with("--")).unwrap_or(false) { 2 } else { 1 };
        args.drain(i..i + n);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    host: String,
    port: u16,
    api_key: String,
    last_profile: String,
    autostart_server: bool,
    /// chosen context size per profile id
    contexts: HashMap<String, u64>,
    /// active engine version (see update.rs), "" = the original build
    engine: String,
}
impl Default for Settings {
    fn default() -> Self {
        Settings { host: "127.0.0.1".into(), port: 1234, api_key: String::new(), last_profile: String::new(), autostart_server: false, contexts: HashMap::new(), engine: String::new() }
    }
}

// ---------------------------------------------------------------- run config / context

const CTX_FLAGS: [&str; 2] = ["--max-context", "--max-ctx"];

/// Path of the run config a profile passes to server.py (--config <path>).
fn config_path(p: &Profile) -> Option<String> {
    p.args.iter().position(|a| a == "--config").and_then(|i| p.args.get(i + 1)).cloned()
}

fn read_config(p: &Profile) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(config_path(p)?).ok()?).ok()
}

fn arg_value(args: &[Value], flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a.as_str() == Some(flag))?;
    args.get(i + 1).and_then(|v| v.as_str()).map(String::from)
}

/// The profile's context block, completed from the run config where it is missing or partial.
fn resolve_context(p: &Profile, cfg: Option<&Value>) -> Context {
    let args: Vec<Value> = cfg.and_then(|c| c["args"].as_array().cloned()).unwrap_or_default();
    let found = CTX_FLAGS.iter().find_map(|f| arg_value(&args, f).map(|v| (f.to_string(), v.parse::<u64>().unwrap_or(0))));
    let exe = cfg.and_then(|c| c["exe"].as_str()).unwrap_or("").to_lowercase();
    let guessed_arg = if exe.contains("q4-lite") { "--max-ctx" } else { "--max-context" };
    let mut c = p.context.clone().unwrap_or_default();
    if c.arg.is_empty() {
        c.arg = found.as_ref().map(|f| f.0.clone()).unwrap_or_else(|| guessed_arg.into());
    }
    if c.default == 0 {
        c.default = found.as_ref().map(|f| f.1).filter(|v| *v > 0).unwrap_or(32768);
    }
    if c.choices.is_empty() {
        c.choices = vec![c.default];
    }
    if !c.choices.contains(&c.default) {
        c.choices.push(c.default);
    }
    c.choices.sort_unstable();
    c.choices.dedup();
    c
}

/// Sets `flag value` (or a bare `flag` when value is None) in an argument list: replaced in place when
/// present, appended otherwise, never duplicated.
fn set_arg(args: &mut Vec<Value>, flag: &str, value: Option<&str>) {
    match args.iter().position(|a| a.as_str() == Some(flag)) {
        Some(i) => {
            if let Some(v) = value {
                let has_value = args.get(i + 1).and_then(|x| x.as_str()).map(|x| !x.starts_with("--")).unwrap_or(false);
                if has_value {
                    args[i + 1] = Value::from(v);
                } else {
                    args.insert(i + 1, Value::from(v));
                }
            }
        }
        None => {
            args.push(Value::from(flag));
            if let Some(v) = value {
                args.push(Value::from(v));
            }
        }
    }
}

/// Splits ["--a", "1", "--b", "--c", "x"] into (flag, value) pairs.
fn arg_pairs(extra: &[String]) -> Vec<(String, Option<String>)> {
    let mut out = vec![];
    let mut i = 0;
    while i < extra.len() {
        let f = extra[i].clone();
        let v = extra.get(i + 1).filter(|x| !x.starts_with("--")).cloned();
        i += if v.is_some() { 2 } else { 1 };
        out.push((f, v));
    }
    out
}

/// A copy of the run config with the context set to `size` and the size's extras applied.
fn derive_config(orig: &Value, ctx: &Context, size: u64) -> Value {
    let mut cfg = orig.clone();
    let size_s = size.to_string();
    let extra = ctx.extra_args.get(&size_s).map(|v| arg_pairs(v)).unwrap_or_default();
    for key in ["args", "args_written"] {
        let Some(args) = cfg.get_mut(key).and_then(|a| a.as_array_mut()) else { continue };
        // the other engine's context flag never belongs here
        for f in CTX_FLAGS.iter().filter(|f| **f != ctx.arg) {
            remove_arg(args, f);
        }
        for f in ctx.remove_args.get(&size_s).into_iter().flatten() {
            remove_arg(args, f);
        }
        set_arg(args, &ctx.arg, Some(&size_s));
        if key == "args" {
            for (f, v) in &extra {
                set_arg(args, f, v.as_deref());
            }
        }
    }
    if let Some(env) = ctx.extra_env.get(&size_s) {
        if !cfg["env"].is_object() {
            cfg["env"] = json!({});
        }
        for (k, v) in env {
            cfg["env"][k] = Value::from(v.as_str());
        }
    }
    cfg
}

/// Writes runtime\<id>-<size>.json and returns the profile with --config pointing at it. `engine` is the
/// folder of an updated Strata; None, or no build of this profile's engine in it, keeps the original one.
fn prepare_run(base: &Path, p: &Profile, size: u64, engine: Option<&Path>) -> Result<Profile, String> {
    let orig = read_config(p).ok_or_else(|| format!("config non leggibile: {}", config_path(p).unwrap_or_default()))?;
    let ctx = resolve_context(p, Some(&orig));
    if !ctx.choices.contains(&size) {
        return Err(format!("contesto {size} non previsto per {}", p.id));
    }
    let dir = base.join("runtime");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}-{}.json", p.id, size));
    let mut run = p.clone();
    let mut cfg = derive_config(&orig, &ctx, size);
    if let Some(d) = engine {
        update::retarget(&mut cfg, &mut run, d);
    }
    std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap()).map_err(|e| format!("{}: {e}", path.display()))?;
    let i = run.args.iter().position(|a| a == "--config").ok_or("il profilo non ha --config")?;
    run.args[i + 1] = path.to_string_lossy().to_string();
    Ok(run)
}

/// Paths a profile needs that are not on disk.
fn missing_paths(p: &Profile, cfg: Option<&Value>) -> Vec<String> {
    let mut want: Vec<String> = vec![p.exe.clone(), p.cwd.clone()];
    want.extend(config_path(p));
    if let Some(c) = cfg {
        want.extend(c["exe"].as_str().map(String::from));
        for a in c["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str()) {
            if a.len() > 3 && a.as_bytes()[1] == b':' && (a.contains('\\') || a.contains('/')) {
                want.push(a.to_string());
            }
        }
    }
    // "component:strata-engine": the engine package Strata keeps for this PC, not a path
    let mut out: Vec<String> = want.into_iter().filter(|w| !w.starts_with("component:") && !Path::new(w).exists()).collect();
    out.dedup();
    out
}

#[derive(Default, Clone, Serialize)]
struct Stats {
    prompt_tokens: u64,
    prompt_reused: u64,
    prefill_ms: f64,
    prefill_tps: f64,
    gen_tokens: u64,
    decode_tps: f64,
    drafts: String,
    cache_hit_pct: f64,
    expert_slots: u64,
    expert_total: u64,
    expert_vram_gib: f64,
    vram_free_loaded_mib: u64,
    live_tps: f64,
    #[serde(skip)]
    live_at: Option<Instant>,
    tps_hist: VecDeque<f64>,
}

#[derive(Default, Clone, Serialize)]
struct Mon {
    gpu_name: String,
    vram_used: u64,
    vram_total: u64,
    gpu_util: u64,
    gpu_temp: u64,
    gpu_power: f64,
    cpu: f32,
    ram_used: u64,
    ram_total: u64,
    proc_ram: u64,
}

struct Model {
    child: Option<Child>,
    pid: u32,
    profile: Option<Profile>,
    status: &'static str, // off | loading | ready | error
    since: Instant,
    error: String,
    gen: u64,
    ctx: u64,
}

struct Logs {
    lines: VecDeque<(u64, String)>,
    next: u64,
}

#[derive(Default)]
struct Gw {
    handle: Option<tauri::async_runtime::JoinHandle<()>>,
    addr: String,
    error: String,
    reqlog: VecDeque<String>,
}

struct App {
    base: PathBuf,
    settings: Mutex<Settings>,
    model: Mutex<Model>,
    logs: Mutex<Logs>,
    stats: Mutex<Stats>,
    mon: Mutex<Mon>,
    gw: Mutex<Gw>,
    sys: Mutex<sysinfo::System>,
    http: reqwest::Client,
    upd: Mutex<update::Upd>,
    tokens: Mutex<Tokens>,
}
type S = Arc<App>;

// ---------------------------------------------------------------- helpers

fn base_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            if d.join("profiles.json").exists() {
                return d.to_path_buf();
            }
        }
    }
    // the setup of this PC goes with its tuned clone
    if machine::stock().is_some() && Path::new(DEFAULT_BASE).join("profiles.json").exists() {
        return PathBuf::from(DEFAULT_BASE);
    }
    // another PC: the app's own folder, with no profiles until "Questo PC" makes one
    let d = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("StrataDesk");
    let _ = std::fs::create_dir_all(&d);
    if !d.join("profiles.json").exists() {
        let _ = std::fs::write(d.join("profiles.json"), "{\"profiles\": []}\n");
    }
    d
}

fn load_profiles(base: &Path) -> Vec<Profile> {
    let txt = std::fs::read_to_string(base.join("profiles.json")).unwrap_or_default();
    serde_json::from_str::<Value>(&txt)
        .ok()
        .and_then(|v| serde_json::from_value(v["profiles"].clone()).ok())
        .unwrap_or_default()
}

fn hidden(cmd: &str) -> Command {
    let mut c = Command::new(cmd);
    c.creation_flags(NO_WINDOW).stdin(Stdio::null());
    c
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn TerminateProcess(h: isize, code: u32) -> i32;
    fn CloseHandle(h: isize) -> i32;
}
#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(h: isize) -> i32;
    fn NtResumeProcess(h: isize) -> i32;
}
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

/// Opens `pid` with `access` and runs `f` on the handle.
fn with_process<T>(pid: u32, access: u32, f: impl FnOnce(isize) -> T) -> std::io::Result<T> {
    unsafe {
        let h = OpenProcess(access, 0, pid);
        if h == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let r = f(h);
        CloseHandle(h);
        Ok(r)
    }
}

/// Not taskkill: that needs more rights than ending a process does, so it is refused by programs started as
/// administrator, and it ends children first, which gives a supervisor (the Ollama tray app) time to start them again.
fn terminate(pid: u32) -> std::io::Result<()> {
    with_process(pid, PROCESS_TERMINATE, |h| if unsafe { TerminateProcess(h, 1) } != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) })?
}

fn list_processes() -> sysinfo::System {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing());
    sys
}

/// Ends `root` and all its descendants, parents first, and checks that they are gone. Looks again until nothing is
/// left, for the children started meanwhile.
fn kill_tree(root: u32) -> Result<(), String> {
    let me = std::process::id();
    let mut tree = vec![];
    let t = Instant::now();
    loop {
        let sys = list_processes();
        let procs = sys.processes();
        if tree.is_empty() && !procs.contains_key(&sysinfo::Pid::from_u32(root)) {
            return Ok(());
        }
        for p in tree.clone().into_iter().chain([root]) {
            for x in proc_tree(procs, p) {
                if x != me && !tree.contains(&x) {
                    tree.push(x);
                }
            }
        }
        let alive: Vec<u32> = tree.iter().copied().filter(|p| procs.contains_key(&sysinfo::Pid::from_u32(*p))).collect();
        if alive.is_empty() {
            return Ok(());
        }
        let mut denied = None;
        for &p in &alive {
            if let Err(e) = terminate(p) {
                denied = Some((p, e));
            }
        }
        if t.elapsed() > Duration::from_secs(5) {
            let name = |p: u32| procs.get(&sysinfo::Pid::from_u32(p)).map(|x| x.name().to_string_lossy().to_string()).unwrap_or_default();
            return Err(match denied {
                Some((p, e)) => format!("{} (pid {p}) non si chiude: {e}", name(p)),
                None => format!("{} (pid {}) è ancora aperto", name(alive[0]), alive[0]),
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Freezes `root` and its descendants, or lets them go on. Parents first: a frozen parent starts nothing new.
fn suspend_tree(root: u32, on: bool) {
    let mut done = HashSet::new();
    loop {
        let sys = list_processes();
        let new: Vec<u32> = proc_tree(sys.processes(), root).into_iter().filter(|p| !done.contains(p)).collect();
        if new.is_empty() {
            return;
        }
        for p in new {
            let _ = with_process(p, PROCESS_SUSPEND_RESUME, |h| unsafe { if on { NtSuspendProcess(h) } else { NtResumeProcess(h) } });
            done.insert(p);
        }
    }
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// LISTENING sockets in `netstat -ano` output as (port, pid). Matches on the foreign address, which is
/// always port 0 for a listener, because the state column is translated by Windows.
fn parse_listeners(netstat: &str) -> Vec<(u16, u32)> {
    let mut out: Vec<(u16, u32)> = netstat
        .lines()
        .filter_map(|l| {
            let v: Vec<&str> = l.split_whitespace().collect();
            if v.len() < 5 || v[0] != "TCP" || !v[2].ends_with(":0") {
                return None;
            }
            Some((v[1].rsplit(':').next()?.parse().ok()?, v.last()?.parse().ok()?))
        })
        .collect();
    out.sort_unstable();
    out.dedup(); // the same socket shows up for IPv4 and IPv6
    out
}

fn is_server_py(cmd: &[String]) -> bool {
    cmd.iter().any(|a| Path::new(a).file_name().is_some_and(|f| f.eq_ignore_ascii_case("server.py"))) && cmd.iter().any(|a| a == "--config")
}

/// True for a model server this program launched, now or in an earlier run: only prepare_run() passes a
/// --config that lives in <base>\runtime. The .bat launchers use the configs in strata-tuned\terminal.
fn is_desk_model(cmd: &[String], base: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let cfg = cmd.iter().position(|a| a == "--config").and_then(|i| cmd.get(i + 1));
    is_server_py(cmd) && cfg.and_then(|c| Path::new(c).parent()).is_some_and(|d| norm(d) == norm(&base.join("runtime")))
}

/// `root` and all its descendants, parents before children. A "parent" younger than its child is another program that
/// got the pid of the real, dead one.
fn proc_tree(procs: &HashMap<sysinfo::Pid, sysinfo::Process>, root: u32) -> Vec<u32> {
    let mut tree = vec![root];
    let mut i = 0;
    while i < tree.len() {
        let parent = sysinfo::Pid::from_u32(tree[i]);
        let born = procs.get(&parent).map(|p| p.start_time()).unwrap_or(0);
        for (p, pr) in procs {
            // 0: Windows did not say
            let ours = pr.parent() == Some(parent) && (pr.start_time() == 0 || pr.start_time() >= born);
            if ours && !tree.contains(&p.as_u32()) {
                tree.push(p.as_u32());
            }
        }
        i += 1;
    }
    tree
}

/// GET /health on the engine port: Some(true) once the model is loaded.
fn probe_loaded(port: u16) -> Option<bool> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").ok()?;
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    if !buf.starts_with("HTTP/1.") {
        return None;
    }
    let b = buf.replace(' ', "");
    Some(b.contains("\"loaded\":true") || (buf.contains(" 200 ") && !b.contains("\"loaded\"")))
}

fn now_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

// ---------------------------------------------------------------- log parsing

static RE_PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"prompt (\d+) tokens = (\d+) reused \+ \d+ read in (\d+) ms \(([\d.]+) tok/s\), (\d+) generated in \d+ ms \(([\d.]+) tok/s\)(?:, drafts accepted (\d+ of \d+))?").unwrap()
});
static RE_HIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"decode expert cache hit rate: ([\d.]+)%").unwrap());
static RE_DONE_HIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"done: (\d+) tokens in .*?\(([\d.]+) tok/s\)(?:.*expert cache ([\d.]+)% hit)?").unwrap());
static RE_SLOTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"expert cache (\d+) slots, ([\d.]+) GiB of VRAM").unwrap());
static RE_FILL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"expert cache \((\d+) experts, ([\d.]+) GiB of VRAM\)").unwrap());
static RE_Q4L: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"experts: (\d+) in VRAM \(([\d.]+) GiB\), (\d+) in pinned host memory").unwrap());
static RE_READ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"reading the prompt: [\d,]+ of ([\d,]+) tokens").unwrap());
static RE_TOTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) ranked pairs").unwrap());
static RE_FREE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+) MiB of VRAM free with everything loaded").unwrap());
static RE_LIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"answering: (\d+) of max \d+ tokens, ([\d.]+) tok/s").unwrap());

fn parse_line(st: &mut Stats, l: &str) {
    let f = |s: &str| s.parse::<f64>().unwrap_or(0.0);
    let u = |s: &str| s.parse::<u64>().unwrap_or(0);
    if let Some(c) = RE_PROMPT.captures(l) {
        st.prompt_tokens = u(&c[1]);
        st.prompt_reused = u(&c[2]);
        st.prefill_ms = f(&c[3]);
        st.prefill_tps = f(&c[4]);
        st.gen_tokens = u(&c[5]);
        st.decode_tps = f(&c[6]);
        st.drafts = c.get(7).map(|m| m.as_str().to_string()).unwrap_or_default();
    } else if let Some(c) = RE_LIVE.captures(l) {
        st.live_tps = f(&c[2]);
        st.live_at = Some(Instant::now());
    } else if let Some(c) = RE_DONE_HIT.captures(l) {
        st.gen_tokens = u(&c[1]);
        st.decode_tps = f(&c[2]);
        if let Some(h) = c.get(3) {
            st.cache_hit_pct = f(h.as_str());
        }
    } else if let Some(c) = RE_READ.captures(l) {
        st.prompt_tokens = u(&c[1].replace(',', ""));
    } else if let Some(c) = RE_Q4L.captures(l) {
        st.expert_slots = u(&c[1]);
        st.expert_vram_gib = f(&c[2]);
        st.expert_total = u(&c[1]) + u(&c[3]);
    } else if let Some(c) = RE_HIT.captures(l) {
        st.cache_hit_pct = f(&c[1]);
    } else if let Some(c) = RE_SLOTS.captures(l).or_else(|| RE_FILL.captures(l)) {
        st.expert_slots = u(&c[1]);
        st.expert_vram_gib = f(&c[2]);
    } else if let Some(c) = RE_FREE.captures(l) {
        st.vram_free_loaded_mib = u(&c[1]);
    } else if let Some(c) = RE_TOTAL.captures(l) {
        st.expert_total = u(&c[1]);
    }
}

fn push_log(s: &App, line: String) {
    let line = line.trim_end().to_string();
    if line.is_empty() {
        return;
    }
    parse_line(&mut s.stats.lock().unwrap(), &line);
    let mut lg = s.logs.lock().unwrap();
    let n = lg.next;
    lg.next += 1;
    lg.lines.push_back((n, line));
    if lg.lines.len() > LOG_CAP {
        lg.lines.pop_front();
    }
}

fn pipe_reader(s: S, r: impl Read + Send + 'static) {
    std::thread::spawn(move || {
        let mut br = BufReader::new(r);
        let mut buf = Vec::new();
        while br.read_until(b'\n', &mut buf).map(|n| n > 0).unwrap_or(false) {
            for part in String::from_utf8_lossy(&buf).split('\r') {
                push_log(&s, part.to_string());
            }
            buf.clear();
        }
    });
}

/// Follows the engine log file (the engine writes its detailed lines there, not on stdout).
fn tail_file(s: S, path: String, gen: u64) {
    if path.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let head = |p: &str| -> Vec<u8> {
            let mut b = vec![0u8; 256];
            std::fs::File::open(p).and_then(|mut f| f.read(&mut b)).map(|n| b[..n].to_vec()).unwrap_or_default()
        };
        let start_head = head(&path);
        let mut pos = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut reset_done = false;
        let mut carry = String::new();
        while s.model.lock().unwrap().gen == gen {
            std::thread::sleep(Duration::from_millis(300));
            let Ok(mut f) = std::fs::File::open(&path) else { continue };
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            // file rewritten for this run: start from its beginning
            if len < pos || (!reset_done && head(&path) != start_head) {
                pos = 0;
                reset_done = true;
            }
            if len == pos {
                continue;
            }
            let mut buf = Vec::new();
            if f.seek(SeekFrom::Start(pos)).is_ok() && f.take(4 << 20).read_to_end(&mut buf).is_ok() {
                pos += buf.len() as u64;
                carry.push_str(&String::from_utf8_lossy(&buf));
                while let Some(i) = carry.find('\n') {
                    let line: String = carry.drain(..=i).collect();
                    push_log(&s, format!("[engine] {}", line.trim_end_matches(['\r', '\n'])));
                }
            }
        }
    });
}

// ---------------------------------------------------------------- model lifecycle

fn stop_model_inner(s: &App) {
    let (child, port) = {
        let mut m = s.model.lock().unwrap();
        m.gen += 1;
        m.status = "off";
        m.error.clear();
        m.since = Instant::now();
        let port = m.profile.as_ref().map(|p| p.port);
        (m.child.take(), port)
    };
    if let Some(mut c) = child {
        push_log(s, format!("[desk] chiudo il modello (pid {})", c.id()));
        if let Err(e) = kill_tree(c.id()) {
            push_log(s, format!("[desk] errore: {e}"));
        }
        let _ = c.wait();
        if let Some(p) = port {
            let t = Instant::now();
            while !port_free(p) && t.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    s.model.lock().unwrap().pid = 0;
}

fn set_error(s: &App, gen: u64, msg: String) {
    let mut m = s.model.lock().unwrap();
    if m.gen == gen {
        m.status = "error";
        m.error = msg.clone();
    }
    drop(m);
    push_log(s, format!("[desk] errore: {msg}"));
}

fn load_model_blocking(s: S, p: Profile, ctx: u64) {
    stop_model_inner(&s);
    let gen = {
        let mut m = s.model.lock().unwrap();
        m.profile = Some(p.clone());
        m.ctx = ctx;
        m.status = "loading";
        m.since = Instant::now();
        m.error.clear();
        m.gen
    };
    *s.stats.lock().unwrap() = Stats::default();
    {
        let mut st = s.settings.lock().unwrap();
        st.last_profile = p.id.clone();
        save_settings_file(&s.base, &st);
    }
    if !port_free(p.port) {
        let who = check_ports_inner(&s).into_iter().find(|u| u.port == p.port && u.pid != 0);
        let who = who.map(|u| format!("{} (pid {}): {}", u.name, u.pid, u.kind)).unwrap_or_else(|| "un altro processo".into());
        return set_error(&s, gen, format!("porta {} già occupata da {who}", p.port));
    }
    push_log(&s, format!("[desk] avvio {}: {} {}", p.name, p.exe, p.args.join(" ")));
    let mut cmd = hidden(&p.exe);
    cmd.args(&p.args).current_dir(&p.cwd).envs(&p.env).env("PYTHONUNBUFFERED", "1").env("STRATA_PRESET_DIR", machine::preset_dir(&s.base)).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return set_error(&s, gen, format!("avvio fallito: {e}")),
    };
    let pid = child.id();
    if let Some(o) = child.stdout.take() {
        pipe_reader(s.clone(), o);
    }
    if let Some(e) = child.stderr.take() {
        pipe_reader(s.clone(), e);
    }
    {
        let mut m = s.model.lock().unwrap();
        if m.gen != gen {
            drop(m);
            let _ = kill_tree(pid);
            return;
        }
        m.child = Some(child);
        m.pid = pid;
    }
    tail_file(s.clone(), p.log.clone(), gen);

    // wait for readiness, then keep watching the process
    let t0 = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        let exited = {
            let mut m = s.model.lock().unwrap();
            if m.gen != gen {
                return;
            }
            m.child.as_mut().and_then(|c| c.try_wait().ok().flatten())
        };
        if let Some(code) = exited {
            s.model.lock().unwrap().child = None;
            return set_error(&s, gen, format!("il processo del modello è terminato ({code})"));
        }
        let status = s.model.lock().unwrap().status;
        if status == "loading" {
            if probe_loaded(p.port) == Some(true) {
                let mut m = s.model.lock().unwrap();
                if m.gen == gen {
                    m.status = "ready";
                    let secs = t0.elapsed().as_secs_f64();
                    drop(m);
                    push_log(&s, format!("[desk] pronto in {secs:.1} s"));
                }
            } else if t0.elapsed() > Duration::from_secs(900) {
                return set_error(&s, gen, "timeout: il modello non risponde dopo 15 minuti".into());
            }
        }
    }
}

// ---------------------------------------------------------------- monitor

fn monitor_loop(s: S) {
    std::thread::spawn(move || loop {
        let t = Instant::now();
        let mut gpu = (String::new(), 0, 0, 0, 0, 0.0);
        if let Ok(o) = hidden("nvidia-smi")
            .args(["--query-gpu=name,memory.used,memory.total,utilization.gpu,temperature.gpu,power.draw", "--format=csv,noheader,nounits"])
            .stderr(Stdio::null())
            .output()
        {
            let txt = String::from_utf8_lossy(&o.stdout);
            let v: Vec<&str> = txt.lines().next().unwrap_or("").split(',').map(|x| x.trim()).collect();
            if v.len() >= 6 {
                let u = |x: &str| x.parse::<f64>().unwrap_or(0.0) as u64;
                gpu = (v[0].to_string(), u(v[1]), u(v[2]), u(v[3]), u(v[4]), v[5].parse().unwrap_or(0.0));
            }
        }
        let pid = s.model.lock().unwrap().pid;
        let (cpu, ru, rt, pr) = {
            let mut sys = s.sys.lock().unwrap();
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            let mut pr = 0;
            if pid != 0 {
                let procs = sys.processes();
                let tree = proc_tree(procs, pid);
                pr = procs.iter().filter(|(p, _)| tree.contains(&p.as_u32())).map(|(_, p)| p.memory()).sum();
            }
            (sys.global_cpu_usage(), sys.used_memory(), sys.total_memory(), pr)
        };
        *s.mon.lock().unwrap() = Mon {
            gpu_name: gpu.0, vram_used: gpu.1, vram_total: gpu.2, gpu_util: gpu.3, gpu_temp: gpu.4, gpu_power: gpu.5,
            cpu, ram_used: ru, ram_total: rt, proc_ram: pr,
        };
        {
            let mut st = s.stats.lock().unwrap();
            let v = match st.live_at {
                Some(at) if at.elapsed() < Duration::from_millis(2500) => st.live_tps,
                _ => 0.0,
            };
            st.tps_hist.push_back(v);
            if st.tps_hist.len() > 120 {
                st.tps_hist.pop_front();
            }
        }
        std::thread::sleep(Duration::from_millis(1000).saturating_sub(t.elapsed()));
    });
}

// ---------------------------------------------------------------- token count

/// Tokens since the program started, one row per model. Only what the servers report: nothing is estimated.
#[derive(Serialize)]
struct Tokens {
    since: String,
    models: Vec<ModelTokens>,
}

#[derive(Default, Serialize)]
struct ModelTokens {
    name: String,
    requests: u64,
    input: u64,
    cached: u64, // part of input the conversation cache already held
    output: u64,
    unreported: u64, // requests that ended without the input or the output count
}

/// Reads the counts from one answer as it passes by. They are added on drop, so an answer the client or the user
/// interrupted is still seen (as unreported, when the server had not sent its counts yet).
struct Meter {
    s: S,
    model: String,
    sse: bool,
    discard: bool,
    buf: Vec<u8>,
    input: Option<u64>,
    cached: Option<u64>,
    output: Option<u64>,
}

impl Meter {
    fn new(s: &S, model: &str) -> Self {
        Meter { s: s.clone(), model: model.to_string(), sse: false, discard: false, buf: Vec::new(), input: None, cached: None, output: None }
    }

    /// An error answer used no tokens and is not counted.
    fn started(&mut self, r: &reqwest::Response) {
        self.discard = !r.status().is_success();
        self.sse = r.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/event-stream"));
    }

    fn feed(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
        while let Some(i) = self.buf.iter().position(|b| self.sse && *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            self.read(&line);
        }
    }

    fn read(&mut self, b: &[u8]) {
        let txt = String::from_utf8_lossy(b);
        let txt = txt.trim();
        if txt.contains("\"usage\"") || txt.contains("\"timings\"") {
            if let Ok(v) = serde_json::from_str::<Value>(txt.strip_prefix("data:").unwrap_or(txt)) {
                self.absorb(&v);
            }
        }
    }

    fn absorb(&mut self, v: &Value) {
        // chat/completions and messages, responses, the opening event of messages
        if let Some(u) = [&v["usage"], &v["response"]["usage"], &v["message"]["usage"]].into_iter().find(|u| u.is_object()) {
            let g = |k: &str| u[k].as_u64();
            let read = g("cache_read_input_tokens");
            // the messages API leaves the cached part out of input_tokens
            let input = g("prompt_tokens").or_else(|| g("input_tokens").map(|i| i + g("cache_creation_input_tokens").unwrap_or(0) + read.unwrap_or(0)));
            self.input = input.or(self.input);
            self.cached = u["prompt_tokens_details"]["cached_tokens"].as_u64().or_else(|| u["input_tokens_details"]["cached_tokens"].as_u64()).or(read).or(self.cached);
            // the opening event says 0 generated: not a count yet
            if v["type"] != "message_start" {
                self.output = g("completion_tokens").or_else(|| g("output_tokens")).or(self.output);
            }
        }
        // llama-server sends usage in a stream only on request, its timings always; prompt_n leaves the cached part out
        let t = &v["timings"];
        if let (Some(n), Some(c)) = (t["prompt_n"].as_u64(), t["cache_n"].as_u64()) {
            self.input = self.input.or(Some(n + c));
            self.cached = self.cached.or(Some(c));
        }
        self.output = self.output.or(t["predicted_n"].as_u64());
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        if self.discard {
            return;
        }
        let rest = std::mem::take(&mut self.buf);
        self.read(&rest);
        let mut t = self.s.tokens.lock().unwrap();
        let i = t.models.iter().position(|m| m.name == self.model).unwrap_or_else(|| {
            t.models.push(ModelTokens { name: self.model.clone(), ..Default::default() });
            t.models.len() - 1
        });
        let m = &mut t.models[i];
        m.requests += 1;
        m.input += self.input.unwrap_or(0);
        m.cached += self.cached.unwrap_or(0);
        m.output += self.output.unwrap_or(0);
        m.unreported += (self.input.is_none() || self.output.is_none()) as u64;
    }
}

/// The endpoints that make the model write (not, for example, /v1/messages/count_tokens).
fn generates(path: &str) -> bool {
    let p = path.split('?').next().unwrap_or(path);
    ["/completions", "/messages", "/responses"].iter().any(|e| p.ends_with(e))
}

// ---------------------------------------------------------------- settings

fn save_settings_file(base: &Path, st: &Settings) {
    let _ = std::fs::write(base.join("settings.json"), serde_json::to_string_pretty(st).unwrap());
}

// ---------------------------------------------------------------- gateway

fn json_resp(code: StatusCode, v: Value) -> Response {
    let mut r = Response::new(Body::from(v.to_string()));
    *r.status_mut() = code;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

fn gw_log(s: &App, line: String) {
    let mut g = s.gw.lock().unwrap();
    g.reqlog.push_back(format!("{} {}", now_hms(), line));
    if g.reqlog.len() > 200 {
        g.reqlog.pop_front();
    }
}

static RE_PPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""predicted_per_second"\s*:\s*([\d.]+)"#).unwrap());
static RE_USAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""completion_tokens"\s*:\s*(\d+)"#).unwrap());

struct Acc {
    t0: Instant,
    first: Option<Instant>,
    deltas: u64,
    usage: Option<u64>,
    server_tps: Option<f64>,
    tail: String,
}
impl Acc {
    fn scan(&mut self, b: &[u8]) {
        let txt = format!("{}{}", self.tail, String::from_utf8_lossy(b));
        // keep-alive comments arrive before prefill ends: the clock starts with the first real chunk
        if self.first.is_none() && (txt.contains("\"choices\"") || txt.contains("\"delta\"") || txt.contains("\"content\"")) {
            self.first = Some(Instant::now());
        }
        if let Some(c) = RE_PPS.captures_iter(&txt).last() {
            self.server_tps = c[1].parse().ok();
        }
        self.deltas += txt.matches("\"delta\"").count() as u64 - self.tail.matches("\"delta\"").count() as u64;
        if let Some(c) = RE_USAGE.captures_iter(&txt).last() {
            self.usage = c[1].parse().ok();
        }
        let cut = txt.len().saturating_sub(64);
        let cut = (cut..txt.len()).find(|i| txt.is_char_boundary(*i)).unwrap_or(txt.len());
        self.tail = txt[cut..].to_string();
    }
    fn summary(&self) -> String {
        let total = self.t0.elapsed().as_secs_f64();
        let toks = self.usage.unwrap_or(self.deltas);
        let gen_s = self.first.map(|f| f.elapsed().as_secs_f64()).unwrap_or(0.0);
        let ttft = self.first.map(|f| (f - self.t0).as_secs_f64()).unwrap_or(0.0);
        let tps = self.server_tps.unwrap_or(if gen_s > 0.05 { toks as f64 / gen_s } else { 0.0 });
        format!("{toks} tok, {tps:.1} tok/s, ttft {ttft:.2}s, {total:.1}s")
    }
}

/// (port, name, ready) of the model in use
fn active_model(s: &App) -> (u16, String, bool) {
    let m = s.model.lock().unwrap();
    let (port, name) = m.profile.as_ref().map(|p| (p.port, p.name.clone())).unwrap_or_default();
    (port, name, m.status == "ready")
}

async fn gw_handler(State(s): State<S>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    let key = s.settings.lock().unwrap().api_key.clone();
    if !key.is_empty() {
        let h = req.headers();
        let auth = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
        let xk = h.get("x-api-key").and_then(|v| v.to_str().ok()).unwrap_or("");
        if auth != format!("Bearer {key}") && xk != key {
            gw_log(&s, format!("{peer} {method} {path} 401 (api key errata o mancante)"));
            return json_resp(StatusCode::UNAUTHORIZED, json!({"error": {"message": "invalid or missing API key", "type": "invalid_request_error", "code": "invalid_api_key"}}));
        }
    }
    if !path.starts_with("/v1/") {
        return json_resp(StatusCode::NOT_FOUND, json!({"error": {"message": "only /v1/* is served"}}));
    }
    if path == "/v1/models" || path.starts_with("/v1/models?") {
        return json_resp(StatusCode::OK, models_list(&s));
    }
    let ct = req.headers().get(header::CONTENT_TYPE).cloned();
    let accept = req.headers().get(header::ACCEPT).cloned();
    let xbest = req.headers().get("x-best-of").cloned();
    let body = match axum::body::to_bytes(req.into_body(), 512 << 20).await {
        Ok(b) => b,
        Err(e) => return json_resp(StatusCode::BAD_REQUEST, json!({"error": {"message": e.to_string()}})),
    };
    // auto-switch: a known "model" name (profile id or alias) loads that profile first
    if method == axum::http::Method::POST {
        let want = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("model").and_then(|m| m.as_str()).map(str::to_string));
        if let Some(id) = want.as_deref().and_then(|w| profile_for_model(&s.base, w)) {
            if let Err(e) = ensure_profile(&s, &id).await {
                gw_log(&s, format!("{peer} {method} {path} 503 (cambio modello a {id}: {e})"));
                return json_resp(StatusCode::SERVICE_UNAVAILABLE, json!({"error": {"message": format!("Local AI Desk: {e}")}}));
            }
        }
    }
    let (port, name, ready) = active_model(&s);
    if !ready {
        gw_log(&s, format!("{peer} {method} {path} 503 (nessun modello pronto)"));
        return json_resp(StatusCode::SERVICE_UNAVAILABLE, json!({"error": {"message": "no model loaded in Local AI Desk"}}));
    }
    // opt-in per request ("best_of": N in the body, or the X-Best-Of header): other clients are not affected
    if method == axum::http::Method::POST && path.starts_with("/v1/chat/completions") {
        if let Ok(v) = serde_json::from_slice::<Value>(&body) {
            let n = best_of_n(&v, xbest.as_ref());
            if n >= 2 {
                return gw_best_of(s.clone(), port, name, v, n, format!("{peer} {method} {path}")).await;
            }
        }
    }
    let mut rb = s.http.request(method.clone(), format!("http://127.0.0.1:{port}{path}")).body(body);
    if let Some(c) = ct {
        rb = rb.header(header::CONTENT_TYPE, c);
    }
    if let Some(a) = accept {
        rb = rb.header(header::ACCEPT, a);
    }
    let acc = Arc::new(Mutex::new(Acc { t0: Instant::now(), first: None, deltas: 0, usage: None, server_tps: None, tail: String::new() }));
    let mut meter = Meter::new(&s, &name);
    meter.discard = method != axum::http::Method::POST || !generates(&path);
    match rb.send().await {
        Err(e) => {
            meter.discard = true;
            gw_log(&s, format!("{peer} {method} {path} 502 {e}"));
            json_resp(StatusCode::BAD_GATEWAY, json!({"error": {"message": format!("upstream: {e}")}}))
        }
        Ok(r) => {
            let status = r.status();
            let rct = r.headers().get(header::CONTENT_TYPE).cloned();
            if !meter.discard {
                meter.started(&r);
            }
            let a1 = acc.clone();
            let s2 = s.clone();
            let label = format!("{peer} {method} {path} {}", status.as_u16());
            let counted = path.contains("/completions") || path.contains("/messages") || path.contains("/responses");
            let stream = r
                .bytes_stream()
                .inspect(move |c| {
                    if let Ok(b) = c {
                        a1.lock().unwrap().scan(b);
                        if !meter.discard {
                            meter.feed(b);
                        }
                    }
                })
                .chain(futures_util::stream::once(async move {
                    let sum = if counted { format!(" — {}", acc.lock().unwrap().summary()) } else { String::new() };
                    gw_log(&s2, format!("{label}{sum}"));
                    Ok::<Bytes, reqwest::Error>(Bytes::new())
                }));
            let mut resp = Response::new(Body::from_stream(stream));
            *resp.status_mut() = status;
            if let Some(c) = rct {
                resp.headers_mut().insert(header::CONTENT_TYPE, c);
            }
            resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            resp
        }
    }
}

// ---------------------------------------------------------------- best-of-N ("Compito difficile")
// N answers one after the other with different seeds; the ones cut by max_tokens are dropped and the shortest of the
// rest wins (all cut: the shortest anyway). Measured on 300 coding tasks (C:\AI\probe\k8\bestofn_small.txt):
// 69.8% right with one answer, 71.6% with N=3, 72.2% with N=4, 73.7% with N=8.

struct Cand {
    resp: Value,
    finish: String,
    toks: u64,
    secs: f64,
}

fn best_of_n(body: &Value, header: Option<&HeaderValue>) -> u32 {
    let n = body.get("best_of").and_then(|v| v.as_u64()).or_else(|| header.and_then(|h| h.to_str().ok()?.trim().parse().ok())).unwrap_or(1);
    n.min(8) as u32
}

fn pick_best(c: &[Cand]) -> usize {
    (0..c.len()).min_by_key(|&i| (c[i].finish == "length", c[i].toks)).unwrap_or(0)
}

async fn best_of_run(s: &S, port: u16, name: &str, body: &Value, n: u32, prog: impl Fn(u32, &[Cand])) -> Result<(Vec<Cand>, usize), String> {
    let mut b = body.clone();
    let o = b.as_object_mut().ok_or("il corpo della richiesta non è un oggetto JSON")?;
    o.remove("best_of");
    o.remove("stream_options");
    o.insert("stream".into(), json!(false));
    let seed0 = o.get("seed").and_then(|v| v.as_u64()).filter(|s| *s > 0)
        .unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() % 1_000_000_000).unwrap_or(0) + 1);
    let mut c: Vec<Cand> = Vec::new();
    for k in 0..n {
        prog(k + 1, &c);
        b["seed"] = json!(seed0 + k as u64);
        let t = Instant::now();
        let mut meter = Meter::new(s, name);
        let r = s.http.post(format!("http://127.0.0.1:{port}/v1/chat/completions")).header(header::CONTENT_TYPE, "application/json").body(b.to_string()).send().await.map_err(|e| {
            meter.discard = true;
            e.to_string()
        })?;
        meter.started(&r);
        if !r.status().is_success() {
            let code = r.status();
            return Err(format!("HTTP {code}: {}", r.text().await.unwrap_or_default()));
        }
        let resp: Value = serde_json::from_slice(&r.bytes().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        meter.absorb(&resp);
        drop(meter);
        let ch = &resp["choices"][0];
        let finish = ch["finish_reason"].as_str().unwrap_or("").to_string();
        let toks = resp["usage"]["completion_tokens"].as_u64().unwrap_or_else(|| {
            let m = &ch["message"];
            (m["content"].as_str().unwrap_or("").len() + m["reasoning_content"].as_str().unwrap_or("").len()) as u64 / 4
        });
        c.push(Cand { resp, finish, toks, secs: t.elapsed().as_secs_f64() });
    }
    prog(n + 1, &c);
    let best = pick_best(&c);
    Ok((c, best))
}

/// summary for clients: which one was kept and what the others were (with their text only when `text`)
fn best_of_info(c: &[Cand], best: usize, text: bool) -> Value {
    json!({"n": c.len(), "chosen": best + 1, "candidates": c.iter().map(|x| {
        let m = &x.resp["choices"][0]["message"];
        let mut v = json!({"tokens": x.toks, "finish_reason": x.finish, "seconds": (x.secs * 10.0).round() / 10.0});
        if text {
            v["content"] = m["content"].clone();
            v["reasoning_content"] = m["reasoning_content"].clone();
        }
        v
    }).collect::<Vec<_>>()})
}

fn summed_usage(c: &[Cand]) -> Value {
    let sum = |k: &str| c.iter().map(|x| x.resp["usage"][k].as_u64().unwrap_or(0)).sum::<u64>();
    let (p, t) = (sum("prompt_tokens"), c.iter().map(|x| x.toks).sum::<u64>());
    json!({"prompt_tokens": p, "completion_tokens": t, "total_tokens": p + t})
}

/// gateway side: answers as a normal chat completion (JSON, or SSE when the client asked for a stream),
/// with usage = all N answers and a "best_of" summary; SSE comments keep the connection alive meanwhile
async fn gw_best_of(s: S, port: u16, name: String, body: Value, n: u32, label: String) -> Response {
    let stream = body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let usage_chunk = body.pointer("/stream_options/include_usage").and_then(|v| v.as_bool()).unwrap_or(false);
    let t0 = Instant::now();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let s2 = s.clone();
    let tx2 = tx.clone();
    let job = tauri::async_runtime::spawn(async move {
        let r = best_of_run(&s2, port, &name, &body, n, |k, _| {
            let _ = tx2.send(format!(": best-of {}/{n}\n\n", k.min(n)));
        })
        .await;
        match &r {
            Ok((c, b)) => gw_log(&s2, format!("{label} — best-of {n}: scelta {} di {n} ({}), {:.1}s", b + 1,
                c.iter().map(|x| format!("{} tok{}", x.toks, if x.finish == "length" { " troncata" } else { "" })).collect::<Vec<_>>().join(", "), t0.elapsed().as_secs_f64())),
            Err(e) => gw_log(&s2, format!("{label} — best-of {n} fallito: {e}")),
        }
        r
    });
    if !stream {
        drop(tx);
        return match job.await {
            Ok(Ok((c, b))) => {
                let mut v = c[b].resp.clone();
                v["usage"] = summed_usage(&c);
                v["best_of"] = best_of_info(&c, b, false);
                json_resp(StatusCode::OK, v)
            }
            Ok(Err(e)) => json_resp(StatusCode::BAD_GATEWAY, json!({"error": {"message": format!("best_of: {e}")}})),
            Err(e) => json_resp(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": {"message": e.to_string()}})),
        };
    }
    tauri::async_runtime::spawn(async move {
        let out = match job.await {
            Ok(Ok((c, b))) => {
                let v = &c[b].resp;
                let m = &v["choices"][0]["message"];
                let base = json!({"id": v["id"], "object": "chat.completion.chunk", "created": v["created"], "model": v["model"]});
                let chunk = |choices: Value, extra: Option<(&str, Value)>| {
                    let mut x = base.clone();
                    x["choices"] = choices;
                    if let Some((k, e)) = extra {
                        x[k] = e;
                    }
                    format!("data: {x}\n\n")
                };
                let mut delta = json!({"role": "assistant", "content": m["content"].as_str().unwrap_or("")});
                if let Some(r) = m["reasoning_content"].as_str().filter(|r| !r.is_empty()) {
                    delta["reasoning_content"] = json!(r);
                }
                let mut o = chunk(json!([{"index": 0, "delta": delta, "finish_reason": null}]), None);
                o += &chunk(json!([{"index": 0, "delta": {}, "finish_reason": c[b].finish}]), Some(("best_of", best_of_info(&c, b, false))));
                if usage_chunk {
                    o += &chunk(json!([]), Some(("usage", summed_usage(&c))));
                }
                o
            }
            Ok(Err(e)) => format!("data: {}\n\n", json!({"error": {"message": format!("best_of: {e}")}})),
            Err(e) => format!("data: {}\n\n", json!({"error": {"message": e.to_string()}})),
        };
        let _ = tx.send(out + "data: [DONE]\n\n");
    });
    let body = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (Ok::<Bytes, std::io::Error>(Bytes::from(x)), rx)) });
    let mut resp = Response::new(Body::from_stream(body));
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

async fn gw_start(s: S) -> Result<String, String> {
    gw_stop(&s);
    let (host, port) = {
        let st = s.settings.lock().unwrap();
        (st.host.clone(), st.port)
    };
    let addr = format!("{host}:{port}");
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("impossibile aprire {addr}: {e}");
            s.gw.lock().unwrap().error = msg.clone();
            return Err(msg);
        }
    };
    let app = Router::new().fallback(gw_handler).layer(tower_http::cors::CorsLayer::very_permissive()).with_state(s.clone());
    let h = tauri::async_runtime::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
    });
    {
        let mut g = s.gw.lock().unwrap();
        g.handle = Some(h);
        g.addr = addr.clone();
        g.error.clear();
    }
    gw_log(&s, format!("gateway avviato su http://{addr}/v1"));
    Ok(addr)
}

fn gw_stop(s: &App) {
    let mut g = s.gw.lock().unwrap();
    if let Some(h) = g.handle.take() {
        h.abort();
        let a = g.addr.clone();
        drop(g);
        gw_log(s, format!("gateway fermato ({a})"));
    }
}

// ---------------------------------------------------------------- commands

#[tauri::command]
fn get_state(s: tauri::State<'_, S>, since: u64) -> Value {
    let (status, pid, prof, elapsed, error, ctx) = {
        let m = s.model.lock().unwrap();
        (m.status, m.pid, m.profile.clone(), m.since.elapsed().as_secs_f64(), m.error.clone(), m.ctx)
    };
    let logs: Vec<(u64, String)> = s.logs.lock().unwrap().lines.iter().filter(|(n, _)| *n >= since).cloned().collect();
    let next = s.logs.lock().unwrap().next;
    let g = s.gw.lock().unwrap();
    json!({
        "status": status, "pid": pid, "elapsed": elapsed, "error": error,
        "profile": prof.as_ref().map(|p| json!({"id": p.id, "name": p.name, "port": p.port, "expected_tps": p.expected_tps, "ctx": ctx})),
        "mon": *s.mon.lock().unwrap(),
        "stats": *s.stats.lock().unwrap(),
        "tokens": *s.tokens.lock().unwrap(),
        "logs": logs, "next": next,
        "gw": {"running": g.handle.is_some(), "addr": g.addr, "error": g.error, "reqlog": g.reqlog.iter().rev().take(60).collect::<Vec<_>>()},
        "settings": *s.settings.lock().unwrap(),
        "upd": update::status(&s),
    })
}

/// Profiles are re-read from disk each time, so edits made by other tools show up without a restart.
#[tauri::command]
fn list_profiles(s: tauri::State<'_, S>) -> Vec<Value> {
    let chosen = s.settings.lock().unwrap().contexts.clone();
    load_profiles(&s.base)
        .into_iter()
        .map(|p| {
            let cfg = read_config(&p);
            let ctx = resolve_context(&p, cfg.as_ref());
            let sel = chosen.get(&p.id).copied().filter(|c| ctx.choices.contains(c)).unwrap_or(ctx.default);
            let missing = missing_paths(&p, cfg.as_ref());
            let mut v = serde_json::to_value(&p).unwrap();
            v["context"] = serde_json::to_value(&ctx).unwrap();
            v["selected_ctx"] = json!(sel);
            v["group"] = json!(if p.id.starts_with("unc-") { "uncensored" } else { "original" });
            v["missing"] = json!(missing);
            v["config_ok"] = json!(cfg.is_some());
            v
        })
        .collect()
}

fn remember_ctx(s: &App, id: &str, ctx: u64) {
    let mut st = s.settings.lock().unwrap();
    st.contexts.insert(id.to_string(), ctx);
    save_settings_file(&s.base, &st);
}

#[tauri::command]
fn set_context(s: tauri::State<'_, S>, id: String, ctx: u64) {
    remember_ctx(&s, &id, ctx);
}

#[tauri::command]
fn load_model(s: tauri::State<'_, S>, id: String, ctx: Option<u64>) -> Result<u64, String> {
    start_profile(s.inner(), &id, ctx)
}

/// Shared by the UI (load_model) and the gateway auto-switch: same context and engine choice.
fn start_profile(s: &S, id: &str, ctx: Option<u64>) -> Result<u64, String> {
    let p = load_profiles(&s.base).into_iter().find(|p| p.id == id).ok_or("profilo sconosciuto")?;
    let c = resolve_context(&p, read_config(&p).as_ref());
    let size = ctx.or_else(|| s.settings.lock().unwrap().contexts.get(id).copied()).filter(|x| c.choices.contains(x)).unwrap_or(c.default);
    if update::benching(s) {
        return Err("confronto A/B in corso: attendi la fine o annullalo dalla scheda Aggiornamenti".into());
    }
    let engine = s.settings.lock().unwrap().engine.clone();
    let run = prepare_run(&s.base, &p, size, update::engine_dir(&engine).as_deref())?;
    remember_ctx(s, id, size);
    let s = s.clone();
    std::thread::spawn(move || load_model_blocking(s, run, size));
    Ok(size)
}

/// Profile a client asks for by name: profile id or one of its aliases (case-insensitive,
/// an optional "provider/" prefix is ignored). None = unknown name, keep the loaded model.
fn profile_for_model(base: &Path, model: &str) -> Option<String> {
    let m = model.trim();
    let m = m.rsplit('/').next().unwrap_or(m).to_ascii_lowercase();
    if m.is_empty() {
        return None;
    }
    load_profiles(base)
        .into_iter()
        .find(|p| p.id.to_ascii_lowercase() == m || p.aliases.iter().any(|a| a.to_ascii_lowercase() == m))
        .map(|p| p.id)
}

/// /v1/models of the gateway: every profile (id and aliases) can be asked for, loaded or not.
fn models_list(s: &App) -> Value {
    let loaded = {
        let m = s.model.lock().unwrap();
        if m.status == "ready" { m.profile.as_ref().map(|p| p.id.clone()) } else { None }
    };
    let mut data = Vec::new();
    for p in load_profiles(&s.base) {
        let is_loaded = loaded.as_deref() == Some(p.id.as_str());
        for name in std::iter::once(&p.id).chain(p.aliases.iter()) {
            data.push(json!({"id": name, "object": "model", "created": 0, "owned_by": "strata-desk", "profile": p.id, "name": p.name, "loaded": is_loaded}));
        }
    }
    json!({"object": "list", "data": data})
}

static SWITCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct SwitchGuard;
impl Drop for SwitchGuard {
    fn drop(&mut self) {
        SWITCHING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Gateway auto-switch: make sure profile `id` is loaded and ready, loading it if another one
/// (or none) is active. One switch at a time (SWITCHING); concurrent requests wait for it.
async fn ensure_profile(s: &S, id: &str) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let deadline = Instant::now() + Duration::from_secs(900);
    let mut _guard: Option<SwitchGuard> = None;
    let mut started: Option<Instant> = None;
    loop {
        let (cur, status, err) = {
            let m = s.model.lock().unwrap();
            (m.profile.as_ref().map(|p| p.id.clone()), m.status, m.error.clone())
        };
        let mine = cur.as_deref() == Some(id);
        // grace period: right after our start the old state (maybe an old error of this same profile) is still visible
        let settled = started.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(false);
        match (mine, status) {
            (true, "ready") => return Ok(()),
            (true, "loading") => _guard = None, // the switch is visible to everyone now
            (true, "error") if settled => return Err(format!("caricamento di {id} fallito: {err}")),
            _ => {
                // another profile (or none, or an old error): start ours, unless our start is in flight
                let in_flight = started.map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false);
                if !in_flight {
                    _guard = None;
                    if SWITCHING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        let g = SwitchGuard;
                        let (s2, id2) = (s.clone(), id.to_string());
                        tauri::async_runtime::spawn_blocking(move || start_profile(&s2, &id2, None)).await.map_err(|e| e.to_string())??;
                        push_log(s, format!("[desk] gateway: richiesto il modello {id}, cambio profilo automatico"));
                        _guard = Some(g);
                        started = Some(Instant::now());
                    }
                }
            }
        }
        if Instant::now() > deadline {
            return Err(format!("timeout nel caricamento di {id}"));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tauri::command]
async fn stop_model(s: tauri::State<'_, S>) -> Result<(), String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || stop_model_inner(&s)).await.map_err(|e| e.to_string())
}

#[derive(Serialize, Clone)]
struct Proc {
    pid: u32,
    name: String,
    kind: String,
    vram_mib: Option<u64>,
    ram_mib: u64,
    closable: bool,
    /// part of the model loaded by this window
    ours: bool,
    /// the program of this list that started it and would start it again: closing one closes that one too
    root: u32,
}

/// Highest ancestor of `pid` reachable through programs of the same list.
fn top_of(pid: u32, listed: &HashMap<u32, Option<u32>>) -> u32 {
    let mut top = pid;
    // bounded: reused pids could make a loop
    for _ in 0..listed.len() {
        match listed.get(&top).copied().flatten() {
            Some(p) if p != pid && listed.contains_key(&p) => top = p,
            _ => break,
        }
    }
    top
}

fn precheck_inner(s: &App) -> Vec<Proc> {
    let mut vram: HashMap<u32, u64> = HashMap::new();
    if let Ok(o) = hidden("nvidia-smi").args(["--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"]).stderr(Stdio::null()).output() {
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            let v: Vec<&str> = l.split(',').map(|x| x.trim()).collect();
            if v.len() == 2 {
                if let (Ok(p), Ok(m)) = (v[0].parse(), v[1].parse()) {
                    vram.insert(p, m);
                }
            }
        }
    }
    let ours_root = s.model.lock().unwrap().pid;
    let mut sys = s.sys.lock().unwrap();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let procs = sys.processes();
    let ours = if ours_root != 0 { proc_tree(procs, ours_root) } else { vec![] };
    let mut out = vec![];
    let mut parents = HashMap::new();
    for (p, pr) in procs {
        let pid = p.as_u32();
        if pid == std::process::id() {
            continue;
        }
        let name = pr.name().to_string_lossy().to_string();
        let ln = name.to_lowercase();
        let path = pr.exe().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let kind = if ln.starts_with("ollama") {
            "Ollama"
        } else if ln.contains("lm studio") || ln == "lms.exe" || path.contains("lm studio") || path.contains("lm-studio") {
            "LM Studio"
        } else if ln.starts_with("llama-server") || ln.starts_with("llama-cli") {
            "llama.cpp"
        } else if ln.starts_with("koboldcpp") || ln.contains("vllm") || ln.starts_with("text-generation") {
            "LLM server"
        } else if ln.starts_with("strata") && ln.ends_with(".exe") {
            "Strata"
        } else if vram.get(&pid).copied().unwrap_or(0) > 0 {
            "usa VRAM"
        } else {
            continue;
        };
        let is_ours = ours.contains(&pid);
        out.push(Proc {
            pid,
            name: if is_ours { format!("{name} (Local AI Desk)") } else { name },
            kind: kind.into(),
            vram_mib: vram.get(&pid).copied(),
            ram_mib: pr.memory() >> 20,
            // never offer to close a Strata engine that this app did not start
            closable: !is_ours && kind != "Strata",
            ours: is_ours,
            root: pid,
        });
        if !is_ours && !["Strata", "usa VRAM"].contains(&kind) {
            let parent = pr.parent().and_then(|x| procs.get(&x).map(|y| (x, y))).filter(|(_, y)| pr.start_time() == 0 || y.start_time() <= pr.start_time());
            parents.insert(pid, parent.map(|(x, _)| x.as_u32()));
        }
    }
    for p in &mut out {
        p.root = top_of(p.pid, &parents);
    }
    out.sort_by(|a, b| b.ram_mib.cmp(&a.ram_mib));
    out
}

#[tauri::command]
async fn precheck(s: tauri::State<'_, S>) -> Result<Vec<Proc>, String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || precheck_inner(&s)).await.map_err(|e| e.to_string())
}

/// Closes a program of the pre-check list with the one that started it, then makes sure that it does not come back.
fn close_listed(s: &App, pid: u32) -> Result<(), String> {
    let list = precheck_inner(s);
    let p = list.iter().find(|p| p.pid == pid).ok_or("questo processo non è più aperto")?;
    if !p.closable {
        return Err("processo non chiudibile da qui".into());
    }
    let root = list.iter().find(|x| x.pid == p.root).unwrap_or(p);
    push_log(s, format!("[desk] chiudo {} (pid {}) su richiesta", root.name, root.pid));
    kill_tree(root.pid)?;
    let before: HashSet<u32> = list.iter().map(|x| x.pid).collect();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(500));
        let sys = list_processes();
        for (id, pr) in sys.processes() {
            let name = pr.name().to_string_lossy();
            if before.contains(&id.as_u32()) || !list.iter().any(|x| x.root == p.root && x.name.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let by = pr.parent().and_then(|x| sys.process(x)).map(|x| format!("{} (pid {})", x.name().to_string_lossy(), x.pid())).unwrap_or_else(|| "un programma già chiuso".into());
            return Err(format!("{name} è stato chiuso ma è ripartito con pid {id}: lo ha riavviato {by}. Chiudi prima quel programma."));
        }
    }
    Ok(())
}

#[tauri::command]
async fn kill_process(s: tauri::State<'_, S>, pid: u32) -> Result<(), String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || close_listed(&s, pid).inspect_err(|e| push_log(&s, format!("[desk] errore: {e}")))).await.map_err(|e| e.to_string())?
}

#[derive(Serialize, Clone)]
struct PortUse {
    port: u16,
    role: &'static str,
    /// 0 = the port is free
    pid: u32,
    name: String,
    kind: &'static str,
    /// the model loaded right now by this window
    active: bool,
    closable: bool,
}

/// Who listens on the engine ports of the profiles and on the gateway port.
fn check_ports_inner(s: &App) -> Vec<PortUse> {
    let mut ports: Vec<(u16, &'static str)> = load_profiles(&s.base).iter().map(|p| (p.port, "motore")).collect();
    ports.push((s.settings.lock().unwrap().port, "gateway"));
    ports.sort_unstable();
    ports.dedup_by_key(|p| p.0);

    let netstat = hidden("netstat").arg("-ano").stderr(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let listeners = parse_listeners(&netstat);
    // a stale pid may have been reused by Windows: only a child still held counts as the active model
    let root = s.model.lock().unwrap().child.as_ref().map(|c| c.id());
    let mut sys = sysinfo::System::new();
    sys.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always),
    );
    let procs = sys.processes();
    let ours = root.map(|r| proc_tree(procs, r)).unwrap_or_default();

    let mut out = vec![];
    for (port, role) in ports {
        let mut free = true;
        for &(_, pid) in listeners.iter().filter(|l| l.0 == port) {
            free = false;
            let pr = procs.get(&sysinfo::Pid::from_u32(pid));
            let name = pr.map(|p| p.name().to_string_lossy().to_string()).unwrap_or_else(|| "processo di sistema".into());
            let cmd: Vec<String> = pr.map(|p| p.cmd().iter().map(|a| a.to_string_lossy().to_string()).collect()).unwrap_or_default();
            let active = ours.contains(&pid);
            let (kind, closable) = if pid == std::process::id() {
                ("gateway di Local AI Desk", false)
            } else if active {
                ("modello attivo", true)
            } else if is_desk_model(&cmd, &s.base) {
                ("modello rimasto aperto da Local AI Desk", true)
            } else if ["LocalAIDesk.exe", "StrataDesk.exe"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
                ("altra finestra di Local AI Desk", false)
            } else if is_server_py(&cmd) {
                ("Strata avviato fuori dal programma", false)
            } else {
                ("processo estraneo", false)
            };
            out.push(PortUse { port, role, pid, name, kind, active, closable });
        }
        if free {
            out.push(PortUse { port, role, pid: 0, name: String::new(), kind: "libera", active: false, closable: false });
        }
    }
    out
}

#[tauri::command]
async fn check_ports(s: tauri::State<'_, S>) -> Result<Vec<PortUse>, String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || check_ports_inner(&s)).await.map_err(|e| e.to_string())
}

/// Frees a port, only when its owner is a model launched by this program. The owner is looked up again
/// here, so a stale list in the UI cannot hit another process.
#[tauri::command]
async fn close_port(s: tauri::State<'_, S>, port: u16, pid: u32) -> Result<(), String> {
    let s = s.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(u) = check_ports_inner(&s).into_iter().find(|u| u.port == port && u.pid == pid && u.closable) else {
            return Err(format!("la porta {port} non è occupata da un modello avviato da Local AI Desk: non la chiudo"));
        };
        push_log(&s, format!("[desk] libero la porta {port}: chiudo {} (pid {pid}), {}", u.name, u.kind));
        if u.active {
            stop_model_inner(&s);
        } else {
            // the server and the engine it started; its own launcher (venv python) ends with it
            kill_tree(pid)?;
        }
        let t = Instant::now();
        while !port_free(port) {
            if t.elapsed() > Duration::from_secs(15) {
                return Err(format!("la porta {port} risulta ancora occupata"));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_settings(s: tauri::State<'_, S>, settings: Settings) -> Result<Value, String> {
    let s = s.inner().clone();
    let running = s.gw.lock().unwrap().handle.is_some();
    {
        let mut st = s.settings.lock().unwrap();
        let (last, engine) = (st.last_profile.clone(), st.engine.clone());
        *st = settings;
        st.engine = engine; // changed only by update_activate
        if st.last_profile.is_empty() {
            st.last_profile = last;
        }
        save_settings_file(&s.base, &st);
    }
    if running {
        gw_start(s.clone()).await?;
    }
    Ok(json!({"ok": true}))
}

#[tauri::command]
async fn server_start(s: tauri::State<'_, S>) -> Result<String, String> {
    gw_start(s.inner().clone()).await
}

#[tauri::command]
fn server_stop(s: tauri::State<'_, S>) {
    gw_stop(&s);
}

#[tauri::command]
async fn chat(s: tauri::State<'_, S>, body: Value, best_of: Option<u32>, on_event: Channel<String>) -> Result<(), String> {
    let s = s.inner().clone();
    let (port, name, ready) = active_model(&s);
    if !ready {
        return Err("nessun modello pronto".into());
    }
    let n = best_of.unwrap_or(1).min(8);
    let task = tauri::async_runtime::spawn(async move {
        if n >= 2 {
            // same events as a stream: progress first, then the chosen answer in one piece, its own usage (for the
            // context gauge) and the summary with the discarded answers
            let ev = on_event.clone();
            let (c, b) = best_of_run(&s, port, &name, &body, n, move |k, c| {
                let _ = ev.send(json!({"best_of_progress": {"k": k.min(n), "n": n, "done": c.len(), "seconds": c.iter().map(|x| x.secs).sum::<f64>()}}).to_string());
            })
            .await?;
            let m = &c[b].resp["choices"][0]["message"];
            let _ = on_event.send(json!({"choices": [{"index": 0, "delta": {"reasoning_content": m["reasoning_content"], "content": m["content"]}, "finish_reason": c[b].finish}]}).to_string());
            let _ = on_event.send(json!({"usage": c[b].resp["usage"], "best_of": best_of_info(&c, b, true)}).to_string());
            return Ok(());
        }
        let mut meter = Meter::new(&s, &name);
        let r = s
            .http
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| {
                meter.discard = true;
                e.to_string()
            })?;
        meter.started(&r);
        if !r.status().is_success() {
            let code = r.status();
            return Err(format!("HTTP {code}: {}", r.text().await.unwrap_or_default()));
        }
        let mut st = r.bytes_stream();
        let mut buf: Vec<u8> = Vec::new(); // bytes: a chunk can end in the middle of an accented letter
        while let Some(c) = st.next().await {
            let c = c.map_err(|e| e.to_string())?;
            meter.feed(&c);
            buf.extend_from_slice(&c);
            while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&buf.drain(..=i).collect::<Vec<u8>>()).into_owned();
                if let Some(d) = line.trim().strip_prefix("data:") {
                    let _ = on_event.send(d.trim().to_string());
                }
            }
        }
        Ok(())
    });
    let abort = task.inner().abort_handle();
    CHAT_ABORT.lock().unwrap().replace(abort);
    let res = task.await;
    CHAT_ABORT.lock().unwrap().take();
    match res {
        Ok(r) => r,
        Err(_) => Err("annullato".into()),
    }
}

static CHAT_ABORT: LazyLock<Mutex<Option<tokio::task::AbortHandle>>> = LazyLock::new(|| Mutex::new(None));

#[tauri::command]
fn chat_stop() {
    if let Some(a) = CHAT_ABORT.lock().unwrap().take() {
        a.abort();
    }
}

/// Opens a link of the chat in the default browser.
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !["http://", "https://", "mailto:"].iter().any(|p| url.to_ascii_lowercase().starts_with(p)) {
        return Err("link non valido".into());
    }
    hidden("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// Saves a file of the chat in the Downloads folder, never over an existing one; returns its path.
#[tauri::command]
fn save_download(app: tauri::AppHandle, name: String, text: String) -> Result<String, String> {
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let clean: String = name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = clean.trim_matches(|c| c == '.' || c == ' ');
    let (stem, ext) = clean.rsplit_once('.').map(|(s, e)| (s, format!(".{e}"))).unwrap_or((clean, String::new()));
    for i in 0..1000 {
        let path = dir.join(if i == 0 { format!("{stem}{ext}") } else { format!("{stem} ({i}){ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => return f.write_all(text.as_bytes()).map(|_| path.to_string_lossy().into_owned()).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err("troppi file con lo stesso nome".into())
}

/// The window was asked to close while a job was running and the user was asked too.
static QUIT_ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
fn quit(app: tauri::AppHandle, yes: bool) {
    QUIT_ASKED.store(false, std::sync::atomic::Ordering::SeqCst);
    if yes {
        app.exit(0);
    }
}

#[tauri::command]
fn lan_ips() -> Vec<String> {
    // the local address used for outbound traffic, i.e. the LAN IP to give to other machines
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| {
            u.connect("192.168.1.1:80")?;
            u.local_addr()
        })
        .map(|a| vec![a.ip().to_string()])
        .unwrap_or_default()
}

// ---------------------------------------------------------------- main

fn new_state(base: PathBuf, settings: Settings) -> S {
    Arc::new(App {
        base,
        settings: Mutex::new(settings),
        model: Mutex::new(Model { child: None, pid: 0, profile: None, status: "off", since: Instant::now(), error: String::new(), gen: 0, ctx: 0 }),
        logs: Mutex::new(Logs { lines: VecDeque::new(), next: 0 }),
        stats: Mutex::new(Stats::default()),
        mon: Mutex::new(Mon::default()),
        gw: Mutex::new(Gw::default()),
        sys: Mutex::new(sysinfo::System::new()),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        upd: Mutex::new(update::Upd::default()),
        tokens: Mutex::new(Tokens { since: now_hms(), models: Vec::new() }),
    })
}

fn main() {
    let base = base_dir();
    let settings: Settings = std::fs::read_to_string(base.join("settings.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let autostart = settings.autostart_server;
    let state = new_state(base, settings);
    monitor_loop(state.clone());
    let app = tauri::Builder::default()
        .manage(state.clone())
        .setup(move |app| {
            if autostart {
                let s = app.state::<S>().inner().clone();
                tauri::async_runtime::spawn(async move {
                    let _ = gw_start(s).await;
                });
            }
            Ok(())
        })
        .on_window_event(|w, ev| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
                // a second request closes anyway: the page may not be answering
                if update::running(w.state::<S>().inner()) && !QUIT_ASKED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    api.prevent_close();
                    if let Some(v) = w.get_webview_window(w.label()) {
                        let _ = v.eval("askQuit()");
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state, list_profiles, set_context, load_model, stop_model, precheck, kill_process, check_ports, close_port, save_settings, server_start, server_stop, chat, chat_stop, open_url, save_download, lan_ips, quit,
            update::update_overview, update::update_check, update::update_build, update::update_bench, update::update_cancel, update::update_pause, update::update_dismiss, update::update_remove, update::update_activate,
            models::models_overview, models::models_catalog, models::models_search, models::models_inspect, models::models_plan, models::models_install, models::models_delete,
            machine::machine_overview, machine::machine_setup, machine::machine_install, machine::machine_tune, machine::machine_tune_switch
        ])
        .build(tauri::generate_context!())
        .expect("tauri app");
    app.run(move |_, ev| {
        if let tauri::RunEvent::Exit = ev {
            update::cancel(&state);
            stop_model_inner(&state);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tokens counted for one answer, fed in 7-byte pieces: (input, cached, output, unreported).
    fn metered(sse: bool, body: &str) -> (u64, u64, u64, u64) {
        let s = new_state(std::env::temp_dir(), Settings::default());
        let mut m = Meter::new(&s, "x");
        m.sse = sse;
        body.as_bytes().chunks(7).for_each(|b| m.feed(b));
        drop(m);
        let t = s.tokens.lock().unwrap();
        assert_eq!((t.models.len(), t.models[0].requests), (1, 1));
        let r = &t.models[0];
        (r.input, r.cached, r.output, r.unreported)
    }

    #[test]
    fn tokens_of_every_api() {
        let strata = r#"{"choices":[{"delta":{}}],"usage":{"prompt_tokens":100,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":80}},"timings":{"prompt_n":20,"predicted_n":50}}"#;
        assert_eq!(metered(false, strata), (100, 80, 50, 0));
        // usage twice in a stream is still one request; an answer that talks about "usage" is not a count
        let talk = r#"{"choices":[{"delta":{"content":"\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":9}"}}],"usage":null}"#;
        assert_eq!(metered(true, &format!(": keep-alive\n\ndata: {talk}\n\ndata: {strata}\n\ndata: {strata}\n\ndata: [DONE]\n\n")), (100, 80, 50, 0));
        // llama-server without include_usage: only the timings
        assert_eq!(metered(true, "data: {\"choices\":[],\"timings\":{\"cache_n\":80,\"prompt_n\":20,\"predicted_n\":50}}\n\n"), (100, 80, 50, 0));
        let start = r#"{"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":0}}}"#;
        let delta = r#"{"type":"message_delta","usage":{"input_tokens":1,"cache_creation_input_tokens":19,"cache_read_input_tokens":80,"output_tokens":50}}"#;
        assert_eq!(metered(true, &format!("event: message_start\ndata: {start}\n\nevent: message_delta\ndata: {delta}\n\n")), (100, 80, 50, 0));
        assert_eq!(metered(true, "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"input_tokens_details\":{\"cached_tokens\":80},\"output_tokens\":50}}}\n\n"), (100, 80, 50, 0));
        // interrupted: what is known is counted, the rest is reported as missing
        assert_eq!(metered(true, &format!("data: {start}\n\n")), (100, 0, 0, 1));
        assert_eq!(metered(true, "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n"), (0, 0, 0, 1));
    }

    #[test]
    fn only_generating_endpoints_are_counted() {
        for p in ["/v1/chat/completions", "/v1/completions?x=1", "/v1/messages", "/v1/responses"] {
            assert!(generates(p), "{p}");
        }
        for p in ["/v1/messages/count_tokens", "/v1/embeddings", "/v1/responses/abc/cancel"] {
            assert!(!generates(p), "{p}");
        }
    }

    const SIZES: [u64; 4] = [32768, 65536, 131072, 262144];

    fn count(args: &[Value], flag: &str) -> usize {
        args.iter().filter(|a| a.as_str() == Some(flag)).count()
    }

    fn real_profiles() -> Vec<Profile> {
        let p = load_profiles(Path::new(DEFAULT_BASE));
        assert!(!p.is_empty(), "profiles.json not found in {DEFAULT_BASE}");
        p
    }

    /// A stand-in for the Ollama tray app: starts a child and starts it again whenever it ends.
    fn supervisor() -> (Child, impl Fn() -> Vec<u32>) {
        let c = hidden("powershell").args(["-NoProfile", "-Command", "while($true){ Start-Process ping -ArgumentList '-n','600','127.0.0.1' -NoNewWindow -Wait }"]).stdout(Stdio::null()).spawn().unwrap();
        let root = c.id();
        let pings = move || {
            let sys = list_processes();
            proc_tree(sys.processes(), root).into_iter().filter(|p| sys.process(sysinfo::Pid::from_u32(*p)).is_some_and(|x| x.name().to_string_lossy().eq_ignore_ascii_case("ping.exe"))).collect::<Vec<_>>()
        };
        (c, pings)
    }

    fn wait_for(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn kill_tree_beats_a_supervisor() {
        let (mut c, pings) = supervisor();
        wait_for("child", || !pings().is_empty());
        let first = pings();
        // the reported fault: ending only the child gets it back with another pid
        kill_tree(first[0]).unwrap();
        wait_for("child started again", || pings().iter().any(|p| *p != first[0]));
        kill_tree(c.id()).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        assert!(pings().is_empty());
        let _ = c.wait();
        assert!(kill_tree(c.id()).is_ok(), "already closed is not an error");
    }

    #[test]
    fn suspended_tree_stops_and_goes_on() {
        let f = std::env::temp_dir().join(format!("desk-pause-{}", std::process::id()));
        let mut c = hidden("cmd").args(["/d", "/c", "powershell", "-NoProfile", "-Command", &format!("while($true){{ Add-Content '{}' x; Start-Sleep -Milliseconds 50 }}", f.display())]).spawn().unwrap();
        let len = || std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
        wait_for("writes", || len() > 0);
        suspend_tree(c.id(), true);
        let a = len();
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(len(), a, "still running while paused");
        suspend_tree(c.id(), false);
        wait_for("goes on", || len() > a);
        suspend_tree(c.id(), true);
        kill_tree(c.id()).unwrap(); // a paused job can be stopped
        let _ = c.wait();
        let _ = std::fs::remove_file(&f);
    }

    /// ollama.exe leads to its tray app, a llama-server started by Ollama too; unrelated programs lead to themselves.
    #[test]
    fn the_program_that_restarts_it_is_found() {
        let l = HashMap::from([(10, Some(1)), (20, Some(10)), (30, Some(20)), (40, Some(2)), (50, None)]);
        assert_eq!([10, 20, 30, 40, 50, 60].map(|p| top_of(p, &l)), [10, 10, 10, 40, 50, 60]);
        assert_eq!(top_of(1, &HashMap::from([(1, Some(2)), (2, Some(1))])), 2);
    }

    #[test]
    fn listeners_from_netstat() {
        let t = "  Proto  Indirizzo locale  Indirizzo esterno  Stato  PID\r\n  TCP    127.0.0.1:8080   0.0.0.0:0   LISTENING  42\r\n  TCP    [::]:8080   [::]:0   LISTENING  42\r\n  TCP    127.0.0.1:8080   127.0.0.1:5000   ESTABLISHED  42\r\n  TCP    0.0.0.0:1234   0.0.0.0:0   IN ASCOLTO  7\r\n  UDP    0.0.0.0:1234   *:*   9\r\n";
        assert_eq!(parse_listeners(t), vec![(1234, 7), (8080, 42)]);
    }

    /// Only a server.py whose --config is in our runtime folder may be closed.
    #[test]
    fn only_models_launched_here_are_ours() {
        let base = Path::new(r"C:\AI\qwen-studio");
        let c = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(is_desk_model(&c(&["python.exe", r"serve\server.py", "--engine", "strata", "--config", r"C:\AI\qwen-studio\runtime\iq3xxs-262144.json", "--port", "8080"]), base));
        assert!(is_desk_model(&c(&["python.exe", "serve/server.py", "--config", "c:/ai/QWEN-studio/runtime/x.json"]), base));
        // launched from a .bat
        assert!(!is_desk_model(&c(&["python.exe", r"serve\server.py", "--config", r"C:\AI\strata-tuned\terminal\strata.json"]), base));
        assert!(!is_desk_model(&c(&["python.exe", r"serve\server.py", "--config", r"C:\AI\qwen-studio\runtime\..\x.json"]), base));
        assert!(!is_desk_model(&c(&["llama-server.exe", "--config", r"C:\AI\qwen-studio\runtime\x.json"]), base));
        assert!(!is_desk_model(&c(&["python.exe", r"serve\server.py", "--config"]), base));
        assert!(!is_desk_model(&[], base));
    }

    /// Every real profile, every size: the right flag once with the size, the other engine's flag absent,
    /// all other arguments kept, extras applied without duplicates.
    #[test]
    fn derived_config_for_every_profile_and_size() {
        for p in real_profiles() {
            let orig = read_config(&p).unwrap_or_else(|| panic!("{}: config not readable", p.id));
            let mut ctx = resolve_context(&p, Some(&orig));
            let exe = orig["exe"].as_str().unwrap().to_lowercase();
            assert_eq!(ctx.arg, if exe.contains("q4-lite") { "--max-ctx" } else if exe.contains("nemochonk") { "--ctx" } else if exe.contains("llama-server") { "--ctx-size" } else { "--max-context" }, "{}: wrong flag", p.id);
            ctx.choices = SIZES.to_vec();
            for size in SIZES {
                // synthetic extras: one replacing an existing option, one new valued, one bare
                ctx.extra_args.insert(size.to_string(), vec!["--kv".into(), "int8".into(), "--test-extra".into(), "7".into(), "--test-flag".into()]);
                ctx.extra_env.insert(size.to_string(), HashMap::from([("STRATA_TEST_ENV".to_string(), size.to_string())]));
                let d = derive_config(&orig, &ctx, size);
                let args = d["args"].as_array().unwrap();
                assert_eq!(count(args, &ctx.arg), 1, "{} {size}: flag count", p.id);
                assert_eq!(arg_value(args, &ctx.arg).unwrap(), size.to_string(), "{} {size}", p.id);
                let other = CTX_FLAGS.iter().find(|f| **f != ctx.arg).unwrap();
                assert_eq!(count(args, other), 0, "{} {size}: other engine's flag", p.id);
                assert_eq!(count(args, "--kv"), 1, "{} {size}: --kv duplicated", p.id);
                assert_eq!(arg_value(args, "--kv").as_deref(), Some("int8"));
                assert_eq!(arg_value(args, "--test-extra").as_deref(), Some("7"));
                assert_eq!(count(args, "--test-flag"), 1);
                assert_eq!(d["env"]["STRATA_TEST_ENV"], size.to_string());
                // nothing else lost: every original option is still there
                for a in orig["args"].as_array().unwrap().iter().filter_map(|a| a.as_str()).filter(|a| a.starts_with("--")).filter(|a| !ctx.remove_args.get(&size.to_string()).map(|r| r.iter().any(|x| x == a)).unwrap_or(false)) {
                    assert!(count(args, a) >= 1, "{} {size}: lost {a}", p.id);
                }
                // args_written follows the context but gets no extras
                if let Some(w) = d["args_written"].as_array() {
                    if count(orig["args_written"].as_array().unwrap(), &ctx.arg) > 0 {
                        assert_eq!(arg_value(w, &ctx.arg).unwrap(), size.to_string());
                    }
                    assert_eq!(count(w, "--test-flag"), 0);
                }
                // the original is untouched in memory too
                assert_ne!(d, orig);
            }
        }
    }

    /// The real blocks: defaults match the configs, no extras set yet.
    #[test]
    fn real_context_defaults_match_configs() {
        for p in real_profiles() {
            let orig = read_config(&p).unwrap();
            let ctx = resolve_context(&p, Some(&orig));
            let cur: u64 = arg_value(orig["args"].as_array().unwrap(), &ctx.arg).unwrap().parse().unwrap();
            assert_eq!(ctx.default, cur, "{}: default differs from the config", p.id);
            assert!(ctx.choices.contains(&ctx.default));
        }
    }

    /// The real blocks of profiles.json, every offered size: context once, extras once, removed flags gone.
    #[test]
    fn real_blocks_every_choice() {
        for p in real_profiles() {
            let orig = read_config(&p).unwrap();
            let ctx = resolve_context(&p, Some(&orig));
            for &size in &ctx.choices {
                let k = size.to_string();
                let d = derive_config(&orig, &ctx, size);
                let args = d["args"].as_array().unwrap();
                assert_eq!(count(args, &ctx.arg), 1, "{} {size}", p.id);
                assert_eq!(arg_value(args, &ctx.arg).unwrap(), k);
                for f in ctx.remove_args.get(&k).into_iter().flatten() {
                    assert_eq!(count(args, f), 0, "{} {size}: {f} not removed", p.id);
                    if let Some(w) = d["args_written"].as_array() {
                        assert_eq!(count(w, f), 0, "{} {size}: {f} left in args_written", p.id);
                    }
                }
                for (f, v) in arg_pairs(ctx.extra_args.get(&k).map(|v| v.as_slice()).unwrap_or(&[])) {
                    assert_eq!(count(args, &f), 1, "{} {size}: {f} count", p.id);
                    if let Some(v) = v {
                        assert_eq!(arg_value(args, &f).unwrap(), v);
                    }
                }
            }
        }
    }

    #[test]
    fn best_of_keeps_shortest_untruncated() {
        let c = |f: &str, t| Cand { resp: Value::Null, finish: f.into(), toks: t, secs: 0.0 };
        assert_eq!(pick_best(&[c("stop", 900), c("length", 100), c("stop", 300)]), 2);
        assert_eq!(pick_best(&[c("length", 6144), c("length", 4000)]), 1);
        let h = HeaderValue::from_static("4");
        assert_eq!(best_of_n(&json!({"best_of": 3}), Some(&h)), 3);
        assert_eq!(best_of_n(&json!({}), Some(&h)), 4);
        assert_eq!(best_of_n(&json!({"best_of": 50}), None), 8);
        assert_eq!(best_of_n(&json!({}), None), 1);
    }

    #[test]
    fn remove_args_drop_flag_and_value() {
        let orig = json!({"exe": "strata.exe", "args": ["--max-context", "131072", "--kv-grow", "--kv-resident", "1024", "--kv", "int8"], "args_written": ["--max-context", "131072", "--kv-grow"]});
        let mut ctx = Context { default: 131072, choices: vec![131072, 262144], arg: "--max-context".into(), ..Default::default() };
        ctx.remove_args.insert("262144".into(), vec!["--kv-grow".into(), "--kv-resident".into()]);
        ctx.extra_args.insert("262144".into(), vec!["--kv-resident".into(), "32768".into()]);
        let d = derive_config(&orig, &ctx, 262144);
        let a = d["args"].as_array().unwrap();
        assert_eq!(count(a, "--kv-grow"), 0);
        assert_eq!(count(a, "--kv-resident"), 1);
        assert_eq!(arg_value(a, "--kv-resident").as_deref(), Some("32768"));
        assert_eq!(arg_value(a, "--kv").as_deref(), Some("int8"));
        assert_eq!(count(d["args_written"].as_array().unwrap(), "--kv-grow"), 0);
        assert_eq!(arg_value(a, "--max-context").as_deref(), Some("262144"));
    }

    #[test]
    fn missing_flag_is_added_and_block_defaults() {
        let orig = json!({"exe": "C:/x/strata-q4-lite.exe", "args": ["--model", "m.strata", "--kv", "int8"], "env": {}});
        let p = Profile { id: "t".into(), name: "t".into(), note: String::new(), expected_tps: 0.0, exe: String::new(), args: vec![], cwd: String::new(), env: HashMap::new(), port: 1, log: String::new(), context: None, aliases: vec![] };
        let ctx = resolve_context(&p, Some(&orig));
        assert_eq!(ctx.arg, "--max-ctx");
        assert_eq!(ctx.choices, vec![ctx.default]);
        let d = derive_config(&orig, &ctx, 65536);
        assert_eq!(arg_value(d["args"].as_array().unwrap(), "--max-ctx").as_deref(), Some("65536"));
        assert_eq!(count(d["args"].as_array().unwrap(), "--kv"), 1);
    }

    #[test]
    fn prepare_run_writes_runtime_copy_only() {
        let base = std::env::temp_dir().join(format!("strata-desk-test-{}", std::process::id()));
        for p in real_profiles() {
            let cfg_path = config_path(&p).unwrap();
            let before = std::fs::read(&cfg_path).unwrap();
            let ctx = resolve_context(&p, read_config(&p).as_ref());
            let run = prepare_run(&base, &p, ctx.default, None).unwrap();
            let derived = config_path(&run).unwrap();
            assert!(derived.ends_with(&format!("{}-{}.json", p.id, ctx.default)));
            assert!(Path::new(&derived).starts_with(base.join("runtime")));
            assert_eq!(std::fs::read(&cfg_path).unwrap(), before, "{}: original config changed", p.id);
            assert!(prepare_run(&base, &p, 12345, None).is_err(), "size outside choices must be refused");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
