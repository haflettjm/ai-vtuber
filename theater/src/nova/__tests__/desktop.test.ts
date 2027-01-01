import { afterEach, describe, expect, it, vi } from 'vitest';
import { askNova, isNova, isNovaDesktop } from '../mode';

afterEach(() => vi.unstubAllGlobals());

const at = (pathname: string, search: string, app = false) =>
  vi.stubGlobal('window', { location: { pathname, search }, ...(app ? { __TAURI_INTERNALS__: {} } : {}) });

describe('Nova on the desktop', () => {
  it('is on only inside the app', () => {
    at('/embed/', '?nova=1', true);
    expect(isNovaDesktop()).toBe(true);
    at('/embed/', '?nova=1');
    expect([isNova(), isNovaDesktop()]).toEqual([true, false]);
    at('/embed/', '', true);
    expect(isNovaDesktop()).toBe(false);
  });

  it('sends chat with the header Nova asks for, and says when she refuses', async () => {
    const fetch = vi.fn(async () => new Response('{}', { status: 200 }));
    vi.stubGlobal('fetch', fetch);
    await askNova('hello');
    const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe('/say');
    expect(init.headers).toMatchObject({ 'x-vtuber': '1' });
    expect(JSON.parse(init.body as string).text).toBe('hello');
    fetch.mockResolvedValueOnce(new Response('{}', { status: 403 }));
    await expect(askNova('hello')).rejects.toThrow('403');
  });
});
