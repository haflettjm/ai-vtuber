import * as THREE from 'three';
import { backdrop, light, paint, Scenery, seededRandom } from './scenery';

export function buildMoonGarden(set: Scenery): void {
  const stone = paint(0x566e72);
  const paleStone = paint(0x76928e);
  const ground = paint(0x243b40);
  const water = light(0x284d59);
  const ripple = light(0x3f6474);
  const leaf = [paint(0x355960), paint(0x476d6d), paint(0x607e79)];
  const bark = paint(0x493951);
  const lamp = light(0xffc186);
  const moon = light(0xd0ecea);
  const moonShade = light(0xb1d0d6);
  const starlight = light(0xa6bbc6);
  const hills = [light(0x293f59), light(0x24394b), light(0x243442)];
  const random = seededRandom(83);

  set.mesh(new THREE.PlaneGeometry(40, 14), backdrop(0x405a74, 0x1b2540, 0x647e95, [0.452, 0.51], [0.11, 0.18]), [0, 4.2, -18]);
  for (let i = 0; i < 120; i++) {
    const x = (random() - 0.5) * 34;
    const y = 2.4 + random() * 7.8;
    if (Math.hypot(x + 1.85, y - 4.85) < 1.23) continue;
    const radius = 0.008 + random() * 0.014;
    set.mesh(new THREE.CircleGeometry(radius, 6), starlight, [x, y, -17.9]);
  }
  set.mesh(new THREE.CircleGeometry(1.06, 64), moon, [-1.85, 4.85, -17.8]);
  for (const [x, y, radius] of [[-0.52, 0.22, 0.21], [0.12, -0.28, 0.31], [0.37, -0.03, 0.18], [0.38, 0.45, 0.13]]) {
    set.mesh(new THREE.CircleGeometry(radius, 22), moonShade, [x - 1.85, y + 4.85, -17.79], [1, 0.66, 1]);
  }

  for (let layer = 0; layer < hills.length; layer++) {
    const ridge = new THREE.Shape();
    ridge.moveTo(-19, -1);
    for (let x = -19; x <= 19; x++) {
      const height = 0.54 + layer * 0.17 + 0.56 * Math.cos(x * 0.43 + layer)
        + 0.28 * Math.sin(x * 0.94 - layer * 1.1) + random() * 0.45;
      ridge.lineTo(x, height);
    }
    ridge.lineTo(19, -1);
    ridge.closePath();
    set.mesh(new THREE.ShapeGeometry(ridge), hills[layer], [0, 0, -15 + layer * 2]);
  }

  set.box(ground, [0, -0.104, -4], [34, 0.2, 20]);
  set.mesh(new THREE.CircleGeometry(3.2, 60), water, [0, 0.002, -4.55], [1.82, 1, 1], [-Math.PI / 2, 0, 0]);
  for (let i = 0; i < 7; i++) {
    const radius = 0.12 + 0.13 * i;
    const x = i < 4 ? -1.7 : 1.53;
    set.mesh(new THREE.RingGeometry(radius, radius + 0.008, 36), ripple, [x, 0.005, i < 4 ? -3.60 : -4.88], [1.8, 1, 1], [-Math.PI / 2, 0, 0]);
  }
  for (let i = 0; i < 7; i++) {
    set.mesh(new THREE.CylinderGeometry(0.47, 0.49, 0.064, 9), i % 2 ? stone : paleStone,
      [Math.sin(i * 1.3) * 0.12, -0.033, -0.41 - i * 0.65], [1.22, 1, 0.52]);
  }

  // Carved stone moon gate beyond the pond. The opening preserves the skyline and the host's silhouette.
  const gateZ = -5.15;
  set.box(stone, [0, 0.10, gateZ], [2.18, 0.2, 0.84]);
  set.box(paleStone, [0, 0.215, gateZ], [1.93, 0.045, 0.75]);
  const arch = new THREE.Shape();
  const start = -Math.PI * 0.32;
  const end = Math.PI * 1.32;
  arch.absarc(0, 0, 1.18, start, end, false);
  arch.absarc(0, 0, 0.99, end, start, true);
  arch.closePath();
  set.mesh(new THREE.ExtrudeGeometry(arch, { bevelEnabled: false, depth: 0.24, curveSegments: 46 }), stone, [0, 1.33, gateZ]);
  set.mesh(new THREE.RingGeometry(1.131, 1.147, 58, 1, start, end - start),
    paleStone, [0, 1.33, gateZ + 0.246]);
  for (const side of [-1, 1]) {
    set.box(stone, [side * 0.58, 0.34, gateZ + 0.12], [0.24, 0.29, 0.32]);
    for (const [distance, z, height] of [[0.84, -3.45, 0.81], [2.53, -2.1, 0.57]]) {
      const x = side * distance;
      set.box(stone, [x, height * 0.5, z], [0.11, height, 0.11]);
      set.box(stone, [x, height + 0.025, z], [0.25, 0.05, 0.25]);
      set.box(lamp, [x, height + 0.135, z], [0.14, 0.18, 0.14]);
      set.mesh(new THREE.ConeGeometry(0.211, 0.135, 4), stone,
        [x, height + 0.27, z], [1, 1, 1], [0, Math.PI / 4, 0]);
    }
    for (let i = 0; i < 5; i++) {
      const x = side * (2.85 + i * 1.13);
      const z = -4.05 - random() * 3.95;
      const h = 1.0 + random() * 0.9;
      set.mesh(new THREE.CylinderGeometry(0.055, 0.105, h, 7), bark, [x, h / 2, z], [1, 1, 1], [0, 0, side * 0.13]);
      for (let j = 0; j < 4; j++) {
        const s = 0.5 + random() * 0.34;
        set.mesh(new THREE.IcosahedronGeometry(s, 1), leaf[j % leaf.length],
          [x + side * (0.36 - j * 0.3), h + j * 0.21, z - j * 0.11], [1.15, 0.66, 0.85],
          [0, random() * Math.PI, side * 0.2]);
      }
    }
    for (let i = 0; i < 16; i++) {
      const x = side * (1.5 + random() * 6.5);
      const z = 0.22 - random() * 7.2;
      const s = 0.13 + random() * 0.35;
      set.mesh(new THREE.IcosahedronGeometry(s, 0), leaf[i % leaf.length], [x, s * 0.22, z], [1.13, 0.6, 0.84], [0, random() * 5, 0]);
    }
  }
}
