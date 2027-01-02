import { describe, expect, it } from 'vitest';
import * as THREE from 'three';
import { VRMSpringBoneJoint, VRMSpringBoneManager } from '@pixiv/three-vrm-springbone';
import { applyPbrGarmentOrder, classifyGarmentLayer } from '@/core/material/pbrGarmentOrder';
import { dangle } from '../dangle.js';

function makeGarment(groupName: string, matName: string, opts: { transparent?: boolean; opacity?: number; map?: THREE.Texture | null } = {}, sharedMat?: THREE.MeshStandardMaterial) {
  const group = new THREE.Group();
  group.name = groupName;
  const mat = sharedMat ?? new THREE.MeshStandardMaterial({
    name: matName,
    transparent: opts.transparent ?? true,
    depthWrite: !(opts.transparent ?? true),
    opacity: opts.opacity ?? 1,
    map: opts.map ?? null,
  });
  const mesh = new THREE.Mesh(new THREE.BoxGeometry(0.1, 0.1, 0.1), mat);
  mesh.name = `${groupName}_prim`;
  group.add(mesh);
  return { group, mesh, mat };
}

describe('pbrGarmentOrder', () => {
  it('converts BLEND garments to depth-writing cutout/opaque, clones shared materials, and preserves decals and glass', () => {
    const root = new THREE.Scene();
    const dummyTex = new THREE.Texture();

    const body = makeGarment('Body', 'Head.001', { transparent: false });
    const blush = makeGarment('Body', 'Emote.001', { transparent: true, map: dummyTex });
    blush.group.name = 'Body';
    const stockings = makeGarment('5 STOCKINGS', 'ruffles outfit.001', { transparent: true, map: dummyTex });
    const sharedLace = stockings.mat;
    const panties = makeGarment('2 FRILLY PANTIES', 'ruffles outfit.001', {}, sharedLace);
    const garters = makeGarment('5 LEG GARTERS', 'Material.003', { transparent: true, map: dummyTex });
    const shorts = makeGarment('2 SHORTS', 'bottom', { transparent: true, map: dummyTex });
    const jacket = makeGarment('3 JACKET', 'Material.016', { transparent: true, map: dummyTex });
    const boots = makeGarment('6 BOOTS', 'SW.002', { transparent: true, map: dummyTex });
    const tail = makeGarment('7 CAT TAIL', 'BigCatSet v2', { transparent: true, map: dummyTex });
    const glass = makeGarment('5 GLASSES THICK', 'Clear.002', { transparent: true, opacity: 0.35 });

    for (const g of [body, blush, stockings, panties, garters, shorts, jacket, boots, tail, glass]) {
      root.add(g.group);
    }

    const res = applyPbrGarmentOrder(root);
    expect(res.cloned).toBe(1);
    expect(panties.mesh.material).not.toBe(stockings.mesh.material);

    for (const g of [stockings, panties, garters, shorts, jacket, boots, tail]) {
      const m = g.mesh.material as THREE.MeshStandardMaterial;
      expect(m.transparent).toBe(false);
      expect(m.depthWrite).toBe(true);
    }
    expect((tail.mesh.material as THREE.MeshStandardMaterial).alphaTest).toBeCloseTo(0.22);
    expect((jacket.mesh.material as THREE.MeshStandardMaterial).alphaTest).toBeCloseTo(0.42);
    expect((stockings.mesh.material as THREE.MeshStandardMaterial).map).toBe(dummyTex);
    expect((panties.mesh.material as THREE.MeshStandardMaterial).map).toBe(dummyTex);

    expect((blush.mesh.material as THREE.MeshStandardMaterial).transparent).toBe(true);
    expect((blush.mesh.material as THREE.MeshStandardMaterial).depthWrite).toBe(false);
    expect((glass.mesh.material as THREE.MeshStandardMaterial).transparent).toBe(true);
    expect((glass.mesh.material as THREE.MeshStandardMaterial).depthWrite).toBe(false);

    expect(body.mesh.renderOrder).toBeLessThan(stockings.mesh.renderOrder);
    expect(stockings.mesh.renderOrder).toBeLessThan(panties.mesh.renderOrder);
    expect(panties.mesh.renderOrder).toBeLessThan(garters.mesh.renderOrder);
    expect(garters.mesh.renderOrder).toBeLessThan(shorts.mesh.renderOrder);
    expect(shorts.mesh.renderOrder).toBeLessThan(jacket.mesh.renderOrder);
    expect(jacket.mesh.renderOrder).toBeLessThan(boots.mesh.renderOrder);
    expect(classifyGarmentLayer('4_long_hair').offset).toBe(false);

    // Single-primitive hair mesh under Armature (which also holds Bone children) must keep its own name.
    const armature = new THREE.Group();
    armature.name = 'Armature';
    const rootBone = new THREE.Bone();
    rootBone.name = 'Hips';
    const hairMesh = new THREE.Mesh(
      new THREE.BoxGeometry(0.1, 0.1, 0.1),
      new THREE.MeshStandardMaterial({ name: 'HairMat', transparent: false }),
    );
    hairMesh.name = '4 LONG FRILLY';
    armature.add(rootBone, hairMesh);
    applyPbrGarmentOrder(armature);
    expect(hairMesh.renderOrder).toBe(7);
  });
});

describe('dangle breast & glute spring repair', () => {
  it('removes Boob_Root, creates symmetric Boob_L/R, and adds Butt_L/R and Thigh Jiggle_L/R with world inertia', () => {
    const scene = new THREE.Scene();
    const hips = new THREE.Bone();
    hips.name = 'Hips';
    hips.position.set(0, 0.9, 0);
    scene.add(hips);

    const chest = new THREE.Bone();
    chest.name = 'Chest';
    chest.position.set(0, 0.3, 0);
    hips.add(chest);

    const boobRoot = new THREE.Bone();
    boobRoot.name = 'Boob_Root';
    boobRoot.position.set(0, 0.1, 0.08);
    chest.add(boobRoot);

    const boobL = new THREE.Bone();
    boobL.name = 'Boob_L';
    boobL.position.set(0.06, 0, 0.02);
    boobRoot.add(boobL);

    const boobR = new THREE.Bone();
    boobR.name = 'Boob_R';
    boobR.position.set(-0.06, 0, 0.02);
    boobRoot.add(boobR);

    const buttL = new THREE.Bone();
    buttL.name = 'Butt_L';
    buttL.position.set(0.075, -0.025, -0.03);
    buttL.quaternion.set(-Math.SQRT1_2, 0, 0, Math.SQRT1_2);
    hips.add(buttL);

    const buttR = new THREE.Bone();
    buttR.name = 'Butt_R';
    buttR.position.set(-0.075, -0.025, -0.03);
    buttR.quaternion.set(-Math.SQRT1_2, 0, 0, Math.SQRT1_2);
    hips.add(buttR);

    const thighL = new THREE.Bone();
    thighL.name = 'Thigh Jiggle_L';
    thighL.position.set(0.08, -0.15, 0);
    hips.add(thighL);

    const thighR = new THREE.Bone();
    thighR.name = 'Thigh Jiggle_R';
    thighR.position.set(-0.08, -0.15, 0);
    hips.add(thighR);

    const manager = new VRMSpringBoneManager();
    const brokenRoot = new VRMSpringBoneJoint(boobRoot, boobL, { stiffness: 0.7, dragForce: 0.45, gravityPower: 0 });
    const brokenL = new VRMSpringBoneJoint(boobL, null, { stiffness: 0.7, dragForce: 0.45, gravityPower: 0 });
    manager.addJoint(brokenRoot);
    manager.addJoint(brokenL);
    scene.updateMatrixWorld(true);
    manager.setInitState();

    const vrm = { scene, springBoneManager: manager, humanoid: { humanBones: {} } };
    const added = dangle(vrm);
    expect(added).toBe(6);

    const names = [...manager.joints].map(j => j.bone.name);
    expect(names).not.toContain('Boob_Root');
    expect(names).toContain('Boob_L');
    expect(names).toContain('Boob_R');
    expect(names).toContain('Butt_L');
    expect(names).toContain('Butt_R');
    expect(names).toContain('Thigh Jiggle_L');
    expect(names).toContain('Thigh Jiggle_R');

    const jButtL = [...manager.joints].find(j => j.bone.name === 'Butt_L')!;
    expect(jButtL.center).toBeNull();
    const initButtQ = buttL.quaternion.clone();

    hips.position.y += 0.08;
    scene.updateMatrixWorld(true);
    manager.update(1 / 60);
    const buttDeflection = initButtQ.angleTo(buttL.quaternion);
    expect(buttDeflection).toBeGreaterThan(0.005);

    const jBoobL = [...manager.joints].find(j => j.bone.name === 'Boob_L')!;
    const jBoobR = [...manager.joints].find(j => j.bone.name === 'Boob_R')!;
    expect(jBoobL.settings.stiffness).toBe(jBoobR.settings.stiffness);
    expect(jBoobL.settings.dragForce).toBe(jBoobR.settings.dragForce);
  });

  it('stabilizes Oversized LongSleeve leaf chains without antipodal frame flipping', () => {
    const scene = new THREE.Scene();
    const wrist = new THREE.Bone();
    wrist.name = 'Wrist_R';
    wrist.position.set(-0.4, 1.0, 0);
    scene.add(wrist);

    const s0 = new THREE.Bone();
    s0.name = 'Oversized LongSleeve_R';
    s0.position.set(-0.0041, 0.126, -0.001);
    s0.rotation.x = THREE.MathUtils.degToRad(-88);
    wrist.add(s0);

    const s1 = new THREE.Bone();
    s1.name = 'Oversized LongSleeve_R.001';
    s1.position.set(0, 0.0794, 0);
    s0.add(s1);

    const s2 = new THREE.Bone();
    s2.name = 'Oversized LongSleeve_R.002';
    s2.position.set(0, 0.0791, 0);
    s1.add(s2);

    const manager = new VRMSpringBoneManager();
    scene.updateMatrixWorld(true);
    const vrm = { scene, springBoneManager: manager, humanoid: { humanBones: {} } };
    const added = dangle(vrm);
    expect(added).toBe(3);

    const sleeveJoints = [...manager.joints];
    for (const j of sleeveJoints) {
      expect(j.child).not.toBeNull();
    }

    wrist.rotation.x = THREE.MathUtils.degToRad(95);
    scene.updateMatrixWorld(true);
    let maxStepRad = 0;
    const prevQ = sleeveJoints.map(j => j.bone.quaternion.clone());
    for (let f = 0; f < 90; f++) {
      manager.update(1 / 60);
      for (let i = 0; i < sleeveJoints.length; i++) {
        const curQ = sleeveJoints[i].bone.quaternion;
        if (f >= 55) {
          const step = prevQ[i].angleTo(curQ);
          if (step > maxStepRad) maxStepRad = step;
        }
        prevQ[i].copy(curQ);
      }
    }
    expect(maxStepRad).toBeLessThan(0.03);
  });
});
