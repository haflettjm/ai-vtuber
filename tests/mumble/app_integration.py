"""Exercise Nova's HTTP integration, own identity, live routing and ASR on a local server."""
import array
import asyncio
import json
import math
import os
import pathlib
import re
import signal
import ssl
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pymumble_rev import ClientConfig, MumbleClient, events, opus
from pymumble_rev.audio import PcmBuffer

ROOT = pathlib.Path(__file__).resolve().parents[2]
PORT = int(sys.argv[1])
UI_PORT = 18766


def request(method, path, body=None, guard=True):
    headers = {'Content-Type': 'application/json'}
    if guard:
        headers['x-vtuber'] = '1'
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f'http://127.0.0.1:{UI_PORT}{path}', data=data,
                                 headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=40) as response:
        return json.load(response)


async def wait_for_state(wanted, old_pid):
    for _ in range(300):
        try:
            state = await asyncio.to_thread(request, 'GET', '/integrations/mumble')
            if state['pid'] == old_pid and state['state'] == wanted:
                return state
        except (OSError, urllib.error.URLError):
            pass
        await asyncio.sleep(.1)
    raise TimeoutError(f'Nova did not restart into {wanted}')


async def main():
    modules = []
    nova = None
    image = os.environ.get('NOVA_TEST_IMAGE')
    container_name = f'nova-integration-{os.getpid()}'
    with tempfile.TemporaryDirectory(prefix='nova-mumble-ui-') as temp:
        root = pathlib.Path(temp)
        try:
            (root / 'models').symlink_to(ROOT / 'models', target_is_directory=True)
            (root / 'scripts').symlink_to(ROOT / 'scripts', target_is_directory=True)
            (root / 'data').mkdir()
            (root / 'runs').mkdir()
            (root / 'data/mumble-venv').symlink_to(ROOT / 'data/mumble-venv', target_is_directory=True)
            cfg = root / 'config.toml'
            cfg.write_text('[brain]\nenabled=false\n[voice]\nenabled=false\n[ui]\nport=18766\n[audio]\nrecord_session=false\n[asr]\nmodel_path="models/ggml-base.en-q5_1.bin"\n')
            def module(*args):
                value = subprocess.check_output(['pactl', 'load-module', *args], text=True).strip()
                modules.append(value)
            module('module-null-sink', 'sink_name=nova_ui_test_local')
            module('module-remap-source', 'source_name=nova_ui_test_local_source', 'master=nova_ui_test_local.monitor')
            if image:
                runtime = os.environ['XDG_RUNTIME_DIR']
                render = os.environ.get('NOVA_RENDER_DEVICE', '/dev/dri/renderD128')
                command = ['podman','run','--rm','--init','--name',container_name,'--network','host',
                    '--userns','keep-id','--group-add','keep-groups','--device',f'{render}:{render}',
                    '-e',f'XDG_RUNTIME_DIR={runtime}','-e',f'PULSE_SERVER=unix:{runtime}/pulse/native',
                    '-v',f'{cfg}:/app/config.toml:ro','-v',f'{ROOT / "models"}:/app/models:ro',
                    '-v',f'{root / "data"}:/app/data:rw','-v',f'{root / "runs"}:/app/runs:rw',
                    '-v',f'{runtime}/pipewire-0:{runtime}/pipewire-0:ro',
                    '-v',f'{runtime}/pulse/native:{runtime}/pulse/native:ro',
                    image,'--config','/app/config.toml','--device','nova_ui_test_local_source']
            else:
                command = [str(ROOT / 'target/debug/listen'), '--config', str(cfg),
                           '--device', 'nova_ui_test_local_source', '--no-window']
            nova = await asyncio.create_subprocess_exec(*command, cwd=root,
                stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.PIPE, start_new_session=True)
            while True:
                line = (await asyncio.wait_for(nova.stderr.readline(), 60)).decode()
                if not line:
                    raise RuntimeError('Nova exited during startup')
                if 'Listening on' in line:
                    break
            settings = {'host':'127.0.0.1', 'port':PORT, 'username':'NovaUITest', 'channel':'', 'ca_file':'', 'insecure':True}
            try:
                request('POST', '/integrations/mumble', {'settings':settings}, guard=False)
                raise AssertionError('unguarded connect accepted')
            except urllib.error.HTTPError as e:
                assert e.code == 403
            invalid = dict(settings, host='')
            try:
                request('POST', '/integrations/mumble', {'settings':invalid})
                raise AssertionError('empty server accepted')
            except urllib.error.HTTPError as e:
                assert e.code == 400
            assert 'server' in request('GET', '/integrations/mumble')['message']
            request('POST', '/mutes', {'route':'local_input', 'muted':True})
            assert request('GET', '/mutes')['local_input'] is True
            existing_sink_ids = {line.split()[0] for line in subprocess.check_output(
                ['pactl', 'list', 'short', 'sinks'], text=True).splitlines()}
            old_pid = request('GET', '/integrations/mumble')['pid']
            try:
                await asyncio.to_thread(request, 'POST', '/integrations/mumble', {'settings':settings})
            except (OSError, urllib.error.URLError):
                pass  # The old HTTP server may stop while returning the restart response.
            state = await wait_for_state('connected', old_pid)
            connected_pid = state['pid']
            mute_state = request('GET', '/mutes')
            assert mute_state['local_input'] is True and mute_state['mumble_input'] is False
            cert = root / 'data/mumble/nova-cert.pem'
            key = root / 'data/mumble/nova-key.pem'
            before = cert.read_bytes()
            assert key.stat().st_mode & 0o777 == 0o600
            saved = (root / 'data/mumble/settings.json').read_text()
            assert 'NovaUITest' in saved and 'password' not in saved
            sinks = subprocess.check_output(['pactl','list','short','sinks'], text=True)
            new_sinks = [line.split() for line in sinks.splitlines()
                         if re.search(r'nova_mumble_\d+_outgoing', line)
                         and line.split()[0] not in existing_sink_ids]
            assert len(new_sinks) == 1, f'Expected one new Mumble sink: {new_sinks}'
            # Use the PipeWire node ID: different containers can reuse the same PID/name.
            sink = new_sinks[0][0]
            raw_wav = subprocess.check_output(['espeak-ng','--stdout','-s','150','the quick brown fox jumps over the lazy dog'])
            pcm = subprocess.run(['ffmpeg','-loglevel','error','-i','pipe:0','-f','s16le','-ac','1','-ar','48000','pipe:1'],input=raw_wav,stdout=subprocess.PIPE,check=True).stdout
            async with MumbleClient('127.0.0.1', ClientConfig(username='UIIntegrationPeer'), port=PORT,
                                    ssl_context=ssl._create_unverified_context(), receive_audio=True) as peer:
                assert any(user.name == 'NovaUITest' for user in peer.state.users.values())
                await asyncio.sleep(.5)
                buf = PcmBuffer(capacity=10); buf.write(pcm); buf.close()
                await peer.play(buf)
                await asyncio.sleep(5)
                audio_times = asyncio.Queue()
                async def consume_audio():
                    decoder = opus.Decoder(channels=1)
                    try:
                        async for event in peer.events():
                            if isinstance(event, events.AudioReceived) and event.opus_data:
                                samples = array.array('h', decoder.decode(event.opus_data))
                                if samples and max(abs(x) for x in samples) > 1000:
                                    audio_times.put_nowait(asyncio.get_running_loop().time())
                    finally: decoder.close()
                consumer = asyncio.create_task(consume_audio())
                tone = array.array('h', (int(10000*math.sin(2*math.pi*440*i/48000)) for i in range(48000))).tobytes()
                async def play_tone(count=1):
                    player = await asyncio.create_subprocess_exec('pw-play','--raw','--rate','48000','--channels','1',
                        '--format','s16','--target',sink,'-',stdin=asyncio.subprocess.PIPE)
                    player.stdin.write(tone * count); await player.stdin.drain(); player.stdin.close(); await player.wait()
                request('POST', '/mutes', {'route':'mumble_output', 'muted':True})
                await asyncio.sleep(.2)
                await play_tone()
                try:
                    await asyncio.wait_for(audio_times.get(), 2)
                    raise AssertionError('muted Mumble output transmitted audio')
                except asyncio.TimeoutError:
                    pass
                request('POST', '/mutes', {'route':'mumble_output', 'muted':False})
                await asyncio.sleep(.2)
                await play_tone()
                try:
                    await asyncio.wait_for(audio_times.get(), 8)
                except asyncio.TimeoutError:
                    if consumer.done(): await consumer
                    raise
                # Drain previously received packets before testing an active-speech mute.
                await asyncio.sleep(.4)
                while not audio_times.empty(): audio_times.get_nowait()
                talking = asyncio.create_task(play_tone(4))
                await asyncio.wait_for(audio_times.get(), 5)
                request('POST', '/mutes', {'route':'mumble_output', 'muted':True})
                muted_at = asyncio.get_running_loop().time()
                await talking
                await asyncio.sleep(.8)
                late = []
                while not audio_times.empty():
                    if audio_times.get_nowait() - muted_at > .7: late.append(True)
                consumer.cancel()
                await asyncio.gather(consumer, return_exceptions=True)
                assert not late, 'Mumble output continued after being muted'
                request('POST', '/mutes', {'route':'mumble_output', 'muted':False})
                request('POST', '/mutes', {'route':'mumble_input', 'muted':True})
                assert request('GET', '/mutes')['local_input'] is True
            try:
                await asyncio.to_thread(request, 'POST', '/integrations/mumble/disconnect')
            except (OSError, urllib.error.URLError):
                pass
            state = await wait_for_state('disconnected', connected_pid)
            assert cert.read_bytes() == before
            assert request('GET', '/mutes')['local_input'] is True
            assert request('GET', '/mutes')['mumble_input'] is True
            request('POST', '/mutes', {'route':'local_input', 'muted':False})
            # Give the running session time to switch back, then speak through its original source.
            await asyncio.sleep(.5)
            player = await asyncio.create_subprocess_exec('pw-play','--raw','--rate','48000','--channels','1',
                '--format','s16','--target','nova_ui_test_local','-',stdin=asyncio.subprocess.PIPE)
            player.stdin.write(pcm); await player.stdin.drain(); player.stdin.close(); await player.wait()
            await asyncio.sleep(5)
            if image:
                subprocess.run(['podman', 'stop', '--time', '10', container_name], check=True, stdout=subprocess.DEVNULL)
            else:
                os.kill(state['pid'], signal.SIGINT)
            await asyncio.sleep(2)
            logs = list((root / 'runs').glob('*.jsonl'))
            lines = [line for log in logs for line in log.read_text().splitlines()]
            finals = [json.loads(line)['data'] for line in lines if json.loads(line).get('type') == 'final_text']
            if os.environ.get('NOVA_TEST_SMART_TURN'):
                decisions = [json.loads(line)['data'] for line in lines if json.loads(line).get('type') == 'smart_turn']
                failures = [json.loads(line)['data'] for line in lines if json.loads(line).get('type') == 'error'
                            and json.loads(line).get('data', {}).get('where') == 'smart_turn']
                assert decisions and not failures, f'Smart Turn decisions={decisions}, failures={failures}'
                print('Real Smart Turn predictions:', len(decisions), 'max latency ms:', max(x['inference_ms'] for x in decisions))
            assert any('fox jumps over the' in x.get('text','').lower()
                       and x.get('speaker', {}).get('trusted') is False for x in finals), finals
            assert any('fox jumps over the' in x.get('text','').lower() and 'speaker' not in x for x in finals), finals
            print('UI connect/disconnect passed without changing PID; own username and private certificate persisted')
            print('Independent mute state persisted; remote speech reached Nova ASR; output mute and local input restoration passed')
        finally:
            if nova:
                if image:
                    subprocess.run(['podman','stop','--time','3',container_name], check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                try: os.killpg(nova.pid, signal.SIGTERM)
                except ProcessLookupError: pass
                if nova.returncode is None: await nova.wait()
                await asyncio.sleep(.5)
            for module_id in reversed(modules):
                subprocess.run(['pactl','unload-module',module_id],check=False,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)


asyncio.run(main())
