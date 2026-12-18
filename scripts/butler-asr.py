#!/usr/bin/env python3
"""Say each line aloud with Kokoro and hear it back with Parakeet: what speech does to text.

  <kokoro venv>/bin/python butler-asr.py TODO.jsonl OUT.jsonl [--url LLAMA_SWAP] [--model parakeet]

TODO.jsonl holds {"text": ...} lines (butler-gen.py --out writes DIR/asr-todo.jsonl); OUT.jsonl
gets {"text": ..., "heard": ...} lines, appended, so a rerun skips what is already heard.
Each line gets a random English Kokoro voice and speed. Runs under the venv the ayeaye
speech service uses (~/.local/share/ayeaye/speech/venv), which has kokoro_onnx.
"""
import argparse
import io
import json
import os
import random
import urllib.request
import uuid

# Kokoro weights: kokoro-v1.0.onnx and voices-v1.0.bin.
MODELS = os.environ.get("KOKORO_MODELS", os.path.expanduser("~/kokoro"))


def transcribe(url, model, wav, key):
    """POST wav to an OpenAI-style /v1/audio/transcriptions -> text."""
    boundary = uuid.uuid4().hex
    body = io.BytesIO()
    for name, value in (("model", model), ("response_format", "json")):
        body.write(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())
    body.write(f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="a.wav"\r\n'
               f"Content-Type: audio/wav\r\n\r\n".encode() + wav + b"\r\n")
    body.write(f"--{boundary}--\r\n".encode())
    req = urllib.request.Request(url.rstrip("/") + "/v1/audio/transcriptions", body.getvalue(),
                                 {"Content-Type": f"multipart/form-data; boundary={boundary}"})
    if key:
        req.add_header("Authorization", f"Bearer {key}")
    with urllib.request.urlopen(req, timeout=120) as r:
        return json.load(r)["text"].strip()


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("todo")
    ap.add_argument("out")
    ap.add_argument("--url", default=os.environ.get("AYEAYE_LLAMA_SWAP", "http://127.0.0.1:8080"))
    ap.add_argument("--model", default="parakeet")
    ap.add_argument("--seed", default="1")
    a = ap.parse_args()
    import soundfile as sf
    from kokoro_onnx import Kokoro
    kokoro = Kokoro(os.path.join(MODELS, "kokoro-v1.0.onnx"), os.path.join(MODELS, "voices-v1.0.bin"))
    voices = [v for v in kokoro.get_voices() if v[:2] in ("af", "am", "bf", "bm")]
    key = os.environ.get("AYEAYE_LLAMA_SWAP_KEY")
    done = set()
    if os.path.exists(a.out):
        with open(a.out) as f:
            done = {json.loads(l)["text"] for l in f if l.strip()}
    with open(a.todo) as f:
        todo = [t for t in dict.fromkeys(json.loads(l)["text"] for l in f if l.strip()) if t not in done]
    with open(a.out, "a") as out:
        for n, text in enumerate(todo, 1):
            rng = random.Random(f"{a.seed}:{text}")
            voice = rng.choice(voices)
            samples, rate = kokoro.create(text, voice=voice, speed=rng.uniform(0.9, 1.3),
                                          lang="en-gb" if voice[0] == "b" else "en-us")
            wav = io.BytesIO()
            sf.write(wav, samples, rate, format="WAV", subtype="PCM_16")
            heard = transcribe(a.url, a.model, wav.getvalue(), key)
            out.write(json.dumps({"text": text, "heard": heard, "voice": voice}, ensure_ascii=False) + "\n")
            out.flush()
            if n % 50 == 0:
                print(f"{n}/{len(todo)}", flush=True)


if __name__ == "__main__":
    main()
