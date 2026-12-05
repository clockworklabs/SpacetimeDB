import React, { ComponentProps } from 'react';
import MDXComponents from '@theme-original/MDXComponents';
import { CodeBlockActions } from '@site/src/components/Playground';

// Gives code blocks that work in the playground a "Run in terminal" or
// "Load into editor" action.
function Pre(props: ComponentProps<typeof MDXComponents.pre>) {
  return (
    <CodeBlockActions code={props.children}>
      <MDXComponents.pre {...props} />
    </CodeBlockActions>
  );
}

export default { ...MDXComponents, pre: Pre };
