// Where her weight is. Shares of the body mass per part, from common tables for adults; the middle of a part
// lies between two joints.
import { Vector3 } from 'three';

const PARTS = [['head', 'head', .07], ['neck', 'upperChest', .18], ['chest', 'spine', .14], ['hips', 'hips', .13],
  ...['left', 'right'].flatMap(s => [[`${s}UpperArm`, `${s}LowerArm`, .027], [`${s}LowerArm`, `${s}Hand`, .016], [`${s}Hand`, `${s}Hand`, .006],
    [`${s}UpperLeg`, `${s}LowerLeg`, .13], [`${s}LowerLeg`, `${s}Foot`, .045], [`${s}Foot`, `${s}Foot`, .014]])];
const ALL = PARTS.reduce((sum, p) => sum + p[2], 0);

/** The centre of mass for the places of her joints. */
export function centre(joints, out = new Vector3()) {
  out.set(0, 0, 0);
  for (const [a, b, share] of PARTS) out.addScaledVector(joints[a], share / 2 / ALL).addScaledVector(joints[b], share / 2 / ALL);
  return out;
}
