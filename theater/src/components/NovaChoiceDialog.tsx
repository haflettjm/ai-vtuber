/** Brain and voice: who answers in the chat box, whose voice is heard, and the models of this browser. */
import React, { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import {
  detectGpuDeviceProfile, getActiveModelId, getWebLLMEngine, isWebLLMReady, listModelGroups, loadWebLLMLib, modelSource,
  onLlmLoadProgress, onWebLLMReadyChange, unloadWebLLM,
} from '@/llm/webLLMProvider';
import { readActiveModel, subscribeActiveModel, writeActiveModel } from '@/llm/activeModel';
import { readActiveTtsMode } from '@/llm/activeAudioModes';
import { writeChoice, useChoice, type NovaChoice } from '@/nova/choice';
import { allowedModels, allowModel, deleteModels, modelBytes, repoOf, sizeText } from '@/nova/models';
import { hushNova, senses } from '@/nova/mode';

interface Props { open: boolean; onOpenChange: (open: boolean) => void; onOpenProviders: () => void }

const Choice: React.FC<{ name: string; on: boolean; pick: () => void; title: string; hint: string; disabled?: boolean }> = ({ name, on, pick, title, hint, disabled }) => (
  <label className={`flex gap-3 rounded-xl border p-3 ${on ? 'border-brand-400 bg-white/10' : 'border-white/15'} ${disabled ? 'opacity-50' : 'cursor-pointer hover:bg-white/5'}`}>
    <input type="radio" name={name} checked={on} disabled={disabled} onChange={pick} className="mt-1 h-4 w-4 shrink-0 accent-[#ff9945]" />
    <span className="min-w-0">
      <span className="block text-sm font-medium text-white">{title}</span>
      <span className="block text-xs text-white/70">{hint}</span>
    </span>
  </label>
);

export const NovaChoiceDialog: React.FC<Props> = ({ open, onOpenChange, onOpenProviders }) => {
  const { t } = useTranslation();
  const choice = useChoice();
  const [active, setActive] = useState(() => readActiveModel());
  const [picked, setPicked] = useState(() => getActiveModelId());
  const [allowed, setAllowed] = useState<string[]>([]);
  const [ready, setReady] = useState(() => isWebLLMReady());
  const [bytes, setBytes] = useState<number | null>(null);
  const [progress, setProgress] = useState<number | null>(null);
  const [problem, setProblem] = useState('');
  const [noGpu, setNoGpu] = useState(false);
  const [inCall, setInCall] = useState(false);
  const [, setListed] = useState(false);

  useEffect(() => subscribeActiveModel(setActive), []);
  useEffect(() => onWebLLMReadyChange(setReady), []);
  useEffect(() => onLlmLoadProgress((p) => setProgress((old) => (old === null ? null : p.progress))), []);
  useEffect(() => {
    if (!open) return;
    setAllowed(allowedModels());
    setActive(readActiveModel());
    setProblem('');
    void loadWebLLMLib().then(() => setListed(true)).catch((e: Error) => setProblem(e.message));
    void detectGpuDeviceProfile().then((p) => setNoGpu(!p.supported));
    void senses().then((s) => setInCall(s.in_call)).catch(() => {});
  }, [open]);

  const choose = (next: NovaChoice) => {
    // Whatever is being said belongs to the old choice.
    if (choice.brain === 'page') void hushNova();
    writeChoice(next);
    if (next.brain === 'nova') unloadWebLLM();
  };
  const provider = active?.kind === 'custom';
  const hasVoice = readActiveTtsMode().kind === 'custom';
  const source = modelSource(picked);
  const repo = source ? repoOf(source) : null;
  const known = allowed.includes(picked);
  const busy = progress !== null;

  const load = async () => {
    setProblem('');
    setProgress(0);
    try {
      allowModel(picked);
      unloadWebLLM();
      writeActiveModel({ kind: 'webllm', modelId: picked });
      setAllowed(allowedModels());
      await getWebLLMEngine();
    } catch (e) {
      setProblem((e as Error).message);
    } finally {
      setProgress(null);
    }
  };
  const ask = async () => {
    setProblem('');
    try { setBytes(await modelBytes(repo!)); } catch (e) { setProblem(t('novaChoice.sizeFailed', { message: (e as Error).message })); }
  };
  const wipe = async () => {
    unloadWebLLM();
    await deleteModels().catch((e: Error) => setProblem(e.message));
    setAllowed([]);
    setBytes(null);
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85dvh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t('novaChoice.title')}</DialogTitle>
          <DialogDescription>{t('novaChoice.desc')}</DialogDescription>
        </DialogHeader>

        <fieldset className="space-y-2">
          <legend className="mb-2 text-xs font-semibold text-white/70">{t('novaChoice.brain')}</legend>
          <Choice name="nova-brain" on={choice.brain === 'nova'} pick={() => choose({ brain: 'nova', voice: 'nova' })} title={t('novaChoice.brainNova')} hint={t('novaChoice.brainNovaHint')} />
          <Choice name="nova-brain" on={choice.brain === 'page'} pick={() => choose({ ...choice, brain: 'page' })} title={t('novaChoice.brainPage')} hint={t('novaChoice.brainPageHint')} />
        </fieldset>

        {choice.brain === 'page' ? (
          <>
            <div className="space-y-2 rounded-xl border border-white/15 p-3 text-xs text-white/70">
              <p className="text-white">{provider ? t('novaChoice.usesProvider') : ready ? t('novaChoice.usesModel', { model: getActiveModelId() }) : t('novaChoice.usesNothing')}</p>
              {noGpu ? <p>{t('novaChoice.noGpu')}</p> : null}
              <label className="block">
                {t('novaChoice.model')}
                <select
                  value={picked}
                  disabled={busy}
                  onChange={(e) => { setPicked(e.target.value); setBytes(null); setProblem(''); }}
                  className="mt-1 h-9 w-full rounded-lg border border-white/20 bg-[#13111c] px-2 text-sm text-white"
                >
                  {listModelGroups().map((g) => (
                    <optgroup key={g.provider} label={g.provider}>
                      {g.models.map((m) => <option key={m.id} value={m.id}>{m.label}</option>)}
                    </optgroup>
                  ))}
                </select>
              </label>
              <p className="break-all">{repo ? t('novaChoice.from', { source: `huggingface.co/${repo}` }) : t('novaChoice.noSource')}</p>
              <div className="flex flex-wrap items-center gap-2">
                {known ? (
                  <Button size="sm" onClick={() => void load()} disabled={busy || noGpu || (ready && !provider && getActiveModelId() === picked)}>{t('novaChoice.load')}</Button>
                ) : bytes === null ? (
                  <Button size="sm" variant="secondary" onClick={() => void ask()} disabled={!repo || busy}>{t('novaChoice.checkSize')}</Button>
                ) : (
                  <Button size="sm" onClick={() => void load()} disabled={busy || noGpu}>{t('novaChoice.download', { size: sizeText(bytes) })}</Button>
                )}
                {ready ? <Button size="sm" variant="secondary" onClick={unloadWebLLM}>{t('novaChoice.unload')}</Button> : null}
                {allowed.length > 0 ? <Button size="sm" variant="secondary" onClick={() => void wipe()} disabled={busy}>{t('novaChoice.deleteModels')}</Button> : null}
                <Button size="sm" variant="secondary" onClick={onOpenProviders}>{t('novaChoice.providers')}</Button>
              </div>
              {busy ? <progress className="w-full accent-[#ff9945]" value={progress} max={1} aria-label={t('novaChoice.loading')} /> : null}
              {problem ? <p role="alert" className="text-[#ff9a9a]">{problem}</p> : null}
            </div>

            <fieldset className="space-y-2">
              <legend className="mb-2 text-xs font-semibold text-white/70">{t('novaChoice.voice')}</legend>
              <Choice name="nova-voice" on={choice.voice === 'nova'} pick={() => choose({ ...choice, voice: 'nova' })} title={t('novaChoice.voiceNova')} hint={inCall ? t('novaChoice.voiceNovaCall') : t('novaChoice.voiceNovaHint')} />
              <Choice name="nova-voice" on={choice.voice === 'page'} disabled={!hasVoice} pick={() => choose({ ...choice, voice: 'page' })} title={t('novaChoice.voicePage')} hint={hasVoice ? t('novaChoice.voicePageHint') : t('novaChoice.voicePageNone')} />
              <Choice name="nova-voice" on={choice.voice === 'off'} pick={() => choose({ ...choice, voice: 'off' })} title={t('novaChoice.voiceOff')} hint={t('novaChoice.voiceOffHint')} />
            </fieldset>
          </>
        ) : null}

        <DialogFooter>
          <p className="mr-auto self-center text-xs text-white/60">{t('novaChoice.oneVoice')}</p>
          <Button variant="secondary" onClick={() => onOpenChange(false)}>{t('novaChoice.close')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
};
