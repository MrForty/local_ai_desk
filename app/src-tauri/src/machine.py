"""What this PC can run, and its first installation. Runs with the Python of a Strata terminal and uses Strata's own catalogue and
installer: machine.py <terminal folder> detect | install <base> <model> | --self-test"""
import json
import os
import shutil
import sys
from pathlib import Path

FAMILY = "qwen4-35b-a3b"
GIB = 1 << 30
# video memory needed beyond the weights. Calibrated on one card only: a 16 GB RTX 4060 Ti runs IQ3_XXS whole.
MARGIN_GIB = 1.5
OS_RAM_GIB = 6.0
DISK_MARGIN_GB = 5.0


def choose(vram, ram, backend, builds):
    """(model, whole on the card). The largest official build that stays whole on the card and whose word table fits the RAM, else Compact.
    builds: {name: {trunk, ple (bytes), min (GiB), backends, official}}"""
    ok = [(b["trunk"], n) for n, b in builds.items() if b["official"] and backend in b["backends"] and b["trunk"] / GIB + MARGIN_GIB <= vram
          and b["min"] <= vram and b["ple"] / GIB + OS_RAM_GIB <= ram]
    return (max(ok)[1], True) if ok else ("Compact", False)


def context_for(vram):
    return 131072 if vram >= 12 else 32768


def gguf_builds(Q):
    out = {}
    for n in Q.GGUF_QUANT_NAMES:
        q = Q.gguf_quant(n)
        out[n] = {"trunk": Q.gguf_trunk_bytes(n), "ple": Q.gguf_ple_bytes(n), "min": float(q["vram_min_gib"]), "extra": float(q.get("extra_gb") or 0),
                  "backends": q.get("backends") or ("cuda", "hip", "sycl"), "official": str(q.get("repo") or "unsloth/").split("/")[0] in ("unsloth", "ISTA-DASLab")}
    return out


def main_card(gpus):
    """The card the engine will use: NVIDIA before AMD, then the one with more memory."""
    good = [g for g in gpus if g.get("usable") and g.get("vendor") in ("nvidia", "amd")]
    return max(good, key=lambda g: (g["vendor"] == "nvidia", g.get("vram_gb") or 0), default=None)


def view(hw, rows, builds):
    """What the page shows, from Strata's hardware report and model rows."""
    gpus, card = hw.get("gpus") or [], main_card(hw.get("gpus") or [])
    ram, free = float(hw.get("ram_gb") or 0), hw.get("disk_free_gb")
    out = {"cpu": (hw.get("cpu") or {}).get("name"), "ram": ram, "disk": free, "gpu": card and {k: card.get(k) for k in ("name", "vram_gb", "driver", "vendor")},
           "others": [{"name": g.get("name"), "problem": g.get("problem")} for g in gpus if g is not card], "pick": None, "rows": []}
    if not card:
        return out
    vram, backend = float(card.get("vram_gb") or 0), {"nvidia": "cuda", "amd": "hip"}[card["vendor"]]
    pick, whole = choose(vram, ram, backend, builds)
    for r in rows:
        b = builds.get(r["model"])
        if b and backend not in b["backends"]:
            continue
        need = r["download"] + (b["extra"] if b else 4) + DISK_MARGIN_GB
        out["rows"].append({**r, "need_disk": round(need, 1), "disk_ok": free is None or free >= need,
                            "whole": bool(b) and b["trunk"] / GIB + MARGIN_GIB <= vram, "ram_ok": not b or b["ple"] / GIB + OS_RAM_GIB <= ram})
    out["pick"] = {"model": pick, "whole": whole, "context": context_for(vram)}
    return out


def detect():
    from strata_cli.launch.catalog import Catalog
    from strata_control import qwen4_fit as Q
    c = Catalog()
    hw = c.hardware()
    rows = [{"model": r.model, "id": r.id, "download": r.download_gb, "installed": bool(r.installed), "uncensored": "abliterated" in r.model}
            for r in c.rows(hw) if r.family == FAMILY and r.offered]
    return view(hw, rows, gguf_builds(Q))


def add_profile(base, p):
    """profiles.json with `p` in it (replacing the same id); the previous file stays as profiles.json.bak."""
    f = Path(base) / "profiles.json"
    v = {"profiles": []}
    if f.is_file():
        v = json.loads(f.read_text(encoding="utf-8"))            # unreadable: stop here, never overwrite it
        shutil.copy2(f, f"{f}.bak")
    v["profiles"] = [x for x in v["profiles"] if x["id"] != p["id"]] + [p]
    tmp = f.with_suffix(".tmp")
    tmp.write_text(json.dumps(v, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, f)


def make_profile(terminal, model, cfg_path, cfg, ctx):
    args = cfg.get("args") or []
    flag = "--max-ctx" if "--max-ctx" in args else "--max-context"
    return {"id": "pc-" + model.lower().replace("_", "-"), "name": f"Qwen4 35B A3B {model}", "note": "scelto per questo PC", "expected_tps": 0, "exe": sys.executable,
            "args": ["serve\\server.py", "--engine", "strata", "--config", str(cfg_path), "--port", "8080"], "cwd": str(terminal),
            "env": {"PYTHONUTF8": "1", "PYTHONNOUSERSITE": "1"}, "port": 8080, "log": cfg.get("log") or "",
            "context": {"default": ctx, "choices": [32768, 65536, 131072], "arg": flag, "extra_args": {}, "extra_env": {}, "remove_args": {}, "expected_tps": {}},
            "aliases": [FAMILY + "-" + model.lower()]}


def install(terminal, base, model):
    from strata_cli.launch.catalog import Catalog
    from strata_cli.launch.runner import LaunchError, Runner
    from strata_cli.launch.settings import LaunchSettings
    v = detect()
    row = next((r for r in v["rows"] if r["model"] == model), None)
    if not row:
        sys.exit("modello non disponibile per questo PC")
    if not row["disk_ok"] and not row["installed"]:
        sys.exit(f"spazio insufficiente: servono circa {row['need_disk']:.0f} GB, liberi {v['disk']:.0f} GB")
    seen = [None]

    def emit(e):
        if e.pct is not None and e.stage in ("engine", "model"):
            print("@p " + json.dumps({"pct": round(e.pct, 1), "text": e.text}), flush=True)
        line = e.text.split("…")[0].split(" (still")[0]          # the figures go to the bar, each step once to the log
        if line != seen[0]:
            seen[0] = line
            print(e.text, flush=True)

    ctx = v["pick"]["context"]
    # pictures off: the chat of Strata Desk sends text only, and the picture reader would take 1.2 GB of video memory
    s = LaunchSettings(family=FAMILY, model=model, context=ctx, vision="off", tune="skip", name="strata-desk-" + model.lower().replace("_", "-"))
    try:
        r = Runner(s, catalog=Catalog(), emit=emit, assume_yes=True).run(start=False)
    except LaunchError as e:
        sys.exit(str(e))
    if r.engine_problem:
        sys.exit(r.engine_problem)
    cfg = json.loads(Path(r.config).read_text(encoding="utf-8"))
    add_profile(base, make_profile(terminal, model, r.config, cfg, ctx))
    print(f"profilo aggiunto: Qwen4 35B A3B {model}", flush=True)


def self_test():
    import tempfile
    B = lambda gb, ple, low, be=("cuda", "hip"), off=True: {"trunk": int(gb * 1e9), "ple": int(ple * 1e9), "min": low, "extra": 10, "backends": be, "official": off}
    b = {"IQ2_S": B(13.39, 21.8, 14), "IQ3_XXS": B(15.54, 21.8, 16), "IQ3_XXS-abliterated": B(15.54, 21.8, 16, off=False), "Q2_K_XL": B(14.5, 21.8, 15, ("sycl",)),
         "UD-IQ3_XXS": B(17.21, 11.5, 16), "UD-Q4_K_M": B(23.66, 11.5, 21), "UD-Q5": B(27.84, 15.4, 31), "UD-Q8": B(40.53, 21.8, 60)}
    for vram, ram, be, want in [(16, 31.1, "cuda", "IQ3_XXS"), (16, 15.8, "cuda", "Compact"), (8, 31, "cuda", "Compact"), (6, 16, "cuda", "Compact"), (12, 64, "cuda", "Compact"),
                                (20, 31, "hip", "UD-IQ3_XXS"), (24, 31, "cuda", "UD-Q4_K_M"), (24, 12, "cuda", "Compact"), (32, 64, "cuda", "UD-Q5"), (96, 128, "cuda", "UD-Q8")]:
        got = choose(vram, ram, be, b)
        assert got == (want, want != "Compact"), (vram, ram, be, got)
    g = lambda n, v, vendor="nvidia", ok=True: {"name": n, "vram_gb": v, "vendor": vendor, "usable": ok, "problem": None if ok else "no"}
    assert main_card([g("amd", 24, "amd"), g("a", 8), g("b", 16), g("old", 48, ok=False)])["name"] == "b"
    row = [{"model": m, "id": m, "download": 38.0, "installed": False, "uncensored": False} for m in ("Compact", "IQ3_XXS", "Q2_K_XL")]
    v = view({"gpus": [g("b", 16)], "ram_gb": 31, "disk_free_gb": 50}, row, b)
    assert [(r["model"], r["disk_ok"]) for r in v["rows"]] == [("Compact", True), ("IQ3_XXS", False)] and v["pick"]["model"] == "IQ3_XXS"
    assert view({"gpus": [g("x", 8, ok=False)], "ram_gb": 16}, row, b)["pick"] is None and view({}, row, b)["gpu"] is None
    with tempfile.TemporaryDirectory() as d:
        p = make_profile("T", "GSQ-RCO-IQ3_XXS", "c.json", {"args": ["--max-context", "1"]}, 131072)
        add_profile(d, {**p, "id": "other"}), add_profile(d, p), add_profile(d, p)
        assert [x["id"] for x in json.loads((Path(d) / "profiles.json").read_text(encoding="utf-8"))["profiles"]] == ["other", "pc-gsq-rco-iq3-xxs"]
        (Path(d) / "profiles.json").write_text("{broken", encoding="utf-8")
        try:
            add_profile(d, p)
            raise AssertionError("overwrote a broken profiles.json")
        except ValueError:
            assert (Path(d) / "profiles.json").read_text(encoding="utf-8") == "{broken"


if __name__ == "__main__":
    if sys.argv[1] == "--self-test":
        self_test()
    else:
        terminal = sys.argv[1]
        sys.path.insert(0, terminal)
        os.chdir(terminal)
        if sys.argv[2] == "detect":
            print(json.dumps(detect(), ensure_ascii=False))
        elif sys.argv[2] == "install":
            install(terminal, sys.argv[3], sys.argv[4])
