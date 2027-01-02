import * as THREE from 'three';
import type { VRM, VRMHumanBoneName } from '@pixiv/three-vrm';
import { armClearQuaternion, applyWorldSwing } from '../../core/contact/bustArmContact';
import { invalidateActionPropertyMixers } from '../sources/clip';

const clamp = (v: number, lo: number, hi: number): number => Math.min(hi, Math.max(lo, v));

export interface CanonicalEyelidInput {
  blinkL: number;
  blinkR: number;
  happyArchL: number;
  happyArchR: number;
  sleepyL: number;
  sleepyR: number;
  wideL: number;
  wideR: number;
  hasArtistRig: boolean;
}

export interface ArbitratedEyelidOutput {
  arkitBlinkL: number;
  arkitBlinkR: number;
  arkitWideL: number;
  arkitWideR: number;
  artistBlinkL: number;
  artistBlinkR: number;
  artistHappyL: number;
  artistHappyR: number;
  artistSleepyL: number;
  artistSleepyR: number;
  artistSurprise: number;
}

function arbitrateOneEye(
  blink: number,
  happyArch: number,
  sleepy: number,
  wide: number,
  hasArtistRig: boolean,
): { arkitBlink: number; arkitWide: number; artistHappy: number; artistSleepy: number } {
  if (hasArtistRig) {
    const artistHappy = clamp(happyArch, 0, 1);
    const artistSleepy = clamp(sleepy * (1 - artistHappy), 0, 1);
    const archBlock = clamp(artistHappy * 1.35 + artistSleepy * 0.95, 0, 1);
    // Drive neutral blink on ARKit only so artist Eye - Blink L/R never double-stacks to 200%.
    const arkitBlink = clamp(blink * (1 - archBlock), 0, 1);
    const closedness = clamp(Math.max(arkitBlink, artistHappy, artistSleepy), 0, 1);
    const arkitWide = clamp(wide * (1 - closedness * 1.35), 0, 1);
    return { arkitBlink, arkitWide, artistHappy, artistSleepy };
  }
  const arkitBlink = clamp(Math.max(blink, happyArch * 0.92, sleepy * 0.42), 0, 1);
  const arkitWide = clamp(wide * (1 - arkitBlink * 1.35), 0, 1);
  return { arkitBlink, arkitWide, artistHappy: 0, artistSleepy: 0 };
}

/**
 * Resolves competing eyelid intents so opposing downward blink morphs and upward
 * artist happy/sleepy arch morphs never stack and invert the upper eyelid mesh.
 */
export function arbitrateCanonicalEyelids(input: CanonicalEyelidInput): ArbitratedEyelidOutput {
  const left = arbitrateOneEye(
    input.blinkL,
    input.happyArchL,
    input.sleepyL,
    input.wideL,
    input.hasArtistRig,
  );
  const right = arbitrateOneEye(
    input.blinkR,
    input.happyArchR,
    input.sleepyR,
    input.wideR,
    input.hasArtistRig,
  );
  return {
    arkitBlinkL: left.arkitBlink,
    arkitBlinkR: right.arkitBlink,
    arkitWideL: left.arkitWide,
    arkitWideR: right.arkitWide,
    artistBlinkL: 0,
    artistBlinkR: 0,
    artistHappyL: left.artistHappy,
    artistHappyR: right.artistHappy,
    artistSleepyL: left.artistSleepy,
    artistSleepyR: right.artistSleepy,
    artistSurprise: input.hasArtistRig ? Math.max(left.arkitWide, right.arkitWide) : 0,
  };
}

export interface AvatarBodyCapsules {
  headRadius: number;
  headCenterLocal: THREE.Vector3;
  torsoRadius: number;
  hipHalfWidth: number;
  upperArmLen: number;
  lowerArmLen: number;
}

const _tmpA = new THREE.Vector3();
const _tmpB = new THREE.Vector3();
const _tmpC = new THREE.Vector3();
const _headCenterW = new THREE.Vector3();
const _shoulderW = new THREE.Vector3();
const _elbowW = new THREE.Vector3();
const _wristW = new THREE.Vector3();
const _sampleW = new THREE.Vector3();
const _pushW = new THREE.Vector3();
const _bestPushW = new THREE.Vector3();
const _bestSampleW = new THREE.Vector3();
const _armVecW = new THREE.Vector3();
const _rawSwingQ = new THREE.Quaternion();
const _idQ = new THREE.Quaternion();

/** Measures avatar-specific head, torso, hip, and arm proportions in normalized bind space. */
export function measureAvatarBodyCapsules(vrm: VRM): AvatarBodyCapsules {
  const h = vrm.humanoid;
  const dist = (a: VRMHumanBoneName, b: VRMHumanBoneName, fallback: number): number => {
    const na = h?.getNormalizedBoneNode(a);
    const nb = h?.getNormalizedBoneNode(b);
    if (!na || !nb) return fallback;
    na.getWorldPosition(_tmpA);
    nb.getWorldPosition(_tmpB);
    const d = _tmpA.distanceTo(_tmpB);
    return Number.isFinite(d) && d > 0.01 ? d : fallback;
  };
  vrm.scene.updateMatrixWorld(true);
  const neckToHead = dist('neck', 'head', 0.06);
  const headRadius = clamp(neckToHead * 1.15 + 0.043, 0.085, 0.145);
  const shoulderSpan = dist('leftUpperArm', 'rightUpperArm', 0.28);
  const torsoRadius = clamp(shoulderSpan * 0.36, 0.075, 0.125);
  const hipSpan = dist('leftUpperLeg', 'rightUpperLeg', 0.18);
  const hipHalfWidth = clamp(hipSpan * 0.55, 0.075, 0.135);
  const upperArmLen = clamp(dist('leftUpperArm', 'leftLowerArm', 0.23), 0.15, 0.38);
  const lowerArmLen = clamp(dist('leftLowerArm', 'leftHand', 0.21), 0.14, 0.35);
  return {
    headRadius,
    headCenterLocal: new THREE.Vector3(0, 0.068, 0.025),
    torsoRadius,
    hipHalfWidth,
    upperArmLen,
    lowerArmLen,
  };
}

export interface HeadArmClearanceState {
  leftSwing: THREE.Quaternion;
  rightSwing: THREE.Quaternion;
}

export function createHeadArmClearanceState(): HeadArmClearanceState {
  return {
    leftSwing: new THREE.Quaternion(),
    rightSwing: new THREE.Quaternion(),
  };
}

function solveArmHeadClearance(
  side: 'left' | 'right',
  vrm: VRM,
  capsules: AvatarBodyCapsules,
  stateQ: THREE.Quaternion,
  dt: number,
  maxAngle = 0.42,
): void {
  const h = vrm.humanoid;
  const upper = h?.getNormalizedBoneNode(side === 'left' ? 'leftUpperArm' : 'rightUpperArm');
  const lower = h?.getNormalizedBoneNode(side === 'left' ? 'leftLowerArm' : 'rightLowerArm');
  const hand = h?.getNormalizedBoneNode(side === 'left' ? 'leftHand' : 'rightHand');
  if (!upper || !lower || !hand) return;

  upper.updateWorldMatrix(true, true);
  upper.getWorldPosition(_shoulderW);
  lower.getWorldPosition(_elbowW);
  hand.getWorldPosition(_wristW);

  const clearRadius = capsules.headRadius + 0.026;
  const floorY = vrm.scene.position.y + 0.038;
  let bestLenSq = 0;
  let floorHit = false;
  _bestPushW.set(0, 0, 0);

  for (let i = 0; i < 3; i++) {
    const t = i === 0 ? 0.45 : i === 1 ? 0.78 : 1.0;
    _sampleW.lerpVectors(_elbowW, _wristW, t);
    _pushW.subVectors(_sampleW, _headCenterW);
    const d = _pushW.length();
    if (d < clearRadius && d > 1e-5) {
      const pen = clearRadius - d;
      _pushW.multiplyScalar(pen / d);
      const lenSq = _pushW.lengthSq();
      if (lenSq > bestLenSq) {
        bestLenSq = lenSq;
        _bestPushW.copy(_pushW);
        _bestSampleW.copy(_sampleW);
      }
    }
  }

  const elbowFloorPen = (floorY + 0.008) - _elbowW.y;
  const wristFloorPen = floorY - _wristW.y;
  if (elbowFloorPen > 0 || wristFloorPen > 0) {
    floorHit = true;
    const pen = Math.max(elbowFloorPen, wristFloorPen);
    const floorLenSq = pen * pen;
    if (floorLenSq > bestLenSq) {
      bestLenSq = floorLenSq;
      _bestPushW.set(0, pen, 0);
      _bestSampleW.copy(wristFloorPen >= elbowFloorPen ? _wristW : _elbowW);
    } else {
      _bestPushW.y = Math.max(_bestPushW.y, pen);
    }
  }

  if (bestLenSq > 1e-8) {
    _armVecW.subVectors(_bestSampleW, _shoulderW);
    armClearQuaternion(_armVecW, _bestPushW, floorHit ? Math.max(maxAngle, 0.65) : maxAngle, _rawSwingQ);
  } else {
    _rawSwingQ.copy(_idQ);
  }

  const alpha = 1 - Math.exp(-18 * Math.min(Math.max(dt, 0.001), 0.05));
  stateQ.slerp(_rawSwingQ, alpha);
  if (Math.abs(stateQ.w) < 0.999999) {
    applyWorldSwing(upper, stateQ);
    upper.updateWorldMatrix(false, true);
  }
}

/** Smoothly swings forearms/wrists outside the avatar's head and glasses sphere. */
export function resolveHeadAndTorsoArmClearance(
  vrm: VRM,
  capsules: AvatarBodyCapsules,
  state: HeadArmClearanceState,
  dt: number,
): void {
  const head = vrm.humanoid?.getNormalizedBoneNode('head');
  if (!head) return;
  head.updateWorldMatrix(true, false);
  _headCenterW.copy(capsules.headCenterLocal).applyMatrix4(head.matrixWorld);
  solveArmHeadClearance('left', vrm, capsules, state.leftSwing, dt);
  solveArmHeadClearance('right', vrm, capsules, state.rightSwing, dt);
}

export type MannequinFingerPreset =
  | 'relaxed' | 'soft' | 'open' | 'spread' | 'fist'
  | 'point' | 'peace' | 'heart' | 'pinch' | 'thumbsup';

export type MannequinHandAnchor =
  | 'rest' | 'waist' | 'thigh' | 'back' | 'chest' | 'heart'
  | 'chin' | 'lips' | 'cheek' | 'ear' | 'head' | 'hair'
  | 'paws' | 'shrug' | 'wave' | 'out' | 'up' | 'front';

export interface MannequinGoal {
  lh?: MannequinHandAnchor | [number, number, number];
  rh?: MannequinHandAnchor | [number, number, number];
  lf?: MannequinFingerPreset;
  rf?: MannequinFingerPreset;
  to?: [number, number, number];
  hd?: [number, number, number];
  crouch?: number;
  sway?: number;
  hold?: number;
}

const FINGER_BENDS: Record<MannequinFingerPreset, [number, number, number, number]> = {
  relaxed: [11, 15, 20, 25],
  soft: [18, 24, 30, 36],
  open: [3, 3, 4, 6],
  spread: [1, 1, 2, 3],
  fist: [84, 86, 88, 88],
  point: [8, 82, 86, 88],
  peace: [7, 8, 84, 86],
  heart: [46, 78, 84, 86],
  pinch: [42, 22, 26, 30],
  thumbsup: [82, 85, 87, 88],
};

const FINGER_SPLAYS: Record<MannequinFingerPreset, [number, number, number, number]> = {
  relaxed: [2, 0.5, -1.5, -3.5],
  soft: [2.5, 0.5, -2, -4],
  open: [6, 1.8, -2.5, -6.5],
  spread: [11, 3.5, -4.5, -11],
  fist: [-1, 0, 0.5, 1.5],
  point: [0, -1, -1.5, -2],
  peace: [9, -8, -1, -2],
  heart: [3, -1, -1.5, -2],
  pinch: [2, 3, -1, -3],
  thumbsup: [-1, 0, 0.5, 1.5],
};

const THUMB_PRESETS: Record<MannequinFingerPreset, [[number, number, number], [number, number, number], [number, number, number]]> = {
  relaxed: [[-3.5, 7, -6], [-2, 5, -7], [0, 2.5, -4.5]],
  soft: [[-4, 10, -9], [-3, 8, -11], [0, 4, -8]],
  open: [[-2, 3, 4], [-1, 2, 2], [0, 1, 0]],
  spread: [[-1, -4, 12], [0, -2, 6], [0, 0, 2]],
  fist: [[-8, 28, -24], [-6, 26, -34], [0, 10, -28]],
  point: [[-7, 24, -20], [-5, 22, -28], [0, 8, -22]],
  peace: [[-8, 30, -22], [-6, 28, -32], [0, 12, -24]],
  heart: [[-4, 18, 8], [-2, 10, 4], [0, 4, -6]],
  pinch: [[-5, 22, -8], [-3, 16, -12], [0, 6, -14]],
  thumbsup: [[2, -6, 26], [0, -3, 12], [0, 0, 4]],
};

const DEG2RAD = Math.PI / 180;
const _ikDir0 = new THREE.Vector3();
const _ikPole0 = new THREE.Vector3(0, 0, -1);
const _ikLine = new THREE.Vector3();
const _ikSide = new THREE.Vector3();
const _ikUpper = new THREE.Vector3();
const _ikLower = new THREE.Vector3();
const _ikPole = new THREE.Vector3();
const _ikBasisX = new THREE.Vector3();
const _ikBasisY = new THREE.Vector3();
const _ikBasisZ = new THREE.Vector3();
const _ikM0 = new THREE.Matrix4();
const _ikM1 = new THREE.Matrix4();
const _ikQ = new THREE.Quaternion();
const _ikUpperQ = new THREE.Quaternion();
const _ikLowerQ = new THREE.Quaternion();
const _ikEuler = new THREE.Euler(0, 0, 0, 'YXZ');
const _ikFingerE = new THREE.Euler(0, 0, 0, 'XYZ');
const _ikTargetLocal = new THREE.Vector3();
const _ikTargetWorld = new THREE.Vector3();
const _ikShoulderPos = new THREE.Vector3();
const _ikChestInv = new THREE.Matrix4();
const _ikOutQ = new THREE.Quaternion();
const _ikParentInv = new THREE.Quaternion();
const _ikTargetA = new THREE.Vector3();
const _ikRefDir = new THREE.Vector3(1, 0, 0);

function aimRotation(dir0: THREE.Vector3, pole0: THREE.Vector3, dir: THREE.Vector3, pole: THREE.Vector3, out: THREE.Quaternion): THREE.Quaternion {
  _ikBasisX.copy(dir0).normalize();
  _ikBasisY.copy(pole0).addScaledVector(_ikBasisX, -pole0.dot(_ikBasisX)).normalize();
  _ikBasisZ.crossVectors(_ikBasisX, _ikBasisY);
  _ikM0.makeBasis(_ikBasisX, _ikBasisY, _ikBasisZ).transpose();

  _ikBasisX.copy(dir).normalize();
  _ikBasisY.copy(pole).addScaledVector(_ikBasisX, -pole.dot(_ikBasisX)).normalize();
  _ikBasisZ.crossVectors(_ikBasisX, _ikBasisY);
  _ikM1.makeBasis(_ikBasisX, _ikBasisY, _ikBasisZ);

  _ikM1.multiply(_ikM0);
  return out.setFromRotationMatrix(_ikM1);
}

function solveTwoBoneIK(
  from: THREE.Vector3,
  to: THREE.Vector3,
  a: number,
  b: number,
  pole: THREE.Vector3,
): void {
  _ikLine.subVectors(to, from);
  const rawDist = _ikLine.length();
  const dist = clamp(rawDist, Math.abs(a - b) + 0.02, (a + b) * 0.985);
  if (rawDist > 1e-5) _ikLine.multiplyScalar(1 / rawDist);
  else _ikLine.set(1, -1, 0).normalize();

  _ikSide.copy(pole).addScaledVector(_ikLine, -pole.dot(_ikLine));
  if (_ikSide.lengthSq() < 1e-6) _ikSide.set(0, -1, 0);
  else _ikSide.normalize();

  const cosA = clamp((a * a + dist * dist - b * b) / (2 * a * dist), -1, 1);
  const sinA = Math.sqrt(Math.max(0, 1 - cosA * cosA));
  _ikUpper.copy(_ikLine).multiplyScalar(cosA).addScaledVector(_ikSide, sinA).normalize();
  _ikLower.copy(from).addScaledVector(_ikLine, dist).sub(_tmpC.copy(from).addScaledVector(_ikUpper, a)).normalize();
}

export interface EmoteContactWindow {
  start: number;
  end: number;
  goal: MannequinGoal;
  weight?: number;
}

const LOWER_PRESERVE_BONES: ReadonlyArray<VRMHumanBoneName> = [
  'hips',
  'leftUpperLeg', 'leftLowerLeg', 'leftFoot', 'leftToes',
  'rightUpperLeg', 'rightLowerLeg', 'rightFoot', 'rightToes',
];

const FINGER_OVERLAY_BONES: ReadonlyArray<[VRMHumanBoneName, number]> = (['left', 'right'] as const).flatMap(side => [
  [`${side}ThumbMetacarpal` as VRMHumanBoneName, 1.0] as [VRMHumanBoneName, number],
  [`${side}ThumbProximal` as VRMHumanBoneName, 1.0] as [VRMHumanBoneName, number],
  [`${side}ThumbDistal` as VRMHumanBoneName, 1.0] as [VRMHumanBoneName, number],
  ...(['Index', 'Middle', 'Ring', 'Little'] as const).flatMap(finger => [
    [`${side}${finger}Proximal` as VRMHumanBoneName, 1.0] as [VRMHumanBoneName, number],
    [`${side}${finger}Intermediate` as VRMHumanBoneName, 1.0] as [VRMHumanBoneName, number],
    [`${side}${finger}Distal` as VRMHumanBoneName, 1.0] as [VRMHumanBoneName, number],
  ]),
]);

const UPPER_OVERLAY_BONES: ReadonlyArray<[VRMHumanBoneName, number]> = [
  ['spine', 0.35],
  ['chest', 0.75],
  ['upperChest', 1.0],
  ['neck', 1.0],
  ['head', 1.0],
  ['leftShoulder', 1.0],
  ['leftUpperArm', 1.0],
  ['leftLowerArm', 1.0],
  ['leftHand', 1.0],
  ['rightShoulder', 1.0],
  ['rightUpperArm', 1.0],
  ['rightLowerArm', 1.0],
  ['rightHand', 1.0],
  ...FINGER_OVERLAY_BONES,
];

function quintic(t: number): number {
  const c = clamp(t, 0, 1);
  return c * c * c * (c * (c * 6 - 15) + 10);
}

interface SequenceKeyframe {
  t: number;
  goal: MannequinGoal;
}

/**
 * 60 Hz real-time canonical mannequin translator.
 * Converts body-relative hand anchors, torso/head angles, and finger presets
 * onto any VRM avatar using measured body capsules and analytical 2-bone limb IK.
 */
export class CanonicalMannequinController {
  private boundVrm: VRM | null = null;
  private capsules: AvatarBodyCapsules | null = null;
  private readonly clearance = createHeadArmClearanceState();

  private active = false;
  private weight = 0;
  private targetWeight = 0;
  private holdRemaining = 0;
  private fadeInSpeed = 11.0;
  private fadeOutSpeed = 7.5;
  private clock = 0;

  private activeGoal: MannequinGoal = {};
  private sequence: SequenceKeyframe[] = [];
  private seqTime = 0;
  private seqDuration = 0;
  private seqNextIdx = 0;

  private readonly lhCur = new THREE.Vector3(0.28, -0.32, 0.08);
  private readonly rhCur = new THREE.Vector3(-0.28, -0.32, 0.08);
  private readonly lhVel = new THREE.Vector3();
  private readonly rhVel = new THREE.Vector3();
  private readonly toCur = new THREE.Vector3();
  private readonly hdCur = new THREE.Vector3();
  private crouchCur = 0;
  private lhInit = false;
  private rhInit = false;

  // Emote contact IK window state (blends avatar-measured contacts onto built-in emotes).
  private emoteContacts: EmoteContactWindow[] | null = null;
  private emoteContactTime = 0;
  private emoteContactTimeScale = 1.0;
  private readonly lhContactCur = new THREE.Vector3(0.28, -0.32, 0.08);
  private readonly rhContactCur = new THREE.Vector3(-0.28, -0.32, 0.08);
  private readonly lhContactVel = new THREE.Vector3();
  private readonly rhContactVel = new THREE.Vector3();
  private lhContactInit = false;
  private rhContactInit = false;

  // Zero-allocation upper-body emote overlay (layers over seated GoGo Loco poses).
  private overlayMixer: THREE.AnimationMixer | null = null;
  private overlayAction: THREE.AnimationAction | null = null;
  private overlayElapsed = 0;
  private overlayDuration = 0;
  private overlayFade = 0.38;
  private overlayLoop = false;
  private overlayStopping = false;
  private overlayStopElapsed = 0;
  private overlayStopFade = 0.32;
  private overlayStopStartEnv = 1;
  private overlayLastEnv = 0;
  private overlayOnEnd: (() => void) | undefined;
  private readonly savedHipsPos = new THREE.Vector3();
  private readonly savedLowerQ = LOWER_PRESERVE_BONES.map(() => new THREE.Quaternion());
  private readonly savedUpperQ = UPPER_OVERLAY_BONES.map(() => new THREE.Quaternion());

  public bind(vrm: VRM): void {
    if (this.boundVrm === vrm && this.capsules) return;
    this.boundVrm = vrm;
    this.capsules = measureAvatarBodyCapsules(vrm);
    this.clearance.leftSwing.identity();
    this.clearance.rightSwing.identity();
    this.lhInit = false;
    this.rhInit = false;
    this.lhContactInit = false;
    this.rhContactInit = false;
    this.overlayAction = null;
    this.overlayMixer = null;
    this.overlayOnEnd = undefined;
  }

  public getCapsules(): AvatarBodyCapsules | null {
    return this.capsules;
  }

  public getWeight(): number {
    return this.weight;
  }

  public isActive(): boolean {
    return this.active || this.weight > 0.002;
  }

  public isUpperBodyClipActive(): boolean {
    return this.overlayAction !== null;
  }

  public setEmoteContacts(contacts: EmoteContactWindow[] | null, timeScale = 1.0): void {
    this.emoteContacts = contacts && contacts.length ? contacts : null;
    this.emoteContactTime = 0;
    this.emoteContactTimeScale = Math.max(0.05, timeScale);
    this.lhContactInit = false;
    this.rhContactInit = false;
  }

  public playUpperBodyClip(
    vrm: VRM,
    clip: THREE.AnimationClip,
    options?: {
      fadeDuration?: number;
      timeScale?: number;
      loop?: boolean;
      contacts?: EmoteContactWindow[];
      onEnd?: () => void;
    },
  ): { duration: number } {
    this.bind(vrm);
    if (!this.overlayMixer) {
      this.overlayMixer = new THREE.AnimationMixer(vrm.scene);
    }
    if (this.overlayAction) {
      this.overlayAction.stop();
      this.overlayAction = null;
    }
    const timeScale = Math.max(0.05, options?.timeScale ?? 1.0);
    const loop = Boolean(options?.loop);
    const action = this.overlayMixer.clipAction(clip);
    action.reset();
    action.setLoop(loop ? THREE.LoopRepeat : THREE.LoopOnce, loop ? Infinity : 1);
    action.clampWhenFinished = !loop;
    action.timeScale = timeScale;
    action.enabled = true;
    action.setEffectiveWeight(1);
    action.play();

    this.overlayAction = action;
    this.overlayElapsed = 0;
    this.overlayDuration = Math.max(0.1, clip.duration / timeScale);
    this.overlayFade = Math.max(0.12, options?.fadeDuration ?? 0.38);
    this.overlayLoop = loop;
    this.overlayStopping = false;
    this.overlayStopElapsed = 0;
    this.overlayStopFade = 0.32;
    this.overlayStopStartEnv = 1;
    this.overlayLastEnv = 0;
    this.overlayOnEnd = options?.onEnd;
    this.setEmoteContacts(options?.contacts ?? null, timeScale);
    return { duration: this.overlayDuration };
  }

  public stopUpperBodyClip(fadeSec = 0.3): void {
    if (!this.overlayAction) return;
    if (this.overlayStopping) return;
    this.overlayStopping = true;
    this.overlayStopElapsed = 0;
    this.overlayStopFade = Math.max(0.08, fadeSec);
    this.overlayStopStartEnv = this.overlayLastEnv > 0.01 ? this.overlayLastEnv : 1;
  }

  public setTarget(goal: MannequinGoal | 'clear', holdSec = 4.0): void {
    if (goal === 'clear') {
      this.clear(0.35);
      return;
    }
    this.sequence = [];
    this.seqDuration = 0;
    this.activeGoal = { ...this.activeGoal, ...goal };
    this.active = true;
    this.targetWeight = 1;
    this.holdRemaining = Math.max(0.25, goal.hold ?? holdSec);
  }

  public playPoseSequence(spec: { poses?: Array<Record<string, unknown>>; duration?: number; tempo?: string }): void {
    const rawPoses = Array.isArray(spec?.poses) ? spec.poses : [];
    if (!rawPoses.length) return;
    const tempoScale = spec.tempo === 'quick' ? 0.85 : spec.tempo === 'slow' ? 1.2 : 1.0;
    const seq: SequenceKeyframe[] = [];
    let lastT = 0;
    for (const p of rawPoses) {
      const t = Math.max(0, Number(p.t ?? lastT)) * tempoScale;
      lastT = t;
      const g: MannequinGoal = {};
      if (p.lh !== undefined) g.lh = p.lh as MannequinGoal['lh'];
      if (p.rh !== undefined) g.rh = p.rh as MannequinGoal['rh'];
      if (p.lf !== undefined) g.lf = p.lf as MannequinFingerPreset;
      if (p.rf !== undefined) g.rf = p.rf as MannequinFingerPreset;
      if (Array.isArray(p.to) && p.to.length >= 3) g.to = [Number(p.to[0]) || 0, Number(p.to[1]) || 0, Number(p.to[2]) || 0];
      if (Array.isArray(p.hd) && p.hd.length >= 3) g.hd = [Number(p.hd[0]) || 0, Number(p.hd[1]) || 0, Number(p.hd[2]) || 0];
      if (Array.isArray(p.hp) && p.hp.length >= 2) g.crouch = clamp(-Number(p.hp[1]) / 100, 0, 0.30);
      seq.push({ t, goal: g });
    }
    this.sequence = seq;
    this.seqTime = 0;
    this.seqNextIdx = 0;
    this.seqDuration = Math.max(lastT + 0.65, Number(spec.duration ?? 3.5) * tempoScale);
    this.activeGoal = {};
    this.active = true;
    this.targetWeight = 1;
    this.holdRemaining = this.seqDuration;
  }

  public clear(fadeSec = 0.35): void {
    this.active = false;
    this.targetWeight = 0;
    this.holdRemaining = 0;
    this.sequence = [];
    this.seqDuration = 0;
    this.fadeOutSpeed = 1 / Math.max(0.08, fadeSec * 0.45);
  }

  /**
   * Resolves a canonical hand anchor into target upperChest-local coordinates
   * adapted to this VRM's measured head, torso, hip, and arm capsules.
   */
  public resolveAnchorTarget(
    side: 'left' | 'right',
    spec: MannequinHandAnchor | [number, number, number],
    vrm: VRM,
    capsules: AvatarBodyCapsules,
  ): THREE.Vector3 {
    const sign = side === 'left' ? 1 : -1;
    const h = vrm.humanoid;
    const anchorBone = h?.getNormalizedBoneNode('upperChest') ?? h?.getNormalizedBoneNode('chest');
    const headBone = h?.getNormalizedBoneNode('head');
    const hipsBone = h?.getNormalizedBoneNode('hips');
    const shoulderBone = h?.getNormalizedBoneNode(side === 'left' ? 'leftUpperArm' : 'rightUpperArm');

    if (anchorBone) {
      anchorBone.updateWorldMatrix(true, false);
      _ikChestInv.copy(anchorBone.matrixWorld).invert();
    } else {
      _ikChestInv.identity();
    }

    if (Array.isArray(spec)) {
      if (shoulderBone) {
        shoulderBone.getWorldPosition(_ikShoulderPos);
        _ikTargetWorld.set(
          _ikShoulderPos.x + sign * (spec[0] / 100),
          _ikShoulderPos.y + spec[1] / 100,
          _ikShoulderPos.z + spec[2] / 100,
        );
        return _ikTargetLocal.copy(_ikTargetWorld).applyMatrix4(_ikChestInv);
      }
      return _ikTargetLocal.set(sign * (0.14 + spec[0] / 100), spec[1] / 100, spec[2] / 100);
    }

    const r = capsules.headRadius;
    if (headBone && (spec === 'cheek' || spec === 'chin' || spec === 'lips' || spec === 'ear' || spec === 'head' || spec === 'hair')) {
      headBone.updateWorldMatrix(true, false);
      if (spec === 'cheek') _ikTargetLocal.set(sign * (r * 0.96), 0.015, r * 0.88);
      else if (spec === 'chin') _ikTargetLocal.set(sign * 0.042, -0.025, r * 1.05);
      else if (spec === 'lips') _ikTargetLocal.set(sign * 0.032, 0.010, r * 1.06);
      else if (spec === 'ear') _ikTargetLocal.set(sign * (r * 1.15), 0.055, 0.025);
      else if (spec === 'head') _ikTargetLocal.set(sign * (r * 0.72), r * 1.42, 0.030);
      else _ikTargetLocal.set(sign * (r * 1.18), 0.010, r * 0.55);
      _ikTargetWorld.copy(_ikTargetLocal).applyMatrix4(headBone.matrixWorld);
      return _ikTargetLocal.copy(_ikTargetWorld).applyMatrix4(_ikChestInv);
    }

    if (hipsBone && (spec === 'waist' || spec === 'thigh' || spec === 'back')) {
      hipsBone.updateWorldMatrix(true, false);
      if (spec === 'waist') _ikTargetLocal.set(sign * (capsules.hipHalfWidth + 0.035), 0.095, 0.025);
      else if (spec === 'thigh') _ikTargetLocal.set(sign * (capsules.hipHalfWidth + 0.015), -0.085, 0.125);
      else _ikTargetLocal.set(sign * 0.065, 0.085, -0.145);
      _ikTargetWorld.copy(_ikTargetLocal).applyMatrix4(hipsBone.matrixWorld);
      return _ikTargetLocal.copy(_ikTargetWorld).applyMatrix4(_ikChestInv);
    }

    const s = (capsules.upperArmLen + capsules.lowerArmLen) / 0.44;
    if (spec === 'chest') return _ikTargetLocal.set(sign * 0.055, 0.04, capsules.torsoRadius + 0.11);
    if (spec === 'heart') return _ikTargetLocal.set(sign * 0.045, 0.05, capsules.torsoRadius + 0.105);
    if (spec === 'paws') return _ikTargetLocal.set(sign * 0.13, 0.12, capsules.torsoRadius + 0.10);
    if (spec === 'shrug') return _ikTargetLocal.set(sign * 0.25 * s, 0.01, 0.16);
    if (spec === 'wave') {
      const sway = Math.sin(this.clock * 8.2) * 0.065;
      return _ikTargetLocal.set(sign * (0.21 * s + sway), 0.30 * s, 0.13);
    }
    if (spec === 'out') return _ikTargetLocal.set(sign * 0.38 * s, 0.14 * s, 0.08);
    if (spec === 'up') return _ikTargetLocal.set(sign * 0.18 * s, 0.48 * s, 0.05);
    if (spec === 'front') return _ikTargetLocal.set(sign * 0.11 * s, 0.11 * s, 0.36 * s);
    return _ikTargetLocal.set(sign * 0.20 * s, -0.28 * s, 0.03);
  }

  private stepSpring(cur: THREE.Vector3, vel: THREE.Vector3, target: THREE.Vector3, dt: number): void {
    const omega = 11.5;
    const f = 1 + 2 * dt * omega;
    const oo = omega * omega;
    const hoo = dt * oo;
    const hhoo = dt * hoo;
    const inv = 1 / (f + hhoo);
    vel.x = (vel.x + hoo * (target.x - cur.x)) * inv;
    vel.y = (vel.y + hoo * (target.y - cur.y)) * inv;
    vel.z = (vel.z + hoo * (target.z - cur.z)) * inv;
    cur.x += dt * vel.x;
    cur.y += dt * vel.y;
    cur.z += dt * vel.z;
  }

  private applyArmIK(
    side: 'left' | 'right',
    vrm: VRM,
    capsules: AvatarBodyCapsules,
    targetChestLocal: THREE.Vector3,
    w: number,
  ): void {
    const h = vrm.humanoid;
    const upper = h?.getNormalizedBoneNode(side === 'left' ? 'leftUpperArm' : 'rightUpperArm');
    const lower = h?.getNormalizedBoneNode(side === 'left' ? 'leftLowerArm' : 'rightLowerArm');
    const anchor = h?.getNormalizedBoneNode('upperChest') ?? h?.getNormalizedBoneNode('chest');
    if (!upper || !lower || !anchor || !upper.parent) return;

    const sign = side === 'left' ? 1 : -1;
    anchor.updateWorldMatrix(true, false);
    _ikChestInv.copy(anchor.matrixWorld).invert();
    upper.getWorldPosition(_ikShoulderPos);
    const fromChest = _tmpA.copy(_ikShoulderPos).applyMatrix4(_ikChestInv);

    _ikPole.set(sign * 0.72, -0.68, -0.35).normalize();
    solveTwoBoneIK(fromChest, targetChestLocal, capsules.upperArmLen, capsules.lowerArmLen, _ikPole);

    // Rest axis in normalized VRM 1.0 T-pose points along +X (left) or -X (right).
    _ikDir0.copy(_ikRefDir).multiplyScalar(sign);
    aimRotation(_ikDir0, _ikPole0, _ikUpper, _ikPole, _ikUpperQ);
    aimRotation(_ikDir0, _ikPole0, _ikLower, _ikPole, _ikLowerQ);

    // Convert chest-local orientations to bone local quaternions.
    upper.parent.getWorldQuaternion(_ikParentInv).invert();
    anchor.getWorldQuaternion(_ikQ);
    _ikOutQ.copy(_ikParentInv).multiply(_ikQ).multiply(_ikUpperQ);
    upper.quaternion.slerp(_ikOutQ, w);

    _ikParentInv.copy(_ikUpperQ).invert();
    _ikOutQ.copy(_ikParentInv).multiply(_ikLowerQ);
    lower.quaternion.slerp(_ikOutQ, w);
  }

  private applyFingers(
    side: 'left' | 'right',
    preset: MannequinFingerPreset,
    vrm: VRM,
    w: number,
  ): void {
    const h = vrm.humanoid;
    if (!h) return;
    const sign = side === 'left' ? 1 : -1;
    const bends = FINGER_BENDS[preset] ?? FINGER_BENDS.relaxed;
    const splays = FINGER_SPLAYS[preset] ?? FINGER_SPLAYS.relaxed;
    const thumb = THUMB_PRESETS[preset] ?? THUMB_PRESETS.relaxed;
    const names = ['Index', 'Middle', 'Ring', 'Little'] as const;

    for (let i = 0; i < 4; i++) {
      const f = names[i]!;
      const b = bends[i]!;
      const s = splays[i]!;
      const prox = h.getNormalizedBoneNode(`${side}${f}Proximal` as VRMHumanBoneName);
      if (prox) {
        _ikFingerE.set(0, sign * s * DEG2RAD, -sign * b * DEG2RAD, 'XYZ');
        prox.quaternion.slerp(_ikOutQ.setFromEuler(_ikFingerE), w);
      }
      const mid = h.getNormalizedBoneNode(`${side}${f}Intermediate` as VRMHumanBoneName);
      if (mid) {
        _ikFingerE.set(0, 0, -sign * Math.min(96, b * 1.05) * DEG2RAD, 'XYZ');
        mid.quaternion.slerp(_ikOutQ.setFromEuler(_ikFingerE), w);
      }
      const dist = h.getNormalizedBoneNode(`${side}${f}Distal` as VRMHumanBoneName);
      if (dist) {
        _ikFingerE.set(0, 0, -sign * b * 0.68 * DEG2RAD, 'XYZ');
        dist.quaternion.slerp(_ikOutQ.setFromEuler(_ikFingerE), w);
      }
    }

    const parts = ['Metacarpal', 'Proximal', 'Distal'] as const;
    for (let j = 0; j < 3; j++) {
      const node = h.getNormalizedBoneNode(`${side}Thumb${parts[j]}` as VRMHumanBoneName);
      if (!node) continue;
      const [rx, ry, rz] = thumb[j]!;
      _ikFingerE.set(rx * DEG2RAD, sign * ry * DEG2RAD, sign * rz * DEG2RAD, 'XYZ');
      node.quaternion.slerp(_ikOutQ.setFromEuler(_ikFingerE), w);
    }
  }

  public update(vrm: VRM, delta: number, options?: { skipCollision?: boolean }): void {
    this.bind(vrm);
    const dt = Math.min(Math.max(delta, 0.001), 0.05);
    this.clock += dt;

    const capsules = this.capsules!;
    const h = vrm.humanoid;

    // Layer upper-body emote clips over GoGo Loco poses without touching hips or legs.
    if (this.overlayAction && this.overlayMixer && h) {
      const hips = h.getNormalizedBoneNode('hips');
      if (hips) this.savedHipsPos.copy(hips.position);
      for (let i = 0; i < LOWER_PRESERVE_BONES.length; i++) {
        const node = h.getNormalizedBoneNode(LOWER_PRESERVE_BONES[i]!);
        if (node) this.savedLowerQ[i]!.copy(node.quaternion);
      }
      for (let i = 0; i < UPPER_OVERLAY_BONES.length; i++) {
        const node = h.getNormalizedBoneNode(UPPER_OVERLAY_BONES[i]![0]);
        if (node) this.savedUpperQ[i]!.copy(node.quaternion);
      }

      this.overlayElapsed += dt;
      invalidateActionPropertyMixers(this.overlayAction);
      this.overlayMixer.update(dt);

      if (hips) hips.position.copy(this.savedHipsPos);
      for (let i = 0; i < LOWER_PRESERVE_BONES.length; i++) {
        const node = h.getNormalizedBoneNode(LOWER_PRESERVE_BONES[i]!);
        if (node) node.quaternion.copy(this.savedLowerQ[i]!);
      }

      let env = quintic(this.overlayElapsed / this.overlayFade);
      if (!this.overlayLoop) {
        const tail = quintic((this.overlayDuration - this.overlayElapsed) / this.overlayFade);
        env = Math.min(env, tail);
      }
      let finished = !this.overlayLoop && this.overlayElapsed >= this.overlayDuration;
      if (this.overlayStopping) {
        this.overlayStopElapsed += dt;
        const stopEnv = 1 - quintic(this.overlayStopElapsed / this.overlayStopFade);
        env = this.overlayStopStartEnv * stopEnv;
        if (this.overlayStopElapsed >= this.overlayStopFade) finished = true;
      }
      this.overlayLastEnv = env;

      if (env > 0.001) {
        for (let i = 0; i < UPPER_OVERLAY_BONES.length; i++) {
          const [boneName, boneScale] = UPPER_OVERLAY_BONES[i]!;
          const node = h.getNormalizedBoneNode(boneName);
          if (!node) continue;
          const bw = clamp(env * boneScale, 0, 1);
          _ikOutQ.copy(node.quaternion);
          node.quaternion.copy(this.savedUpperQ[i]!).slerp(_ikOutQ, bw);
        }
      } else {
        for (let i = 0; i < UPPER_OVERLAY_BONES.length; i++) {
          const node = h.getNormalizedBoneNode(UPPER_OVERLAY_BONES[i]![0]);
          if (node) node.quaternion.copy(this.savedUpperQ[i]!);
        }
      }

      if (finished) {
        const onEnd = this.overlayOnEnd;
        this.overlayAction.stop();
        this.overlayAction = null;
        this.overlayStopping = false;
        this.overlayLastEnv = 0;
        this.overlayOnEnd = undefined;
        onEnd?.();
      }
    }

    if (this.sequence.length > 0) {
      this.seqTime += dt;
      while (this.seqNextIdx < this.sequence.length && this.sequence[this.seqNextIdx]!.t <= this.seqTime) {
        this.activeGoal = { ...this.activeGoal, ...this.sequence[this.seqNextIdx]!.goal };
        this.seqNextIdx++;
      }
      if (this.seqTime >= this.seqDuration) {
        this.clear(0.45);
      }
    } else if (this.active && this.holdRemaining > 0) {
      this.holdRemaining -= dt;
      if (this.holdRemaining <= 0) {
        this.active = false;
        this.targetWeight = 0;
      }
    }

    const rate = this.targetWeight > this.weight ? this.fadeInSpeed : this.fadeOutSpeed;
    this.weight += (this.targetWeight - this.weight) * (1 - Math.exp(-rate * dt));
    if (this.weight < 0.002 && this.targetWeight === 0) this.weight = 0;

    if (this.weight > 0.002) {
      const w = this.weight * this.weight * (3 - 2 * this.weight);
      const goal = this.activeGoal;

      if (h) {
        const toTarget = goal.to ? _tmpB.set(goal.to[0], goal.to[1], goal.to[2]) : _tmpB.set(0, 0, 0);
        this.toCur.lerp(toTarget, 1 - Math.exp(-10 * dt));
        if (goal.to) {
          const weights = [
            ['spine', 0.36],
            ['chest', 0.33],
            ['upperChest', 0.31],
          ] as const;
          for (const [bName, frac] of weights) {
            const node = h.getNormalizedBoneNode(bName);
            if (!node) continue;
            _ikEuler.set(this.toCur.x * frac * DEG2RAD, this.toCur.y * frac * DEG2RAD, this.toCur.z * frac * DEG2RAD, 'YXZ');
            node.quaternion.slerp(_ikOutQ.setFromEuler(_ikEuler), w);
          }
        }

        const hdTarget = goal.hd ? _tmpB.set(goal.hd[0], goal.hd[1], goal.hd[2]) : _tmpB.set(0, 0, 0);
        this.hdCur.lerp(hdTarget, 1 - Math.exp(-11 * dt));
        if (goal.hd) {
          const neck = h.getNormalizedBoneNode('neck');
          const head = h.getNormalizedBoneNode('head');
          if (neck) {
            _ikEuler.set(this.hdCur.x * 0.4 * DEG2RAD, this.hdCur.y * 0.4 * DEG2RAD, this.hdCur.z * 0.4 * DEG2RAD, 'YXZ');
            neck.quaternion.slerp(_ikOutQ.setFromEuler(_ikEuler), w);
          }
          if (head) {
            _ikEuler.set(this.hdCur.x * 0.6 * DEG2RAD, this.hdCur.y * 0.6 * DEG2RAD, this.hdCur.z * 0.6 * DEG2RAD, 'YXZ');
            head.quaternion.slerp(_ikOutQ.setFromEuler(_ikEuler), w);
          }
        }

        const crouchTarget = goal.crouch ?? 0;
        this.crouchCur += (crouchTarget - this.crouchCur) * (1 - Math.exp(-10 * dt));
        if (this.crouchCur > 0.002) {
          const hips = h.getNormalizedBoneNode('hips');
          if (hips) hips.position.y -= this.crouchCur * w;
        }
      }

      if (goal.lh !== undefined) {
        const targetL = this.resolveAnchorTarget('left', goal.lh, vrm, capsules);
        if (!this.lhInit) {
          this.lhCur.copy(targetL);
          this.lhVel.set(0, 0, 0);
          this.lhInit = true;
        } else {
          this.stepSpring(this.lhCur, this.lhVel, targetL, dt);
        }
        this.applyArmIK('left', vrm, capsules, this.lhCur, w);
        this.applyFingers('left', goal.lf ?? 'soft', vrm, w);
      }

      if (goal.rh !== undefined) {
        const targetR = this.resolveAnchorTarget('right', goal.rh, vrm, capsules);
        if (!this.rhInit) {
          this.rhCur.copy(targetR);
          this.rhVel.set(0, 0, 0);
          this.rhInit = true;
        } else {
          this.stepSpring(this.rhCur, this.rhVel, targetR, dt);
        }
        this.applyArmIK('right', vrm, capsules, this.rhCur, w);
        this.applyFingers('right', goal.rf ?? 'soft', vrm, w);
      }
    } else if (this.emoteContacts && this.emoteContacts.length > 0) {
      this.emoteContactTime += dt * this.emoteContactTimeScale;
      let maxEnd = 0;
      for (const win of this.emoteContacts) {
        if (win.end > maxEnd) maxEnd = win.end;
        const rampIn = quintic((this.emoteContactTime - win.start) / 0.22);
        const rampOut = quintic((win.end + 0.25 - this.emoteContactTime) / 0.25);
        const env = Math.min(rampIn, rampOut);
        if (env <= 0.002) continue;
        const cw = clamp(env * (win.weight ?? 0.72), 0, 1);
        if (win.goal.lh !== undefined) {
          const targetL = this.resolveAnchorTarget('left', win.goal.lh, vrm, capsules);
          if (!this.lhContactInit) {
            this.lhContactCur.copy(targetL);
            this.lhContactVel.set(0, 0, 0);
            this.lhContactInit = true;
          } else {
            this.stepSpring(this.lhContactCur, this.lhContactVel, targetL, dt);
          }
          this.applyArmIK('left', vrm, capsules, this.lhContactCur, cw);
          if (win.goal.lf) this.applyFingers('left', win.goal.lf, vrm, cw);
        }
        if (win.goal.rh !== undefined) {
          const targetR = this.resolveAnchorTarget('right', win.goal.rh, vrm, capsules);
          if (!this.rhContactInit) {
            this.rhContactCur.copy(targetR);
            this.rhContactVel.set(0, 0, 0);
            this.rhContactInit = true;
          } else {
            this.stepSpring(this.rhContactCur, this.rhContactVel, targetR, dt);
          }
          this.applyArmIK('right', vrm, capsules, this.rhContactCur, cw);
          if (win.goal.rf) this.applyFingers('right', win.goal.rf, vrm, cw);
        }
      }
      if (this.emoteContactTime > maxEnd + 0.3) {
        this.emoteContacts = null;
      }
    }

    if (!options?.skipCollision) {
      resolveHeadAndTorsoArmClearance(vrm, capsules, this.clearance, dt);
    }
  }
}
