import * as THREE from 'three';
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';
import { backdrop, light, paint, Scenery, seededRandom } from './scenery';

type Position = [number, number, number];

function canvasTexture(width: number, height: number, draw: (context: CanvasRenderingContext2D) => void): THREE.CanvasTexture {
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  draw(canvas.getContext('2d')!);
  const texture = new THREE.CanvasTexture(canvas);
  texture.colorSpace = THREE.SRGBColorSpace;
  texture.anisotropy = 4;
  return texture;
}

function walnutTexture(): THREE.CanvasTexture {
  return canvasTexture(512, 256, ctx => {
    const random = seededRandom(160);
    ctx.fillStyle = '#8a604b';
    ctx.fillRect(0, 0, 512, 256);
    for (let i = 0; i < 340; i++) {
      const y = random() * 256;
      const drift = (random() - 0.5) * 17;
      ctx.strokeStyle = random() > 0.33 ? '#43283b' : '#d6a17b';
      ctx.globalAlpha = 0.08 + random() * 0.22;
      ctx.lineWidth = 0.4 + random() * 1.9;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.bezierCurveTo(160, y + drift, 330, y - drift, 512, y + drift * 0.5);
      ctx.stroke();
    }
  });
}

function monitorMaterial(portrait: boolean): THREE.MeshBasicMaterial {
  const map = canvasTexture(portrait ? 256 : 512, portrait ? 410 : 320, ctx => {
    const { width, height } = ctx.canvas;
    const inset = 16;
    ctx.fillStyle = '#171b2b';
    ctx.fillRect(0, 0, width, height);
    ctx.fillStyle = '#2d334d';
    ctx.fillRect(0, 0, width, 24);
    for (const [i, color] of ['#f29c87', '#e9c58c', '#7fd7c5'].entries()) {
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.arc(14 + 12 * i, 12, 3.5, 0, 2 * Math.PI);
      ctx.fill();
    }

    const mainWidth = portrait ? width - inset * 2 : 322;
    const mainHeight = portrait ? 126 : 198;
    const gradient = ctx.createLinearGradient(0, 37, mainWidth, 37 + mainHeight);
    gradient.addColorStop(0, '#3b476b');
    gradient.addColorStop(0.5, '#62588d');
    gradient.addColorStop(1, '#9a667f');
    ctx.fillStyle = gradient;
    ctx.fillRect(inset, 37, mainWidth, mainHeight);
    ctx.strokeStyle = '#f2b6bd';
    ctx.lineWidth = 3;
    for (let row = 0; row < 4; row++) {
      ctx.beginPath();
      for (let i = 0; i <= 80; i++) {
        const t = i / 80;
        const amplitude = Math.sin(t * Math.PI) * (12 + row * 4);
        const y = 37 + mainHeight * 0.38 + row * 12 + Math.sin(t * 16 + row * 0.65) * amplitude;
        if (i === 0) ctx.moveTo(inset + t * mainWidth, y);
        else ctx.lineTo(inset + t * mainWidth, y);
      }
      ctx.stroke();
    }

    const x = portrait ? inset : 358;
    const firstRow = portrait ? 179 : 53;
    const random = seededRandom(portrait ? 23 : 31);
    for (let i = 0; i < 6; i++) {
      const y = firstRow + i * 36;
      ctx.fillStyle = i % 2 === 0 ? '#cc9dc8' : '#77d9d1';
      ctx.beginPath();
      ctx.arc(x + 7, y + 3, 5.5, 0, 2 * Math.PI);
      ctx.fill();
      ctx.fillStyle = '#8794b4';
      ctx.fillRect(x + 21, y, 42 + random() * 56, 5);
      ctx.fillStyle = '#454e69';
      ctx.fillRect(x + 21, y + 10, 55 + random() * 63, 4);
    }
    if (!portrait) {
      for (let i = 0; i < 36; i++) {
        const h = 6 + random() * 26;
        ctx.fillStyle = i % 3 === 0 ? '#e598ba' : '#78c9c5';
        ctx.fillRect(inset + 9 * i, 287 - h, 5, h);
      }
    }
  });
  return new THREE.MeshBasicMaterial({ map });
}

function softBox(set: Scenery, material: THREE.Material, position: Position, size: Position, radius: number, yaw = 0): void {
  set.mesh(new RoundedBoxGeometry(...size, 2, radius), material, position, [1, 1, 1], [0, yaw, 0]);
}

function rod(set: Scenery, material: THREE.Material, first: Position, last: Position, radius: number): void {
  const start = new THREE.Vector3(...first);
  const direction = new THREE.Vector3(...last).sub(start);
  const shaft = new THREE.CylinderGeometry(radius, radius, direction.length(), 10);
  const rotation = new THREE.Quaternion().setFromUnitVectors(new THREE.Vector3(0, 1, 0), direction.clone().normalize());
  shaft.applyQuaternion(rotation);
  set.mesh(shaft, material, start.addScaledVector(direction, 0.5).toArray());
}

export function buildStreamerOffice(set: Scenery): void {
  const walnut = new THREE.MeshLambertMaterial({ map: walnutTexture() });
  const shadowWood = paint(0x564047);
  const slate = paint(0x28263a);
  const panel = paint(0x37344c);
  const frame = paint(0x242635);
  const metal = paint(0x514d63);
  const upholstery = paint(0x47455e);
  const violet = light(0x9488e8);
  const teal = light(0x82d9ce);
  const warm = light(0xffc28b);
  const rug = paint(0x5a536d);
  const rugTrim = paint(0x746782);

  set.mesh(new THREE.PlaneGeometry(18, 7), backdrop(0x34283b, 0x211f33, 0x604973, [0.52, 0.36], [0.22, 0.31]), [0, 2.9, -3.89]);
  set.box(shadowWood, [0, -0.083, 1.9], [18, 0.164, 11.6]);
  for (let i = -19; i <= 19; i++) {
    set.box(slate, [i * 0.32, -0.0008, 1.86], [0.009, 0.001, 11.5]);
    for (let j = 0; j < 7; j++) {
      set.box(slate, [i * 0.32 + 0.16, -0.0008, -3.2 + j * 1.6 + Math.abs(i % 3) * 0.47], [0.31, 0.001, 0.011]);
    }
  }
  softBox(set, rug, [0, -0.00368, -0.04], [3.15, 0.008, 2.42], 0.003);
  softBox(set, rugTrim, [0, -0.00492, -0.04], [3.24, 0.01, 2.51], 0.004);
  set.box(slate, [0, 0.09, -3.82], [18, 0.17, 0.12]);

  // Wood slats and felt tiles frame the work area.
  set.box(slate, [-2.49, 1.76, -3.78], [1.92, 3.52, 0.14]);
  for (let i = 0; i < 23; i++) {
    set.box(i % 5 === 0 ? shadowWood : walnut, [-3.37 + i * 0.083, 1.77, -3.68], [0.046, 3.50, 0.09]);
  }
  for (let column = 0; column < 9; column++) {
    for (let row = 0; row < 4; row++) {
      const tileX = -1.31 + 0.31 * column;
      const tileY = 1.5 + 0.31 * row;
      const vertical = (column + row) % 2 === 0;
      set.box((column + row) % 3 === 0 ? panel : slate, [tileX, tileY, -3.805], [0.281, 0.281, 0.12]);
      for (let rib = -2; rib <= 2; rib++) {
        const position: Position = vertical ? [tileX + 0.05 * rib, tileY, -3.737] : [tileX, tileY + 0.05 * rib, -3.737];
        set.box(panel, position, vertical ? [0.016, 0.27, 0.023] : [0.27, 0.016, 0.023]);
      }
    }
  }
  set.box(violet, [0.0, 2.63, -3.73], [2.84, 0.019, 0.028]);
  set.box(teal, [-1.54, 1.98, -3.68], [0.013, 1.31, 0.02]);

  // Desktop with dual displays, keyboard, mouse and a compact audio interface.
  softBox(set, walnut, [-0.07, 0.732, -2.46], [2.38, 0.069, 0.82], 0.022);
  set.box(slate, [-0.07, 0.648, -2.66], [2.24, 0.096, 0.083]);
  for (const x of [-1.13, 1.0]) {
    set.box(slate, [x, 0.358, -2.53], [0.082, 0.71, 0.08]);
    set.box(metal, [x, 0.032, -2.51], [0.105, 0.054, 0.69]);
  }
  set.box(violet, [0, 0.703, -2.853], [2.18, 0.014, 0.012]);
  for (const [isPortrait, x, y, z, w, h, yaw] of [
    [false, -0.52, 1.254, -2.59, 0.86, 0.53, 0.14],
    [true, 0.57, 1.28, -2.56, 0.45, 0.71, -0.16],
  ] as const) {
    const thickness = 0.053;
    softBox(set, frame, [x, y, z], [w, h, thickness], 0.014, yaw);
    const front = thickness / 2 + 0.001;
    set.mesh(new THREE.PlaneGeometry(w - 0.047, h - 0.046), monitorMaterial(isPortrait),
      [x + Math.sin(yaw) * front, y + 0.003, z + Math.cos(yaw) * front], [1, 1, 1], [0, yaw, 0]);
    set.box(metal, [x, 0.944, z - 0.056], [0.083, 0.338, 0.074], yaw);
    softBox(set, frame, [x, 0.782, z + 0.038], [0.30, 0.025, 0.24], 0.01, yaw);
    set.box(teal, [x + 0.07, y - h / 2 + 0.013, z + front], [0.019, 0.006, 0.008], yaw);
  }

  softBox(set, frame, [-0.29, 0.784, -2.172], [0.49, 0.030, 0.16], 0.01);
  for (let row = 0; row < 4; row++) {
    for (let column = 0; column < 12; column++) {
      set.box((column + row) % 7 === 0 ? violet : metal,
        [-0.51 + 0.039 * column, 0.804, -2.111 - 0.033 * row], [0.032, 0.012, 0.025]);
    }
  }
  set.mesh(new THREE.SphereGeometry(1, 16, 12), metal, [0.145, 0.777, -2.15], [0.044, 0.041, 0.069]);
  softBox(set, frame, [0.86, 0.806, -2.34], [0.25, 0.074, 0.16], 0.01);
  for (const x of [0.81, 0.88, 0.95]) {
    rod(set, metal, [x, 0.81, -2.256], [x, 0.81, -2.23], 0.016);
    set.box(teal, [x, 0.837, -2.255], [0.013, 0.01, 0.004]);
  }

  // Articulated microphone and shock mount. It stays behind Nova's performance area.
  const micBase: Position = [1.04, 0.78, -2.18];
  const micElbow: Position = [1.14, 1.64, -2.22];
  const micMount: Position = [0.62, 1.51, -2.13];
  for (const dz of [-0.026, 0.026]) {
    const elbow: Position = [micElbow[0], micElbow[1], micElbow[2] + dz];
    rod(set, frame, [micBase[0], micBase[1], micBase[2] + dz], elbow, 0.017);
    rod(set, metal, elbow, [micMount[0], micMount[1], micMount[2] + dz], 0.017);
  }
  set.mesh(new THREE.SphereGeometry(0.047, 14, 10), frame, micElbow);
  rod(set, metal, micMount, [0.52, 1.42, -2.09], 0.017);
  rod(set, frame, [0.52, 1.46, -2.09], [0.50, 1.28, -2.07], 0.052);
  rod(set, metal, [0.50, 1.39, -2.069], [0.49, 1.29, -2.06], 0.055);
  set.mesh(new THREE.SphereGeometry(0.055, 14, 10), metal, [0.49, 1.29, -2.06]);
  set.box(teal, [0.50, 1.429, -2.037], [0.017, 0.012, 0.008]);

  // Rolling chair angled towards the desk when Nova is on her feet.
  softBox(set, upholstery, [-0.86, 0.47, -1.50], [0.55, 0.115, 0.49], 0.063, -0.26);
  softBox(set, slate, [-0.91, 0.795, -1.29], [0.47, 0.57, 0.11], 0.07, -0.26);
  softBox(set, upholstery, [-0.895, 0.79, -1.345], [0.393, 0.467, 0.105], 0.065, -0.26);
  rod(set, metal, [-0.86, 0.13, -1.50], [-0.86, 0.43, -1.50], 0.042);
  for (let i = 0; i < 5; i++) {
    const angle = i * 2 * Math.PI / 5;
    const x = -0.86 + Math.cos(angle) * 0.29;
    const z = -1.5 + Math.sin(angle) * 0.29;
    rod(set, frame, [-0.86, 0.12, -1.5], [x, 0.079, z], 0.029);
    set.mesh(new THREE.SphereGeometry(0.039, 10, 8), frame, [x, 0.043, z]);
  }
  for (const x of [-1.13, -0.59]) {
    rod(set, metal, [x, 0.49, -1.49], [x, 0.665, -1.49], 0.019);
    softBox(set, frame, [x, 0.684, -1.5], [0.072, 0.045, 0.31], 0.02, -0.26);
  }

  // PC case, fan trim and a warm fill lamp.
  softBox(set, slate, [1.57, 0.40, -2.47], [0.31, 0.73, 0.50], 0.02);
  softBox(set, frame, [1.57, 0.40, -2.217], [0.26, 0.66, 0.025], 0.008);
  for (const y of [0.22, 0.408, 0.596]) {
    set.mesh(new THREE.RingGeometry(0.067, 0.074, 32), violet, [1.57, y, -2.201]);
    set.mesh(new THREE.CircleGeometry(0.02, 16), metal, [1.57, y, -2.202]);
  }
  const lampX = -1.86;
  rod(set, metal, [lampX, 0.02, -2.29], [lampX, 1.48, -2.29], 0.021);
  set.mesh(new THREE.CylinderGeometry(0.22, 0.22, 0.043, 32), frame, [lampX, 0.025, -2.29]);
  set.mesh(new THREE.CylinderGeometry(0.17, 0.24, 0.29, 32), warm, [lampX, 1.59, -2.29]);

  // Personal items on floating shelves.
  for (const y of [1.07, 1.70, 2.30]) {
    set.box(walnut, [2.16, y, -3.55], [1.27, 0.052, 0.39]);
    set.box(warm, [2.16, y - 0.031, -3.56], [1.12, 0.009, 0.024]);
  }
  const books = [paint(0x92677e), paint(0x608c8b), paint(0xb68471), paint(0x777796)];
  for (let i = 0; i < 7; i++) {
    const h = 0.20 + (i * 7 % 5) * 0.028;
    set.box(books[i % books.length], [1.72 + i * 0.084, 1.097 + h / 2, -3.48], [0.067, h, 0.17]);
  }
  softBox(set, frame, [1.94, 1.84, -3.51], [0.34, 0.21, 0.12], 0.02);
  rod(set, metal, [1.94, 1.84, -3.46], [1.94, 1.84, -3.39], 0.076);
  rod(set, slate, [1.94, 1.84, -3.399], [1.94, 1.84, -3.383], 0.046);
  set.box(violet, [2.068, 1.899, -3.442], [0.04, 0.018, 0.005]);

  const foliage = [paint(0x486f68), paint(0x67918a), paint(0x759b82)];
  for (const [x, y, z, scale] of [[2.53, 2.326, -3.52, 0.68], [-1.9, 0, -3.11, 1.32]]) {
    set.mesh(new THREE.CylinderGeometry(0.126, 0.087, 0.195, 24), books[2], [x, y + 0.0975 * scale, z], [scale, scale, scale]);
    for (let i = 0; i < 7; i++) {
      const angle = i * 2.4;
      const lx = x + Math.cos(angle) * 0.13 * scale;
      const lz = z + Math.sin(angle) * 0.13 * scale;
      const ly = y + (0.36 + i * 0.018) * scale;
      rod(set, foliage[0], [x, y + 0.17 * scale, z], [lx, ly, lz], 0.008 * scale);
      set.mesh(new THREE.SphereGeometry(1, 12, 8), foliage[i % foliage.length], [lx, ly, lz],
        [0.075 * scale, 0.15 * scale, 0.032 * scale], [0.3, angle, angle * 0.27]);
    }
  }
}
