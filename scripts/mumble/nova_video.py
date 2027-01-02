"""Nova's camera for Mumble servers with video (the mumble-video fork).

The picture arrives already encoded (VP8). This module announces the stream over the
control connection and sends the frames over UDP. The voice keeps using the control
connection: the server only moves it to UDP for someone who sends voice that way.
"""
import asyncio
import collections
import hashlib
import json
import os
import struct
import sys
import time

from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

VERSION = 0
UDP_TUNNEL, CRYPT_SETUP, PERMISSION_DENIED, SERVER_CONFIG = 1, 15, 12, 24
VIDEO_STATE, VIDEO_SUBSCRIBE = 27, 28
FEATURE_VIDEO = 1
UDP_PING, UDP_VIDEO, UDP_NACK = 1, 2, 3
CHANNEL_AUDIO, CHANNEL_VIDEO = 0, 1
VP8, CAMERA = 2, 1
SHARE_VIDEO = 0x1000  # the permission a channel can withhold
MAX_PAYLOAD = 1098  # what is left of a 1200 byte datagram with every header at its widest
MAX_FRAGMENTS = 256
HISTORY_S = 1.0
MASK = (1 << 128) - 1


def varint(value):
    out = bytearray()
    while value > 0x7F:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def field(number, value):
    if isinstance(value, (bytes, str)):
        value = value.encode() if isinstance(value, str) else value
        return varint(number << 3 | 2) + varint(len(value)) + value
    return varint(number << 3) + varint(int(value))


def fields(data):
    """Yield (number, value) for each protobuf field; raises ValueError when malformed."""
    pos = 0

    def number():
        nonlocal pos
        value = shift = 0
        while True:
            if pos >= len(data) or shift > 63:
                raise ValueError('bad varint')
            byte = data[pos]
            pos += 1
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                return value

    while pos < len(data):
        key = number()
        wire = key & 7
        if wire == 0:
            yield key >> 3, number()
            continue
        size = {1: 8, 5: 4}.get(wire)
        if wire == 2:
            size = number()
        if size is None or pos + size > len(data):
            raise ValueError('bad field')
        value = bytes(data[pos:pos + size])
        pos += size
        yield key >> 3, value if wire == 2 else int.from_bytes(value, 'little')


def packed(value):
    """A repeated number: one varint, or a packed list of them."""
    if isinstance(value, int):
        return [value]
    out, current, shift = [], 0, 0
    for byte in value:
        current |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            out.append(current)
            current = shift = 0
    return out


def double(block):
    return (block << 1 & MASK) ^ (0x87 if block >> 127 else 0)


class Ocb2:
    """AES-128-OCB2 as Mumble uses it, with its guard against the 2019 forgery."""
    def __init__(self, key):
        cipher = Cipher(algorithms.AES(key), modes.ECB())
        self.enc = cipher.encryptor().update
        self.dec = cipher.decryptor().update

    def _block(self, value):
        return int.from_bytes(self.enc(value.to_bytes(16, 'big')), 'big')

    def _deltas(self, nonce, count):
        delta = int.from_bytes(self.enc(nonce), 'big')
        out = []
        for _ in range(count):
            delta = double(delta)
            out.append(delta)
        return out

    def _finish(self, delta, checksum):
        return self._block(delta ^ double(delta) ^ checksum).to_bytes(16, 'big')

    def encrypt(self, plain, nonce):
        full = (len(plain) - 1) // 16
        deltas = self._deltas(nonce, full + 1)
        blocks = [int.from_bytes(plain[i * 16:i * 16 + 16], 'big') for i in range(full)]
        if blocks and blocks[-1] >> 8 == 0:
            blocks[-1] ^= 1 << 120
        checksum = 0
        for block in blocks:
            checksum ^= block
        mask = b''.join(d.to_bytes(16, 'big') for d in deltas[:-1])
        head = b''
        if full:
            size = full * 16
            whole = int.from_bytes(mask, 'big')
            data = int.from_bytes(b''.join(b.to_bytes(16, 'big') for b in blocks), 'big')
            coded = self.enc((data ^ whole).to_bytes(size, 'big'))
            head = (int.from_bytes(coded, 'big') ^ whole).to_bytes(size, 'big')
        tail = plain[full * 16:]
        pad = self._block(deltas[-1] ^ len(tail) * 8).to_bytes(16, 'big')
        checksum ^= int.from_bytes(tail + pad[len(tail):], 'big')
        return head + bytes(a ^ b for a, b in zip(tail, pad)), self._finish(deltas[-1], checksum)

    def decrypt(self, coded, nonce):
        full = (len(coded) - 1) // 16
        deltas = self._deltas(nonce, full + 1)
        out, checksum = [], 0
        for i in range(full):
            block = int.from_bytes(coded[i * 16:i * 16 + 16], 'big') ^ deltas[i]
            block = int.from_bytes(self.dec(block.to_bytes(16, 'big')), 'big') ^ deltas[i]
            checksum ^= block
            out.append(block.to_bytes(16, 'big'))
        tail = coded[full * 16:]
        pad = self._block(deltas[-1] ^ len(tail) * 8)
        last = int.from_bytes(tail.ljust(16, b'\0'), 'big') ^ pad
        if last >> 8 == deltas[-1] >> 8:
            raise ValueError('forged packet')
        return (b''.join(out) + last.to_bytes(16, 'big')[:len(tail)],
                self._finish(deltas[-1], checksum ^ last))


class VideoCrypt:
    """The video channel: its own key, an explicit sequence number as nonce."""
    def __init__(self, session_key, server=False):
        def derive(label, size):
            return hashlib.sha256(session_key + label).digest()[:size]
        self.ocb = Ocb2(derive(b'mumble-video-key', 16))
        self.out = derive(b'mumble-video-nonce-c2s', 12)
        self.back = derive(b'mumble-video-nonce-s2c', 12)
        if server:
            self.out, self.back = self.back, self.out
        self.sequence = 0
        self.seen = collections.deque(maxlen=512)

    def encrypt(self, plain):
        if self.sequence >= 0xFFFFFFFE:
            raise OverflowError('video sequence exhausted')  # never reuse a nonce
        self.sequence += 1
        number = struct.pack('>I', self.sequence)
        coded, tag = self.ocb.encrypt(plain, self.out + number)
        return bytes([CHANNEL_VIDEO]) + number + tag[:3] + coded

    def decrypt(self, datagram):
        if len(datagram) <= 8 or datagram[0] != CHANNEL_VIDEO:
            raise ValueError('not a video packet')
        number = datagram[1:5]
        if number in self.seen:
            raise ValueError('replayed packet')
        plain, tag = self.ocb.decrypt(datagram[8:], self.back + number)
        if tag[:3] != datagram[5:8]:
            raise ValueError('packet failed its check')
        self.seen.append(number)
        return plain


class VoiceCrypt:
    """Only for pings, which tell the server which address this user sends from."""
    def __init__(self, key, nonce):
        self.ocb, self.nonce = Ocb2(key), int.from_bytes(nonce, 'little')

    def encrypt(self, plain):
        self.nonce = self.nonce + 1 & MASK
        nonce = self.nonce.to_bytes(16, 'little')
        coded, tag = self.ocb.encrypt(plain, nonce)
        return bytes([CHANNEL_AUDIO, nonce[0]]) + tag[:3] + coded


def fragments(stream, number, data, keyframe, width, height, now_us):
    """One encoded frame as plain packets, ready to encrypt."""
    count = max(1, -(-len(data) // MAX_PAYLOAD))
    if count > MAX_FRAGMENTS:
        return []
    out = []
    for i in range(count):
        # Zero is protobuf's default and is left out, as the client's own sender does.
        meta = [(2, stream), (3, number), (5, i), (6, count),
                (7, data[i * MAX_PAYLOAD:(i + 1) * MAX_PAYLOAD]), (8, keyframe), (9, True), (10, now_us)]
        if i == 0:
            meta += [(18, width), (19, height)]
        out.append(bytes([UDP_VIDEO]) + b''.join(field(n, v) for n, v in meta if v))
    return out


class Camera(asyncio.DatagramProtocol):
    """One video stream on an existing Mumble connection."""
    def __init__(self, client, report):
        self.client, self.report = client, report
        self.supported = False
        self.configured = False
        self.legacy = False
        self.crypt = self.voice = None
        self.key = self.nonce = None
        self.transport = None
        self.stream = 0
        self.live = None  # (width, height, fps) while announced
        self.live_bw = 0
        self._last_state_announce = 0.0
        self.frame = 0
        self.need_key = True
        self.history = collections.OrderedDict()
        self.others = {}  # session: ids of the streams that user shares
        self._incoming = {}  # (sender, stream, frame_no): dict(frags, total, w, h, ts)
        self._last_decode = 0.0
        self._decode_busy = False
        self._last_sub_refresh = 0.0
        self.connection = client._conn
        self._hook()

    @staticmethod
    def announce_support():
        """Say at login that this client speaks video; other servers ignore the field."""
        from pymumble_rev import connection
        original = connection.pb.Authenticate

        def authenticate(*args, **kwargs):
            message = original(*args, **kwargs)
            if message.username:
                message.MergeFromString(field(7, FEATURE_VIDEO))
            return message
        connection.pb = _Replace(connection.pb, Authenticate=authenticate)

    def _hook(self):
        dispatch = self.connection._dispatch

        def observe(kind, payload, out):
            try:
                self.control(kind, bytes(payload))
            except ValueError:
                pass  # A malformed message must never end the call.
            dispatch(kind, payload, out)
        self.connection._dispatch = observe

    def send_control(self, kind, payload):
        self.connection._outbound += struct.pack('>HI', kind, len(payload)) + payload
        self.client._writer.write(self.connection.data_to_send())

    def control(self, kind, payload):
        if kind == VERSION:
            # The fork's first releases carry video without saying so. All of them give exactly this version.
            values = dict(fields(payload))
            self.legacy = values.get(2) == b'1.7.0' and values.get(1) == 0x010700
        elif kind == CRYPT_SETUP:
            values = dict(fields(payload))
            if 1 in values:
                self.key, self.nonce = values[1], values.get(2)
                self.crypt = VideoCrypt(self.key)
                self.voice = VoiceCrypt(self.key, self.nonce)
        elif kind == SERVER_CONFIG and not self.configured:
            self.configured = True
            features = [f for n, v in fields(payload) if n == 8 for f in packed(v)]
            self.supported = FEATURE_VIDEO in features or (self.legacy and not features)
        elif kind == VIDEO_STATE:
            values = dict(fields(payload))
            session, stream = values.get(1), values.get(2, 0)
            if isinstance(session, int):
                streams = self.others.setdefault(session, set())
                active = bool(values.get(3))
                (streams.add if active else streams.discard)(stream)
                if not streams:
                    del self.others[session]
                if active and session != self.client.state.session and self.supported and self.crypt:
                    try:
                        loop = asyncio.get_running_loop()
                        loop.create_task(self.subscribe_peer(session, stream))
                    except RuntimeError:
                        pass
        elif kind == VIDEO_SUBSCRIBE and self.live:
            values = dict(fields(payload))
            if values.get(1) == self.client.state.session and values.get(2, 0) == self.stream and values.get(4):
                self.want_keyframe()
        elif kind == PERMISSION_DENIED and self.live and self.frame < 30:
            values = dict(fields(payload))
            reason = values.get(4, b'')
            if values.get(1) != SHARE_VIDEO and b'video' not in reason:
                return
            self.live = None
            self.report({'video': 'refused', 'reason': reason.decode('utf-8', 'replace')
                         or 'Nova is not allowed to share video in this channel'})

    def shares(self, session):
        """Whether the server said that this user shares video. False can mean that it did not say."""
        return session in self.others

    def want_keyframe(self):
        self.need_key = True
        self.report({'keyframe': True})

    async def ensure_udp(self):
        if self.transport is None:
            # A tunnelled packet first: it keeps the voice on the control connection.
            self.send_control(UDP_TUNNEL, bytes([UDP_PING]) + field(1, 1))
            peer = self.client._writer.get_extra_info('peername')
            loop = asyncio.get_running_loop()
            self.transport, _ = await loop.create_datagram_endpoint(lambda: self, remote_addr=peer[:2])

    async def subscribe_peer(self, session, stream):
        try:
            if not self.supported or not self.crypt:
                return
            await self.ensure_udp()
            self.ping()
            self.ping()
            self.send_control(VIDEO_SUBSCRIBE, field(1, session) + field(2, stream) + field(4, True))
        except Exception:
            pass

    async def start(self, width, height, fps, bandwidth):
        if self.live:
            self.stop()
        if not self.supported or not self.crypt:
            self.report({'video': 'unsupported', 'reason': 'This Mumble server does not carry video'})
            return
        await self.ensure_udp()
        for _ in range(3):
            self.ping()
        self.stream += 1
        self.frame, self.need_key = 0, True
        self.history.clear()
        self.live = (width, height, fps)
        self.live_bw = bandwidth
        self._last_state_announce = time.monotonic()
        self.send_control(VIDEO_STATE, b''.join(field(n, v) for n, v in [
            (2, self.stream), (3, True), (4, VP8), (5, CAMERA), (6, 'Nova'),
            (7, width), (8, height), (9, fps), (10, bandwidth)]))
        self.report({'video': 'live'})
        self.want_keyframe()

    def stop(self):
        if self.live:
            self.live = None
            self.send_control(VIDEO_STATE, field(2, self.stream))
            self.report({'video': 'off'})

    def close(self):
        if self.transport:
            self.transport.close()
            self.transport = None

    def ping(self):
        if self.transport and self.voice:
            self.transport.sendto(self.voice.encrypt(bytes([UDP_PING]) + field(1, time.monotonic_ns() // 1000)))

    async def keep_alive(self):
        while True:
            await asyncio.sleep(5)
            self.ping()
            now = time.monotonic()
            if self.live and (now - self._last_state_announce) >= 15.0:
                self._last_state_announce = now
                w, h, fps = self.live
                self.send_control(VIDEO_STATE, b''.join(field(n, v) for n, v in [
                    (2, self.stream), (3, True), (4, VP8), (5, CAMERA), (6, 'Nova'),
                    (7, w), (8, h), (9, fps), (10, self.live_bw or 2_500_000)]))
            if self.others and (now - self._last_sub_refresh) >= 8.0 and (now - self._last_decode) >= 6.0:
                self._last_sub_refresh = now
                for session, streams in list(self.others.items()):
                    if session == self.client.state.session:
                        continue
                    for stream in list(streams):
                        await self.subscribe_peer(session, stream)

    def send(self, data, keyframe):
        if not self.live or not self.transport or (self.need_key and not keyframe):
            return
        width, height, _ = self.live
        now = time.monotonic()
        packets = fragments(self.stream, self.frame + 1, data, keyframe, width, height, int(now * 1e6))
        if not packets:
            self.want_keyframe()
            return
        self.frame += 1
        self.need_key = False
        self.history[self.frame] = (now, packets)
        while self.history and now - next(iter(self.history.values()))[0] > HISTORY_S:
            self.history.popitem(last=False)
        for packet in packets:
            self.transport.sendto(self.crypt.encrypt(packet))

    def datagram_received(self, data, addr):
        try:
            plain = self.crypt.decrypt(data)
            if plain[0] == UDP_NACK:
                self.resend(plain[1:])
            elif plain[0] == UDP_VIDEO:
                self._on_incoming_video(plain[1:])
        except (ValueError, IndexError):
            pass

    def _on_incoming_video(self, payload):
        now = time.monotonic()
        if self._decode_busy or (now - self._last_decode) < 2.5:
            return
        d = {}
        for n, v in fields(payload):
            d[n] = v
        is_key = bool(d.get(8))
        if not is_key:
            return
        sender = d.get(1)
        stream = d.get(2, 0)
        frame_no = d.get(3, 0)
        frag_idx = d.get(5, 0)
        frag_cnt = d.get(6, 1)
        chunk = d.get(7, b'')
        if not isinstance(sender, int) or not isinstance(chunk, bytes) or not chunk:
            return
        if not (1 <= frag_cnt <= 128) or not (0 <= frag_idx < frag_cnt):
            return
        w = int(d.get(18, 0) or 1280)
        h = int(d.get(19, 0) or 720)
        key = (sender, stream, frame_no)
        entry = self._incoming.get(key)
        if entry is None:
            if len(self._incoming) >= 4:
                oldest = next(iter(self._incoming))
                self._incoming.pop(oldest, None)
            entry = {'frags': {}, 'total': frag_cnt, 'w': w, 'h': h, 'ts': now}
            self._incoming[key] = entry
        if w and h:
            entry['w'], entry['h'] = w, h
        entry['frags'][frag_idx] = chunk
        if len(entry['frags']) >= entry['total']:
            self._incoming.pop(key, None)
            vp8 = b''.join(entry['frags'][i] for i in range(entry['total']) if i in entry['frags'])
            if vp8:
                self._decode_busy = True
                try:
                    loop = asyncio.get_running_loop()
                    loop.create_task(self._decode_vp8_keyframe(sender, vp8, entry['w'], entry['h']))
                except RuntimeError:
                    self._decode_busy = False

    async def _decode_vp8_keyframe(self, sender, vp8_bytes, width, height):
        try:
            w = max(16, min(4096, int(width or 1280)))
            h = max(16, min(4096, int(height or 720)))
            ivf = (
                b'DKIF'
                + struct.pack('<HH4sHHII', 0, 32, b'VP80', w, h, 30, 1)
                + struct.pack('<II', 1, 0)
                + struct.pack('<IQ', len(vp8_bytes), 0)
                + vp8_bytes
            )
            proc = await asyncio.create_subprocess_exec(
                'ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'ivf', '-i', 'pipe:0',
                '-frames:v', '1', '-vf', "scale='min(960,iw)':-2",
                '-f', 'image2', '-vcodec', 'mjpeg', '-q:v', '6', 'pipe:1',
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.DEVNULL,
            )
            stdout, _ = await asyncio.wait_for(proc.communicate(ivf), timeout=3.0)
            if proc.returncode == 0 and stdout.startswith(b'\xff\xd8'):
                os.makedirs('data/mumble', exist_ok=True)
                img_tmp = 'data/mumble/.incoming-latest.jpg.tmp'
                img_out = 'data/mumble/incoming-latest.jpg'
                meta_tmp = 'data/mumble/.incoming.json.tmp'
                meta_out = 'data/mumble/incoming.json'
                with open(img_tmp, 'wb') as fh:
                    fh.write(stdout)
                os.replace(img_tmp, img_out)
                user = self.client.state.users.get(sender)
                sender_name = user.name if user is not None else 'caller'
                with open(meta_tmp, 'w', encoding='utf-8') as fh:
                    json.dump({'wall': time.time(), 'sender': sender_name}, fh)
                os.replace(meta_tmp, meta_out)
                self._last_decode = time.monotonic()
        except Exception:
            pass
        finally:
            self._decode_busy = False

    def resend(self, payload):
        top = list(fields(payload))
        if dict(top).get(2, 0) != self.stream:
            return
        for unit in [v for n, v in top if n == 3 and isinstance(v, bytes)][:32]:
            values, wanted = {}, []
            for n, v in fields(unit):
                if n == 4:
                    wanted += packed(v)
                else:
                    values[n] = v
            _, packets = self.history.get(values.get(1, 0), (0, []))
            mask = values.get(3, 0)
            if not wanted:
                wanted = [i for i in range(64) if mask >> i & 1] if mask else range(len(packets))
            for i in sorted(set(wanted)):
                if i < len(packets):
                    self.transport.sendto(self.crypt.encrypt(packets[i]))

    def error_received(self, exc):
        pass  # A blocked UDP port shows up as no picture, never as a lost call.


class _Replace:
    """A module with a few names replaced, leaving the original untouched."""
    def __init__(self, module, **names):
        self.__dict__.update(names)
        self._module = module

    def __getattr__(self, name):
        return getattr(self._module, name)


async def read_pictures(camera, source=None):
    """Follow Nova's instructions on stdin: one kind byte, a length, then the body."""
    reader = asyncio.StreamReader(limit=4 << 20)
    await asyncio.get_running_loop().connect_read_pipe(
        lambda: asyncio.StreamReaderProtocol(reader), source or sys.stdin)
    try:
        while True:
            kind, size = struct.unpack('>cI', await reader.readexactly(5))
            if size > 2 << 20:
                raise ValueError('oversized picture')
            body = await reader.readexactly(size)
            if kind == b'S':
                await camera.start(**json.loads(body))
            elif kind == b'X':
                camera.stop()
            elif kind in b'KD':
                camera.send(body, kind == b'K')
    except asyncio.IncompleteReadError:
        camera.stop()
        await asyncio.Event().wait()  # Losing the picture must not end the call.
