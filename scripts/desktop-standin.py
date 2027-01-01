"""A stand-in for Nova to test the desktop app. She stays silent and nothing reaches the real brain.

    python3 scripts/desktop-standin.py PORT STAGE_DIR [WAV]

It serves STAGE_DIR, copies Nova's avatar and wardrobe from the running Nova (reading only) and
prints every request that changes something. With PROBE=1 the page also reports its speed, mouth and
head every second, and once whether it can reach another host or use a window control it was not given. GET /test/speak plays the feed of one spoken line from
WAV (16 bit mono). GET /test/send?{"type":...} sends one event.
"""
import base64, http.server, json, math, mimetypes, os, queue, socketserver, struct, sys, threading, time, urllib.parse, urllib.request, wave

PORT, STAGE = int(sys.argv[1]), os.path.realpath(sys.argv[2])
WAV = sys.argv[3] if len(sys.argv) > 3 else None
NOVA = os.environ.get('NOVA_SOURCE', 'http://127.0.0.1:8766')
mimetypes.add_type('text/javascript', '.mjs')
mimetypes.add_type('application/wasm', '.wasm')
feeds = {'/events': [], '/avatar/voice': []}
kept, look, line = {}, {}, [0]
PROBE = b"""<script>(() => {
const say = o => fetch('/test/report?' + encodeURIComponent(JSON.stringify(o)));
let frames = 0, late = 0, reads = 0, spent = 0, last = 0, since = performance.now(), jaw = [], turn = [];
const jaws = v => { let n = 0; v.scene.traverse(o => { const i = o.morphTargetDictionary?.jawOpen; if (i !== undefined) n = Math.max(n, o.morphTargetInfluences[i]); }); return n; };
const clock = (type, name) => { const real = type.prototype[name]; type.prototype[name] = function (...a) { const t = performance.now(); const r = real.apply(this, a); spent += performance.now() - t; reads++; return r; }; };
clock(CanvasRenderingContext2D, 'getImageData'); clock(WebGL2RenderingContext, 'readPixels'); clock(WebGL2RenderingContext, 'getBufferSubData');
const step = now => {
  frames++; if (now - last > 40) late++; last = now;
  const v = window.nova?.vrmEngine.currentVRM;
  if (v) { jaw.push(jaws(v)); turn.push(v.humanoid.getNormalizedBoneNode('head').getWorldQuaternion(v.scene.quaternion.clone()).y); }
  if (now - since >= 1000) {
    const span = a => a.length ? +(Math.max(...a) - Math.min(...a)).toFixed(3) : null;
    say({ fps: +(frames * 1000 / (now - since)).toFixed(1), late, read_ms: +spent.toFixed(1), reads, jaw: span(jaw), head: span(turn), size: [innerWidth, innerHeight], moving: window.nova?.stats });
    frames = late = reads = spent = 0; jaw = []; turn = []; since = now;
  }
  requestAnimationFrame(step);
};
requestAnimationFrame(step);
setTimeout(async () => {
  const t = window.__TAURI_INTERNALS__, can = (c, a) => t ? t.invoke(c, a).then(() => 'ALLOWED', e => 'refused: ' + String(e).slice(0, 60)) : 'no app';
  const far = await fetch('https://example.com/', { mode: 'no-cors' }).then(() => 'ALLOWED', e => 'refused: ' + e);
  say({ isolated: crossOriginIsolated, threads: typeof SharedArrayBuffer, far, title: await can('plugin:window|set_title', { label: 'main', value: 'x' }), close: await can('plugin:window|close', { label: 'main' }), event: await can('plugin:event|emit', { event: 'x' }) });
}, 8000);
})()</script>""" if os.environ.get('PROBE') else b''
HEAD = {'cross-origin-opener-policy': 'same-origin', 'cross-origin-embedder-policy': 'require-corp', 'cross-origin-resource-policy': 'same-origin'}


def tell(feed, message):
    for q in list(feeds[feed]):
        q.put(message)


def event(kind, data):
    tell('/events', {'type': kind, 'data': data, 'wall': time.time()})


def speak():
    line[0] += 1
    n = line[0]
    with wave.open(WAV) as w:
        rate, sound = w.getframerate(), w.readframes(w.getnframes())
    step = rate // 2 * 2
    for i in range(0, len(sound), step):
        tell('/avatar/voice', {'t': 'pcm', 'id': n, 'rate': rate, 'pcm': base64.b64encode(sound[i:i + step]).decode()})
    tell('/avatar/voice', {'t': 'end', 'id': n})
    time.sleep(1)
    start = time.time()
    tell('/avatar/voice', {'t': 'play', 'id': n, 'at': start})
    event('speech_start', {})
    part = rate // 20 * 2
    for i in range(0, len(sound) - part, part):
        time.sleep(max(0, start + i / 2 / rate - time.time()))
        s = struct.unpack(f'<{part // 2}h', sound[i:i + part])
        loud = min(1, math.sqrt(sum(x * x for x in s) / len(s)) / 5000)
        event('speech_viseme', {'viseme': ['aa', 'oh', 'ee'][i // part // 3 % 3], 'weight': loud})
    event('speech_end', {})


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *a):
        pass

    def reply(self, body, kind='application/json', code=200):
        self.send_response(code)
        for k, v in {'content-type': kind, 'content-length': str(len(body)), **HEAD}.items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('content-length', 0)))
        ok = self.headers.get('x-vtuber') == '1'
        print('POST', self.path, 'x-vtuber=' + str(self.headers.get('x-vtuber')), 'origin=' + str(self.headers.get('origin')), body[:300].decode('utf8', 'replace'), flush=True)
        self.reply(b'{}' if ok else b'{"error":"missing x-vtuber: 1 header"}', code=200 if ok else 403)

    def do_GET(self):
        path, _, query = self.path.partition('?')
        if path in feeds:
            q = queue.Queue()
            self.send_response(200)
            for k, v in {'content-type': 'text/event-stream', 'connection': 'close', **HEAD}.items():
                self.send_header(k, v)
            self.end_headers()
            feeds[path].append(q)
            try:
                while True:
                    try:
                        text = 'data: ' + json.dumps(q.get(timeout=5))
                    except queue.Empty:
                        text = ':'
                    self.wfile.write((text + '\n\n').encode())
                    self.wfile.flush()
            except OSError:
                feeds[path].remove(q)
            return
        if path == '/avatar/stage':
            return self.reply(json.dumps(look).encode())
        if path == '/test/report':
            print(time.strftime('%X'), urllib.parse.unquote(query), flush=True)
            return self.reply(b'{}')
        if path == '/test/speak':
            threading.Thread(target=speak, daemon=True).start()
            return self.reply(b'{}')
        if path == '/test/send':
            m = json.loads(urllib.parse.unquote(query))
            tell('/avatar/voice', m) if 't' in m else event(m['type'], m.get('data', {}))
            return self.reply(b'{}')
        file = os.path.realpath(STAGE + path + ('index.html' if path.endswith('/') else ''))
        if file.startswith(STAGE + '/') and os.path.isfile(file):
            with open(file, 'rb') as f:
                return self.reply(f.read() + (PROBE if path == '/embed/' else b''), mimetypes.guess_type(file)[0] or 'application/octet-stream')
        if not path.startswith('/avatar/'):
            print('404', self.path, flush=True)
            return self.reply(b'{}', code=404)
        if self.path not in kept:
            try:
                with urllib.request.urlopen(NOVA + self.path, timeout=30) as r:
                    kept[self.path] = r.read(), r.headers.get('content-type', 'application/octet-stream')
            except OSError as e:
                print('404', self.path, e, flush=True)
                return self.reply(b'{}', code=404)
        self.reply(*kept[self.path])


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = allow_reuse_address = True


Server(('127.0.0.1', PORT), Handler).serve_forever()
