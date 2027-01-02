import { describe, expect, it } from 'vitest';
import * as THREE from 'three';
import {
  arbitrateCanonicalEyelids,
  CanonicalMannequinController,
  createHeadArmClearanceState,
  measureAvatarBodyCapsules,
  resolveHeadAndTorsoArmClearance,
} from './canonicalMannequin';
import { invalidateActionPropertyMixers } from '../sources/clip';

function makeMockVrm(opts: { headYOffset?: number; upperArmLen?: number; lowerArmLen?: number; hipHalf?: number } = {}) {
  const headYOffset = opts.headYOffset ?? 0.06;
  const upperArmLen = opts.upperArmLen ?? 0.22;
  const lowerArmLen = opts.lowerArmLen ?? 0.20;
  const hipHalf = opts.hipHalf ?? 0.09;

  const scene = new THREE.Scene();
  const nodes = new Map<string, THREE.Object3D>();
  const make = (name: string, parent: THREE.Object3D, x: number, y: number, z: number) => {
    const o = new THREE.Bone();
    o.name = name;
    o.position.set(x, y, z);
    parent.add(o);
    nodes.set(name, o);
    return o;
  };

  const hips = make('hips', scene, 0, 0.90, 0);
  const spine = make('spine', hips, 0, 0.08, 0);
  const chest = make('chest', spine, 0, 0.10, 0);
  const upperChest = make('upperChest', chest, 0, 0.12, 0);
  const neck = make('neck', upperChest, 0, 0.10, 0);
  make('head', neck, 0, headYOffset, 0);

  const lUpper = make('leftUpperArm', upperChest, 0.14, 0.06, 0);
  const lLower = make('leftLowerArm', lUpper, upperArmLen, 0, 0);
  make('leftHand', lLower, lowerArmLen, 0, 0);

  const rUpper = make('rightUpperArm', upperChest, -0.14, 0.06, 0);
  const rLower = make('rightLowerArm', rUpper, -upperArmLen, 0, 0);
  make('rightHand', rLower, -lowerArmLen, 0, 0);

  make('leftUpperLeg', hips, hipHalf, -0.02, 0);
  make('rightUpperLeg', hips, -hipHalf, -0.02, 0);

  for (const side of ['left', 'right']) {
    for (const part of ['Metacarpal', 'Proximal', 'Distal']) {
      make(`${side}Thumb${part}`, nodes.get(`${side}Hand`)!, 0, 0, 0);
    }
    for (const finger of ['Index', 'Middle', 'Ring', 'Little']) {
      for (const part of ['Proximal', 'Intermediate', 'Distal']) {
        make(`${side}${finger}${part}`, nodes.get(`${side}Hand`)!, 0, 0, 0);
      }
    }
  }

  scene.updateMatrixWorld(true);
  return {
    scene,
    humanoid: {
      getNormalizedBoneNode: (name: string) => nodes.get(name) ?? null,
    },
  } as any;
}

describe('canonicalMannequin', () => {
  it('arbitrates artist and ARKit eyelids so opposing morphs never stack', () => {
    const wink = arbitrateCanonicalEyelids({
      blinkL: 1.0,
      blinkR: 0.0,
      happyArchL: 1.0,
      happyArchR: 0.0,
      sleepyL: 0.4,
      sleepyR: 0.0,
      wideL: 0.8,
      wideR: 0.2,
      hasArtistRig: true,
    });
    expect(wink.artistHappyL).toBe(1.0);
    expect(wink.artistSleepyL).toBe(0.0);
    expect(wink.arkitBlinkL).toBe(0.0);
    expect(wink.artistBlinkL).toBe(0.0);
    expect(wink.arkitWideL).toBe(0.0);

    const plainBlink = arbitrateCanonicalEyelids({
      blinkL: 0.9,
      blinkR: 0.9,
      happyArchL: 0.0,
      happyArchR: 0.0,
      sleepyL: 0.0,
      sleepyR: 0.0,
      wideL: 0.0,
      wideR: 0.0,
      hasArtistRig: true,
    });
    expect(plainBlink.arkitBlinkL).toBeCloseTo(0.9);
    expect(plainBlink.arkitBlinkR).toBeCloseTo(0.9);
    expect(plainBlink.artistBlinkL).toBe(0.0);
    expect(plainBlink.artistBlinkR).toBe(0.0);
  });

  it('pushes a colliding wrist smoothly outside the head/glasses sphere', () => {
    const vrm = makeMockVrm({ headYOffset: 0.06, upperArmLen: 0.22, lowerArmLen: 0.20 });
    const capsules = measureAvatarBodyCapsules(vrm);
    const state = createHeadArmClearanceState();

    const rUpper = vrm.humanoid.getNormalizedBoneNode('rightUpperArm');
    const rLower = vrm.humanoid.getNormalizedBoneNode('rightLowerArm');
    const rHand = vrm.humanoid.getNormalizedBoneNode('rightHand');
    const head = vrm.humanoid.getNormalizedBoneNode('head');

    // Aim right arm upward and fold forearm back into the head sphere.
    rUpper.rotation.set(0, 0, -0.95);
    rLower.rotation.set(0, -0.12, -2.20);
    vrm.scene.updateMatrixWorld(true);

    const headCenter = capsules.headCenterLocal.clone().applyMatrix4(head.matrixWorld);
    const wristBefore = rHand.getWorldPosition(new THREE.Vector3());
    const distBefore = wristBefore.distanceTo(headCenter);
    expect(distBefore).toBeLessThan(capsules.headRadius + 0.026);

    const prevQ = rUpper.quaternion.clone();
    let maxStepDeg = 0;
    for (let f = 0; f < 45; f++) {
      rUpper.rotation.set(0, 0, -0.95);
      rLower.rotation.set(0, -0.12, -2.20);
      vrm.scene.updateMatrixWorld(true);
      resolveHeadAndTorsoArmClearance(vrm, capsules, state, 1 / 60);
      const stepDeg = THREE.MathUtils.radToDeg(prevQ.angleTo(rUpper.quaternion));
      if (f > 0 && stepDeg > maxStepDeg) maxStepDeg = stepDeg;
      prevQ.copy(rUpper.quaternion);
    }

    const wristAfter = rHand.getWorldPosition(new THREE.Vector3());
    expect(wristAfter.distanceTo(headCenter)).toBeGreaterThan(distBefore);
    expect(maxStepDeg).toBeLessThan(6.0);
  });

  it('adapts cheek and waist anchors across different avatar proportions and fades out cleanly', () => {
    const small = makeMockVrm({ headYOffset: 0.055, upperArmLen: 0.20, lowerArmLen: 0.18, hipHalf: 0.08 });
    const tall = makeMockVrm({ headYOffset: 0.085, upperArmLen: 0.29, lowerArmLen: 0.26, hipHalf: 0.12 });

    const ctrl = new CanonicalMannequinController();
    const cSmall = measureAvatarBodyCapsules(small);
    const cTall = measureAvatarBodyCapsules(tall);

    const cheekSmall = ctrl.resolveAnchorTarget('right', 'cheek', small, cSmall).clone();
    const cheekTall = ctrl.resolveAnchorTarget('right', 'cheek', tall, cTall).clone();
    expect(cheekTall.z).toBeGreaterThan(cheekSmall.z);

    const waistSmall = ctrl.resolveAnchorTarget('left', 'waist', small, cSmall).clone();
    const waistTall = ctrl.resolveAnchorTarget('left', 'waist', tall, cTall).clone();
    expect(waistTall.x).toBeGreaterThan(waistSmall.x);

    ctrl.setTarget({ rh: 'cheek', rf: 'soft', to: [4, -6, 0] }, 1.0);
    for (let i = 0; i < 30; i++) ctrl.update(small, 1 / 60);
    expect(ctrl.getWeight()).toBeGreaterThan(0.9);

    ctrl.clear(0.25);
    for (let i = 0; i < 60; i++) ctrl.update(small, 1 / 60);
    expect(ctrl.getWeight()).toBe(0);
    expect(ctrl.isActive()).toBe(false);
  });

  it('layers upper-body emote clips and contact IK over a seated GoGo Loco pose without disturbing hips or legs', () => {
    const vrm = makeMockVrm({ headYOffset: 0.06, upperArmLen: 0.22, lowerArmLen: 0.20 });
    const hips = vrm.humanoid.getNormalizedBoneNode('hips');
    const lLeg = vrm.humanoid.getNormalizedBoneNode('leftUpperLeg');
    const rLeg = vrm.humanoid.getNormalizedBoneNode('rightUpperLeg');
    const rUpper = vrm.humanoid.getNormalizedBoneNode('rightUpperArm');
    const rHand = vrm.humanoid.getNormalizedBoneNode('rightHand');
    const rIndex = vrm.humanoid.getNormalizedBoneNode('rightIndexProximal');

    const qArm0 = new THREE.Quaternion();
    const qArm1 = new THREE.Quaternion().setFromEuler(new THREE.Euler(0, -0.5, -0.9));
    const qLegStand = new THREE.Quaternion();
    const clip = new THREE.AnimationClip('mockEmote', 1.4, [
      new THREE.VectorKeyframeTrack('hips.position', [0, 1.4], [0, 0.90, 0, 0, 0.90, 0]),
      new THREE.QuaternionKeyframeTrack('leftUpperLeg.quaternion', [0, 1.4], [
        qLegStand.x, qLegStand.y, qLegStand.z, qLegStand.w,
        qLegStand.x, qLegStand.y, qLegStand.z, qLegStand.w,
      ]),
      new THREE.QuaternionKeyframeTrack('rightUpperArm.quaternion', [0, 0.7, 1.4], [
        qArm0.x, qArm0.y, qArm0.z, qArm0.w,
        qArm1.x, qArm1.y, qArm1.z, qArm1.w,
        qArm0.x, qArm0.y, qArm0.z, qArm0.w,
      ]),
    ]);

    const ctrl = new CanonicalMannequinController();
    ctrl.playUpperBodyClip(vrm, clip, {
      fadeDuration: 0.2,
      contacts: [{ start: 0.1, end: 1.2, goal: { rh: 'cheek', rf: 'point' }, weight: 0.75 }],
    });

    const initialArmQ = rUpper.quaternion.clone();
    const initialIndexQ = rIndex.quaternion.clone();
    for (let f = 0; f < 35; f++) {
      hips.position.set(0, 0.12, 0);
      lLeg.rotation.set(-1.2, 0, 0);
      rLeg.rotation.set(-1.2, 0, 0);
      ctrl.update(vrm, 1 / 60);
      expect(hips.position.y).toBeCloseTo(0.12, 5);
      expect(lLeg.rotation.x).toBeCloseTo(-1.2, 5);
      expect(rLeg.rotation.x).toBeCloseTo(-1.2, 5);
    }

    expect(ctrl.isUpperBodyClipActive()).toBe(true);
    expect(rUpper.quaternion.angleTo(initialArmQ)).toBeGreaterThan(0.1);
    expect(rIndex.quaternion.angleTo(initialIndexQ)).toBeGreaterThan(0.05);
    vrm.scene.updateMatrixWorld(true);
    const wristW = rHand.getWorldPosition(new THREE.Vector3());
    expect(wristW.y).toBeGreaterThan(vrm.scene.position.y + 0.035);
  });

  it('flushes both PropertyMixer accu0 and accu1 slots so static head tracks never double-multiply Gaze on alternating frames', () => {
    const vrm = makeMockVrm();
    const head = vrm.humanoid.getNormalizedBoneNode('head');
    const qId = new THREE.Quaternion();
    const clip = new THREE.AnimationClip('staticHead', 2.0, [
      new THREE.QuaternionKeyframeTrack('head.quaternion', [0, 2.0], [
        qId.x, qId.y, qId.z, qId.w,
        qId.x, qId.y, qId.z, qId.w,
      ]),
    ]);
    const mixer = new THREE.AnimationMixer(vrm.scene);
    const action = mixer.clipAction(clip);
    action.play();

    const gazeYaw = new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 1, 0), THREE.MathUtils.degToRad(-35));
    const expected = gazeYaw.clone();
    let prevQ: THREE.Quaternion | null = null;
    for (let f = 0; f < 24; f++) {
      invalidateActionPropertyMixers(action);
      mixer.update(1 / 60);
      head.quaternion.multiply(gazeYaw);
      expect(THREE.MathUtils.radToDeg(head.quaternion.angleTo(expected))).toBeLessThan(0.001);
      if (prevQ) {
        expect(THREE.MathUtils.radToDeg(prevQ.angleTo(head.quaternion))).toBeLessThan(0.001);
      }
      prevQ = head.quaternion.clone();
    }
  });
});
