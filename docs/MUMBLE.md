# Nova on Mumble

Nova can join a Mumble 1.5+ server as her own bot. The Mumble connection belongs to Nova: configure and control it in the console while Nova is running. Nova listens to her Mumble channel through her normal VAD and Whisper pipeline and sends her synthesized speech back to it. Her persona, brain, memory and voice settings still apply. Mumble text messages are not passed to Nova.

## Setup

The integration uses PipeWire's PulseAudio compatibility server (`pactl`, `pw-play`, `pw-record`), Python 3.12+, system `libopus` and `openssl`. Install the bridge dependency once, from the project directory:

```sh
python3 -m venv data/mumble-venv
data/mumble-venv/bin/pip install -r scripts/mumble/requirements.txt
```

The integration owns and stops its audio helper automatically; you do not start a separate bot terminal. It uses the beta `pymumble-rev` client and tunnels Opus over Mumble's TCP connection.

## Connect from Nova

Start Nova normally and find **Mumble** in the browser console's setup column and open its **Server settings**, or **Mumble** in the desktop console (`--native`). Enter the server, port, Nova's username and optionally the channel path and server password. Press **Connect**. Nova automatically restarts her listening session to connect; her console may briefly close or reconnect. Join the same channel with your regular Mumble account to talk to her. Press **Disconnect** to restart the session with Nova’s configured microphone and speaker output.

Nova remembers in `data/mumble/call.json` that she is in a call. If she is restarted, or the server drops her, she goes back by herself: at once, then after 5, 10, 20, 40 and then every 60 seconds until it works. Meanwhile the console shows "waiting" with the reason, and she uses neither the local microphone nor the local speakers: a typed message is answered as text only. Disconnect ends this, also while she is waiting, and she stays disconnected after a restart. If someone removes her from the server she waits for you to press Connect. The password is never saved: after a dropped connection she still has it in memory, but after a full restart she asks you to enter it and press Connect. Saved mutes apply from the first moment.

Nova creates her own persistent client certificate and private key on the first connection in `data/mumble/`. The private key is restricted to the local user. Keep both files together if you back up or migrate Nova's registered Mumble identity. The integration refuses to replace a damaged or incomplete existing identity automatically. Server, port, username, channel and certificate options are saved in `data/mumble/settings.json`; the password is not saved and must be entered again when needed.

Server certificates and hostnames are checked by default. For a self-signed server, enter its certificate or CA PEM path and use a hostname matching the certificate. The option to skip server certificate checking is intended for a server you have chosen to trust. When a channel is specified, Nova waits for the server to confirm the move before starting audio. If the server later moves her elsewhere, the integration disconnects; the check polls every 20 ms and cannot guarantee zero audio reaches the other channel during a forced move.

All Mumble voices are untrusted guest input. Nova knows from the server who is talking, so she can use their Mumble name, but names are self-chosen and never grant rights. Nova may choose not to answer conversation that is not directed at her. Say her name if she stays quiet. While connected, the call replaces Nova's local microphone and speaker output; she does not hear the local microphone simultaneously, and only one call service can be connected at a time. The local microphone mute and each call's listening and speech mutes are independent and saved across restarts. Call speech mute is checked every 50 ms; audio already sent or buffered by the operating system cannot be recalled. On disconnect her configured local devices and situation mode are restored. Connecting and disconnecting end the current listening session before a new one begins, so in-progress turns do not carry between audio routes.

Nova must have her normal ASR models, LLM configuration and enabled voice output with the required voice service credentials. If people cannot hear her, check `[voice].enabled` and those credentials. If the connection fails, check the server, port, username, password, certificate and channel path. The console reports connection errors. A server can also temporarily reject repeated rapid connection attempts.

## Checks

```sh
python3 -m unittest discover -s tests/mumble -p 'test_*.py' -v
cargo test --lib mumble::tests -- --test-threads=1
cargo test --bin listen --no-run
```

With a disposable Mumble server on localhost, `data/mumble-venv/bin/python tests/mumble/app_integration.py PORT` tests the console API, Nova's persistent identity, runtime audio switching, speech transcription and output routing. It uses an isolated temporary Nova data directory and requires a debug build (`cargo build --bin listen`), `espeak-ng`, `ffmpeg`, the base English Whisper model and free local port 18766. The test disables server verification only for the temporary local server.
