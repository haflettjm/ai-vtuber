import * as THREE from 'three';
import { mergeGeometries } from 'three/addons/utils/BufferGeometryUtils.js';

type XYZ = [number, number, number];

export const paint = (color: number) => new THREE.MeshLambertMaterial({ color });
export const light = (color: number) => new THREE.MeshBasicMaterial({ color });
export const seededRandom = (seed: number) => () => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed / 0x100000000;
};

export class Scenery {
  private readonly batches = new Map<THREE.Material, THREE.BufferGeometry[]>();
  private readonly boxGeometry = new THREE.BoxGeometry();
  private readonly transform = new THREE.Object3D();

  private batch(geometry: THREE.BufferGeometry, material: THREE.Material, position: XYZ, scale: XYZ, rotation: XYZ): void {
    this.transform.position.set(...position);
    this.transform.scale.set(...scale);
    this.transform.rotation.set(...rotation);
    this.transform.updateMatrix();
    geometry.applyMatrix4(this.transform.matrix);
    const batch = this.batches.get(material);
    if (batch) batch.push(geometry);
    else this.batches.set(material, [geometry]);
  }

  box(material: THREE.Material, position: XYZ, dimensions: XYZ, yaw = 0): void {
    this.batch(this.boxGeometry.toNonIndexed(), material, position, dimensions, [0, yaw, 0]);
  }

  mesh(geometry: THREE.BufferGeometry, material: THREE.Material, position: XYZ, scale: XYZ = [1, 1, 1], rotation: XYZ = [0, 0, 0]): void {
    if (geometry.index) {
      const indexed = geometry;
      geometry = indexed.toNonIndexed();
      indexed.dispose();
    }
    this.batch(geometry, material, position, scale, rotation);
  }

  finish(scene: THREE.Group): void {
    for (const [material, batch] of this.batches) {
      const geometry = batch.length === 1 ? batch[0] : mergeGeometries(batch)!;
      scene.add(new THREE.Mesh(geometry, material));
      if (batch.length > 1) batch.forEach(part => part.dispose());
    }
    this.batches.clear();
    this.boxGeometry.dispose();
  }
}

export function backdrop(bottom: number, top: number, glow: number, center: [number, number], spread: [number, number]): THREE.ShaderMaterial {
  return new THREE.ShaderMaterial({
    uniforms: {
      bottom: { value: new THREE.Color(bottom) },
      top: { value: new THREE.Color(top) },
      glow: { value: new THREE.Color(glow) },
      center: { value: new THREE.Vector2(...center) },
      spread: { value: new THREE.Vector2(...spread) },
    },
    vertexShader: `
      varying vec2 vUv;
      void main() {
        vUv = uv;
        gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
      }
    `,
    fragmentShader: `
      varying vec2 vUv;
      uniform vec3 bottom, top, glow;
      uniform vec2 center, spread;
      void main() {
        vec2 p = (vUv - center) / spread;
        vec3 color = mix(bottom, top, smoothstep(0.0, 1.0, vUv.y));
        color = mix(color, glow, exp(-dot(p, p)) * 0.82);
        float grain = fract(sin(dot(gl_FragCoord.xy, vec2(12.9898, 78.233))) * 43758.5453) - 0.5;
        gl_FragColor = vec4(color + grain * 0.004, 1.0);
        #include <tonemapping_fragment>
        #include <colorspace_fragment>
      }
    `,
  });
}

export function sign(title: string, subtitle: string, color: string): THREE.MeshBasicMaterial {
  const canvas = document.createElement('canvas');
  canvas.width = 768;
  canvas.height = 200;
  const context = canvas.getContext('2d')!;
  context.textAlign = 'center';
  context.textBaseline = 'middle';
  context.fillStyle = color;
  context.shadowColor = color;
  context.shadowBlur = 14;
  context.font = '700 22px system-ui';
  context.letterSpacing = '8px';
  context.fillText(subtitle, 384, 35);
  context.shadowBlur = 8;
  context.font = '700 82px system-ui';
  context.letterSpacing = '1px';
  context.fillText(title, 384, 116, 714);

  const texture = new THREE.CanvasTexture(canvas);
  texture.colorSpace = THREE.SRGBColorSpace;
  return new THREE.MeshBasicMaterial({ map: texture, transparent: true, depthWrite: false });
}
