import type { SiteTx } from './schema';

export const NAME_MAX = 40;
export const MESSAGE_MAX = 500;
const KEPT_COMMENTS = 100;

export interface CommentForm {
  name: string;
  message: string;
  error?: string;
}

// control characters, line separators and bidi overrides
const FORBIDDEN_CHARACTERS = /[\p{Cc}\p{Zl}\p{Zp}\p{Bidi_Control}]/gu;

// renders as nothing
const INVISIBLE_CHARACTERS = /[\s\p{Default_Ignorable_Code_Point}]/gu;

const stripForbidden = (text: string, allowed = '') =>
  text.replace(FORBIDDEN_CHARACTERS, char =>
    allowed.includes(char) ? char : ''
  );

const hasVisibleText = (text: string) =>
  text.replace(INVISIBLE_CHARACTERS, '') !== '';

export const commentCount = (tx: SiteTx, postSlug: string) =>
  Array.from(tx.db.comment.postSlug.filter(postSlug)).length;

// newest first
export function commentsOn(tx: SiteTx, postSlug: string) {
  return Array.from(tx.db.comment.postSlug.filter(postSlug))
    .sort((a, b) => (a.id < b.id ? 1 : -1))
    .map(comment => ({
      id: comment.id.toString(),
      name: comment.name,
      message: comment.message,
      createdAt: comment.createdAt.toDate().toISOString(),
    }));
}

// the cleaned fields, with an error when they cannot be stored
export function readComment(form: Map<string, string>): CommentForm {
  const name = (form.get('name') ?? '').trim();
  // a textarea submits CRLF
  const message = (form.get('message') ?? '').replace(/\r\n?/g, '\n').trim();

  // what the form shows again after an error
  const typed = {
    name: stripForbidden(name),
    message: stripForbidden(message, '\n\t'),
  };

  if (!hasVisibleText(name) || !hasVisibleText(message)) {
    return { ...typed, error: 'Name and comment are both required.' };
  }

  if (typed.name !== name || typed.message !== message) {
    return {
      ...typed,
      error: 'Name and comment cannot contain control characters.',
    };
  }

  if (name.length > NAME_MAX || message.length > MESSAGE_MAX) {
    return {
      ...typed,
      error: `Keep the name to ${NAME_MAX} characters and the comment to ${MESSAGE_MAX} at most.`,
    };
  }

  return typed;
}

export function addComment(
  tx: SiteTx,
  postSlug: string,
  { name, message }: CommentForm
) {
  tx.db.comment.insert({
    id: 0n,
    postSlug,
    name,
    message,
    createdAt: tx.timestamp,
  });

  // nothing to rate limit on, so each post is capped
  Array.from(tx.db.comment.postSlug.filter(postSlug))
    .map(comment => comment.id)
    .sort((a, b) => (a < b ? 1 : -1))
    .slice(KEPT_COMMENTS)
    .forEach(id => tx.db.comment.id.delete(id));
}
