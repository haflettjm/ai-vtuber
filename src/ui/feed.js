// One set of live connections for every open Nova page. Browsers allow six connections to one address,
// and each page needs two that stay open, so a few tabs would block all other loading.
// This file runs twice: as the shared worker that listens, and in each page as its EventSource.
if (typeof SharedWorkerGlobalScope !== 'undefined' && self instanceof SharedWorkerGlobalScope) {
  const feeds = new Map(); // address -> { source, ports }
  const drop = (url, port) => {
    const feed = feeds.get(url);
    if (!feed?.ports.delete(port) || feed.ports.size) return;
    feed.source.close();
    clearTimeout(feed.retry);
    feeds.delete(url);
  };
  const listen = (url, feed) => {
    const tell = m => { for (const p of feed.ports) p.postMessage(m); };
    const source = feed.source = new EventSource(url);
    source.onopen = () => tell({ t: 'open' });
    source.onerror = () => {
      feed.stage = null;
      tell({ t: 'error' });
      if (source.readyState === 2) feed.retry = setTimeout(() => listen(url, feed), 3000);
    };
    for (const type of ['message', 'meter']) source.addEventListener(type, e => {
      // An additional tab can join an already-open stream. Retain settings for its first
      // frame without replaying speech, motions or other one-shot actions.
      if (url === '/avatar/voice' && type === 'message' && e.data.includes('"stage"')) {
        const update = JSON.parse(e.data);
        if (update.t === 'stage' && update.set) {
          feed.stage = update.snapshot ? update.set : { ...feed.stage, ...update.set };
        }
      }
      tell({ t: type, data: e.data });
    });
  };
  self.onconnect = ({ ports: [port] }) => {
    let url;
    port.onmessage = ({ data }) => {
      if (data.leave) return drop(url, port);
      url = data.join;
      let feed = feeds.get(url);
      if (!feed) { feeds.set(url, feed = { ports: new Set() }); listen(url, feed); }
      feed.ports.add(port);
      if (feed.source.readyState === 1) {
        port.postMessage({ t: 'open' });
        if (feed.stage) port.postMessage({
          t: 'message',
          data: JSON.stringify({ t: 'stage', snapshot: true, set: feed.stage }),
        });
      }
    };
  };
} else if (typeof SharedWorker !== 'undefined' && !window.EventSource.shared) {
  const Direct = window.EventSource;
  window.EventSource = class extends EventTarget {
    static shared = true;
    constructor(address) {
      super();
      const url = new URL(address, location.href);
      if (url.origin !== location.origin || !['/events', '/avatar/voice'].includes(url.pathname)) return new Direct(address);
      this.readyState = 0;
      const port = this.port = new SharedWorker('/feed.js', 'nova-feed').port;
      port.onmessage = ({ data: { t, data } }) => {
        if (this.readyState === 2) return;
        if (t === 'open') this.readyState = 1;
        if (t === 'error') this.readyState = 0;
        const event = data === undefined ? new Event(t) : new MessageEvent(t, { data });
        this.dispatchEvent(event);
        this[`on${t}`]?.(event);
      };
      const join = () => port.postMessage({ join: url.pathname });
      join();
      addEventListener('pagehide', this.leave = () => port.postMessage({ leave: true }));
      addEventListener('pageshow', this.back = e => { if (e.persisted && this.readyState !== 2) join(); });
    }
    close() {
      if (this.readyState === 2) return;
      this.readyState = 2;
      this.leave();
      removeEventListener('pagehide', this.leave);
      removeEventListener('pageshow', this.back);
    }
  };
}
