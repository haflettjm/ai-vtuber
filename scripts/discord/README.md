# Experimental Discord voice adapter

This is a separate, experimental Discord bot bridge. Discord voice receive is not documented by Discord and upstream does not guarantee stability. This adapter has **not been tested against a real Discord server**. Do not consider it a verified production integration.

Install Node.js 22.12 or newer, `pactl`, `pw-play`, `pw-record`, and PipeWire PulseAudio compatibility. From the project root:

```sh
npm ci --prefix scripts/discord
export DISCORD_BOT_TOKEN='your-bot-token'
node scripts/discord/nova-discord.mjs --guild GUILD_ID --channel VOICE_CHANNEL_ID
```

The bot needs to be installed in the guild and have View Channel, Connect, and Speak permissions. Use a standard voice channel, not a stage channel. Keep tokens private; use an environment variable or your usual secret manager instead of writing them into project files or shell history. The adapter removes its token from its environment before spawning audio processes.

The adapter emits exactly one line of JSON on stdout: `{"source":"…","sink":"…","experimental":true}` after connection and audio setup, or `{"error":"…"}` on startup failure. A manager should keep it running, pass `source` to Nova as `--device`, pass `sink` as `--voice-sink`, and set `--remote-audio`. It exits when the server moves or disconnects the bot. Stop with SIGINT or SIGTERM to remove the temporary audio devices. Diagnostics after startup go to stderr. Audio receive can break with upstream changes; a successful connection does not establish that people can hear each other.

`npm test --prefix scripts/discord` checks PCM mixing, silence gating, local codec construction, startup without credentials, and creation/cleanup of local PipeWire devices. It does not contact Discord. A real server and another participant are required to verify voice reception, speech recognition, reply playback, permissions, reconnection behavior, and latency.
