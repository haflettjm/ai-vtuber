"""Test Nova's Discord controls with a fake local voice adapter; no Discord connection."""
import asyncio
import json
import os
import pathlib
import re
import signal
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
UI_PORT = 18769


def request(method, path, body=None, guard=True):
    headers = {'content-type': 'application/json'}
    if guard: headers['x-vtuber'] = '1'
    req = urllib.request.Request(f'http://127.0.0.1:{UI_PORT}{path}',
        data=json.dumps(body).encode() if body is not None else None, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=40) as response: return json.load(response)


async def wait_for_state(wanted, pid):
    for _ in range(400):
        try:
            state = await asyncio.to_thread(request, 'GET', '/integrations/discord')
            if state['pid'] == pid and state['state'] == wanted: return state
        except (OSError, urllib.error.URLError): pass
        await asyncio.sleep(.1)
    raise TimeoutError(f'Nova did not enter {wanted}')


async def main():
    modules = []
    nova = None
    image = os.environ.get('NOVA_TEST_IMAGE')
    name = f'nova-discord-test-{os.getpid()}'
    with tempfile.TemporaryDirectory(prefix='nova-discord-ui-') as tmp:
        root = pathlib.Path(tmp)
        try:
            (root/'data').mkdir(); (root/'runs').mkdir()
            (root/'models').symlink_to(ROOT/'models', target_is_directory=True)
            (root/'scripts').symlink_to(ROOT/'scripts', target_is_directory=True)
            cfg = root/'config.toml'
            cfg.write_text('[brain]\nenabled=false\n[voice]\nenabled=false\n[ui]\nport=18769\n[audio]\nrecord_session=false\n[asr]\nmodel_path="models/ggml-base.en-q5_1.bin"\n')
            fake = root/'data/fake-node'
            fake.write_text('''#!/usr/bin/env python3
import json, os, signal, subprocess, time
assert os.environ.pop("DISCORD_BOT_TOKEN", "") == "test-token"
ids=[]
def load(*a):
 x=subprocess.check_output(["pactl","load-module",*a],text=True).strip(); ids.append(x)
p="nova_fake_discord_"+str(os.getpid())
try:
 load("module-null-sink","sink_name="+p+"_incoming")
 load("module-remap-source","source_name="+p+"_source","master="+p+"_incoming.monitor")
 load("module-null-sink","sink_name="+p+"_outgoing")
 print(json.dumps({"source":p+"_source","sink":p+"_outgoing"}),flush=True)
 signal.signal(signal.SIGTERM,lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
 while True: time.sleep(1)
except KeyboardInterrupt: pass
finally:
 for i in reversed(ids): subprocess.run(["pactl","unload-module",i],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
''')
            fake.chmod(0o700)
            def module(*args):
                modules.append(subprocess.check_output(['pactl','load-module',*args],text=True).strip())
            module('module-null-sink', 'sink_name=nova_discord_test_local')
            module('module-remap-source', 'source_name=nova_discord_test_source', 'master=nova_discord_test_local.monitor')
            env = os.environ.copy()
            if image:
                runtime = env['XDG_RUNTIME_DIR']; render = env.get('NOVA_RENDER_DEVICE','/dev/dri/renderD128')
                command = ['podman','run','--rm','--init','--name',name,'--network','host','--userns','keep-id',
                    '--group-add','keep-groups','--device',f'{render}:{render}', '-e',f'XDG_RUNTIME_DIR={runtime}',
                    '-e',f'PULSE_SERVER=unix:{runtime}/pulse/native','-e','NOVA_DISCORD_NODE=/app/data/fake-node',
                    '-v',f'{cfg}:/app/config.toml:ro','-v',f'{ROOT/"models"}:/app/models:ro',
                    '-v',f'{root/"data"}:/app/data:rw','-v',f'{root/"runs"}:/app/runs:rw',
                    '-v',f'{runtime}/pipewire-0:{runtime}/pipewire-0:ro',
                    '-v',f'{runtime}/pulse/native:{runtime}/pulse/native:ro',image,
                    '--config','/app/config.toml','--device','nova_discord_test_source']
            else:
                env['NOVA_DISCORD_NODE'] = str(fake)
                command = [str(ROOT/'target/debug/listen'),'--no-window','--config',str(cfg),'--device','nova_discord_test_source']
            nova = await asyncio.create_subprocess_exec(*command,cwd=root,env=env,
                stdout=asyncio.subprocess.DEVNULL,stderr=asyncio.subprocess.PIPE,start_new_session=True)
            while True:
                line = (await asyncio.wait_for(nova.stderr.readline(),60)).decode()
                if not line: raise RuntimeError('Nova exited during startup')
                if 'Listening on' in line: break
            state = request('GET','/integrations/discord'); pid=state['pid']
            body={'settings':{'guild_id':'123','channel_id':'456'},'token':'test-token'}
            try:
                request('POST','/integrations/discord',body,guard=False)
                raise AssertionError('unguarded Discord connect accepted')
            except urllib.error.HTTPError as e: assert e.code==403
            request('POST','/mutes',{'route':'local_input','muted':True})
            try: await asyncio.to_thread(request,'POST','/integrations/discord',body)
            except (OSError,urllib.error.URLError): pass
            state = await wait_for_state('connected',pid)
            assert request('GET','/mutes')['local_input'] is True
            saved=(root/'data/discord/settings.json').read_text()
            assert 'test-token' not in saved and '123' in saved
            assert 'test-token' not in json.dumps(request('GET','/integrations/discord'))
            sinks=subprocess.check_output(['pactl','list','short','sinks'],text=True)
            sink=next(line.split()[1] for line in sinks.splitlines() if re.search(r'nova_fake_discord_\d+_incoming',line))
            wav=subprocess.check_output(['espeak-ng','--stdout','-s','150','the quick brown fox jumps over the lazy dog'])
            pcm=subprocess.run(['ffmpeg','-loglevel','error','-i','pipe:0','-f','s16le','-ac','1','-ar','48000','pipe:1'],input=wav,stdout=subprocess.PIPE,check=True).stdout
            player=await asyncio.create_subprocess_exec('pw-play','--raw','--rate','48000','--channels','1',
                '--format','s16','--target',sink,'-',stdin=asyncio.subprocess.PIPE)
            player.stdin.write(pcm); await player.stdin.drain(); player.stdin.close(); await player.wait()
            await asyncio.sleep(5)
            try: await asyncio.to_thread(request,'POST','/integrations/discord/disconnect')
            except (OSError,urllib.error.URLError): pass
            state=await wait_for_state('disconnected',pid)
            if image: subprocess.run(['podman','stop','--time','10',name],check=True,stdout=subprocess.DEVNULL)
            else: os.kill(pid,signal.SIGINT)
            await asyncio.sleep(2)
            events=[json.loads(line) for log in (root/'runs').glob('*.jsonl') for line in log.read_text().splitlines()]
            finals=[e['data'] for e in events if e.get('type')=='final_text']
            assert any('fox jumps over the' in f.get('text','').lower() and f.get('speaker',{}).get('channel')=='discord'
                       and f['speaker'].get('trusted') is False for f in finals), finals
            print('Discord UI, token isolation, restart, local-mic independence and untrusted ASR passed using fake adapter')
        finally:
            if nova:
                if image: subprocess.run(['podman','stop','--time','3',name],check=False,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
                try: os.killpg(nova.pid,signal.SIGTERM)
                except ProcessLookupError: pass
                if nova.returncode is None: await nova.wait()
                await asyncio.sleep(.5)
            for module_id in reversed(modules): subprocess.run(['pactl','unload-module',module_id],check=False,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)

asyncio.run(main())
