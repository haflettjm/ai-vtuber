// The vendored SpiralLoader uses Next's client-only lazy import. Studio is a
// browser-only Vite bundle, so React.lazy and Suspense are sufficient here.
import { lazy, Suspense, type ComponentType } from 'react';

export default function dynamic(loader: () => Promise<{ default: ComponentType<any> }>) {
  const Lazy = lazy(loader);
  return function Dynamic(props: Record<string, unknown>) {
    return <Suspense fallback={null}><Lazy {...props} /></Suspense>;
  };
}
