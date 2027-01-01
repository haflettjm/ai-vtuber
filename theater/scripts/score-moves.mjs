#!/usr/bin/env node
// Animates and scores moves without a browser, to compare two versions of the poses or of the animator.
//   node scripts/score-moves.mjs FILE_OR_FOLDER... [--avatar model.vrm] [--compare other/src/nova/moves] [--table]
// A file is a saved move from data/moves, one spec { duration, poses, tempo }, or a list of either ({ about, spec } too).
// --avatar uses the proportions of that avatar, as the stage does. --compare animates everything a second time with the
// animate.js in that folder, which needs a node_modules above it. Prints one JSON object, or a table for people.
import fs from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { Matrix4, Quaternion, Vector3 } from 'three';
import * as mine from '../src/nova/moves/animate.js';
import { score } from '../src/nova/moves/score.js';

const { values: opt, positionals } = parseArgs({ allowPositionals: true, options: { avatar: { type: 'string' }, compare: { type: 'string' }, table: { type: 'boolean' } } });
if (!positionals.length) { console.error('Usage: node scripts/score-moves.mjs FILE_OR_FOLDER... [--avatar model.vrm] [--compare folder] [--table]'); process.exit(2); }

/** The rest offsets that three-vrm reads from an avatar on stage. */
function rest(file) {
  const b = fs.readFileSync(file), doc = JSON.parse(b.subarray(20, 20 + b.readUInt32LE(12)));
  const v1 = doc.extensions?.VRMC_vrm?.humanoid?.humanBones, v0 = doc.extensions?.VRM?.humanoid?.humanBones;
  const bones = v1 ? Object.entries(v1).map(([n, x]) => [n, x.node]) : (v0 ?? []).map(x => [x.bone, x.node]);
  const above = new Map(doc.nodes.flatMap((n, i) => (n.children ?? []).map(c => [c, i]))), named = new Map(bones.map(([n, i]) => [i, n])), done = new Map();
  const world = i => {
    if (i === undefined) return new Matrix4();
    if (!done.has(i)) { const n = doc.nodes[i], m = n.matrix ? new Matrix4().fromArray(n.matrix) : new Matrix4().compose(new Vector3(...(n.translation ?? [0, 0, 0])), new Quaternion(...(n.rotation ?? [0, 0, 0, 1])), new Vector3(...(n.scale ?? [1, 1, 1]))); done.set(i, world(above.get(i)).clone().multiply(m)); }
    return done.get(i);
  };
  const place = i => new Vector3().setFromMatrixPosition(world(i));
  return Object.fromEntries(bones.map(([name, i]) => { let up = above.get(i); while (up !== undefined && !named.has(up)) up = above.get(up); return [name, { position: place(i).sub(up === undefined ? new Vector3() : place(up)).toArray() }]; }));
}
const avatar = opt.avatar && { humanoid: { normalizedRestPose: rest(opt.avatar) } };
const other = opt.compare && await import(path.resolve(opt.compare, 'animate.js'));

const files = positionals.flatMap(p => fs.statSync(p).isDirectory() ? fs.readdirSync(p).filter(f => f.endsWith('.json')).sort().map(f => path.join(p, f)) : [p]);
const moves = files.flatMap(f => [JSON.parse(fs.readFileSync(f, 'utf8'))].flat().map((m, i) => {
  // A saved move keeps its poses in `record`. The length it was asked for is where its last pose lets go.
  const spec = m.record?.poses ? { duration: m.seconds, tempo: m.record.tempo, poses: m.record.poses } : m.spec ?? m;
  return { name: m.name || `${path.basename(f, '.json')}#${i}`, prompt: m.record?.prompt, spec };
}));
const run = ({ animate, measure }, spec) => { const rig = measure(avatar || null); try { return score(animate(spec, rig), rig); } catch (e) { return { error: String(e.message ?? e) }; } };
const out = moves.filter(m => m.spec?.poses?.length).map(({ spec, ...m }) => ({ ...m, score: run(mine, spec), ...(other && { other: run(other, spec) }) }));
const mean = key => { const all = out.map(m => m[key]).filter(s => s && !s.error); return all.length ? Object.fromEntries(Object.keys(all[0]).map(k => [k, Number((all.reduce((sum, s) => sum + s[k], 0) / all.length).toFixed(2))])) : null; };
const result = { moves: out, skipped: moves.length - out.length, mean: mean('score'), ...(other && { other_mean: mean('other') }) };
if (opt.table) {
  const row = (name, s) => console.log(name.slice(0, 34).padEnd(35) + Object.values(s).map(v => String(v).padStart(10)).join(''));
  if (result.mean) console.log(' '.repeat(35) + Object.keys(result.mean).map(k => k.replace('off_balance', 'off').slice(0, 9).padStart(10)).join(''));
  for (const m of out) { row(m.name, m.score); if (m.other) row('  other', m.other); }
  if (result.mean) row('MEAN', result.mean);
  if (result.other_mean) row('MEAN other', result.other_mean);
  if (result.skipped) console.log(`${result.skipped} without poses`);
} else console.log(JSON.stringify(result, null, 1));
