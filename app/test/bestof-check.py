"""Real check of best-of-N through the gateway (Local AI Desk must be open, gateway on 127.0.0.1:1234).
1) normal request: unchanged path, 2) "best_of": 3 without stream, 3) X-Best-Of: 3 with stream=true (SSE).
Usage: python bestof-check.py [model]"""
import json, sys, time, urllib.request

URL = "http://127.0.0.1:1234/v1/chat/completions"
MODEL = sys.argv[1] if len(sys.argv) > 1 else "unc-heretic"
MSG = [{"role": "user", "content": "Write a Python function `is_balanced(s)` that returns True when the brackets ()[]{} in s are balanced. Code only."}]


def post(body, headers=None):
    req = urllib.request.Request(URL, json.dumps(body).encode(), {"Content-Type": "application/json", **(headers or {})})
    t = time.time()
    with urllib.request.urlopen(req, timeout=1800) as r:
        raw = r.read().decode("utf-8")
        ct = r.headers.get("Content-Type", "")
    return raw, ct, time.time() - t


base = {"model": MODEL, "messages": MSG, "temperature": 0.7, "max_tokens": 2048, "chat_template_kwargs": {"enable_thinking": False}}

raw, ct, s = post(base)  # first one also loads the model if needed
raw, ct, s = post(base)
v = json.loads(raw)
assert "best_of" not in v and v["choices"][0]["message"]["content"]
print(f"normal: {s:.1f}s, {v['usage']['completion_tokens']} tok, finish {v['choices'][0]['finish_reason']}")

raw, ct, s = post({**base, "best_of": 3})
v = json.loads(raw)
b = v["best_of"]
assert b["n"] == 3 and len(b["candidates"]) == 3 and v["choices"][0]["message"]["content"]
assert v["usage"]["completion_tokens"] == sum(c["tokens"] for c in b["candidates"])
print(f"best_of=3 json: {s:.1f}s, chosen {b['chosen']}, candidates {[(c['tokens'], c['finish_reason'], c['seconds']) for c in b['candidates']]}")

raw, ct, s = post({**base, "stream": True, "stream_options": {"include_usage": True}}, {"X-Best-Of": "3"})
assert ct.startswith("text/event-stream"), ct
lines = [l for l in raw.splitlines() if l.strip()]
comments = [l for l in lines if l.startswith(":")]
data = [l[5:].strip() for l in lines if l.startswith("data:")]
assert data[-1] == "[DONE]"
chunks = [json.loads(d) for d in data[:-1]]
text = "".join(c["choices"][0]["delta"].get("content", "") for c in chunks if c["choices"])
usage = [c["usage"] for c in chunks if c.get("usage")]
assert text and usage and len(comments) >= 3
print(f"best_of=3 stream: {s:.1f}s, {len(comments)} keep-alive comments, {len(text)} chars, usage {usage[-1]}")
print("OK")
