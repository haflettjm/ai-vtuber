/** Message, Studio and window controls for the desktop avatar. */
import React, { useEffect, useRef, useState } from 'react';
import { ExternalLink, Menu, Send } from 'lucide-react';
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
  const [openingStudio, setOpeningStudio] = useState(false);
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

  // Keep the controls visible while composing or opening Studio.
  useEffect(() => {
    if (text || problem || openingStudio) holdPetUi(HOLD);
    else releasePetUi(HOLD);
    return () => releasePetUi(HOLD);
  }, [text, problem, openingStudio]);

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

  const openStudio = async () => {
    if (openingStudio) return;
    setOpeningStudio(true);
    setProblem('');
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      await invoke('open_studio');
    } catch (error) {
      setProblem(`Could not open Studio. ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setOpeningStudio(false);
    }
  };

  if (!visible) return null;
  const feedback = 'transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-white/80 disabled:opacity-50';
  const button = `grid h-9 w-9 shrink-0 place-items-center rounded-full text-white/80 hover:bg-white/15 hover:text-white active:bg-white/25 ${feedback}`;
  return (
    <>
      {(Object.keys(CORNERS) as ResizeCorner[]).map((corner) => (
        <div
          key={corner}
          data-nova-ui=""
          className={`absolute z-20 h-6 w-6 border-white/15 transition-colors hover:border-white/65 active:border-white ${CORNERS[corner]}`}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            void startNativeCornerResize(corner, () => {});
          }}
        />
      ))}
      <button
        type="button"
        data-nova-ui=""
        onClick={openStudio}
        disabled={openingStudio}
        aria-busy={openingStudio}
        className={`absolute left-1/2 top-3 z-20 flex -translate-x-1/2 items-center gap-2 whitespace-nowrap rounded-full bg-[#1b1626]/90 px-3 py-2 text-sm font-medium text-white shadow-sm hover:bg-[#302540] active:bg-[#473653] ${feedback}`}
      >
        <ExternalLink aria-hidden="true" className="h-4 w-4" />
        {openingStudio ? 'Opening Studio…' : 'Open Studio'}
      </button>
      <form
        data-nova-ui=""
        onSubmit={send}
        className="absolute inset-x-8 bottom-3 z-20 mx-auto max-w-md rounded-3xl bg-[#1b1626]/90 p-1 text-sm text-white shadow-sm"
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
