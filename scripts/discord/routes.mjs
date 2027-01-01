import { spawnSync } from 'node:child_process';

export class Routes {
  constructor() {
    this.ids = []; const prefix = `nova_discord_${process.pid}`;
    this.inSink = `${prefix}_incoming`; this.source = `${prefix}_to_nova`;
    this.sink = `${prefix}_outgoing`; this.outSource = `${prefix}_from_nova`;
  }
  load(...args) {
    const result = spawnSync('pactl', ['load-module', ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    if (result.error || result.status !== 0) throw Error(`Could not create PipeWire route: ${result.error?.message ?? result.stderr.trim()}`);
    this.ids.push(result.stdout.trim());
  }
  open() {
    this.load('module-null-sink', `sink_name=${this.inSink}`);
    this.load('module-remap-source', `source_name=${this.source}`, `master=${this.inSink}.monitor`);
    this.load('module-null-sink', `sink_name=${this.sink}`);
    this.load('module-remap-source', `source_name=${this.outSource}`, `master=${this.sink}.monitor`);
  }
  close() {
    for (const id of this.ids.reverse()) spawnSync('pactl', ['unload-module', id], { stdio: 'ignore' });
    this.ids = [];
  }
}

