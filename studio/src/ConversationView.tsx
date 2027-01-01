import { useState } from 'react';
import type { ChatStatus, UIMessage } from 'ai';
import { HistoryPanel } from './HistoryPanel';
import { AgentChat } from './vendor/agent-elements/components/agent-chat';
import { InputBar, type InputBarProps } from './vendor/agent-elements/components/input-bar';
import './conversation.css';

type ConversationProps = {
  sources: readonly (readonly [string, string])[];
  source: string;
  onSource: (source: string) => void;
  messages: UIMessage[];
  status: ChatStatus;
  busy: boolean;
  failed: string;
  connected: boolean;
  onRetry: () => void;
  onSend: InputBarProps['onSend'];
  onStop: () => void;
};

// A typed message can interrupt the current turn.
function Composer(props: InputBarProps) {
  return <InputBar {...props} status="ready" placeholder="Message Nova" />;
}

export function ConversationView({ sources, source, onSource, messages, status, busy, failed, connected, onRetry, onSend, onStop }: ConversationProps) {
  const [tab, setTab] = useState<'live' | 'history'>('live');
  const sourceLabel = sources.find(([id]) => source === id)?.[1];
  const empty = source === 'all' ? 'No messages yet' : `No messages · ${sourceLabel ?? 'Other'}`;

  return <section className="conversation-panel" aria-label="Conversation">
    <div className="conversation-toolbar">
      <div className="conversation-switch" role="group" aria-label="Conversation view">
        <button type="button" className="filter" aria-pressed={tab === 'live'} onClick={() => setTab('live')}>Live</button>
        <button type="button" className="filter" aria-pressed={tab === 'history'} onClick={() => setTab('history')}><span aria-hidden="true">◷</span> History</button>
      </div>
      <select className="conversation-source" aria-label="Conversation source" value={source} onChange={event => onSource(event.target.value)} hidden={tab !== 'live'}>
        {sources.map(([id, label]) => <option key={id} value={id}>{id === 'all' ? 'All sources' : label}</option>)}
      </select>
    </div>
    <div className="conversation-live" hidden={tab !== 'live'}>
      <div className="chat-surface">
        {!messages.length && connected && !failed && <div className="chat-welcome">
          {busy ? <p role="status">Loading messages…</p> : <p>{empty}</p>}
        </div>}
        <AgentChat messages={messages} status={status} slots={{ InputBar: Composer }} onSend={onSend} onStop={onStop} />
      </div>
      {failed && <div className="conversation-recovery">
        <span role="status">{messages.length ? 'Older messages unavailable.' : 'Messages unavailable.'}</span>
        <button type="button" className="text-button" onClick={onRetry}>Retry</button>
      </div>}
    </div>
    {tab === 'history' && <HistoryPanel />}
  </section>;
}
