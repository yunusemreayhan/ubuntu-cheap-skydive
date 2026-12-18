"""Minimal EVREN LLM gateway client (OpenAI-compatible chat + systemone)."""
import base64, io, json, os, time, urllib.request

BASE = "https://evren-llmapi.ssyz.org.tr/v1"
KEYS_ENV = os.path.expanduser("~/.config/evren/keys.env")

def _key():
    k = os.environ.get("EVREN_LLM_API_KEY")
    if not k:
        for line in open(KEYS_ENV):
            if line.startswith("EVREN_LLM_API_KEY="):
                k = line.split("=", 1)[1].strip().strip("'\"")
    return k

KEY = _key()

def _post(path, body, timeout=120):
    req = urllib.request.Request(BASE + path, data=json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json", "X-API-Key": KEY})
    t = time.time()
    with urllib.request.urlopen(req, timeout=timeout) as r:
        d = json.load(r)
    return d, time.time() - t

def img_b64(im, fmt="JPEG", quality=80):
    buf = io.BytesIO()
    im.convert("RGB").save(buf, format=fmt, quality=quality)
    mime = "image/jpeg" if fmt == "JPEG" else "image/png"
    return f"data:{mime};base64," + base64.b64encode(buf.getvalue()).decode()

def vlm(model, prompt, images, max_tokens=8, temperature=0.0, extra=None, timeout=120):
    """images: list of PIL images or data-url strings."""
    content = []
    for im in images:
        url = img_b64(im) if not isinstance(im, str) else im
        content.append({"type": "image_url", "image_url": {"url": url}})
    content.append({"type": "text", "text": prompt})
    body = {"model": model, "max_tokens": max_tokens, "temperature": temperature,
            "messages": [{"role": "user", "content": content}]}
    if extra:
        body.update(extra)
    d, dt = _post("/chat/completions", body, timeout=timeout)
    ch = d["choices"][0]["message"]
    return {"text": (ch.get("content") or "").strip(), "reasoning": ch.get("reasoning_content") or ch.get("reasoning") or "",
            "usage": d.get("usage", {}), "latency": dt, "raw": d}

def systemone(model, state, questions, images=None, timeout=120):
    body = {"model": model, "state": state, "questions": questions}
    if images:
        body["images"] = images
    d, dt = _post("/systemone", body, timeout=timeout)
    return d, dt
