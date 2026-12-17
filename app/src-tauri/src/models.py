"""Strata Desk: model catalogue, download, preparation and removal. Embedded in the app and run by it.

    models.py <base> overview | catalog | search TEXT | inspect REPO | plan ID      one JSON object on stdout
    models.py <base> install SPEC-JSON | delete ID                                  progress lines on stdout
    models.py --self-test

Everything read from the network is data: the catalogue is parsed from Strata's source, never executed, every
file comes from huggingface.co and is checked against its SHA-256 before it is used.
"""
import ast, hashlib, json, os, re, shutil, struct, subprocess, sys, tempfile, time, urllib.parse
from pathlib import Path

STOCK = Path(r"C:\AI\strata-tuned")
VERSIONS = Path(r"C:\AI\strata-versions")
DATA = Path(os.environ.get("STRATA_DESK_DATA", r"C:\AI\Strata-data"))
M = DATA / "models" / "qwen4-35b-a3b"
DESK = M / "desk"                               # one folder per model installed from here
PLE = M / "Qwen4-35B-A3B-PLE-Q4.gguf"
EXPERTS = M / "gsq-rco" / "expert-profile-40x256.bin"
VOCAB = M / "gsq-rco" / "mtp-rt-blk40"
HF_DIR = M / "main" / "compact" / "hf"
TOKENIZER = M / "main" / "compact" / "pack" / "tokenizer"
DFLASH2 = DATA / "dflash2" / "qwen4-35b-a3b-dflash2.q4_0-selq4.pack"
SHARED = [PLE, EXPERTS, VOCAB, HF_DIR, TOKENIZER, DFLASH2.parent]      # used by every install: never deleted
REPO = "Niko1221/Strata"
HF = "https://huggingface.co"
GB = 1e9
# profiles made by hand before this manager existed: the published file each one comes from
BY_HAND = {"Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-00001-of-00002.gguf": "iq3xxs", "Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-abliterated-00001-of-00002.gguf": "unc-sc117",
           "Qwen4-35B-A3B-Uncensored-Heretic-v3-GSQ-RCO-IQ3_XXS-00001-of-00002.gguf": "unc-heretic", "Qwen4-35B-A3B-Compact-v3.strata": "compact",
           "Qwen4-35B-A3B-Balanced.strata": "balanced", "Qwen4-35B-A3B-Compact-abliterated.strata": "unc-compact", "Qwen4-35B-A3B-Balanced-abliterated.strata": "unc-balanced"}


class Stop(Exception):
    pass


# ---------------------------------------------------------------- network

def curl(url, *extra):
    r = subprocess.run(["curl.exe", "-fsSL", "--proto", "=https", "--max-time", "40", "--retry", "2", "-A", "strata-desk", *extra, url], capture_output=True)
    if r.returncode:
        raise Stop(f"{urllib.parse.urlsplit(url).hostname} non risponde: {r.stderr.decode('utf-8', 'replace').strip()[:200]}")
    return r.stdout


def valid_repo(repo):
    if not re.fullmatch(r"[A-Za-z0-9][\w.-]{0,95}/[A-Za-z0-9][\w.-]{0,95}", repo) or ".." in repo:
        raise Stop("nome di repository non valido")
    return repo


def valid_file(path):
    if not re.fullmatch(r"[\w.+-]+(/[\w.+-]+){0,4}", path) or ".." in path or not path.endswith((".gguf", ".strata")):
        raise Stop(f"nome di file non valido: {path[:80]}")
    return path


def hf_files(repo, rev="main"):
    """path -> (size, sha256) of the model files of a repository."""
    out = {}
    for e in json.loads(curl(f"{HF}/api/models/{valid_repo(repo)}/tree/{urllib.parse.quote(rev, safe='')}?recursive=true")):
        if e.get("type") == "file" and e["path"].endswith((".gguf", ".strata")) and (e.get("lfs") or {}).get("oid"):
            out[e["path"]] = (int(e["size"]), e["lfs"]["oid"])
    return out


# ---------------------------------------------------------------- catalogue

def constants(src):
    """The literal module-level assignments of a Python source, evaluated without running it."""
    env = {}

    def ev(n):
        if isinstance(n, ast.Constant):
            return n.value
        if isinstance(n, ast.Name):
            return env[n.id]
        if isinstance(n, ast.Tuple):
            return tuple(ev(x) for x in n.elts)
        if isinstance(n, ast.List):
            return [ev(x) for x in n.elts]
        if isinstance(n, ast.Dict):
            d = {}
            for k, v in zip(n.keys, n.values):
                if k is None:
                    d.update(ev(v))
                else:
                    d[ev(k)] = ev(v)
            return d
        if isinstance(n, ast.Subscript):
            s = n.slice
            return ev(n.value)[slice(*(x and ev(x) for x in (s.lower, s.upper, s.step))) if isinstance(s, ast.Slice) else ev(s)]
        if isinstance(n, ast.BinOp):
            a, b = ev(n.left), ev(n.right)
            if isinstance(n.op, ast.Add):
                return a + b
            if isinstance(n.op, ast.Mult) and all(isinstance(x, (int, float)) for x in (a, b)):
                return a * b
            if isinstance(n.op, ast.Pow) and a == 2 and 0 <= b <= 64:
                return a ** b
        if isinstance(n, ast.UnaryOp) and isinstance(n.op, ast.USub):
            return -ev(n.operand)
        if isinstance(n, ast.Call) and getattr(n.func, "id", "") == "hf" and len(n.args) == 1:
            return ev(n.args[0])                    # hf("owner/name"): the repository
        raise ValueError

    for s in ast.parse(src).body:
        t = s.targets[0] if isinstance(s, ast.Assign) else s.target if isinstance(s, ast.AnnAssign) else None
        if isinstance(t, ast.Name) and s.value is not None:
            try:
                env[t.id] = ev(s.value)
            except Exception:
                pass                                # computed at run time over there: not part of the tables read here
    return env


def version(v):
    return tuple(int(x) for x in re.findall(r"\d+", v or "")[:4])


def engines():
    """[(version, folder)] of the strata.exe builds, the tuned one first, then the updates from the newest."""
    out = []
    for d in [STOCK, *sorted(VERSIONS.glob("v*"), key=lambda p: version(p.name), reverse=True)]:
        exe = d / "build-sm89" / "strata.exe"
        if exe.is_file():
            r = subprocess.run([str(exe), "--version"], capture_output=True, text=True, timeout=30)
            out.append((version(r.stdout), d))
    return out


def engine_for(need):
    """The tuned build when it can run the model, else the newest installed one that can."""
    return next((d for v, d in engines() if v >= version(need)), None)


def fit(kind, size):
    """How a model sits on this PC (RTX 4060 Ti 16 GB, 32 GB RAM): (level, words, expected tok/s). Sizes in bytes.
    The limits come from the profiles measured here: IQ3_XXS (15.5 GB, all on the card) and Balanced (22.6 GB)."""
    if kind == "q36":
        return ("ok", "esperti in parte in RAM: tiene occupati circa 19 GB", 60) if size <= 23.5 * GB else ("no", "non entra nei 32 GB di RAM", 0)
    if kind == "compact":
        return ("best", "quasi tutto in VRAM", 103)
    if kind == "gguf" and size <= 15.7 * GB:
        return ("best", "tutto in VRAM", 130)
    if kind == "gguf" and size <= 17.3 * GB:
        return ("ok", "una piccola parte in RAM", 110)
    if size <= 25 * GB:
        return ("ok", "esperti in parte in RAM: più lento, qualità più alta", 56)
    if size <= 29 * GB:
        return ("slow", "quasi metà in RAM: lento e con poca RAM libera", 40)
    return ("no", "troppo grande per 16 GB di VRAM e 32 GB di RAM", 0)


def disk_need(kind, size):
    """Free bytes an install needs at its peak, download included."""
    return int({"gguf": 2 * size + 3 * GB, "strata": size + 9 * GB, "compact": size, "q36": size}[kind])


def catalog_rows(fam, setup):
    rows = []

    def add(build, kind, title, repo, rev, path, pin, about="", need=""):
        rows.append({"build": build, "kind": kind, "title": title, "repo": repo, "rev": rev, "path": path, "size": pin[0], "sha256": pin[1],
                     "about": about, "need": need, "unc": bool(re.search("abliterat|uncensor", build, re.I))})

    need = fam.get("ENGINE_FEATURE_MIN", {})
    for build, q in fam["GGUF_QUANTS"].items():
        if "cuda" not in q.get("backends", ("cuda",)):
            continue
        name = q["shard1"][0]
        kq = build in fam.get("KQ_BUILDS", ())
        add(build, "gguf", q["title"], q.get("repo", fam["GGUF_REPO"]), q.get("revision", fam["GGUF_REVISION"]), q.get("remote", f"{build}/{name}"), q["shard1"][1:],
            q.get("hint", ""), need.get("gsq_kq" if kq else "gsq_rco", "") if q.get("mtp_in_file") else "")
    for build in fam["BUILDS"]:
        name = fam["MODEL_FILES"][build]
        add(build, "compact" if build == "Compact" else "strata", f"{build} (.strata)", "strata-engine/Qwen4-35B-A3B-Strata", "main",
            fam["REMOTE_NAMES"].get(name, name), fam["FILES"][name], fam.get("BUILD_ABOUT", {}).get(build, ""))
    for f in setup.get("OWN_PATH_FAMILIES", {}).values():
        for q, d in f["models"].items():
            name = f["file"].format(q=q)
            add(f["tag"] + q, "q36", f"{f['title']} {q}", f["hf"], setup["HF_REVISIONS"].get(f["hf"], "main"), name, f["sha256"][name], d.get("about", ""))
    return rows


def catalog():
    note, tag, src = "", "", {}
    try:
        tag = json.loads(curl(f"https://api.github.com/repos/{REPO}/releases/latest"))["tag_name"]
        if not re.fullmatch(r"v\d+(\.\d+){1,3}", tag):
            raise Stop("versione di Strata non riconosciuta")
        raw = f"https://raw.githubusercontent.com/{REPO}/{tag}/terminal/"
        src = {n: curl(raw + n).decode("utf-8") for n in ("strata_control/qwen4_family.py", "setup.py")}
        others = [e["name"] for e in json.loads(curl(f"https://api.github.com/repos/{REPO}/contents/terminal/strata_control?ref={tag}")) if re.fullmatch(r"\w+_family\.py", e["name"])]
        titles = [constants(curl(raw + "strata_control/" + n).decode("utf-8")).get("TITLE") for n in others if n != "qwen4_family.py"]
        rows = catalog_rows(constants(src["strata_control/qwen4_family.py"]), constants(src["setup.py"]))
    except (Stop, KeyError, TypeError, ValueError, SyntaxError) as e:
        note = f"Catalogo in linea non leggibile ({e}): mostro quello della copia locale di Strata."
        tag, titles = "copia locale", []
        t = STOCK / "terminal"
        src = {n: (t / n).read_text("utf-8") for n in ("strata_control/qwen4_family.py", "setup.py")}
        rows = catalog_rows(constants(src["strata_control/qwen4_family.py"]), constants(src["setup.py"]))
    setup = constants(src["setup.py"])
    titles += [f.get("title") for f in setup.get("FAMILIES", {}).values()]
    return {"tag": tag, "note": note, "rows": rows, "others": sorted({t for t in titles if t})}


def decorate(rows, base):
    """What the list shows next to each file: how it runs here, engine, whether it is already installed."""
    free = shutil.disk_usage(DATA).free
    eng, have = engines(), installed(base)
    ids = {p["id"] for p in profiles(base)}
    for r in rows:
        r["level"], r["fit"], r["tps"] = fit(r["kind"], r.get("trunk", r["size"]))
        r["disk"] = disk_need(r["kind"], r["size"])
        r["blocked"] = r.get("blocked", "")
        if r["level"] == "no":
            r["blocked"] = r["blocked"] or r["fit"]
        elif r["need"] and not any(v >= version(r["need"]) for v, _ in eng):
            r["blocked"] = r["blocked"] or f"serve il motore Strata {r['need']} o più recente: installalo dalla scheda Aggiornamenti"
        elif free < r["disk"] + 10 * GB:
            r["blocked"] = r["blocked"] or f"spazio insufficiente: servono {(r['disk'] + 10 * GB) / GB:.0f} GB liberi"
        mine = next((h for h in have if h["sha256"] == r["sha256"] or (h["repo"], h["path"]) == (r["repo"], r["path"])), None)
        hand = BY_HAND.get(Path(r["path"]).name)
        r["installed"] = mine["id"] if mine else hand if hand in ids else ""
        r["update"] = bool(mine and mine["sha256"] != r["sha256"])
    # the largest file that still runs entirely on the card
    best = max((r for r in rows if r["level"] == "best" and r["kind"] == "gguf" and not r["unc"] and not r["blocked"]), key=lambda r: r["size"], default=None)
    for r in rows:
        r["recommended"] = r is best
    return rows


# ---------------------------------------------------------------- Hugging Face

FAMILY_RE = re.compile(r"qwen-?4-35b-a3b|qwen3\.6-35b-a3b|ornith-1\.5-35b", re.I)


def search(text):
    text = text.strip()[:100]
    seen = {}
    for q in ([text] if FAMILY_RE.search(text) else [f"Qwen4-35B-A3B {text}", f"Qwen3.6-35B-A3B {text}"]):
        for tag in ("gguf", "strata"):
            url = f"{HF}/api/models?" + urllib.parse.urlencode({"search": q.strip(), "filter": tag, "sort": "downloads", "limit": 60})
            for m in json.loads(curl(url)):
                if FAMILY_RE.search(m["id"]) or any(FAMILY_RE.search(t) for t in m.get("tags", []) if t.startswith("base_model:")):
                    seen[m["id"]] = {"repo": m["id"], "downloads": m.get("downloads", 0), "likes": m.get("likes", 0), "strata": "strata" in m.get("tags", [])}
    return {"repos": sorted(seen.values(), key=lambda m: -m["downloads"])[:80]}


def intake(tools, repo, rev):
    """Strata's own compatibility check: reads only the headers of the GGUF files."""
    with tempfile.TemporaryDirectory() as d:
        out = Path(d) / "r.json"
        r = subprocess.run([sys.executable, str(tools / "qwen4_intake.py"), "--hf", repo, "--rev", rev, "--out", str(out), "--no-tokenizer-build", "--quiet", "--threads", "24"],
                           capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=300)
        if not out.is_file():
            raise Stop(f"controllo dei file non riuscito: {(r.stderr or r.stdout).strip()[-200:]}")
        return json.loads(out.read_text("utf-8"))["sets"]


# qwen4_intake does not know it yet, but the engine reads these (q36_engine.cu, upload_f32)
SMALL_K = re.compile(r"cuda/hip: small (Q[3-6]_K|IQ4_XS) ")


def blockers(s):
    """Why a set of files cannot run on the NVIDIA engine ([] = it can)."""
    if s.get("family") not in ("qwen4exp", "qwen35moe"):
        return ["architettura non supportata"]
    b = [x for x in s["verdict"]["blockers"] if not x.startswith("split set incomplete") and not (s["family"] == "qwen35moe" and SMALL_K.match(x))]
    if s["family"] == "qwen4exp" and s.get("shape") != "q4_lite":
        b.append("forma del modello diversa da Qwen4-35B-A3B")
    if not (s.get("layout") or {}).get("ok", True) and not b:
        b.append("struttura dei tensori non riconosciuta")
    return b


KQ_ENGINE = "0.1.81"                              # ENGINE_FEATURE_MIN["gsq_kq"] of the catalogue
PLE_BYTES = {"IQ4_NL": 11.52 * GB, "Q4_0": 11.52 * GB, "Q5_1": 15.36 * GB, "Q8_0": 21.76 * GB, "BF16": 40.96 * GB}


def inspect(repo):
    info = json.loads(curl(f"{HF}/api/models/{valid_repo(repo)}"))
    rev, files, rows = info["sha"], hf_files(repo, info["sha"]), []
    short = repo.split("/")[1]

    def add(path, kind, title, trunk=None, need="", blocked=""):
        size, sha = files[path]
        rows.append({"build": "", "kind": kind, "title": title, "repo": repo, "rev": rev, "path": path, "size": size, "sha256": sha, "about": "", "need": need,
                     "blocked": blocked, "unc": bool(re.search("abliterat|uncensor|heretic|unbound|obliterat|unfiltered", path + repo, re.I)), **({"trunk": trunk} if trunk else {})})

    known = constants((STOCK / "terminal/strata_control/qwen4_family.py").read_text("utf-8"))
    tiers = [(n.split("-")[-1].split(".")[0], s) for t in ("FILES", "FILES_V2") for n, (s, _) in known[t].items() if n in known["MODEL_FILES"].values()]
    for path, (size, _) in files.items():
        if path.endswith(".strata") and size > 5 * GB:
            tier = next((t for t, s in tiers if abs(size - s) < 0.01 * s), None)
            add(path, "compact" if tier == "Compact" else "strata", Path(path).name, blocked="" if tier else "formato .strata non riconosciuto")
    if any(p.endswith(".gguf") for p in files):
        stock, newer = intake(STOCK / "terminal/tools", repo, rev), None
        for i, s in enumerate(stock):
            first = next((f for f in s.get("files", []) if not f.get("split_no")), None)
            if not first or first["size"] < 5 * GB or first["name"] not in files or s.get("architecture") not in ("qwen4exp", "qwen35moe"):
                continue
            kind, why, need = "q36" if s["family"] == "qwen35moe" else "gguf", blockers(s), ""
            if why and kind == "gguf" and len(engines()) > 1:
                v, d = engines()[1]
                newer = newer or intake(d / "terminal/tools", repo, rev)
                if len(newer) == len(stock) and not blockers(newer[i]):
                    why, need = [], ".".join(map(str, v))
            if kind == "gguf" and not why and first.get("tensors", 0) < 900:
                why = ["il primo file non contiene tutto il modello"]
            if kind == "q36" and len(s["files"]) > 1 and not why:
                why = ["modello diviso in più file: non gestito"]
            # the small K-quants passed the check before the engine really had them
            if kind == "gguf" and any({c["gate"], c["up"], c["down"]} & {"Q2_0", "Q2_K", "Q3_K"} for c in s.get("quant", {}).get("expert_combinations", [])):
                need = max(need, KQ_ENGINE, key=version)
            # a file that carries the word table too: it stays out of VRAM, so it does not count for the fit
            trunk = None
            if kind == "gguf" and len(s["files"]) == 1 and first.get("tensors") == 912:
                tables = [PLE_BYTES[t] for t in s["quant"]["roles"].get("token_embedding", {}) if first["size"] - PLE_BYTES.get(t, 1e15) > 8 * GB]
                trunk = int(first["size"] - max(tables, default=0))
            add(first["name"], kind, Path(first["name"]).name, trunk, need, why[0] if why else "")
    return {"repo": repo, "name": short, "license": next((t[8:] for t in info.get("tags", []) if t.startswith("license:")), ""), "gated": bool(info.get("gated")), "rows": rows}


# ---------------------------------------------------------------- installed models

def read_json(p, default=None):
    try:
        return json.loads(Path(p).read_text("utf-8-sig"))
    except (OSError, ValueError):
        return default


def write_json(p, v):
    tmp = Path(f"{p}.tmp")
    tmp.write_text(json.dumps(v, indent=2, ensure_ascii=False) + "\n", "utf-8")
    os.replace(tmp, p)


def profiles(base):
    v = read_json(Path(base) / "profiles.json")
    if not v:
        raise Stop("profiles.json non leggibile")
    return v["profiles"]


def save_profiles(base, change):
    """Rewrites profiles.json with `change(list)`; the previous file stays as profiles.json.bak."""
    p = Path(base) / "profiles.json"
    v = read_json(p)
    if not v:
        raise Stop("profiles.json non leggibile")
    shutil.copy2(p, f"{p}.bak")
    v["profiles"] = change(v["profiles"])
    write_json(p, v)


def installed(base):
    """The models this manager put on disk (finished or not)."""
    out = []
    for f in DESK.glob("*/desk.json"):
        d = read_json(f)
        if d:
            out.append({**d, "id": f.parent.name})
    return out


def config_of(p):
    a = p["args"]
    return a[a.index("--config") + 1] if "--config" in a else ""


def strata_source(gguf):
    """The .strata file a converted GGUF reads its experts from: the path is in its header, in no config."""
    key = b"qwen4exp.strata_experts"
    with open(gguf, "rb") as f:
        head = f.read(32 << 20)
    i = head.find(key)
    if i < 0:
        return None
    i += len(key)
    kind, n = struct.unpack_from("<IQ", head, i)
    return Path(head[i + 12:i + 12 + n].decode("utf-8")) if kind == 8 and n < 1000 else None


def under(p, root):
    return os.path.normcase(os.path.abspath(p)).startswith(os.path.normcase(os.path.abspath(root)) + os.sep)


def expand(paths):
    """normalised path -> path, for every file under `paths`."""
    out = {}
    for p in map(Path, paths):
        for f in ([p] if p.is_file() else p.rglob("*") if p.is_dir() else []):
            if f.is_file():
                out[os.path.normcase(os.path.abspath(f))] = f
    return out


def model_files(p):
    """Every file under the model folder that a profile uses."""
    cfg = read_json(config_of(p), {})
    refs = [a for a in [*cfg.get("args", []), cfg.get("tokenizer") or ""] if isinstance(a, str) and under(a, DATA)]
    for a in set(refs):
        if a.lower().endswith(".gguf") and os.path.isfile(a) and Path(a) != PLE:
            src = strata_source(a)
            if src and under(src, DATA):
                refs.append(src)
    if (DESK / p["id"]).is_dir():
        refs.append(DESK / p["id"])
    files = expand(refs)
    for f in list(files.values()):
        files.update(expand([f"{f}.done"]))
    return files


def plan(base, pid):
    """What deleting a model removes: its files, minus those another profile or a future install needs."""
    ps = profiles(base)
    p = next((x for x in ps if x["id"] == pid), None)
    if p:
        mine, name = model_files(p), p["name"]
    elif re.fullmatch(r"[a-z0-9-]{1,64}", pid) and (DESK / pid / "desk.json").is_file():
        mine, name = expand([DESK / pid]), pid                       # an interrupted install
    else:
        raise Stop("modello sconosciuto")
    keep = expand(SHARED)
    for o in ps:
        if o["id"] != pid:
            # an unreadable config hides what that profile uses: better not to delete anything
            if not read_json(config_of(o)):
                raise Stop(f"config del profilo {o['id']} non leggibile: non posso sapere quali file usa")
            keep.update(model_files(o))
    files = sorted(f for k, f in mine.items() if k not in keep)
    return {"id": pid, "name": name, "files": files, "bytes": sum(f.stat().st_size for f in files), "kept": len(mine) - len(files)}


def plan_view(v):
    big = sorted(((f.stat().st_size, str(f)) for f in v["files"]), reverse=True)
    return {**v, "files": [{"path": p, "size": s} for s, p in big[:8]], "count": len(big)}


def delete(base, pid):
    v = plan(base, pid)
    # every file is renamed first: one that is open refuses, and then nothing has been lost
    done = []
    try:
        for f in v["files"]:
            os.rename(f, f"{f}.del")
            done.append(f)
    except OSError as e:
        for f in done:
            os.rename(f"{f}.del", f)
        raise Stop(f"file in uso, non elimino nulla: {e.filename}")
    save_profiles(base, lambda ps: [p for p in ps if p["id"] != pid])
    for f in v["files"]:
        os.remove(f"{f}.del")
    for d in sorted({q for f in v["files"] for q in f.parents if under(q, M)}, key=lambda q: -len(str(q))):
        try:
            d.rmdir()                                                # only folders left empty
        except OSError:
            pass
    for f in (Path(base) / "runtime").glob(f"{pid}-*.json"):
        if re.fullmatch(re.escape(pid) + r"-\d+\.json", f.name):
            f.unlink()
    print(f"eliminato {v['name']}: liberati {v['bytes'] / GB:.1f} GB")


def overview(base):
    ps, rows, owned = profiles(base), [], {}
    per = {p["id"]: model_files(p) for p in ps}
    keep = expand(SHARED)
    for p in ps:
        others = set(keep).union(*(per[o] for o in per if o != p["id"]))
        size = sum(f.stat().st_size for k, f in per[p["id"]].items() if k not in others)
        rows.append({"id": p["id"], "name": p["name"], "bytes": size, "partial": False, "unc": p["id"].startswith("unc-")})
        owned.update(per[p["id"]])
    for d in installed(base):
        if d["id"] not in per:
            f = expand([DESK / d["id"]])
            rows.append({"id": d["id"], "name": d["name"], "bytes": sum(x.stat().st_size for x in f.values()), "partial": True, "unc": d["id"].startswith("unc-"), "spec": d["spec"]})
            owned.update(f)
    du = shutil.disk_usage(DATA)
    return {"models": rows, "shared": sum(f.stat().st_size for f in keep.values()), "total": sum(f.stat().st_size for f in {**owned, **keep}.values()), "free": du.free, "disk": du.total, "folder": str(DATA)}


# ---------------------------------------------------------------- install

def fetch(url, dst, size, sha):
    if dst.is_file() and dst.stat().st_size == size:
        return print(f"{dst.name} già scaricato", flush=True)
    part = Path(f"{dst}.part")
    have = part.stat().st_size if part.is_file() else 0
    if have > size:
        part.unlink()
        have = 0
    if have < size:
        print(f"scarico {dst.name} ({size / GB:.1f} GB)" + (f", riprendo da {have / GB:.1f} GB" if have else ""), flush=True)
        c = subprocess.Popen(["curl.exe", "-fsSL", "--proto", "=https", "--retry", "8", "--retry-delay", "3", "--speed-limit", "1000", "--speed-time", "60", "-A", "strata-desk", "-C", "-", "-o", str(part), url],
                             stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        last, t = have, time.time()
        while c.poll() is None:
            time.sleep(1)
            now = part.stat().st_size if part.is_file() else 0
            dt = time.time() - t
            speed, last, t = (now - last) / dt, now, time.time()
            print("@p " + json.dumps({"done": now, "total": size, "speed": max(0, speed)}), flush=True)
        if c.returncode:
            raise Stop(f"download interrotto ({c.stderr.read().decode('utf-8', 'replace').strip()[:200]}): riprova, riparte da dove era arrivato")
    print("verifico l'integrità (SHA-256)", flush=True)
    with open(part, "rb") as f:
        got = hashlib.file_digest(f, "sha256").hexdigest()
    if got != sha:
        part.unlink()
        raise Stop("il file scaricato è danneggiato: eliminato, riprova")
    os.replace(part, dst)


def step(words, tool, *args, cwd, env=None):
    print(words, flush=True)
    r = subprocess.run([sys.executable, *([tool] if isinstance(tool, str) else tool), *map(str, args)], cwd=cwd, env={**os.environ, "PYTHONUTF8": "1", **(env or {})}, stderr=subprocess.STDOUT)
    if r.returncode:
        raise Stop(f"{words}: non riuscito (codice {r.returncode})")


def slug(s):
    return re.sub(r"-+", "-", re.sub(r"[^a-z0-9]+", "-", s.lower())).strip("-")


def make_id(row):
    if row["build"]:
        s = slug(row["build"])
    else:
        # owner + file name, without the parts every file has
        stem = re.sub(r"-00001-of-\d+$", "", Path(row["path"]).stem)
        s = slug(re.sub(r"qwen-?4-35b-a3b|gguf", "", row["repo"].split("/")[0] + "-" + stem, flags=re.I))[:56].strip("-")
    return ("unc-" if row["unc"] else "") + s


def make_config(row, pid, d, engine):
    """The run config, with the settings measured on this PC (see README), and its context block."""
    grow = {str(c): ["--kv-grow"] for c in (32768, 65536, 131072)}
    ctx = {"default": 131072, "choices": [32768, 65536, 131072], "arg": "--max-context", "extra_args": grow, "extra_env": {}, "remove_args": {}, "expected_tps": {}}
    draft = ["--draft", "dflash2", "--draft-model", DFLASH2, "--draft-tap", "block-input"]
    env = {"STRATA_PREFILL_CPU_SHARE": "auto"}
    exe, tok, arch = engine / "build-sm89" / "strata.exe", d / "pack" / "tokenizer", "qwen4exp_q4_lite"
    kind, size = row["kind"], row.get("trunk", row["size"])
    if kind == "q36":
        args, env, arch = ["--native", d / Path(row["path"]).name, "--max-context", 32768, "--prefill", "auto", "--mtp", 2], {}, "qwen35moe"
        # its cache is fp32, 45 KB per token, and takes the room of the experts: a short default
        ctx.update(default=32768, extra_args={})
    elif kind == "compact":
        exe, tok = engine / "build-q4lite-sm89" / "strata-q4-lite.exe", TOKENIZER
        args = ["--model", d / Path(row["path"]).name, "--ple-gguf", PLE, "--max-ctx", 131072, "--kv", "int8", "--vram-reserve", 1024, *draft, "--spec", 6, "--draft-conf", 0.35]
        ctx.update(arg="--max-ctx", extra_args={})
    else:
        native = d / "trunk40.gguf"
        fits = kind == "gguf" and size <= 17.3 * GB
        env.update(STRATA_RESIDENT_HEADROOM_GIB="4", STRATA_PF_FUSE_COMBINE_WRITE="1", STRATA_PF_FUSE_INJECT="1")
        args = ["--pack", d / "pack", "--native", native, "--native-dense-gguf", native, "--ple-gguf", PLE, "--expert-profile", EXPERTS if kind == "gguf" else d / "profile.bin",
                *([] if fits else ["--ple-io", "direct"]), "--expert-cache", "auto", "--prefill", 4096, *(["--vram-reserve-mib", 512] if fits else []), "--kv", "int8", "--max-context", 131072, "--kv-grow",
                *draft, "--draft-conf", 0.35 if fits else 0.5, "--spec", 6 if fits else 5, "--mtp-draft-vocab", VOCAB / "draft_vocab.bin"]
        if fits:
            ctx["choices"].append(262144)
            grow["262144"] = ["--kv-resident", "32768"]
            ctx["remove_args"] = {"262144": ["--kv-grow"]}
    args = [str(a) for a in args]
    cfg = {"exe": str(exe), "args": args, "cwd": str(engine / "terminal"), "tokenizer": str(tok), "model_name": pid, "arch": arch, "log": str(d / "strata.log"), "lib_dirs": [], "port": 8080,
           "drafting": "manual", "env": env, "effort": "high", "thinking": "on", "ui_thinking_written": "on", "open_browser": False, "args_written": args, "state_epoch": 1}
    if kind != "q36":
        cfg["shape_title"] = "Qwen Qwen4-35B-A3B"
    return cfg, ctx


def make_profile(row, pid, d, engine, ctx):
    t = str(engine / "terminal")
    tps = fit(row["kind"], row.get("trunk", row["size"]))[2]
    return {"id": pid, "name": row["name"], "note": f"installato da {row['repo']} · velocità stimata", "expected_tps": tps, "exe": str(STOCK / "terminal" / ".venv" / "Scripts" / "python.exe"),
            "args": ["serve\\server.py", "--engine", "strata", "--config", str(d / "strata.json"), "--port", "8080"], "cwd": t, "env": {"PYTHONUTF8": "1"}, "port": 8080, "log": str(d / "strata.log"),
            "context": ctx, "aliases": [f"qwen4-35b-a3b-{pid}"] if row["kind"] != "q36" else []}


def resolve(base, spec):
    """The row to install, looked up again at its source: the request only says which one."""
    if spec.get("build"):
        rows = catalog()["rows"]
        row = next((r for r in rows if r["build"] == spec["build"]), None)
    else:
        rows = inspect(spec["repo"])["rows"]
        row = next((r for r in rows if r["path"] == spec["path"]), None)
    if not row:
        raise Stop("modello non più presente nel catalogo")
    decorate([row], base)
    valid_repo(row["repo"]), valid_file(row["path"])
    if not re.fullmatch(r"[0-9a-f]{64}", row["sha256"]) or not re.fullmatch(r"[\w.-]{1,64}", row["rev"]):
        raise Stop("dati del catalogo non validi")
    return row


def install(base, spec):
    print("leggo il catalogo", flush=True)
    row = resolve(base, spec)
    pid = make_id(row)
    if any(p["id"] == pid for p in profiles(base)):
        raise Stop(f"già installato come {pid}" + (": eliminalo prima di scaricare la nuova versione" if row["update"] else ""))
    d = DESK / pid
    old = expand([d])
    # what an interrupted install already has on disk is not needed twice
    if row["blocked"] and not (old and row["blocked"].startswith("spazio")):
        raise Stop(row["blocked"])
    if shutil.disk_usage(DATA).free + sum(f.stat().st_size for f in old.values()) < row["disk"] + 10 * GB:
        raise Stop(f"spazio insufficiente: servono {(row['disk'] + 10 * GB) / GB:.0f} GB liberi")
    for p in [PLE, DFLASH2, EXPERTS, VOCAB / "draft_vocab.bin", TOKENIZER, HF_DIR] if row["kind"] != "q36" else []:
        if not p.exists():
            raise Stop(f"manca un file comune a tutti i modelli: {p}")
    engine = STOCK if row["kind"] == "compact" else engine_for(row["need"])
    if not engine:
        raise Stop("nessun motore installato può usare questo modello")
    short = re.sub(r"-00001-of-\d+$", "", Path(row["path"]).stem)
    row["name"] = {"gguf": f"{short if not row['build'] else 'Qwen4-35B-A3B ' + row['build']} + DFlash2", "strata": f"{short} + DFlash2", "compact": f"{short} (q4-lite)", "q36": f"{short} + MTP"}[row["kind"]]
    d.mkdir(parents=True, exist_ok=True)
    write_json(d / "desk.json", {"name": row["name"], "repo": row["repo"], "path": row["path"], "sha256": row["sha256"], "spec": spec})

    src, work, tools = d / Path(row["path"]).name, engine / "terminal", engine / "terminal" / "tools"
    trunk, pack = d / "trunk40.gguf", d / "pack"
    fetch(f"{HF}/{row['repo']}/resolve/{row['rev']}/{row['path']}", src, row["size"], row["sha256"])
    print('@p {}', flush=True)
    trunk.unlink(missing_ok=True)
    shutil.rmtree(pack, ignore_errors=True)
    if row["kind"] == "gguf":
        step("preparo il modello per la scheda", str(tools / "qwen4_split_gguf.py"), "--gguf", src, "--out", trunk, cwd=work)
        step("preparo i pesi e il tokenizer", str(tools / "iq_pack.py"), "--gguf", trunk, "--out", pack, "--compat-bf16", cwd=work)
    elif row["kind"] == "strata":
        step("converto il formato .strata", str(tools / "qwen4_strata_to_gguf.py"), "--strata", src, "--hf-dir", HF_DIR, "--ple-gguf", PLE, "--out", trunk, cwd=work, env={"Q4S_ROT": "0"})
        step("preparo i pesi e il tokenizer", str(tools / "iq_pack.py"), "--gguf", trunk, "--out", pack, "--compat-bf16", cwd=work)
        step("collego gli esperti", str(tools / "qwen4_strata_pack_fix.py"), pack, "--q4s", "--strata", src, cwd=work)
        code = "import sys; sys.path.insert(0, '.'); from strata_control import qwen4_family as q; print(q.write_main_profile(sys.argv[1], strata_path=sys.argv[2]))"
        step("scelgo gli esperti da tenere in VRAM", ["-c", code], d / "profile.bin", src, cwd=work)
    elif row["kind"] == "q36":
        step("preparo il tokenizer", str(tools / "strata_tokenizer.py"), "--gguf", src, "--out", pack, cwd=work)

    cfg, ctx = make_config(row, pid, d, engine)
    missing = [a for a in [cfg["exe"], cfg["tokenizer"], *cfg["args"]] if re.match(r"[A-Za-z]:\\", a) and not os.path.exists(a)]
    if missing:
        raise Stop(f"preparazione incompleta, manca {missing[0]}")
    write_json(d / "strata.json", cfg)
    if row["kind"] == "gguf":
        src.unlink()                                                 # the engine reads the prepared files
    prof = make_profile(row, pid, d, engine, ctx)
    save_profiles(base, lambda ps: [*[p for p in ps if p["id"] != pid], prof])
    print(f"pronto: {row['name']}, lo trovi nella scheda Profili", flush=True)


# ---------------------------------------------------------------- self test

def self_test():
    global DATA, M, DESK, PLE, SHARED
    c = constants("A = 2 ** 3\nB = {'x': (A, 'q'), **{'y': 1}}\nC = open('x')\nD = B['x'][1] + 'z'\nE = hf('a/b')\nF = (1, 2, 3)[1:]")
    assert c == {"A": 8, "B": {"x": (8, "q"), "y": 1}, "D": "qz", "E": "a/b", "F": (2, 3)}, c
    for bad in ("../x", "a/b/c", "a/../b", "a b/c", "-o/x", "a"):
        try:
            valid_repo(bad)
        except Stop:
            continue
        raise AssertionError(bad)
    for bad in ("../x.gguf", "a/../x.gguf", "C:\\x.gguf", "/x.gguf", "x.exe", "a?b.gguf"):
        try:
            valid_file(bad)
        except Stop:
            continue
        raise AssertionError(bad)
    assert valid_file("UD-Q4_K_XL/a-00001-of-00002.gguf")
    fam = {"kind": "gguf", "build": "", "unc": True, "repo": "SC117/x-GGUF", "path": "q/Swift-Qwen4-35B-A3B-IQ2_S-00001-of-00002.gguf"}
    assert make_id(fam) == "unc-sc117-swift-iq2-s", make_id(fam)
    with tempfile.TemporaryDirectory() as t:
        t = Path(t)
        DATA = t / "data"
        M, base = DATA / "m", t / "base"
        DESK, PLE = M / "desk", M / "ple.gguf"
        SHARED = [PLE]
        base.mkdir()
        src = M / "B.strata"
        for f, n in {PLE: 5, M / "a/pack/w.bin": 10, M / "a/pack/tokenizer/t": 1, M / "a/t.gguf": 100, M / "b/t.gguf": 0, src: 50, DESK / "new/desk.json": 0, DESK / "new/x.gguf.part": 7}.items():
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_bytes(b"x" * n)
        s = str(src).encode()
        (M / "b/t.gguf").write_bytes(b"GGUF.." + b"qwen4exp.strata_experts" + struct.pack("<IQ", 8, len(s)) + s + b"..")
        (DESK / "new/desk.json").write_text('{"name": "n", "repo": "r", "path": "p", "sha256": "s", "spec": {}}')
        ps = []
        for pid, args, tok in (("a", ["--pack", M / "a/pack", "--native", M / "a/t.gguf", "--ple-gguf", PLE, "--out", r"C:\Windows\win.ini"], M / "a/pack/tokenizer"), ("b", ["--native", M / "b/t.gguf", "--ple-gguf", PLE], M / "a/pack/tokenizer")):
            write_json(base / f"{pid}.json", {"args": [str(x) for x in args], "tokenizer": str(tok)})
            ps.append({"id": pid, "name": pid, "args": ["--config", str(base / f"{pid}.json")]})
        write_json(base / "profiles.json", {"profiles": ps})
        names = lambda pid: sorted(f.name for f in plan(base, pid)["files"])
        assert names("a") == ["t.gguf", "w.bin"], names("a")          # not the shared PLE, not b's tokenizer, nothing outside DATA
        assert names("b") == ["B.strata", "t.gguf"], names("b")       # the .strata source no config names
        assert names("new") == ["desk.json", "x.gguf.part"]
        o = {m["id"]: m for m in overview(base)["models"]}
        assert (o["a"]["bytes"], o["a"]["partial"], o["new"]["partial"]) == (110, False, True), o
        with open(M / "a/t.gguf", "rb"):                              # in use: refused, everything still there
            try:
                delete(base, "a")
                raise AssertionError("deleted a file in use")
            except Stop:
                pass
        assert names("a") == ["t.gguf", "w.bin"] and len(profiles(base)) == 2
        delete(base, "a")
        assert [p["id"] for p in profiles(base)] == ["b"] and (M / "a/pack/tokenizer/t").is_file() and PLE.is_file() and not (M / "a/t.gguf").exists()
        delete(base, "new")
        assert not (DESK / "new").exists()
        (base / "b.json").write_text("{")
        write_json(base / "profiles.json", {"profiles": ps})
        try:
            plan(base, "a")
            raise AssertionError("planned next to an unreadable config")
        except Stop:
            pass
    for kind, size in (("gguf", 15.5 * GB), ("gguf", 20 * GB), ("strata", 24 * GB), ("compact", 15 * GB), ("q36", 22 * GB)):
        cfg, ctx = make_config({"kind": kind, "size": size, "path": "x.gguf"}, "x", Path(r"C:\d"), STOCK)
        a = cfg["args"]
        assert a[a.index(ctx["arg"]) + 1] == str(ctx["default"]) and ctx["default"] in ctx["choices"]
        assert all(str(k) in map(str, ctx["choices"]) for k in ctx["extra_args"]) and len([x for x in a if x.startswith("--")]) == len({x for x in a if x.startswith("--")})
    print("ok")


def main(argv):
    if argv == ["--self-test"]:
        return self_test()
    base, cmd, *rest = argv
    if cmd in ("install", "delete"):
        return install(base, json.loads(rest[0])) if cmd == "install" else delete(base, rest[0])
    if cmd == "catalog":
        v = catalog()
        decorate(v["rows"], base)
    elif cmd == "inspect":
        v = inspect(rest[0])
        decorate(v["rows"], base)
    else:
        v = {"overview": lambda: overview(base), "search": lambda: search(rest[0]), "plan": lambda: plan_view(plan(base, rest[0]))}[cmd]()
    print(json.dumps(v))


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    try:
        main(sys.argv[1:])
    except Stop as e:
        sys.exit(str(e))
