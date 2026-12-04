import React, { ReactNode } from 'react';
import OriginalRoot from '@theme-original/Root';
import { PlaygroundDrawer } from '@site/src/components/Playground';

// Wraps every page. The playground drawer lives here so that it, and the
// SpacetimeDB server running in it, survive navigation between pages. The
// original Root renders the Inkeep plugin's Ask AI button, so it stays.
export default function Root({ children }: { children: ReactNode }) {
  return (
    <OriginalRoot>
      {children}
      <PlaygroundDrawer />
    </OriginalRoot>
  );
}
