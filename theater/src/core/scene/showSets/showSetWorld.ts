import * as THREE from 'three';
import { buildAfterHours } from './afterHours';
import { buildNeonArcade } from './neonArcade';
import { buildMoonGarden } from './moonGarden';
import { buildStreamerOffice } from './streamerOffice';
import type { ShowSceneId } from './ids';
import { Scenery } from './scenery';

const BUILD_SET: Record<ShowSceneId, (set: Scenery) => void> = {
  streameroffice: buildStreamerOffice,
  afterhours: buildAfterHours,
  neonarcade: buildNeonArcade,
  moongarden: buildMoonGarden,
};

/** Build each set on first use and render only the selected set. */
export class ShowSetWorld {
  private readonly sets = new Map<ShowSceneId, THREE.Group>();
  private readonly spawn: { x: number; z: number };
  private active: THREE.Group | undefined;

  constructor(spawn: { x: number; z: number }) {
    this.spawn = spawn;
  }

  setActive(id: ShowSceneId | null, scene: THREE.Scene): void {
    if (this.active?.name === id) return;
    this.active?.removeFromParent();
    this.active = undefined;
    if (!id) return;

    let group = this.sets.get(id);
    if (!group) {
      group = new THREE.Group();
      group.name = id;
      group.position.set(this.spawn.x, 0, this.spawn.z);
      const set = new Scenery();
      BUILD_SET[id](set);
      set.finish(group);
      this.sets.set(id, group);
    }
    scene.add(group);
    this.active = group;
  }

  dispose(): void {
    for (const group of this.sets.values()) {
      group.removeFromParent();
      for (const object of group.children) {
        const mesh = object as THREE.Mesh<THREE.BufferGeometry, THREE.MeshBasicMaterial>;
        mesh.geometry.dispose();
        mesh.material.map?.dispose();
        mesh.material.dispose();
      }
    }
    this.sets.clear();
    this.active = undefined;
  }
}
