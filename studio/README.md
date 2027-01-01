# Nova Studio

Nova Studio uses the local 21st.dev Agent Elements `AgentChat` component with
Nova's existing event stream and APIs. The current console remains available
at `/console`; the avatar studio is embedded from `/avatar`.

```sh
cd studio
npm ci
npm run build
npm run dev
```

The vendored `src/vendor/agent-elements` directory comes from the local
`21st-agent-elements/lib/agent-ui` tree. Its MIT license is included beside the
source. The `next/dynamic` Vite alias supplies browser-only lazy loading for the
vendored loader component without requiring the Next.js server.

The build emits stable assets into `../src/ui/studio/` for embedding in the
Rust server. In development Vite proxies requests to Nova at `127.0.0.1:8766`;
the normal server serves the assets itself. The live conversation begins with
the newest saved messages (`../src/ui/history.js`, shared with the console). The
performance events start when the page opens and are not kept.
