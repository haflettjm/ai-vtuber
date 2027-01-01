import React, { useEffect, useState, useSyncExternalStore } from 'react';
import { getLook, onLook, onLookError, saveLook, type LookControl } from '@/nova/look';
import { useDevDrawer } from '../context';
import { SectionCard } from '../components/SectionCard';
import { SectionHeader } from '../components/SectionHeader';

const TABS = [['closet', 'Closet'], ['body', 'Body'], ['colors', 'Colors'], ['vrchat', 'VRChat']] as const;
const button = (on: boolean) => `px-2 py-1 rounded-lg border text-[11px] transition-all active:scale-95 ${on
  ? 'bg-brand-500/25 text-brand-200 border-brand-400/30' : 'bg-white/5 text-white/60 border-white/10 hover:text-white/90'}`;

/** Her outfit, body and colors: the same controls, saved in the same place, as the Avatar studio. */
export const NovaWardrobeSection: React.FC = () => {
  const { showToast } = useDevDrawer();
  const { manifest, values } = useSyncExternalStore(onLook, getLook, getLook);
  const [tab, setTab] = useState<string>('closet');
  useEffect(() => onLookError(m => showToast(`Her look was not saved: ${m}`)), [showToast]);
  const items = manifest?.categories?.[tab] ?? [];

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
            <button key={o.id} aria-pressed={values[c.key] === o.id} className={button(values[c.key] === o.id)} onClick={() => saveLook({ [c.key]: o.id })}>{o.label}</button>
          ))}
        </div>
      </div>
    );
  };

  return (
    <SectionCard id="wardrobe">
      <SectionHeader id="wardrobe" title="Outfit and body" modified={false} onReset={() => {}} showReset={false} uppercase={false} />
      <div className="flex flex-wrap gap-1">
        {(manifest?.presets ?? []).map(p => <button key={p.label} className={button(false)} onClick={() => saveLook(p.values)}>{p.label}</button>)}
      </div>
      <div className="flex gap-1">
        {TABS.filter(([id]) => manifest?.categories?.[id]?.length).map(([id, label]) => (
          <button key={id} aria-pressed={tab === id} className={button(tab === id)} onClick={() => setTab(id)}>{label}</button>
        ))}
      </div>
      <div className="flex flex-wrap gap-2">
        {items.length ? [...items].sort((a, b) => Number(a.type === 'toggle') - Number(b.type === 'toggle')).map(control)
          : <span className="text-[11px] text-white/50">This avatar has no outfit controls.</span>}
      </div>
    </SectionCard>
  );
};
