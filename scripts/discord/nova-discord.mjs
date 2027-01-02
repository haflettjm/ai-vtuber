#!/usr/bin/env node
// Experimental Discord voice adapter. Audio receive is not guaranteed stable upstream.
import { spawn } from 'node:child_process';
import { readFileSync, lstatSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { Routes } from './routes.mjs';
import { PassThrough } from 'node:stream';
import { Client, GatewayIntentBits, ChannelType } from 'discord.js';
import { EndBehaviorType, StreamType, VoiceConnectionStatus,
  createAudioPlayer, createAudioResource, entersState, joinVoiceChannel } from '@discordjs/voice';
import prism from 'prism-media';
import { FRAME, Gate, Mixer } from './audio.mjs';

const muteFields = new Set(['local_input', 'local_output', 'mumble_input', 'mumble_output', 'discord_input', 'discord_output', 'deafened']);

export function outputMuted(path) {
  try {
    const value = JSON.parse(readFileSync(path, 'utf8'));
    if (!value || typeof value !== 'object' || Array.isArray(value) ||
        Object.entries(value).some(([key, val]) => !muteFields.has(key) || typeof val !== 'boolean')) return true;
    return Boolean(value.discord_output || value.local_output);
  } catch (error) {
    if (error.code === 'ENOENT') {
      try { lstatSync(path); return true; } catch (metadataError) { return metadataError.code !== 'ENOENT'; }
    }
    return true;
  }
}

// Owns all not-yet-played outgoing PCM and gate state, but never received audio.
export class OutgoingAudio {
  constructor(onFrame, onSilence, onMute) {
    this.onFrame = onFrame; this.onSilence = onSilence; this.onMute = onMute;
    this.buffered = Buffer.alloc(0); this.gate = new Gate(); this.muted = false;
  }
  setMuted(muted) {
    if (muted) {
      this.buffered = Buffer.alloc(0);
      this.gate = new Gate();
      if (!this.muted) this.onMute();
    }
    this.muted = muted;
  }
  feed(chunk) {
    if (this.muted) return;
    this.buffered = Buffer.concat([this.buffered, chunk]);
    while (this.buffered.length >= FRAME) {
      const frame = this.buffered.subarray(0, FRAME);
      this.buffered = this.buffered.subarray(FRAME);
      const outgoing = this.gate.feed(frame);
      if (outgoing) this.onFrame(outgoing);
      else this.onSilence();
    }
  }
}

export function watchOutputMute(outgoing, path) {
  const refresh = () => outgoing.setMuted(outputMuted(path));
  refresh();
  return setInterval(refresh, 50);
}

function parse(argv) {
  const result = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i];
    if (!['--guild', '--channel'].includes(key) || !argv[i + 1]) throw Error('Usage: --guild GUILD_ID --channel VOICE_CHANNEL_ID');
    result[key.slice(2)] = argv[i + 1];
  }
  if (!/^\d+$/.test(result.guild ?? '') || !/^\d+$/.test(result.channel ?? '')) throw Error('Guild and channel must be numeric Discord IDs');
  return result;
}


function launch() {
const args = (() => { try { return parse(process.argv.slice(2)); } catch (error) { console.log(JSON.stringify({error: error.message})); process.exit(2); } })();
const token = process.env.DISCORD_BOT_TOKEN;
delete process.env.DISCORD_BOT_TOKEN;
if (!token) { console.log(JSON.stringify({error: 'DISCORD_BOT_TOKEN is required'})); process.exit(2); }
const routes = new Routes();
const client = new Client({ intents: [GatewayIntentBits.Guilds, GatewayIntentBits.GuildVoiceStates] });
let connection, player, reader, writer, timer, muteTimer, playStream, ready = false, closing = false, exitCode = 0;
const streams = new Map();
const mixer = new Mixer();

async function finish(error) {
  if (closing) return;
  closing = true;
  if (error) {
    exitCode = 1;
    const message = String(error?.message ?? error).split(token).join('[redacted]');
    if (!ready) console.log(JSON.stringify({error: message}));
    else console.error(`Discord bridge: ${message}`);
  }
  clearInterval(timer);
  clearInterval(muteTimer);
  for (const {opus, decoder} of streams.values()) { opus.destroy(); decoder.destroy(); }
  streams.clear();
  for (const stop of [() => playStream?.destroy(), () => player?.stop(true),
    () => connection?.destroy(), () => client.destroy()]) { try { stop(); } catch {} }
  const children = [reader, writer].filter(Boolean);
  await Promise.all(children.map(async child => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    const exited = new Promise(resolve => child.once('exit', resolve));
    child.kill('SIGTERM');
    let timeout;
    await Promise.race([exited, new Promise(resolve => { timeout = setTimeout(resolve, 2000); })]);
    clearTimeout(timeout);
    if (child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await exited; }
  }));
  routes.close();
  process.exitCode = exitCode;
}

for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, () => finish());
process.on('uncaughtException', finish);
process.on('unhandledRejection', finish);
client.on('error', finish);

function pipe(binary, target, capture) {
  const child = spawn(binary, ['--raw', '--rate', '48000', '--channels', '2', '--format', 's16',
    '--latency', '20ms', '--target', target, '-'], { stdio: capture ? ['ignore', 'pipe', 'inherit'] : ['pipe', 'ignore', 'inherit'] });
  child.on('error', finish);
  child.on('exit', (code, signal) => { if (!closing) finish(Error(`${binary} stopped (${code ?? signal})`)); });
  return child;
}

function listenUser(userId) {
  if (closing || userId === client.user.id || streams.has(userId)) return;
  const opus = connection.receiver.subscribe(userId, { end: { behavior: EndBehaviorType.AfterSilence, duration: 200 } });
  const decoder = new prism.opus.Decoder({ frameSize: 960, channels: 2, rate: 48000 });
  streams.set(userId, {opus, decoder});
  const close = () => { opus.destroy(); decoder.destroy(); streams.delete(userId); };
  opus.on('error', close); decoder.on('error', close);
  decoder.on('data', data => mixer.push(userId, data));
  decoder.on('end', () => streams.delete(userId));
  opus.pipe(decoder);
}

function startPlayback(frame) {
  if (!playStream || playStream.destroyed || playStream.writableEnded) {
    playStream = new PassThrough({ highWaterMark: FRAME * 20 });
    player.play(createAudioResource(playStream, { inputType: StreamType.Raw }));
  }
  if (playStream.writableLength < FRAME * 20) playStream.write(frame);
}

async function main() {
  await client.login(token);
  const guild = await client.guilds.fetch(args.guild);
  const channel = await guild.channels.fetch(args.channel);
  if (!channel || channel.type !== ChannelType.GuildVoice) throw Error('Selected channel is not a standard guild voice channel');
  connection = joinVoiceChannel({ guildId: guild.id, channelId: channel.id, adapterCreator: guild.voiceAdapterCreator, selfDeaf: false, selfMute: false });
  await entersState(connection, VoiceConnectionStatus.Ready, 30000);
  if (closing) return;
  // Never send or receive audio after a server-side channel move.
  client.on('voiceStateUpdate', (_old, next) => {
    if (next.id === client.user.id && next.guild.id === guild.id && next.channelId !== channel.id) finish(Error('Discord moved or disconnected the bot'));
  });
  connection.on('stateChange', (_old, next) => {
    if (ready && next.status !== VoiceConnectionStatus.Ready) finish(Error('Discord voice connection ended'));
  });
  routes.open();
  writer = pipe('pw-play', routes.inSink, false);
  reader = pipe('pw-record', routes.outSource, true);
  const started = child => new Promise((resolve, reject) => { child.once('spawn', resolve); child.once('error', reject); });
  await Promise.all([started(writer), started(reader)]);
  if (closing) return;
  writer.stdin.on('error', finish);
  player = createAudioPlayer();
  player.on('error', finish);
  connection.subscribe(player);
  connection.receiver.speaking.on('start', listenUser);
  const outgoing = new OutgoingAudio(startPlayback,
    () => { if (playStream && !playStream.writableEnded) playStream.end(); },
    () => { player.stop(true); playStream?.destroy(); playStream = undefined; });
  muteTimer = watchOutputMute(outgoing, process.env.NOVA_MUTE_SETTINGS ?? 'data/mutes.json');
  reader.stdout.on('data', chunk => outgoing.feed(chunk));
  timer = setInterval(() => {
    if (!writer.stdin.destroyed && writer.stdin.writableLength < FRAME * 10) writer.stdin.write(mixer.frame());
  }, 20);
  ready = true;
  console.log(JSON.stringify({source: routes.source, sink: routes.sink, experimental: true}));
}

const startupTimeout = setTimeout(() => { if (!ready) finish(Error('Discord connection timed out')); }, 30000);
startupTimeout.unref();
main().then(() => clearTimeout(startupTimeout)).catch(finish);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) launch();

