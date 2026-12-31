"""Exercise a local Mumble server and real PipeWire routing in both directions."""
import array
import asyncio
import math
import os
import re
import ssl
import sys
from pathlib import Path
from pymumble_rev import ClientConfig, MumbleClient, events, opus
from pymumble_rev.audio import PcmBuffer

ROOT = Path(__file__).resolve().parents[2]
RATE = 48000
PCM = array.array('h', (int(12000 * math.sin(2 * math.pi * 440 * i / RATE)) for i in range(RATE))).tobytes()


async def main():
    port = int(sys.argv[1])
    bot = await asyncio.create_subprocess_exec(sys.executable, str(ROOT / 'scripts/mumble/nova_mumble.py'),
        '127.0.0.1', '--port', str(port), '--insecure', stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE)
    recorder = None
    try:
        command = ''
        for _ in range(3):
            line = await asyncio.wait_for(bot.stdout.readline(), 15)
            if not line:
                raise RuntimeError((await bot.stderr.read()).decode())
            command += line.decode()
            if '--remote-audio' in command:
                break
        source = re.search(r'--device (\S+)', command).group(1)
        sink = re.search(r'--voice-sink (\S+)', command).group(1)
        ctx = ssl._create_unverified_context()
        async with MumbleClient('127.0.0.1', ClientConfig(username='NovaTestPeer'),
                                port=port, ssl_context=ctx, receive_audio=True) as peer:
            recorder = await asyncio.create_subprocess_exec('pw-record', '--raw', '--rate', '48000',
                '--channels', '1', '--format', 's16', '--target', source, '-',
                stdout=asyncio.subprocess.PIPE)
            await asyncio.sleep(.5)
            buf = PcmBuffer(capacity=2)
            buf.write(PCM)
            buf.close()
            peer.play(buf)
            incoming = await asyncio.wait_for(recorder.stdout.readexactly(RATE * 2 * 2), 6)
            peak = max(abs(x) for x in array.array('h', incoming))
            if peak < 1000:
                raise AssertionError(f'Mumble to Nova audio peak too low: {peak}')
            print(f'Mumble -> Nova source peak: {peak}')

            async def receive():
                decoder = opus.Decoder(channels=1)
                try:
                    async for event in peer.events():
                        if isinstance(event, events.AudioReceived) and event.opus_data:
                            samples = array.array('h', decoder.decode(event.opus_data))
                            if samples and max(abs(x) for x in samples) > 1000:
                                return max(abs(x) for x in samples)
                finally:
                    decoder.close()
            receiver = asyncio.create_task(receive())
            player = await asyncio.create_subprocess_exec('pw-play', '--raw', '--rate', '48000',
                '--channels', '1', '--format', 's16', '--target', sink, '-', stdin=asyncio.subprocess.PIPE)
            player.stdin.write(PCM)
            await player.stdin.drain()
            player.stdin.close()
            await player.wait()
            peak = await asyncio.wait_for(receiver, 8)
            print(f'Nova sink -> Mumble peak: {peak}')
    finally:
        if recorder and recorder.returncode is None:
            recorder.terminate()
            await recorder.wait()
        if bot.returncode is None:
            bot.send_signal(__import__('signal').SIGINT)
            await asyncio.wait_for(bot.wait(), 5)
        if bot.returncode:
            print((await bot.stderr.read()).decode(), file=sys.stderr)
            raise RuntimeError(f'bridge exited {bot.returncode}')


asyncio.run(main())
