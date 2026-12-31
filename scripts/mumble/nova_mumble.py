#!/usr/bin/env python3
"""Separate Mumble voice client and PipeWire bridge for Nova (48 kHz mono PCM)."""
import argparse
import array
import asyncio
import collections
import contextlib
import json
import os
import signal
import ssl
import subprocess
import sys

FRAME = 960  # 20 ms at 48 kHz
FRAME_BYTES = FRAME * 2


class Mixer:
    """Bound each sender's jitter queue and mix simultaneous speakers, not serialize them."""
    def __init__(self):
        self.pending = {}

    def push(self, session, pcm):
        queue = self.pending.setdefault(session, bytearray())
        queue.extend(pcm)
        if len(queue) > FRAME_BYTES * 10:
            del queue[:-FRAME_BYTES * 10]

    def remove(self, session):
        self.pending.pop(session, None)

    def frame(self):
        mixed = [0] * FRAME
        for session, data in list(self.pending.items()):
            count = min(len(data) // 2, FRAME)
            samples = array.array('h')
            samples.frombytes(data[:count * 2])
            if sys.byteorder != 'little':
                samples.byteswap()
            del data[:count * 2]
            for i, value in enumerate(samples):
                mixed[i] += value
            if not data:
                self.pending.pop(session, None)
        out = array.array('h', (max(-32768, min(32767, s)) for s in mixed))
        if sys.byteorder != 'little':
            out.byteswap()
        return out.tobytes()


class AudioGate:
    """Keep short quiet gaps and a little pre-roll, but stop transmitting idle silence."""
    def __init__(self, threshold=16, hangover=15):
        self.threshold, self.hangover = threshold, hangover
        self.remaining = 0
        self.pre = collections.deque(maxlen=3)

    def feed(self, pcm):
        samples = array.array('h')
        samples.frombytes(pcm)
        loud = any(abs(s) >= self.threshold for s in samples)
        if loud:
            self.remaining = self.hangover
            result = b''.join(self.pre) + pcm
            self.pre.clear()
            return result
        if self.remaining:
            self.remaining -= 1
            return pcm
        self.pre.append(pcm)
        return b''

    def clear(self):
        self.remaining = 0
        self.pre.clear()


MUTE_FIELDS = {'local_input', 'mumble_input', 'mumble_output', 'discord_input', 'discord_output'}


def output_muted(path):
    """Missing file means unmuted; invalid or inaccessible settings fail closed."""
    try:
        with open(path, encoding='utf-8') as f:
            value = json.load(f)
        if (not isinstance(value, dict) or value.keys() - MUTE_FIELDS or
                any(type(v) is not bool for v in value.values())):
            return True
        return value.get('mumble_output', False)
    except FileNotFoundError:
        return os.path.lexists(path)
    except (OSError, ValueError, UnicodeError):
        return True


class OutgoingAudio:
    """Discard captured audio and any queued/pre-roll audio while muted."""
    def __init__(self, buffer, path=None):
        self.buffer = buffer
        self.path = path if path is not None else os.environ.get('NOVA_MUTE_SETTINGS', 'data/mutes.json')
        self.gate = AudioGate()
        self.muted = False
        self.refresh()

    def refresh(self):
        self.muted = output_muted(self.path)
        if self.muted:
            self.buffer.clear()
            self.gate.clear()

    def feed(self, pcm):
        if self.muted:
            return
        outgoing = self.gate.feed(pcm)
        if outgoing:
            # A congested connection must not keep replaying stale speech.
            if self.buffer.buffered > .3:
                self.buffer.clear()
            self.buffer.write(outgoing, timeout=0)

    async def watch(self):
        while True:
            self.refresh()
            await asyncio.sleep(.05)


class PipeWireRoutes:
    """Own only modules created by this process; don't change default audio devices."""
    def __init__(self):
        self.modules = []
        self.prefix = f'nova_mumble_{os.getpid()}'
        self.in_sink = self.prefix + '_incoming'
        self.in_source = self.prefix + '_to_nova'
        self.out_sink = self.prefix + '_outgoing'
        self.out_source = self.prefix + '_from_nova'

    def load(self, *args):
        result = subprocess.run(['pactl', 'load-module', *args], text=True,
                                check=True, stdout=subprocess.PIPE)
        self.modules.append(result.stdout.strip())

    def open(self):
        try:
            self.load('module-null-sink', 'sink_name=' + self.in_sink)
            self.load('module-remap-source', 'source_name=' + self.in_source,
                      'master=' + self.in_sink + '.monitor')
            self.load('module-null-sink', 'sink_name=' + self.out_sink)
            self.load('module-remap-source', 'source_name=' + self.out_source,
                      'master=' + self.out_sink + '.monitor')
        except BaseException:
            self.close()
            raise

    def close(self):
        for module in reversed(self.modules):
            subprocess.run(['pactl', 'unload-module', module], check=False,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.modules.clear()


def args_parser():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('host', help='Mumble server hostname')
    p.add_argument('--port', type=int, default=64738)
    p.add_argument('--username', default='Nova')
    p.add_argument('--channel', help='Channel path relative to root, e.g. Gaming/General')
    p.add_argument('--ca-file', help='PEM certificate authority (or self-signed server certificate)')
    p.add_argument('--cert-file', help='PEM client certificate for registered Mumble users')
    p.add_argument('--key-file', help='PEM client private key (if separate)')
    p.add_argument('--insecure', action='store_true', help='Skip server certificate verification')
    p.add_argument('--managed', action='store_true', help=argparse.SUPPRESS)
    return p


def ssl_for(args):
    if args.insecure and args.ca_file:
        raise ValueError('--insecure and --ca-file cannot be combined')
    ctx = ssl.create_default_context(cafile=args.ca_file)
    if args.insecure:
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
    if args.cert_file:
        ctx.load_cert_chain(args.cert_file, args.key_file)
    elif args.key_file:
        raise ValueError('--key-file requires --cert-file')
    return ctx


def channel_id(state, path):
    parent = 0
    for name in filter(None, path.split('/')):
        channel = state.find_channel(name, parent=parent)
        if channel is None:
            raise ValueError(f'channel not found: {path}')
        parent = channel.channel_id
    return parent


async def create_process(binary, target, *, capture):
    cmd = [binary, '--raw', '--rate', '48000', '--channels', '1', '--format', 's16',
           '--latency', '20ms', '--target', target, '-']
    return await asyncio.create_subprocess_exec(*cmd,
        stdin=asyncio.subprocess.DEVNULL if capture else asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE if capture else asyncio.subprocess.DEVNULL)


async def receive_events(client, mixer):
    from pymumble_rev import events, opus
    decoders = {}
    try:
        async for event in client.events():
            if isinstance(event, events.AudioReceived):
                if event.opus_data:
                    decoder = decoders.get(event.sender_session)
                    if decoder is None:
                        decoder = decoders[event.sender_session] = opus.Decoder(channels=1)
                    mixer.push(event.sender_session, decoder.decode(event.opus_data))
                if event.is_terminator:
                    decoder = decoders.pop(event.sender_session, None)
                    if decoder:
                        decoder.close()
            elif isinstance(event, events.UserLeft):
                decoder = decoders.pop(event.user.session, None)
                if decoder:
                    decoder.close()
                mixer.remove(event.user.session)
        raise ConnectionError(f'Mumble disconnected: {client.close_reason}')
    finally:
        for decoder in decoders.values():
            decoder.close()


async def play_incoming(proc, mixer):
    loop = asyncio.get_running_loop()
    deadline = loop.time()
    while True:
        proc.stdin.write(mixer.frame())
        await proc.stdin.drain()
        deadline += .02
        if deadline < loop.time() - .1:
            deadline = loop.time()
        await asyncio.sleep(max(0, deadline - loop.time()))


async def send_outgoing(proc, outgoing):
    while True:
        try:
            pcm = await proc.stdout.readexactly(FRAME_BYTES)
        except asyncio.IncompleteReadError as e:
            raise RuntimeError('pw-record stopped') from e
        outgoing.feed(pcm)


async def watch_channel(client, target):
    """Stop the bridge if the server moves it away from an explicitly selected channel."""
    while True:
        if not client.connected:
            raise ConnectionError(f'Mumble disconnected: {client.close_reason}')
        if client.state.myself.channel_id != target:
            raise RuntimeError('Mumble moved the bot out of the requested channel; stopping audio')
        await asyncio.sleep(.02)


async def run(args, password=None):
    from pymumble_rev import ClientConfig, MumbleClient
    from pymumble_rev.audio import PcmBuffer
    config = ClientConfig(username=args.username, password=password,
                          client_type='bot')
    routes = PipeWireRoutes()
    processes = []
    tasks = []
    try:
        async with MumbleClient(args.host, config, port=args.port, receive_audio=False,
                                ssl_context=ssl_for(args)) as client:
            target = None
            if args.channel:
                target = channel_id(client.state, args.channel)
                await client.move(target)
                # The server can deny a move. Never start transmitting in the wrong channel.
                async with asyncio.timeout(10):
                    while client.state.myself.channel_id != target:
                        if not client.connected:
                            raise ConnectionError(f'Mumble disconnected: {client.close_reason}')
                        await asyncio.sleep(.05)
            routes.open()
            player = await create_process('pw-play', routes.in_sink, capture=False)
            processes.append(player)
            recorder = await create_process('pw-record', routes.out_source, capture=True)
            processes.append(recorder)
            buffer = PcmBuffer(channels=1, capacity=.5)
            client.play(buffer)
            outgoing = OutgoingAudio(buffer)
            mixer = Mixer()
            # Ignore audio from the server's initial channel before an optional move.
            client.receive_audio = True
            if args.managed:
                print(json.dumps({'source': routes.in_source, 'sink': routes.out_sink}), flush=True)
            else:
                print('\nMumble connected. Start Nova in another terminal from the project directory:', flush=True)
                print(f'cargo run --release --bin listen -- --device {routes.in_source} '
                      f'--voice-sink {routes.out_sink} --remote-audio', flush=True)
                print('Leave this process running; Ctrl+C disconnects and removes its audio devices.', flush=True)
            tasks = [asyncio.create_task(receive_events(client, mixer)),
                     asyncio.create_task(play_incoming(player, mixer)),
                     asyncio.create_task(send_outgoing(recorder, outgoing)),
                     asyncio.create_task(outgoing.watch())]
            if target is not None:
                tasks.append(asyncio.create_task(watch_channel(client, target)))
            done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
            for task in done:
                task.result()
    finally:
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        try:
            for process in processes:
                if process.returncode is None:
                    with contextlib.suppress(ProcessLookupError):
                        process.terminate()
            for process in processes:
                with contextlib.suppress(ProcessLookupError, asyncio.TimeoutError):
                    await asyncio.wait_for(process.wait(), 2)
                if process.returncode is None:
                    with contextlib.suppress(ProcessLookupError):
                        process.kill()
                    await process.wait()
        finally:
            routes.close()


def main():
    args = args_parser().parse_args()
    password = os.environ.pop('MUMBLE_PASSWORD', None)
    try:
        async def with_signals():
            loop = asyncio.get_running_loop()
            task = asyncio.current_task()
            loop.add_signal_handler(signal.SIGTERM, task.cancel)
            try:
                await run(args, password)
            finally:
                loop.remove_signal_handler(signal.SIGTERM)
        asyncio.run(with_signals())
    except KeyboardInterrupt:
        pass
    except asyncio.CancelledError:
        pass
    except Exception as e:
        message = str(e)
        if password:
            message = message.replace(password, '[redacted]')
        if args.managed:
            print(json.dumps({'error': message or 'connection failed'}), flush=True)
        else:
            print(f'Mumble bridge: {message}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
