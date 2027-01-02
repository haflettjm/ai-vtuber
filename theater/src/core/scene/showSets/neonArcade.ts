import * as THREE from 'three';
import { backdrop, light, paint, Scenery, sign } from './scenery';

const GLYPHS = [
  [
    '...XX...',
    '..XXXX..',
    '.XXXXXX.',
    'XX.XX.XX',
    'XXXXXXXX',
    '.X.XX.X.',
    'X......X',
  ],
  [
    '...XX...',
    '..XXXX..',
    '.XX..XX.',
    'XX....XX',
    '.XX..XX.',
    '..XXXX..',
    '...XX...',
  ],
];

export function buildNeonArcade(set: Scenery): void {
  const shell = paint(0x24203c);
  const navy = paint(0x313051);
  const edge = paint(0x534067);
  const teal = light(0x6bcfdb);
  const pink = light(0xf97ab6);
  const pinkRecess = light(0x753969);
  const tealRecess = light(0x386b85);
  const screen = light(0x202545);
  const darkButton = paint(0x2b1d36);
  const tile = [paint(0x312843), paint(0x352b4b)];
  const seam = paint(0x202035);

  // Recessed LED bands and cabinets surround the camera's open center.
  set.mesh(new THREE.PlaneGeometry(16, 8), backdrop(0x34274a, 0x1c1a32, 0x573d70, [0.49, 0.46], [0.20, 0.36]), [0, 3, -4.5]);
  set.box(shell, [0, 0.14, -4.42], [16, 0.27, 0.16]);
  set.box(navy, [0, 3.05, -4.38], [16, 0.10, 0.22]);
  set.box(pinkRecess, [0, 3.00, -4.24], [16, 0.022, 0.024]);
  set.box(tealRecess, [0, 0.27, -4.25], [16, 0.025, 0.028]);
  set.box(seam, [0, -0.08, 1.8], [18, 0.15, 12.7]);

  for (let row = 0; row < 12; row++) {
    for (let column = -7; column <= 7; column++) {
      set.box(tile[Math.abs(row + column) % 2], [column * 0.72, -0.011, 3.55 - row * 0.72], [0.709, 0.02, 0.709]);
    }
  }
  for (const side of [-1, 1]) {
    const bright = side === -1 ? teal : pink;
    const recess = side === -1 ? tealRecess : pinkRecess;
    for (const x of [1.38, 2.69, 3.95]) {
      set.box(shell, [side * x, 1.61, -4.28], [0.16, 2.72, 0.14]);
      set.box(recess, [side * x, 1.61, -4.197], [0.07, 2.36, 0.036]);
      set.box(bright, [side * x, 1.61, -4.165], [0.012, 2.36, 0.029]);
    }
    set.box(recess, [side * 1.42, 0.002, -0.64], [0.028, 0.01, 4.2]);
    for (let i = 0; i < 2; i++) {
      const x = side * (1.11 + i * 1.16);
      const z = -3.61 - i * 0.38;
      set.box(shell, [x, 0.47, z], [0.69, 0.94, 0.62]);
      set.box(edge, [x, 0.5, z + 0.318], [0.5, 0.65, 0.025]);
      set.box(navy, [x, 1.32, z - 0.04], [0.69, 0.82, 0.53]);
      set.box(recess, [x, 1.37, z + 0.235], [0.56, 0.48, 0.04]);
      set.box(screen, [x, 1.37, z + 0.263], [0.50, 0.41, 0.025]);
      set.box(bright, [x, 1.72, z + 0.249], [0.56, 0.043, 0.025]);
      set.box(navy, [x, 0.94, z + 0.18], [0.72, 0.09, 0.54]);
      set.box(bright, [x, 0.94, z + 0.46], [0.69, 0.016, 0.018]);
      set.box(darkButton, [x - 0.18, 1.017, z + 0.29], [0.028, 0.10, 0.028]);
      set.mesh(new THREE.SphereGeometry(0.04, 12, 8), bright, [x - 0.18, 1.07, z + 0.29]);
      for (const dx of [0.10, 0.20]) {
        set.mesh(new THREE.CylinderGeometry(0.038, 0.038, 0.022, 12), bright, [x + dx, 0.997, z + 0.29]);
      }
      const glyph = GLYPHS[(i + (side === 1 ? 1 : 0)) % GLYPHS.length];
      glyph.forEach((line, row) => [...line].forEach((pixel, column) => {
        if (pixel === 'X') {
          set.box(bright, [x + (column - 3.5) * 0.044, 1.37 + (3 - row) * 0.044, z + 0.281], [0.040, 0.040, 0.008]);
        }
      }));
    }
  }

  set.box(shell, [0, 2.45, -4.29], [2.46, 0.72, 0.22]);
  set.box(pinkRecess, [0, 2.805, -4.16], [2.46, 0.022, 0.026]);
  set.box(tealRecess, [0, 2.097, -4.16], [2.46, 0.022, 0.026]);
  set.mesh(new THREE.PlaneGeometry(2.30, 0.60), sign('ARCADE', 'NOVA', '#aeeaff'), [0, 2.45, -4.17]);
}
