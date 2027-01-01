/** Says on the stage what is wrong and what to do, instead of an empty page. */
import React, { useEffect, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import { Button } from '@/components/ui/button';
import { vrmEngine } from '@/core/vrmEngine';
import { isEmbed } from '@/lib/platform';
import { isNova, isNovaDesktop } from './mode';
import { onTrouble, worst } from './trouble';

const SOON = 1500, LONG = 30_000, OFFLINE_WAIT = 4000;
/** Her call camera and a stream recorder film this page, so a notice would be in the picture. */
const filmed = () => window.location.hash.includes('camera=') || 'obsstudio' in window;

export const StageNotice: React.FC = () => {
  const { t } = useTranslation();
  const wrong = useSyncExternalStore(onTrouble, worst, () => null);
  const [ready, setReady] = useState(() => vrmEngine.isReady());
  const [waited, setWaited] = useState<'' | 'soon' | 'long'>('');
  const [lost, setLost] = useState(false);
  const [closed, setClosed] = useState('');

  useEffect(() => vrmEngine.onReadyChange(setReady), []);
  useEffect(() => {
    if (ready) return setWaited('');
    const timers = [setTimeout(() => setWaited('soon'), SOON), setTimeout(() => setWaited('long'), LONG)];
    return () => timers.forEach(clearTimeout);
  }, [ready]);
  // A connection that comes back by itself within a moment is not worth a word.
  useEffect(() => {
    if (wrong !== 'offline') return setLost(false);
    const timer = setTimeout(() => setLost(true), OFFLINE_WAIT);
    return () => clearTimeout(timer);
  }, [wrong]);

  // The full app has its own loading screen, so there only a long wait needs words.
  const kind = wrong === 'offline' ? (lost ? 'offline' : '')
    : wrong ?? (ready ? '' : waited === 'long' ? 'slow' : waited === 'soon' && isEmbed() ? 'loading' : '');
  useEffect(() => { if (!kind) setClosed(''); }, [kind]);
  useEffect(() => {
    if (!kind) return;
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape' && !e.defaultPrevented) setClosed(kind); };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [kind]);

  if (!kind || closed === kind || !isNova() || filmed()) return null;
  if (kind === 'loading') {
    return (
      <p role="status" data-nova-ui="" className="max-[239px]:hidden fixed bottom-6 left-1/2 z-[70] -translate-x-1/2 rounded-full border border-white/15 bg-slate-950/95 px-4 py-2 text-sm text-white">
        {t('stageNotice.loading')}
      </p>
    );
  }
  // A frame narrower than 240 px is the Studio's phone preview: no room, and the Studio says it itself.
  return (
    <div
      role="alert"
      data-nova-ui=""
      className={`max-[239px]:hidden fixed left-1/2 z-[70] w-[calc(100%-1.5rem)] max-w-sm -translate-x-1/2 rounded-2xl border border-white/15 bg-slate-950/95 p-4 text-white shadow-2xl ${ready && wrong !== 'webgl' ? 'top-16 sm:top-3' : 'top-1/2 -translate-y-1/2'}`}
    >
      <p className="text-sm font-semibold">{t(`stageNotice.${kind}`)}</p>
      <p className="mt-1 text-xs text-white/70">{t(`stageNotice.${kind}Do`)}</p>
      <div className="mt-3 flex flex-wrap justify-end gap-2">
        {/* The desktop app opens no other windows. */}
        {kind === 'avatar' && !isNovaDesktop() && <Button asChild size="sm" variant="secondary"><a href="/avatar" target="_blank" rel="noopener">{t('stageNotice.studio')}</a></Button>}
        <Button size="sm" variant="secondary" onClick={() => setClosed(kind)}>{t('stageNotice.close')}</Button>
        {/* Without Nova a reload would only replace this page with the browser's error page. */}
        {kind !== 'offline' && <Button size="sm" variant="secondary" onClick={() => window.location.reload()}>{t('stageNotice.again')}</Button>}
      </div>
    </div>
  );
};
