// Shows the faces of a move on the avatar, on top of her mood. Each avatar names its shapes differently,
// so every word has a recipe per kind of avatar. A word without one falls back to something quieter.
import { VRMExpression, VRMExpressionMorphTargetBind } from '@pixiv/three-vrm';
import { WORDS } from './face.js';

// Avatars with the shapes that their artist drew for the hand gestures in VRChat. Those are small, so most of
// them go past 1 here; they stay clean up to about 2. The picture of their blush is missing in the exported files,
// so it would be a flat patch and is not used. Names in camelCase are the 52 standard face shapes.
const ARTIST = {
  smile: { 'Mouth - Smile': 1.9, mouthSmileLeft: 1.2, mouthSmileRight: 1.2, 'Eye - Blink Happy L': .24, 'Eye - Blink Happy R': .24, 'Brow - Happy': 1 },
  grin: { 'Mouth - Smile Wide': 1.8, mouthSmileLeft: 1, mouthSmileRight: 1, Ah: .5, 'Eye - Blink Happy L': .42, 'Eye - Blink Happy R': .42, 'Brow - Happy': 1.5 },
  smirk: { 'Mouth - Smirk': 2, mouthSmileLeft: 1.6, mouthLeft: .45, eyeSquintLeft: .6, 'Brow - Think': 2 },
  pout: { 'Mouth - Frown': 1.3, 'Mouth - Pucker': .6 }, kiss: { 'Mouth - Pucker': 1.5 }, frown: { 'Mouth - Frown 2': 1.6 }, gasp: { Oh: .75 },
  tongue: { 'Tongue - Out': 1, 'Mouth - Smile Wide': .8, Ah: .3 }, bite: { 'Mouth - Lipbite': 1 },
  wink: { 'Eye - Blink Happy L': 1 }, wide: { 'Eye - Surprise': 1.6, 'Brow - Surprise': 1.7 }, half: { 'Eye - Blink Sleepy L': .43, 'Eye - Blink Sleepy R': .43 }, shut: { 'Eye - Blink Happy L': 1, 'Eye - Blink Happy R': 1 },
  brow: { 'Brow - Think': 2 }, worry: { 'Brow - Worry': 1.6 }, mad: { 'Brow - Anger': 1.6 },
};
const MOST = 2;
// Avatars made in VRoid Studio.
const VROID = {
  smile: { Fcl_MTH_Fun: .9, Fcl_EYE_Joy: .12 }, grin: { Fcl_MTH_Joy: .8, Fcl_EYE_Joy: .3 }, smirk: { Fcl_MTH_Up: 1, Fcl_MTH_Small: .2, Fcl_EYE_Close_L: .2, Fcl_BRW_Surprised: .5 }, pout: { Fcl_MTH_Down: .6, Fcl_MTH_Small: .7 },
  kiss: { Fcl_MTH_U: .55, Fcl_MTH_Small: .3 }, frown: { Fcl_MTH_Down: .9 }, gasp: { Fcl_MTH_O: .6 }, tongue: { Fcl_MTH_Fun: .9 }, bite: { Fcl_MTH_Up: .7, Fcl_MTH_Small: .4 },
  wink: { Fcl_EYE_Joy_L: 1 }, wide: { Fcl_EYE_Surprised: .6, Fcl_BRW_Surprised: .8 }, half: { Fcl_EYE_Close: .42 }, shut: { Fcl_EYE_Joy: 1 },
  brow: { Fcl_BRW_Surprised: .5 }, worry: { Fcl_BRW_Sorrow: .8 }, mad: { Fcl_BRW_Angry: .7 },
};
// Any other avatar has at most the six moods and a wink of the VRM standard.
const PLAIN = { smile: { happy: .35 }, grin: { happy: .6 }, smirk: { happy: .25 }, pout: { sad: .35 }, frown: { sad: .45 }, wink: { blinkLeft: 1 }, wide: { surprised: .5 }, half: { relaxed: .4 }, mad: { angry: .4 }, worry: { sad: .3 } };
/** How much of a mouth shape is left while her lips are busy with words. */
const TALKING = { smile: .3, grin: .23, smirk: .32, frown: .3, pout: .15 };
/** How far a word closes her eyes; blinking on top of that would push the lids through her cheeks. */
const LID = { wink: 1, shut: 1, half: .45, grin: .4, smile: .2 };
const WINK = .65, PARTS = ['mouth', 'eyes', 'brow'];

/** A value on a spring that never overshoots: no jumps, whatever the goal does. */
export function glide(s, goal, speed, dt) {
  const d = s.x - goal, j = (s.v + speed * d) * dt, e = Math.exp(-speed * dt);
  s.x = goal + (d + j) * e; s.v = (s.v - speed * j) * e;
  if (Math.abs(s.x - goal) + Math.abs(s.v) < 1e-4) { s.x = goal; s.v = 0; }
  return s.x;
}
/** The part of the face that a shape moves. */
const zone = name => /brow|_BRW_/i.test(name) ? 'brow' : /eye/i.test(name) ? 'eyes' : 'mouth';
const STANDARD = /^(mouth|eye|brow|cheek|jaw)[A-Z]/;
const still = () => ({ x: 0, v: 0 });

export class FaceLayer {
  /** How much of her usual face the move replaces, for each part of it. */
  over = { mouth: 0, eyes: 0, brow: 0 };
  /** Standard face shapes that the move wants. nova.js sets all 52 of them itself and adds these. */
  standard = {};

  constructor(vrm) {
    this.vrm = vrm;
    this.clock = 0;
    this.talk = still();
    this.lid = still();
    this.gaze = { x: still(), y: still(), seen: null };
    this.parts = Object.fromEntries(PARTS.map(p => [p, still()]));
    const found = new Map();
    vrm.scene?.traverse(o => { for (const [name, index] of Object.entries(o.morphTargetDictionary ?? {})) found.set(name, [...found.get(name) ?? [], { mesh: o, index }]); });
    const table = found.has('Mouth - Smirk') ? ARTIST : found.has('Fcl_MTH_Up') ? VROID : PLAIN, faces = vrm.expressionManager;
    this.recipes = {};
    this.shapes = new Map();
    this.isPlain = table === PLAIN;
    for (const [word, recipe] of Object.entries(table)) {
      const known = Object.entries(recipe).filter(([name]) => this.isPlain ? faces?.getExpression(name) : found.has(name));
      if (!known.length) continue;
      this.recipes[word] = Object.fromEntries(known);
      for (const [name] of known) {
        if (this.shapes.has(name)) continue;
        // On non-plain avatars, write custom morphs directly after vrm.update() so expressionManager never wipes shared targets.
        const id = this.isPlain ? name : `move:${name}`, standard = STANDARD.test(name), most = Math.max(...Object.values(table).map(r => r[name] ?? 0));
        if (!this.isPlain && !standard && !faces?.getExpression(id) && typeof faces?.registerExpression === 'function') {
          const own = new VRMExpression(id);
          for (const { mesh, index } of found.get(name)) own.addBind(new VRMExpressionMorphTargetBind({ primitives: [mesh], index, weight: MOST }));
          faces.registerExpression(own);
        }
        this.shapes.set(name, { ...still(), id, most: this.isPlain ? 1 : MOST, standard, binds: this.isPlain ? null : found.get(name),
          zone: this.isPlain ? WORDS[word] : zone(name), lively: !/blink|eye_(close|joy)/i.test(name),
          // Bigger changes take a little longer, so that no frame brings more than .15 of a shape.
          speed: Math.min(/blink|eye_(close|joy)/i.test(name) ? 24 : 13, 23.5 / most), phase: this.shapes.size * 1.7, idle: true });
      }
    }
  }

  /** `list` comes from `looks` in face.js, `time` is where the move is now, or null when none plays. */
  update(dt, list, time, speaking, directMorphs = false) {
    const step = Math.min(dt, .05), faces = this.vrm.expressionManager, goals = {}, on = { mouth: 0, eyes: 0, brow: 0 };
    this.clock += step;
    const talk = glide(this.talk, speaking ? 1 : 0, speaking ? 16 : 7, step);
    let face = null, eyes = null, lid = 0;
    if (time !== null) for (const l of list ?? []) { if (l.t > time) break; if (l.w) face = l; else eyes = l; }
    for (const word of face?.w ?? []) {
      const part = WORDS[word], since = time - face.t;
      if (word === 'wink' && since > WINK) continue;
      const recipe = this.recipes[word];
      if (!recipe) continue;
      const share = 1 - talk * (1 - (TALKING[word] ?? 0)), strong = word === 'wink' ? 1 : face.s;
      on[part] = Math.max(on[part], strong);
      lid = Math.max(lid, (LID[word] ?? 0) * strong);
      for (const name in recipe) {
        const { zone } = this.shapes.get(name);
        // A grin narrows the eyes and a smirk lifts a brow, unless another word says what those do.
        if (zone !== part && face.w.some(w => WORDS[w] === zone && w !== 'wink')) continue;
        if (zone === 'brow') on.brow = Math.max(on.brow, strong);
        goals[name] = Math.max(goals[name] ?? 0, recipe[name] * strong * (zone === 'mouth' ? share : 1));
      }
    }
    for (const part of PARTS) this.over[part] = glide(this.parts[part], on[part], 13, step);
    for (const [name, s] of this.shapes) {
      // Nobody holds a face perfectly still.
      const alive = s.lively ? 1 - .07 * (1 + Math.sin(this.clock * 1.4 + s.phase)) : 1;
      const v = Math.max(0, glide(s, (goals[name] ?? 0) * alive, s.speed, step));
      if (!v && s.idle) continue;
      if (s.standard) { this.standard[name] = v; s.idle = !v; continue; }
      if (directMorphs && s.binds) {
        const clamped = Math.max(0, Math.min(s.most, v));
        for (const { mesh, index } of s.binds) mesh.morphTargetInfluences[index] = clamped;
        faces?.setValue(s.id, 0);
        s.put = 0; s.idle = !v; continue;
      }
      // A mood that uses the same expression keeps what it asked for; what this wrote last time does not count.
      const mood = faces?.getValue(s.id) ?? 0;
      faces?.setValue(s.id, Math.max(mood === s.put ? 0 : mood, v / s.most));
      s.put = faces?.getValue(s.id); s.idle = !v;
    }
    const shut = glide(this.lid, lid, 24, step);
    if (faces?.getExpression('blink') && shut) faces.setValue('blink', (faces.getValue('blink') ?? 0) * (1 - shut));
    this.look(eyes, step);
  }

  /** Moves her eyes away from where she would look by herself. */
  look(eyes, step) {
    const at = this.vrm.lookAt, g = this.gaze, x = glide(g.x, eyes?.x ?? 0, 16, step), y = glide(g.y, eyes?.y ?? 0, 16, step);
    if (!at || (!x && !y && !g.seen)) return;
    // While her gaze is switched off nobody sets the angles again, so what this added last time must go first.
    const own = g.seen && at.yaw === g.seen.yaw && at.pitch === g.seen.pitch, yaw = own ? g.seen.from[0] : at.yaw, pitch = own ? g.seen.from[1] : at.pitch;
    at.yaw = Math.max(-45, Math.min(45, yaw + x)); at.pitch = Math.max(-32, Math.min(32, pitch + y));
    g.seen = x || y ? { yaw: at.yaw, pitch: at.pitch, from: [yaw, pitch] } : null;
  }
}
