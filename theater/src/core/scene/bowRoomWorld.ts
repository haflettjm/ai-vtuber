import * as THREE from 'three';
import { RoundedBoxGeometry } from 'three/examples/jsm/geometries/RoundedBoxGeometry.js';
import { APP_CONFIG, type BowRoomLighting } from '@/config';

function arch(width: number, height: number): THREE.Shape {
  const radius = width / 2;
  const spring = height - radius;
  return new THREE.Shape()
    .moveTo(-radius, 0)
    .lineTo(radius, 0)
    .lineTo(radius, spring)
    .absarc(0, spring, radius, 0, Math.PI, false)
    .closePath();
}

function ribbonLoop(): THREE.Shape {
  return new THREE.Shape()
    .moveTo(0.03, 0.04)
    .bezierCurveTo(0.32, 0.23, 0.58, 0.53, 0.91, 0.49)
    .bezierCurveTo(1.13, 0.46, 1.12, 0.20, 1.06, 0.00)
    .bezierCurveTo(1.00, -0.21, 1.01, -0.43, 0.79, -0.44)
    .bezierCurveTo(0.55, -0.45, 0.29, -0.23, 0.03, -0.06)
    .closePath();
}

function heart(): THREE.Shape {
  return new THREE.Shape()
    .moveTo(0, -0.21)
    .bezierCurveTo(-0.14, -0.09, -0.32, 0.02, -0.25, 0.17)
    .bezierCurveTo(-0.20, 0.27, -0.07, 0.25, 0, 0.14)
    .bezierCurveTo(0.07, 0.25, 0.20, 0.27, 0.25, 0.17)
    .bezierCurveTo(0.32, 0.02, 0.14, -0.09, 0, -0.21)
    .closePath();
}

function kittyFace(): THREE.Shape {
  return new THREE.Shape()
    .moveTo(0, -0.29)
    .bezierCurveTo(-0.31, -0.29, -0.47, -0.18, -0.47, 0.03)
    .bezierCurveTo(-0.47, 0.13, -0.42, 0.19, -0.43, 0.26)
    .bezierCurveTo(-0.45, 0.42, -0.41, 0.45, -0.34, 0.41)
    .bezierCurveTo(-0.29, 0.38, -0.23, 0.33, -0.18, 0.31)
    .bezierCurveTo(-0.08, 0.34, 0.08, 0.34, 0.18, 0.31)
    .bezierCurveTo(0.23, 0.33, 0.29, 0.38, 0.34, 0.41)
    .bezierCurveTo(0.41, 0.45, 0.45, 0.42, 0.43, 0.26)
    .bezierCurveTo(0.42, 0.19, 0.47, 0.13, 0.47, 0.03)
    .bezierCurveTo(0.47, -0.18, 0.31, -0.29, 0, -0.29)
    .closePath();
}

/** Static studio set, built only when selected. The stage origin stays clear for the avatar. */
export class BowRoomWorld {
  public readonly group = new THREE.Group();
  private readonly dayBackground = new THREE.Color(0xeebbcf);
  private readonly nightBackground = new THREE.Color(0x24152d);
  private readonly background = this.dayBackground.clone();
  private readonly practicalLight = new THREE.PointLight(0xffc5e9, 0, 4.5);
  private readonly practicalSurface = new THREE.MeshStandardMaterial({
    color: 0xe7bcd0, emissive: 0xffaee1, emissiveIntensity: 0,
  });
  private readonly geometries = new Set<THREE.BufferGeometry>();
  private readonly materials = new Set<THREE.Material>();

  public setActive(active: boolean, scene: THREE.Scene): void {
    if (active) {
      if (this.group.children.length === 0) this.build();
      if (this.group.parent !== scene) scene.add(this.group);
      scene.background = this.background;
    }
    this.group.visible = active;
  }

  public applyLighting({ night, practical }: BowRoomLighting, master: number): void {
    this.background.copy(this.dayBackground).lerp(this.nightBackground, night);
    const level = practical * master;
    this.practicalLight.intensity = level * THREE.MathUtils.lerp(1.35, 3.8, night);
    this.practicalSurface.emissiveIntensity = level * THREE.MathUtils.lerp(0.32, 0.85, night);
  }

  private build(): void {
    this.group.name = 'Bow Room';
    const { x, z } = APP_CONFIG.model.spawn;
    this.group.position.set(x, 0, z);
    const surface = (color: number, roughness = 0.67) => new THREE.MeshStandardMaterial({ color, roughness });
    const shell = surface(0xe3a2bf);
    const paleBlush = surface(0xf8d3df);
    const cream = surface(0xffeae7);
    const rose = surface(0xcb719c);
    const floor = surface(0xd68aaa);
    const carpet = surface(0xf0bcce, 0.88);
    const ribbon = new THREE.MeshPhysicalMaterial({
      color: 0xd51948,
      roughness: 0.36,
      clearcoat: 0.28,
      clearcoatRoughness: 0.43,
    });
    const seam = surface(0xa70936, 0.42);
    const practical = this.practicalSurface;

    const mount = (
      geometry: THREE.BufferGeometry,
      material: THREE.Material,
      x: number,
      y: number,
      z: number,
      parent: THREE.Group = this.group,
    ) => {
      this.geometries.add(geometry);
      this.materials.add(material);
      const mesh = new THREE.Mesh(geometry, material);
      mesh.position.set(x, y, z);
      parent.add(mesh);
      return mesh;
    };
    const bevel = (shape: THREE.Shape, depth: number, size: number) => new THREE.ExtrudeGeometry(shape, {
      depth, bevelEnabled: true, bevelSize: size, bevelThickness: size, bevelSegments: 4, curveSegments: 18,
    });

    // The platform surface sits just under the existing character-shadow plane.
    mount(new THREE.BoxGeometry(16, 0.08, 16), floor, 0, -0.14, 0);
    const platform = mount(new THREE.CylinderGeometry(2.65, 2.68, 0.086, 72), carpet, 0, -0.054, -0.35);
    platform.scale.z = 0.86;
    const inlay = mount(new THREE.RingGeometry(2.24, 2.26, 72), cream, 0, -0.009, -0.35);
    inlay.rotation.x = -Math.PI / 2;
    inlay.scale.y = 0.86;

    // A back wall, inset arched panels, and angled side wings form a real set.
    mount(new THREE.BoxGeometry(8.4, 4.8, 0.18), shell, 0, 2.32, -2.86);
    const wings = new THREE.BoxGeometry(2.5, 4.8, 0.16);
    const bars = new RoundedBoxGeometry(0.10, 3.58, 0.09, 2, 0.04);
    const frame = mount(bevel(arch(3.86, 3.35), 0.10, 0.10), rose, 0, -0.02, -2.72);
    frame.receiveShadow = true;
    const rim = mount(bevel(arch(3.63, 3.22), 0.08, 0.055), cream, 0, -0.034, -2.60);
    rim.receiveShadow = true;
    const panel = mount(bevel(arch(3.46, 3.115), 0.06, 0.035), paleBlush, 0, -0.047, -2.49);
    panel.receiveShadow = true;

    for (const side of [-1, 1]) {
      const wing = mount(wings, paleBlush, side * 3.14, 2.32, -2.08);
      wing.rotation.y = -side * 0.48;
      for (let rib = 0; rib < 4; rib += 1) {
        mount(bars, rib === 1 ? practical : cream, side * (2.25 + rib * 0.205), 1.77, -2.53 + rib * 0.108);
      }
    }

    // A sculpted cherry-red bow built from two curved ribbon loops and a raised knot.
    const bow = new THREE.Group();
    bow.name = 'Cherry ribbon bow';
    bow.position.set(-0.84, 1.64, -2.36);
    bow.rotation.set(0.01, 0.075, -0.12);
    bow.scale.setScalar(0.88);
    this.group.add(bow);
    const lobe = bevel(ribbonLoop(), 0.165, 0.085);
    const sphere = new THREE.SphereGeometry(1, 24, 16);
    for (const side of [-1, 1]) {
      const loop = mount(lobe, ribbon, side * 0.035, 0, 0, bow);
      loop.scale.x = side;
      loop.castShadow = true;
      const tuck = mount(sphere, seam, side * 0.27, -0.02, 0.247, bow);
      tuck.scale.set(0.16, 0.035, 0.014);
      tuck.rotation.z = side * 0.33;
    }
    const knot = mount(new RoundedBoxGeometry(0.39, 0.39, 0.31, 3, 0.13), ribbon, 0, -0.014, 0.168, bow);
    knot.rotation.z = 0.12;
    knot.castShadow = true;

    // The wall relief and figurine share the same modeled face and ribbon geometry.
    const kittyWhite = surface(0xfffbf9, 0.44);
    const kittyInk = surface(0x241720);
    const noseYellow = surface(0xffc044, 0.48);
    const overalls = surface(0x598dd1);
    const faceGeometry = bevel(kittyFace(), 0.09, 0.035);
    const addFace = (head: THREE.Group) => {
      mount(faceGeometry, kittyWhite, 0, 0, 0, head).castShadow = true;
      mount(sphere, noseYellow, 0, -0.126, 0.128, head).scale.set(0.047, 0.028, 0.021);
      for (const side of [-1, 1]) {
        mount(sphere, kittyInk, side * 0.162, -0.063, 0.127, head).scale.set(0.028, 0.044, 0.014);
        for (let ray = -1; ray <= 1; ray += 1) {
          const whisker = mount(sphere, kittyInk, side * 0.443, -0.063 + ray * 0.057, 0.127, head);
          whisker.scale.set(0.086, 0.0085, 0.01);
          whisker.rotation.z = side * ray * 0.26;
        }
      }

      const earBow = new THREE.Group();
      earBow.position.set(0.322, 0.242, 0.132);
      earBow.rotation.z = -0.25;
      earBow.scale.setScalar(0.14);
      head.add(earBow);
      for (const side of [-1, 1]) {
        const loop = mount(lobe, ribbon, side * 0.035, 0, 0, earBow);
        loop.scale.x = side;
      }
      mount(sphere, ribbon, 0, 0, 0.30, earBow).scale.set(0.23, 0.24, 0.18);
    };

    const relief = new THREE.Group();
    relief.name = 'Hello Kitty wall relief';
    relief.position.set(1.15, 1.56, -2.36);
    relief.scale.setScalar(0.93);
    this.group.add(relief);
    addFace(relief);

    const smallHeart = mount(bevel(heart(), 0.09, 0.047), cream, 0.99, 2.29, -2.39);
    smallHeart.scale.setScalar(0.47);
    smallHeart.rotation.z = 0.21;
    const pearl = mount(sphere, practical, 1.52, 1.17, -2.34);
    pearl.scale.setScalar(0.05);
    this.practicalLight.name = 'Bow Room set light';
    this.practicalLight.position.set(1.74, 1.38, -1.28);
    this.group.add(this.practicalLight);
    const pedestal = mount(new THREE.CylinderGeometry(0.29, 0.33, 0.57, 32), cream, 2.03, 0.19, -1.72);
    pedestal.castShadow = true;

    const figurine = new THREE.Group();
    figurine.name = 'Hello Kitty figurine';
    figurine.position.set(2.03, 0.475, -1.72);
    figurine.rotation.y = -0.23;
    figurine.scale.setScalar(0.63);
    this.group.add(figurine);
    mount(sphere, overalls, 0, 0.247, -0.018, figurine).scale.set(0.268, 0.246, 0.181);
    for (const side of [-1, 1]) {
      const arm = mount(sphere, ribbon, side * 0.239, 0.322, -0.024, figurine);
      arm.scale.set(0.091, 0.134, 0.101);
      arm.rotation.z = side * 0.26;
      mount(sphere, kittyWhite, side * 0.28, 0.225, 0.012, figurine).scale.set(0.085, 0.091, 0.101);
      mount(sphere, kittyWhite, side * 0.157, 0.075, 0.163, figurine).scale.set(0.145, 0.075, 0.127);
      mount(sphere, noseYellow, side * 0.114, 0.355, 0.133, figurine).scale.set(0.020, 0.020, 0.013);
    }

    const figurineHead = new THREE.Group();
    figurineHead.position.set(0, 0.635, -0.14);
    figurineHead.scale.z = 2.05;
    figurine.add(figurineHead);
    addFace(figurineHead);

    this.group.traverse(object => {
      object.updateMatrix();
      object.matrixAutoUpdate = false;
    });
  }

  public dispose(): void {
    this.group.removeFromParent();
    this.group.clear();
    for (const geometry of this.geometries) geometry.dispose();
    for (const material of this.materials) material.dispose();
    this.geometries.clear();
    this.materials.clear();
  }
}
