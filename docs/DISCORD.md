# Discord voice (experimental)

Nova has an experimental Discord voice connection in the browser and desktop consoles. The Discord adapter has passed offline audio and control checks, but **has not been verified against a live Discord server**. Voice receiving depends on upstream library support and can stop working when Discord changes. Nova currently connects to either Mumble or Discord, not both at once; a call replaces her local audio input and output until disconnected.

Create a separate bot application for Nova using [Discord's bot setup guide](https://docs.discord.com/developers/quick-start/getting-started), install it in a server you control, and give it permission to view the target voice channel, connect, and speak. Enter the server ID, voice channel ID, and bot token in Nova's **Discord voice** controls. The token is not saved to Nova's settings and is removed from the adapter's environment before audio subprocesses start. Never post the token in chat or commit it to the project. The bot username is managed through Discord's developer portal.

The Discord listening and speech mute controls are separate from Nova's local microphone and Mumble mutes. Settings persist across Nova restarts. Outgoing audio already sent before a mute is observed cannot be recalled. Discord text messages are not handled by this voice adapter.

On the host, the adapter requires Node.js 22.12+, PipeWire/PulseAudio compatibility, and its pinned dependencies:

```sh
npm ci --prefix scripts/discord
```

The Docker image includes Node and the adapter dependencies. See [CONTAINER.md](CONTAINER.md) for container setup. A real test requires a Discord bot, a server with the bot installed, a voice channel, and another participant. `npm test --prefix scripts/discord` tests the codec, PCM routing, mute behavior and failure handling without connecting to Discord.
