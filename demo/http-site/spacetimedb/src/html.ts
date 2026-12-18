export class Html {
  constructor(readonly value: string) {}
}

type HtmlPart =
  | Html
  | string
  | number
  | bigint
  | false
  | undefined
  | HtmlPart[];

function escapeChar(char: string) {
  switch (char) {
    case '&':
      return '&amp;';
    case '<':
      return '&lt;';
    case '>':
      return '&gt;';
    case '"':
      return '&quot;';
    default:
      return '&#39;';
  }
}

const escapeHtml = (text: string) => text.replace(/[&<>"']/g, escapeChar);

function renderPart(part: HtmlPart): string {
  if (part === undefined || part === false) {
    return '';
  }

  if (part instanceof Html) {
    return part.value;
  }

  if (Array.isArray(part)) {
    return part.map(renderPart).join('');
  }

  return escapeHtml(String(part));
}

// escapes every value that is not already Html
export function html(strings: TemplateStringsArray, ...parts: HtmlPart[]) {
  return new Html(
    strings.reduce((out, chunk, i) => out + chunk + renderPart(parts[i]), '')
  );
}
