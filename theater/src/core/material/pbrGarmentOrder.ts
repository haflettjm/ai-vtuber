import type * as THREE from 'three';

export interface GarmentLayer {
  tier: number;
  offset: boolean;
  factor: number;
  units: number;
}

const normOwner = (s: string): string =>
  String(s || '').trim().replace(/[\s_]+/g, '_').replace(/_+$/, '').toLowerCase();

/** Resolve the logical garment owner name for single- or multi-primitive GLTF meshes. */
export function resolveGarmentOwner(mesh: THREE.Object3D): string {
  const parent = mesh.parent as (THREE.Object3D & { isScene?: boolean; isBone?: boolean }) | null;
  if (
    parent &&
    !parent.isScene &&
    !parent.isBone &&
    parent.type === 'Group' &&
    parent.name &&
    (parent.children.length >= 2 || mesh.name.startsWith(parent.name + '_')) &&
    parent.children.every((c) => (c as THREE.Mesh).isMesh)
  ) {
    return normOwner(parent.name);
  }
  return normOwner(mesh.name);
}

/** Deterministic draw tier and polygonOffset for layered PBR VRM garments. */
export function classifyGarmentLayer(ownerNorm: string): GarmentLayer {
  if (!ownerNorm || ownerNorm === 'body' || ownerNorm.startsWith('body_')) {
    return { tier: 0, offset: false, factor: 0, units: 0 };
  }
  if (/^5_(?:socks|thigh_highs|stockings)\b/.test(ownerNorm)) {
    return { tier: 1, offset: true, factor: 0, units: -1 };
  }
  if (/^(?:1_(?:bra|frilly_bra)|2_(?:panties|smol_pantie|frilly_panties|panties_spiked)|8_hotdog)\b/.test(ownerNorm)) {
    return { tier: 2, offset: true, factor: 0, units: -2 };
  }
  if (/^5_(?:garters|leg_garters|leg_cable|leg_hearts)\b/.test(ownerNorm)) {
    return { tier: 3, offset: true, factor: 0, units: -4 };
  }
  if (/^(?:1_(?:crop_top|tube_top|crop_sweater|sweater|baggy_top)|2_shorts)\b/.test(ownerNorm)) {
    return { tier: 4, offset: true, factor: 0, units: -6 };
  }
  if (/^3_|^5_(?:corset_string|arm_cable|glove|paw_hands|choker|collar|back_bow)\b/.test(ownerNorm)) {
    return { tier: 5, offset: true, factor: 0, units: -8 };
  }
  if (/^6_/.test(ownerNorm)) {
    return { tier: 6, offset: true, factor: 0, units: -10 };
  }
  if (/^9_dorm_bed\b/.test(ownerNorm)) {
    return { tier: 0, offset: false, factor: 0, units: 0 };
  }
  if (/^(?:4_|7_|5_(?:headphones|maid_cap|head_bow|eyepatch|sleeping_mask|glasses))/.test(ownerNorm)) {
    return { tier: 7, offset: false, factor: 0, units: 0 };
  }
  return { tier: 4, offset: true, factor: 0, units: -6 };
}

/**
 * Normalize PBR (non-MToon) VRM materials so garments write depth in deterministic layer order.
 * Clones materials shared across meshes so per-tier polygonOffset and wardrobe edits stay isolated.
 */
export function applyPbrGarmentOrder(root: THREE.Object3D): { tuned: number; cloned: number } {
  const seen = new Set<object>();
  let tuned = 0;
  let cloned = 0;

  root.traverse((obj) => {
    const mesh = obj as THREE.Mesh;
    if (!mesh.isMesh) return;

    const ownerNorm = resolveGarmentOwner(mesh);
    const layer = classifyGarmentLayer(ownerNorm);
    const isArray = Array.isArray(mesh.material);
    const list = (isArray ? mesh.material : [mesh.material]) as any[];
    let changedArray = false;
    let meshRenderOrder = layer.tier;

    const nextList = list.map((origMat) => {
      if (!origMat || origMat.isMToonMaterial) return origMat;

      let mat = origMat;
      if (seen.has(origMat) && typeof origMat.clone === 'function') {
        mat = origMat.clone();
        // Keep shared texture references so cloning does not duplicate GPU memory.
        mat.map = origMat.map ?? null;
        mat.normalMap = origMat.normalMap ?? null;
        mat.roughnessMap = origMat.roughnessMap ?? null;
        mat.metalnessMap = origMat.metalnessMap ?? null;
        mat.emissiveMap = origMat.emissiveMap ?? null;
        cloned += 1;
        changedArray = true;
      }
      seen.add(mat);
      if (mat !== origMat) seen.add(origMat);

      const matName = String(mat.name || '');
      const isEmoteDecal = /^emote/i.test(matName) || /^5_shadow\b/.test(ownerNorm);
      const isGlassLens = (typeof mat.opacity === 'number' && mat.opacity < 0.95) || /^clear\b|lens/i.test(matName);

      if (isEmoteDecal) {
        mat.transparent = true;
        mat.depthWrite = false;
        mat.polygonOffset = true;
        mat.polygonOffsetFactor = 0;
        mat.polygonOffsetUnits = -4;
        if (!isArray) meshRenderOrder = 15;
        mat.needsUpdate = true;
        tuned += 1;
        return mat;
      }

      if (isGlassLens) {
        mat.transparent = true;
        mat.depthWrite = false;
        if (!isArray) meshRenderOrder = 16;
        mat.needsUpdate = true;
        tuned += 1;
        return mat;
      }

      if (mat.transparent) {
        mat.transparent = false;
        mat.depthWrite = true;
        mat.depthTest = true;
        mat.alphaTest = mat.map
          ? (/fur|bigcatset|tail|bunny/i.test(matName) ? 0.22 : 0.42)
          : 0;
        mat.needsUpdate = true;
      }

      if (layer.offset) {
        mat.polygonOffset = true;
        mat.polygonOffsetFactor = layer.factor;
        mat.polygonOffsetUnits = layer.units;
      } else {
        mat.polygonOffset = false;
        mat.polygonOffsetFactor = 0;
        mat.polygonOffsetUnits = 0;
      }
      tuned += 1;
      return mat;
    });

    if (isArray) {
      if (changedArray) mesh.material = nextList;
    } else if (nextList[0] !== mesh.material) {
      mesh.material = nextList[0];
    }

    if (nextList.some((m) => m && !m.isMToonMaterial)) {
      mesh.renderOrder = meshRenderOrder;
    }
  });

  return { tuned, cloned };
}
