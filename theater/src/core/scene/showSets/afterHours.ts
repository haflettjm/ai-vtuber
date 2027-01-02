import * as THREE from 'three';
import { backdrop, light, paint, Scenery, seededRandom, sign } from './scenery';

export function buildAfterHours(set: Scenery): void {
  const wall = paint(0x412839);
  const walnut = paint(0x412734);
  const darkWood = paint(0x2a192d);
  const brass = paint(0xa66d48);
  const velvet = paint(0x783d58);
  const cushion = paint(0xa85d6a);
  const lamp = light(0xffcc8e);
  const windowLight = [light(0xcc7e63), light(0xfeb283), light(0xa36c8e)];
  const buildings = [light(0x34243f), light(0x452b46), light(0x50334d), light(0x593953)];
  const random = seededRandom(29);

  // The skyline sits several metres beyond the window so camera movement reveals real parallax.
  set.mesh(new THREE.PlaneGeometry(35, 10), backdrop(0x975b75, 0x302044, 0xd99279, [0.41, 0.46], [0.19, 0.16]), [0, 3.6, -14]);
  const sun = light(0xe9af87);
  set.mesh(new THREE.CircleGeometry(0.68, 56), sun, [-2.8, 2.65, -13.75]);
  for (let i = 0; i < 42; i++) {
    const row = i < 22 ? 0 : 1;
    const column = row === 0 ? i : i - 22;
    const x = (column - 10) * (row === 0 ? 0.84 : 0.77) + (random() - 0.5) * 0.42;
    const z = (row === 0 ? -11.8 : -9.0) + random() * 0.45;
    const w = 0.38 + random() * 0.44;
    const h = 1.1 + random() * (row === 0 ? 2.05 : 1.35);
    const base = -0.83;
    set.box(buildings[i % buildings.length], [x, base + h / 2, z], [w, h, 0.42]);
    const roof = base + h;
    if (i % 3 === 0) set.box(buildings[i % buildings.length], [x, roof + 0.06, z], [w * 0.60, 0.12, 0.27]);
    for (let floor = 0; floor < 11; floor++) {
      const y = 0.12 + floor * 0.23;
      if (y > base + h - 0.13) break;
      for (const dx of [-0.26, 0, 0.26]) {
        if (random() > 0.36) continue;
        set.box(windowLight[i % windowLight.length], [x + w * dx, y, z + 0.216], [0.043, 0.061, 0.01]);
      }
    }
  }

  set.box(wall, [0, 0.21, -4.15], [16, 0.54, 0.28]);
  set.box(wall, [0, 4.49, -4.15], [16, 2.8, 0.28]);
  set.box(walnut, [0, -0.072, 2], [18, 0.14, 12.6]);
  for (let x = -8; x <= 8; x += 0.36) {
    set.box(darkWood, [x, -0.002, 1.5], [0.012, 0.0025, 11.5]);
  }
  for (const side of [-1, 1]) {
    set.box(wall, [side * 6.3, 2, -4.15], [4.8, 3.3, 0.28]);
    for (let i = 0; i < 14; i++) {
      set.box(darkWood, [side * (4.02 + 0.15 * i), 2, -3.98], [0.062, 4.1, 0.16]);
    }
    set.box(darkWood, [side * 2.9, 0.27, -2.45], [1.6, 0.38, 0.65]);
    set.box(velvet, [side * 2.9, 0.53, -2.66], [1.66, 0.47, 0.22]);
    set.box(velvet, [side * 2.9, 0.42, -2.34], [1.62, 0.2, 0.74]);
    set.box(cushion, [side * 2.77, 0.61, -2.49], [0.29, 0.27, 0.16], side * 0.15);
    set.box(brass, [side * 2.06, 0.52, -3.07], [0.026, 1.04, 0.026]);
    set.mesh(new THREE.CylinderGeometry(0.17, 0.23, 0.23, 20), lamp, [side * 2.06, 1.11, -3.07]);
    set.mesh(new THREE.CylinderGeometry(0.2, 0.2, 0.025, 20), brass, [side * 2.06, 0.025, -3.07]);
  }

  set.box(darkWood, [0, 0.49, -4.02], [7.92, 0.11, 0.24]);
  set.box(darkWood, [0, 3.14, -4.02], [7.92, 0.14, 0.24]);
  for (const x of [-3.95, -1.28, 1.28, 3.95]) {
    set.box(darkWood, [x, 1.82, -4.02], [0.055, 2.68, 0.19]);
  }
  set.box(brass, [0, 0.545, -3.88], [7.92, 0.016, 0.02]);
  set.box(brass, [0, 3.07, -3.88], [7.92, 0.016, 0.02]);
  set.mesh(new THREE.CircleGeometry(1.22, 64), paint(0x603741), [0, -0.0005, 0], [1.47, 1, 1], [-Math.PI / 2, 0, 0]);
  set.mesh(new THREE.RingGeometry(1.15, 1.17, 64), brass, [0, 0, 0], [1.47, 1, 1], [-Math.PI / 2, 0, 0]);
  set.mesh(new THREE.PlaneGeometry(2.14, 0.56), sign('AFTER HOURS', 'NOVA', '#ffcb9a'), [0, 2.43, -3.91]);
}
