import React, { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { getLook, onLook, onLookError, saveLook, type LookControl } from '@/nova/look';
import { useDevDrawer } from '../context';
import { SectionCard } from '../components/SectionCard';
import { SectionHeader } from '../components/SectionHeader';

const TABS = [['closet', 'Closet'], ['body', 'Body'], ['colors', 'Colors'], ['vrchat', 'VRChat']] as const;
const button = (on: boolean) => `px-2 py-1 rounded-lg border text-[11px] transition-all active:scale-95 ${on
  ? 'bg-brand-500/25 text-brand-200 border-brand-400/30' : 'bg-white/5 text-white/60 border-white/10 hover:text-white/90'}`;

function expandPresetValues(
  closet: LookControl[],
  presetValues: Record<string, unknown>,
): Record<string, unknown> {
  const next: Record<string, unknown> = {};
  for (const c of closet) {
    if (c.type === 'toggle') next[c.key] = false;
    else if (c.type === 'select') {
      const opts = c.options ?? [];
      next[c.key] = opts.some(o => o.id === 'none') ? 'none' : (opts[0]?.id ?? '');
    }
  }
  return { ...next, ...presetValues };
}

/** Her outfit, body and colors: the same controls, saved in the same place, as the Avatar studio. */
export const NovaWardrobeSection: React.FC = () => {
  const { showToast } = useDevDrawer();
  const { id, manifest, values } = useSyncExternalStore(onLook, getLook, getLook);
  const [tab, setTab] = useState<string>('closet');
  const lastBottomStyleRef = useRef<Record<string, string>>({});
  useEffect(() => onLookError(m => showToast(`Her look was not saved: ${m}`)), [showToast]);
  const closet = manifest?.categories?.closet ?? [];
  const items = manifest?.categories?.[tab] ?? [];

  if (typeof values.bottom_undies === 'string' && values.bottom_undies !== 'none') {
    lastBottomStyleRef.current[id] = values.bottom_undies;
  }

  const underwear = closet.find(c => c.key === 'bottom_undies' && c.type === 'select');
  const shorts = closet.find(c => c.key === 'shorts' && c.type === 'toggle');
  const underwearOpts = (underwear?.options ?? []).filter(o => o.id !== 'none');
  const hasCombinedBottoms = tab === 'closet' && Boolean(
    shorts && underwear && underwearOpts.length && (underwear.options ?? []).some(o => o.id === 'none'),
  );
  const setCombinedBottom = (mode: 'shorts' | 'underwear' | 'none') => {
    const remembered = lastBottomStyleRef.current[id];
    const currentStyle = typeof values.bottom_undies === 'string' && underwearOpts.some(o => o.id === values.bottom_undies)
      ? values.bottom_undies
      : (remembered && underwearOpts.some(o => o.id === remembered) ? remembered : underwearOpts[0]?.id ?? 'none');
    if (mode === 'shorts') saveLook({ shorts: true, bottom_undies: currentStyle });
    else if (mode === 'underwear') saveLook({ shorts: false, bottom_undies: currentStyle });
    else saveLook({ shorts: false, bottom_undies: 'none' });
  };
  const selectedBottomMode = values.shorts === true
    ? 'shorts'
    : (values.bottom_undies && values.bottom_undies !== 'none' ? 'underwear' : 'none');

  const control = (c: LookControl) => {
    if (c.type === 'toggle') {
      const on = Boolean(values[c.key]);
      return <button key={c.key} aria-pressed={on} className={button(on)} onClick={() => saveLook({ [c.key]: !on })}>{c.label}</button>;
    }
    if (c.type === 'slider') {
      const value = Number(values[c.key] ?? 0);
      return (
        <label key={c.key} className="w-full flex flex-col gap-1 text-[11px] text-white/70">
          <span className="flex justify-between"><span>{c.label}</span><span className="font-mono">{Math.round(value * 100)}%</span></span>
          <input type="range" min={c.min ?? 0} max={c.max ?? 1} step={c.step ?? 0.05} value={value} className="accent-brand-400"
            onChange={e => saveLook({ [c.key]: Number(e.target.value) })} />
        </label>
      );
    }
    return (
      <div key={c.key} className="w-full flex flex-col gap-1 text-[11px] text-white/70">
        <span>{c.label}</span>
        <div className="flex flex-wrap gap-1">
          {(c.options ?? []).map(o => (
            <button key={o.id} aria-pressed={values[c.key] === o.id} className={button(values[c.key] === o.id)}
              onClick={() => {
                if (hasCombinedBottoms && c.key === 'bottom_undies') {
                  if (o.id === 'none') saveLook({ bottom_undies: 'none' });
                  else saveLook({ bottom_undies: o.id, shorts: values.shorts === true });
                } else {
                  saveLook({ [c.key]: o.id });
                }
              }}>{o.label}</button>
          ))}
        </div>
      </div>
    );
  };

  const visibleItems = hasCombinedBottoms ? items.filter(c => c.key !== 'shorts') : items;

  return (
    <SectionCard id="wardrobe">
      <SectionHeader id="wardrobe" title="Outfit and body" modified={false} onReset={() => {}} showReset={false} uppercase={false} />
      <div className="flex flex-wrap gap-1">
        {(manifest?.presets ?? []).map(p => (
          <button key={p.label} className={button(false)} onClick={() => saveLook(expandPresetValues(closet, p.values))}>{p.label}</button>
        ))}
      </div>
      <div className="flex gap-1">
        {TABS.filter(([id]) => manifest?.categories?.[id]?.length).map(([id, label]) => (
          <button key={id} aria-pressed={tab === id} className={button(tab === id)} onClick={() => setTab(id)}>{label}</button>
        ))}
      </div>
      <div className="flex flex-wrap gap-2">
        {hasCombinedBottoms && (
          <div className="w-full flex flex-col gap-1 text-[11px] text-white/70">
            <span>Bottoms</span>
            <div className="flex flex-wrap gap-1">
              {([['shorts', 'Shorts'], ['underwear', 'Underwear'], ['none', 'None']] as const).map(([mode, label]) => (
                <button key={mode} aria-pressed={selectedBottomMode === mode} className={button(selectedBottomMode === mode)} onClick={() => setCombinedBottom(mode)}>{label}</button>
              ))}
            </div>
          </div>
        )}
        {visibleItems.length ? [...visibleItems].sort((a, b) => Number(a.type === 'toggle') - Number(b.type === 'toggle')).map(control)
          : <span className="text-[11px] text-white/50">This avatar has no outfit controls.</span>}
      </div>
    </SectionCard>
  );
};
