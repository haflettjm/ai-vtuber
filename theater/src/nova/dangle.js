// The VRChat avatars came over with physics on only some of their loose parts. Without it a long
// sleeve keeps the shape it was modelled in and sticks out like a broken arm. This adds the rest.
import { Vector3 } from 'three';
import { VRMSpringBoneJoint } from '@pixiv/three-vrm-springbone';

const KINDS = [
  // Cloth past the hands hangs straight down.
  [/oversized.*sleeve/i, { stiffness: .06, gravityPower: .9, dragForce: .45, hitRadius: 0 }],
  [/ear(top|back|down)/i, { stiffness: 1.1, gravityPower: 0, dragForce: .4, hitRadius: 0 }],
  [/tail/i, { stiffness: .5, gravityPower: .05, dragForce: .42, hitRadius: 0 }],
  [/ribbon/i, { stiffness: .5, gravityPower: .1, dragForce: .4, hitRadius: 0 }],
];

/** Gives loose parts without physics their own. Returns how many bones it added. */
export function dangle(vrm) {
  const manager = vrm?.springBoneManager;
  if (!manager) return 0;
  const taken = new Set([...manager.joints].map(j => j.bone));
  for (const name of Object.keys(vrm.humanoid?.humanBones ?? {})) taken.add(vrm.humanoid.getRawBoneNode(name));
  const center = [...manager.joints][0]?.center ?? null, found = [];
  vrm.scene.traverse(bone => {
    if (!bone.isBone || taken.has(bone)) return;
    const kind = KINDS.find(([name]) => name.test(bone.name));
    if (kind) found.push([bone, kind[1]]);
  });
  for (const [bone, settings] of found) {
    const child = bone.children.find(c => c.isBone) ?? null;
    // The root of a group only holds its parts together.
    if (!child && !found.some(([b]) => b === bone.parent)) continue;
    const joint = new VRMSpringBoneJoint(bone, child, { ...settings, gravityDir: new Vector3(0, -1, 0) });
    joint.center = center;
    manager.addJoint(joint);
    joint.setInitState();
  }
  return found.length;
}
