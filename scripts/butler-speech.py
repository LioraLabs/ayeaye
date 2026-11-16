#!/usr/bin/env python3
"""CPU Kokoro WAV service. Loopback only; ayeaye owns browser authentication."""
import argparse
import io
import json
import math
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def serve():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--model', required=True)
    parser.add_argument('--voices', required=True)
    parser.add_argument('--voice', default='bm_george')
    parser.add_argument('--lang', default='en-gb')
    parser.add_argument('--port', type=int, default=18917)
    args = parser.parse_args()
    import onnxruntime as ort
    import soundfile as sf
    from kokoro_onnx import Kokoro
    options = ort.SessionOptions()
    options.intra_op_num_threads = 4
    options.inter_op_num_threads = 1
    session = ort.InferenceSession(args.model, sess_options=options, providers=['CPUExecutionProvider'])
    kokoro = Kokoro.from_session(session, args.voices)
    slot = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def setup(self):
            super().setup()
            self.connection.settimeout(10)

        def reply(self, status, data, kind='application/json'):
            self.send_response(status)
            self.send_header('Content-Type', kind)
            self.send_header('Content-Length', str(len(data)))
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            # llama-swap waits on this before it forwards the first /tts.
            if self.path != '/health':
                return self.reply(404, b'{"error":"not found"}')
            self.reply(200, b'{"ok":true}')

        def do_POST(self):
            if self.path != '/tts':
                return self.reply(404, b'{"error":"not found"}')
            # Refuse direct browser cross-origin requests; no permissive CORS.
            if self.headers.get('Origin') or self.headers.get('Transfer-Encoding'):
                return self.reply(403, b'{"error":"use the ayeaye speech route"}')
            try:
                length = int(self.headers.get('Content-Length', '0'))
                if not 0 < length <= 32768:
                    raise ValueError()
                request = json.loads(self.rfile.read(length))
                text = request['text']
                speed = request.get('speed', 1.18)
                if (set(request) - {'text', 'speed'} or not isinstance(text, str)
                        or not text.strip() or len(text.encode()) > 4000
                        or isinstance(speed, bool) or not isinstance(speed, (int, float))
                        or not math.isfinite(speed) or not .8 <= speed <= 1.5):
                    raise ValueError()
            except (KeyError, ValueError, TypeError, TimeoutError):
                return self.reply(400, b'{"error":"invalid text or speed"}')
            if not slot.acquire(blocking=False):
                return self.reply(429, b'{"error":"speech busy"}')
            try:
                samples, rate = kokoro.create(text, voice=args.voice, speed=speed, lang=args.lang)
                audio = io.BytesIO()
                sf.write(audio, samples, rate, format='WAV', subtype='PCM_16')
                data = audio.getvalue()
                if rate != 24000 or len(data) > 8 * 1024 * 1024:
                    raise ValueError('audio limit')
                self.reply(200, data, 'audio/wav')
            except (BrokenPipeError, ConnectionResetError):
                pass
            except Exception:
                self.reply(502, b'{"error":"speech generation failed"}')
            finally:
                slot.release()

        def log_message(self, *_):
            pass  # No transcripts or request headers in logs.

    server = ThreadingHTTPServer(('127.0.0.1', args.port), Handler)
    server.daemon_threads = True
    print(f'Kokoro {args.voice} CPU listening on 127.0.0.1:{args.port}', flush=True)
    server.serve_forever()


if __name__ == '__main__':
    serve()
