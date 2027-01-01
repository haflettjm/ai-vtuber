/** What the desktop app shows around Nova: a box to type to her, a menu button and corners to resize. */
import React, { useEffect, useRef, useState } from 'react';
import { Menu, Send } from 'lucide-react';
import { startNativeCornerResize } from '@/core/gesture/adapters/tauriWindow';
import type { ResizeCorner } from '@/core/gesture/types';
import { holdPetUi, releasePetUi } from '@/hooks/usePetUiVisibility';
import { askNova } from './mode';

const CORNERS: Record<ResizeCorner, string> = {
  NW: 'top-1 left-1 cursor-nwse-resize rounded-tl-xl border-t-2 border-l-2',
  NE: 'top-1 right-1 cursor-nesw-resize rounded-tr-xl border-t-2 border-r-2',
  SW: 'bottom-1 left-1 cursor-nesw-resize rounded-bl-xl border-b-2 border-l-2',
  SE: 'bottom-1 right-1 cursor-nwse-resize rounded-br-xl border-b-2 border-r-2',
};
const HOLD = 'nova-desktop';

export const NovaDesktop: React.FC<{ visible: boolean; show: () => void }> = ({ visible, show }) => {
  const [text, setText] = useState('');
  const [problem, setProblem] = useState('');
  const [sending, setSending] = useState(false);
  const box = useRef<HTMLInputElement>(null);

  useEffect(() => {
    show(); // Once at the start, so the box can be found.
    const talk = () => {
      show();
      requestAnimationFrame(() => box.current?.focus());
    };
    window.addEventListener('nova-talk', talk);
    return () => window.removeEventListener('nova-talk', talk);
  }, [show]);

  // Do not hide the box while there is something in it.
  useEffect(() => {
    if (text || problem) holdPetUi(HOLD);
    else releasePetUi(HOLD);
    return () => releasePetUi(HOLD);
  }, [text, problem]);

  const send = async (e: React.FormEvent) => {
    e.preventDefault();
    const said = text.trim();
    if (!said || sending) return;
    setSending(true);
    try {
      await askNova(said);
      setText('');
      setProblem('');
    } catch (err) {
      setProblem(`Not sent. ${(err as Error).message}`);
    } finally {
      setSending(false);
    }
  };

  const openMenu = async () => {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('open_menu').catch((err) => console.warn('menu', err));
  };

  if (!visible) return null;
  const button = 'grid h-9 w-9 shrink-0 place-items-center rounded-full text-white/80 hover:bg-white/15 hover:text-white disabled:opacity-40';
  return (
    <>
      {(Object.keys(CORNERS) as ResizeCorner[]).map((corner) => (
        <div
          key={corner}
          data-nova-ui=""
          className={`absolute z-20 h-6 w-6 border-white/70 ${CORNERS[corner]}`}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            void startNativeCornerResize(corner, () => {});
          }}
        />
      ))}
      <form
        data-nova-ui=""
        onSubmit={send}
        className="absolute inset-x-8 bottom-3 z-20 mx-auto max-w-md rounded-3xl border border-white/15 bg-[#1b1626]/90 p-1 text-sm text-white"
      >
        {problem && <p role="alert" className="px-3 pt-1 text-rose-200">{problem}</p>}
        <div className="flex items-center gap-1">
          <button type="button" className={button} onClick={openMenu} aria-label="Menu" title="Menu"><Menu className="h-4 w-4" /></button>
          <input
            ref={box}
            value={text}
            onChange={(e) => { setText(e.target.value); setProblem(''); }}
            aria-label="Message to Nova"
            placeholder="Type to Nova"
            maxLength={2000}
            className="h-9 min-w-0 flex-1 bg-transparent text-white outline-none placeholder:text-white/50"
          />
          <button type="submit" className={button} disabled={sending || !text.trim()} aria-label="Send" title="Send"><Send className="h-4 w-4" /></button>
        </div>
      </form>
    </>
  );
};
