// A ChatGPT account login written by `codex login` (~/.codex/auth.json).
export interface CodexLogin { token: string; accountId: string }

export function readCodexLogin(text: string): CodexLogin {
  let file: unknown;
  try { file = JSON.parse(text); } catch { throw new Error('Codex login must be the auth.json written by `codex login`'); }
  const { auth_mode: mode, OPENAI_API_KEY: key, tokens } = (file ?? {}) as Record<string, unknown>;
  const { access_token: token, account_id: accountId } = (tokens ?? {}) as Record<string, unknown>;
  if (key || mode !== 'chatgpt' || typeof token !== 'string' || !token.trim()
    || typeof accountId !== 'string' || !accountId.trim()) {
    throw new Error('Codex login is not a ChatGPT account sign-in; run `codex login` again');
  }
  return { token, accountId };
}
