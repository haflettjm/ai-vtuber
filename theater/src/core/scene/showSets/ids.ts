export const SHOW_SCENE_IDS = ['streameroffice', 'afterhours', 'neonarcade', 'moongarden'] as const;
export type ShowSceneId = typeof SHOW_SCENE_IDS[number];

export function isShowSceneId(id: unknown): id is ShowSceneId {
  return SHOW_SCENE_IDS.some(scene => scene === id);
}
