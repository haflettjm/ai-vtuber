import asyncio, re, ssl, subprocess, sys, signal, tempfile, pathlib, json
from pymumble_rev import MumbleClient, ClientConfig
from pymumble_rev.audio import PcmBuffer
ROOT=pathlib.Path(__file__).resolve().parents[2]
PORT=int(sys.argv[1])
async def main():
  bot=await asyncio.create_subprocess_exec(sys.executable,str(ROOT/'scripts/mumble/nova_mumble.py'),'127.0.0.1','--port',str(PORT),'--insecure',stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.PIPE)
  listen=None
  try:
    while True:
      line=(await asyncio.wait_for(bot.stdout.readline(),20)).decode()
      if not line: raise RuntimeError((await bot.stderr.read()).decode())
      if '--remote-audio' in line: break
    source=re.search(r'--device (\S+)',line).group(1); sink=re.search(r'--voice-sink (\S+)',line).group(1)
    tempdir=tempfile.TemporaryDirectory(prefix='nova-mumble-asr-')
    cfg=pathlib.Path(tempdir.name)/'config.toml'
    cfg.write_text('[brain]\nenabled = false\n[voice]\nenabled = false\n[ui]\nport = 18765\n[audio]\nrecord_session = false\n[asr]\nmodel_path = "models/ggml-base.en-q5_1.bin"\n')
    listen=await asyncio.create_subprocess_exec(str(ROOT/'target/debug/listen'),'--config',str(cfg),'--device',source,'--voice-sink',sink,'--remote-audio','--no-window',cwd=ROOT,stdout=asyncio.subprocess.DEVNULL,stderr=asyncio.subprocess.PIPE)
    while True:
      line=(await asyncio.wait_for(listen.stderr.readline(),60)).decode()
      print(line,end='',flush=True)
      if not line: raise RuntimeError('Nova exited during startup')
      if 'Listening on' in line: break
    speech=subprocess.check_output(['espeak-ng','--stdout','-s','150','the quick brown fox jumps over the lazy dog'])
    raw=subprocess.run(['ffmpeg','-loglevel','error','-i','pipe:0','-f','s16le','-ac','1','-ar','48000','pipe:1'],input=speech,stdout=subprocess.PIPE,check=True).stdout
    ctx=ssl._create_unverified_context()
    async with MumbleClient('127.0.0.1',ClientConfig(username='SpeechTestPeer'),port=PORT,ssl_context=ctx) as peer:
      await asyncio.sleep(1)
      b=PcmBuffer(capacity=10); b.write(raw); b.close(); done=peer.play(b); await done
      await asyncio.sleep(8)
    listen.send_signal(signal.SIGINT)
    _,err=await asyncio.wait_for(listen.communicate(),20)
    print(err.decode(),end='')
    m=re.search(r'Log: (\S+)',err.decode())
    if not m: raise RuntimeError('no session log')
    events=[json.loads(x) for x in (ROOT/m.group(1)).read_text().splitlines()]
    finals=[e['data'].get('text','') for e in events if e.get('type')=='final_text']
    print('Final transcripts:',finals)
    if not any('quick brown fox' in s.lower() for s in finals): raise AssertionError('speech was not understood')
  finally:
    if listen and listen.returncode is None: listen.terminate(); await listen.wait()
    if bot.returncode is None: bot.send_signal(signal.SIGINT); await bot.wait()
    if 'tempdir' in locals(): tempdir.cleanup()
asyncio.run(main())
