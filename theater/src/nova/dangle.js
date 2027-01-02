// The VRChat avatars came over with physics on only some of their loose parts. Without it a long
// sleeve keeps the shape it was modelled in and sticks out like a broken arm. This adds the rest,
// repairs the exported chest spring chain so both breasts move symmetrically with less whip, and
// enables glute and thigh jiggle physics on leaf bones dropped by VRM export.
import { Object3D, Vector3 } from 'three';
import { VRMSpringBoneJoint } from '@pixiv/three-vrm-springbone';

const KINDS = [
  // Only oversized sleeves use arm colliders; tails, ears, and ribbons must not collide with enclosing root spheres.
  [/oversized.*sleeve/i, { stiffness: .58, gravityPower: .20, dragForce: .72, hitRadius: .015 }, true],
  [/ear(top|back|down)/i, { stiffness: 1.15, gravityPower: 0, dragForce: .58, hitRadius: 0 }, false],
  [/tail/i, { stiffness: .55, gravityPower: .05, dragForce: .58, hitRadius: 0 }, false],
  [/ribbon/i, { stiffness: .55, gravityPower: .08, dragForce: .58, hitRadius: 0 }, false],
];

const BROKEN_BOOB_CHAIN = /^boob_(?:root|[lr])$/i;
const BOOB_BONE = /^(?:boob|breast)[_.]?[lr]$/i;
const BUTT_BONE = /^(?:butt|glute)[_.]?[lr]$/i;
const VROID_BUTT_BONE = /^j_sec_[lr]_butt/i;
const THIGH_JIGGLE_BONE = /^thigh[\s_]*jiggle[_.]?[lr]$/i;

const BOOB_SPRING = { stiffness: 1.35, gravityPower: 0.02, dragForce: 0.62, hitRadius: 0.025 };
const BUTT_SPRING = { stiffness: 0.88, gravityPower: 0.04, dragForce: 0.38, hitRadius: 0.02 };
const THIGH_SPRING = { stiffness: 1.45, gravityPower: 0.02, dragForce: 0.58, hitRadius: 0.015 };

function ensureVirtualTail(bone, offsetY) {
  const name = `${bone.name}_tail`;
  let tail = bone.children.find(c => c.name === name);
  if (!tail) {
    tail = new Object3D();
    tail.name = name;
    tail.position.set(0, offsetY, 0);
    bone.add(tail);
  } else {
    tail.position.set(0, offsetY, 0);
  }
  tail.updateMatrixWorld(true);
  return tail;
}

function attachLeafJoint(manager, bone, offsetY, settings, center = null) {
  const tail = ensureVirtualTail(bone, offsetY);
  const joint = new VRMSpringBoneJoint(bone, tail, {
    ...settings,
    gravityDir: new Vector3(0, -1, 0),
  });
  joint.center = center;
  manager.addJoint(joint);
  joint.setInitState();
  return joint;
}

/** Gives loose parts without physics their own and fixes breast/butt spring chains. Returns how many joints it added. */
export function dangle(vrm) {
  const manager = vrm?.springBoneManager;
  if (!manager) return 0;

  // Remove the broken exported Boob_Root -> Boob_L chain so the shared root stays anchored to Chest.
  for (const joint of [...manager.joints]) {
    const bName = joint.bone?.name ?? '';
    if (BROKEN_BOOB_CHAIN.test(bName)) {
      joint.reset?.();
      manager.deleteJoint(joint);
    }
  }
  vrm.scene.updateMatrixWorld(true);

  const taken = new Set([...manager.joints].map(j => j.bone));
  for (const name of Object.keys(vrm.humanoid?.humanBones ?? {})) taken.add(vrm.humanoid.getRawBoneNode(name));
  const center = [...manager.joints][0]?.center ?? null;
  const found = [];
  const boobs = [];
  const butts = [];
  const thighs = [];
  let added = 0;

  vrm.scene.traverse(bone => {
    if (!bone.isBone || taken.has(bone)) return;
    if (BOOB_BONE.test(bone.name)) {
      boobs.push(bone);
      return;
    }
    if (BUTT_BONE.test(bone.name) || VROID_BUTT_BONE.test(bone.name)) {
      butts.push(bone);
      return;
    }
    if (THIGH_JIGGLE_BONE.test(bone.name)) {
      thighs.push(bone);
      return;
    }
    const kind = KINDS.find(([name]) => name.test(bone.name));
    if (kind) found.push([bone, kind[1], kind[2]]);
  });

  for (const bone of boobs) {
    attachLeafJoint(manager, bone, 0.075, BOOB_SPRING, null);
    added++;
  }
  for (const bone of butts) {
    // center = null uses world-space inertia so hip sway, walks, and dances drive visible glute jiggle.
    attachLeafJoint(manager, bone, 0.078, BUTT_SPRING, null);
    added++;
  }
  for (const bone of thighs) {
    attachLeafJoint(manager, bone, 0.09, THIGH_SPRING, null);
    added++;
  }
  const armColliders = (manager.colliderGroups ?? []).filter(g => /^arms$/i.test(g.name ?? ''));
  for (const [bone, settings, useArmColliders] of found) {
    const child = bone.children.find(c => c.isBone) ?? null;
    // The root of a group only holds its parts together.
    if (!child && !found.some(([b]) => b === bone.parent)) continue;
    const tail = child ?? ensureVirtualTail(bone, 0.075);
    const joint = new VRMSpringBoneJoint(
      bone,
      tail,
      { ...settings, gravityDir: new Vector3(0, -1, 0) },
      useArmColliders ? armColliders : [],
    );
    joint.center = center;
    manager.addJoint(joint);
    joint.setInitState();
    added++;
  }
  return added;
}
