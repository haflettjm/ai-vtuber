export interface MoveSpec {
  name?: string; duration: number; loop: boolean;
  tracks: Record<string, { t: number; r: number[] }[]>;
  hips: { t: number; p: number[] }[];
  expressions?: Record<string, { t: number; w: number }[]>;
}
export interface PoseSpec {
  name?: string; duration: number; loop?: boolean;
  poses: ({ t: number } & Record<string, number | string | number[]>)[];
  expressions?: Record<string, { t: number; w: number }[]>;
}
export function makeMove(spec: MoveSpec | PoseSpec, vrm?: unknown): ArrayBuffer;
export function makeClip(spec: MoveSpec | PoseSpec, vrm?: unknown): { file: ArrayBuffer; seconds: number; looks?: unknown[] };
export function buildMove(job: { id: number; spec?: MoveSpec | PoseSpec; trial?: boolean }, vrm?: unknown): Promise<void>;
