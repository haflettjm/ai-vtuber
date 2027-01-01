/**
 * Models that run in this browser. In Nova's stage nothing is downloaded until the owner has seen the size
 * and the source and pressed the button, and it comes only from the official places.
 */
export const HUGGING_FACE = 'https://huggingface.co';
export const MLC_LIBRARIES = 'https://raw.githubusercontent.com/mlc-ai/binary-mlc-llm-libs/main';
const KEY = 'nova.models';
const CACHES = ['webllm/model', 'webllm/config', 'webllm/wasm'];

export function allowedModels(): string[] {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(KEY) ?? '[]');
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
  } catch {
    return [];
  }
}
export function allowModel(id: string): void {
  localStorage.setItem(KEY, JSON.stringify([...new Set([...allowedModels(), id])]));
}

/** "owner/name" on Hugging Face, or null for any other place. */
export function repoOf(url: string): string | null {
  try {
    const u = new URL(url);
    const [owner, name] = u.pathname.split('/').filter(Boolean);
    return u.origin === HUGGING_FACE && owner && name ? `${owner}/${name}` : null;
  } catch {
    return null;
  }
}

/** Bytes that a model takes, asked from Hugging Face. */
export async function modelBytes(repo: string): Promise<number> {
  const r = await fetch(`${HUGGING_FACE}/api/models/${repo}/tree/main?recursive=true`, { credentials: 'omit', referrerPolicy: 'no-referrer' });
  if (!r.ok) throw new Error(`Hugging Face answered ${r.status}`);
  const files = (await r.json()) as { type?: string; size?: number }[];
  const bytes = files.reduce((n, f) => n + (f.type === 'file' ? f.size ?? 0 : 0), 0);
  if (!bytes) throw new Error('Hugging Face lists no files for this model');
  return bytes;
}

export const sizeText = (bytes: number) => (bytes >= 1e9 ? `${(bytes / 1e9).toFixed(2)} GB` : `${Math.round(bytes / 1e6)} MB`);

/** Deletes every downloaded model and asks again before the next download. */
export async function deleteModels(): Promise<void> {
  localStorage.removeItem(KEY);
  await Promise.all(CACHES.map((name) => caches.delete(name)));
}
