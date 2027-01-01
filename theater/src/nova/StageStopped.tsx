import React from 'react';
import { Button } from '@/components/ui/button';

/** For a page whose program did not arrive or stopped. No translations here, as those may be what is missing. */
export const StageStopped: React.FC = () => (
  <div role="alert" className="fixed inset-0 grid place-items-center bg-slate-950 p-6 text-center text-white">
    <div>
      <p className="text-sm font-semibold">The stage stopped working.</p>
      <p className="mt-1 text-xs text-white/70">Check that Nova is running, then load the page again.</p>
      <Button size="sm" variant="secondary" className="mt-3" onClick={() => window.location.reload()}>Load again</Button>
    </div>
  </div>
);
