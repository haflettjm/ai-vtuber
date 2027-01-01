import { afterEach, describe, expect, it, vi } from 'vitest';
import { onTrouble, trouble, worst } from '@/nova/trouble';
import { postNova } from '@/nova/mode';
import { isDev } from '@/lib/utils';
import { panelSections } from '@/components/dev-drawer/schema';

afterEach(() => { vi.unstubAllGlobals(); for (const t of ['webgl', 'offline', 'avatar'] as const) trouble(t, false); });

describe('what is wrong with the stage', () => {
  it('names the cause before its result, and forgets what is fixed', () => {
    const heard = vi.fn(), off = onTrouble(heard);
    trouble('avatar', true); trouble('offline', true); trouble('offline', true);
    expect(worst()).toBe('offline');
    expect(heard).toHaveBeenCalledTimes(2);
    trouble('offline', false);
    expect(worst()).toBe('avatar');
    trouble('avatar', false);
    expect(worst()).toBeNull();
    off();
  });
  it('says in plain words that Nova is not there', async () => {
    vi.stubGlobal('fetch', () => Promise.reject(new TypeError('Failed to fetch')));
    await expect(postNova('/say', { text: 'hi' })).rejects.toThrow('Could not reach Nova. Check that she is running.');
  });
  it('keeps the developer tools of the full app behind ?dev=1', () => {
    const at = (search: string) => vi.stubGlobal('window', { location: { hostname: '127.0.0.1', pathname: '/theater/', search } });
    vi.stubEnv('DEV', false);
    at(''); expect(isDev()).toBe(false);
    expect(panelSections(false).map((s) => s.id)).toEqual(['bodyMorph', 'wardrobe']); // Her owner keeps these.
    at('?dev=1'); expect(isDev()).toBe(true);
    vi.unstubAllEnvs();
  });
});
