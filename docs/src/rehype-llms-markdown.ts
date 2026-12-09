// Rehype plugin for @signalwire/docusaurus-plugin-llms-txt. It runs on the
// built HTML before it is converted to the markdown that agents read.

// The subset of hast (https://github.com/syntax-tree/hast) used here.
type Properties = Record<string, unknown>;
type Text = { type: 'text'; value: string };
type Element = {
  type: 'element';
  tagName: string;
  properties: Properties;
  children: ElementContent[];
};
type Other = { type: 'comment' | 'doctype' | 'raw' };
type ElementContent = Element | Text | Other;
type RootContent = ElementContent;
type Root = { type: 'root'; children: RootContent[] };

type Parent = Root | Element;

function classList(node: Element): string[] {
  const className = node.properties?.className;
  return Array.isArray(className) ? className.map(String) : [];
}

function hasClass(node: Element, name: string): boolean {
  return classList(node).includes(name);
}

function isElement(node: RootContent, tagName?: string): node is Element {
  return (
    node.type === 'element' && (tagName === undefined || node.tagName === tagName)
  );
}

function text(node: RootContent): string {
  if (node.type === 'text') return node.value;
  if (node.type === 'element') return node.children.map(text).join('');
  return '';
}

function findAll(node: Parent, match: (el: Element) => boolean): Element[] {
  const found: Element[] = [];
  for (const child of node.children) {
    if (!isElement(child)) continue;
    if (match(child)) found.push(child);
    else found.push(...findAll(child, match));
  }
  return found;
}

// Turns a Docusaurus <Tabs> group into each tab's label in bold, followed by
// its panel. Otherwise the tab labels become one list, separated from the
// panels they name. Returns null if labels and panels don't line up.
function flattenTabs(container: Element): ElementContent[] | null {
  // The first tablist is this group's own; panels can hold nested groups.
  const [tablist] = findAll(container, el => el.properties?.role === 'tablist');
  if (!tablist) return null;
  const labels = findAll(tablist, el => el.properties?.role === 'tab').map(tab =>
    text(tab).trim()
  );
  const panels = findAll(container, el => el.properties?.role === 'tabpanel');
  if (labels.length === 0 || labels.length !== panels.length) return null;
  return panels.flatMap((panel, i) => [
    {
      type: 'element',
      tagName: 'p',
      properties: {},
      children: [
        {
          type: 'element',
          tagName: 'strong',
          properties: {},
          children: [{ type: 'text', value: labels[i] }],
        },
      ],
    } satisfies Element,
    ...panel.children,
  ]);
}

// Shiki output keeps its language only as a `language-*` class on <pre> (see
// the Shiki transformer in docusaurus.config.ts). The markdown converter reads
// the language from <code>, so copy it there.
function copyCodeLanguage(pre: Element) {
  const lang = classList(pre).find(c => c.startsWith('language-'));
  const code = pre.children.find((c): c is Element => isElement(c, 'code'));
  if (lang && code && !classList(code).includes(lang)) {
    code.properties = {
      ...code.properties,
      className: [...classList(code), lang],
    };
  }
}

function transform(node: Parent) {
  const children: RootContent[] = [];
  for (const child of node.children) {
    if (isElement(child) && hasClass(child, 'tabs-container')) {
      const flat = flattenTabs(child);
      if (flat) {
        const wrapper: Element = {
          type: 'element',
          tagName: 'div',
          properties: {},
          children: flat,
        };
        // Tab panels can contain more tabs.
        transform(wrapper);
        children.push(...wrapper.children);
        continue;
      }
    }
    if (isElement(child)) {
      if (child.tagName === 'pre') copyCodeLanguage(child);
      transform(child);
    }
    children.push(child);
  }
  node.children = children;
}

export default function rehypeLlmsMarkdown() {
  return (tree: Root) => transform(tree);
}
