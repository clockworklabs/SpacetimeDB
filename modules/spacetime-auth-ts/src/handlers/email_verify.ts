import type { SyncResponse, Request } from 'spacetimedb/server';
import { buildVerifyEmail } from '../mailer.js';
import type { AuthHandlerCtx } from '../context.js';
import type { AuthHttpOptions } from '../client.js';
import {
  errorRedirect,
  HttpError,
  jsonResponse,
  parseQueryString,
  redirectResponse,
  requireConfig,
} from './http.js';
import {
  AUTH_RATE_LIMITS,
  enforceIpRateLimit,
  enforceRateLimits,
} from '../rate_limit.js';
import { requestSession } from '../sessions.js';
import { findVerification, newVerification } from './password_reset.js';

const PURPOSE = 'email_verify';
const TOKEN_TTL_SECONDS = 60n * 60n * 24n;

export function emailVerifyRequest(
  ctx: AuthHandlerCtx,
  req: Request,
  options: AuthHttpOptions
): SyncResponse {
  const sendMail = options.sendMail;
  if (!sendMail) throw new HttpError('mailer_not_configured', 500);
  const limited = enforceIpRateLimit(
    ctx,
    req,
    AUTH_RATE_LIMITS.emailVerifyRequest,
    options.trustedProxyHeader
  );
  if (limited) return limited;

  const email = ctx.withTx(tx => {
    const session = requestSession(tx, requireConfig(tx), req);
    const user = session && tx.db.authUser.userId.find(session.userId);
    if (!user) throw new HttpError('unauthenticated', 401);
    return user.emailVerified ? undefined : user.email;
  });
  if (!email) return jsonResponse({ ok: true, alreadyVerified: true });
  const emailLimited = enforceRateLimits(ctx, [
    { policy: AUTH_RATE_LIMITS.emailVerifyRequest, actor: `email:${email}` },
  ]);
  if (emailLimited) return emailLimited;

  const mail = ctx.withTx(tx =>
    buildVerifyEmail({
      to: email,
      baseUrl: requireConfig(tx).baseUrl,
      token: newVerification(tx, email, PURPOSE, TOKEN_TTL_SECONDS),
      appName: options.appName,
    })
  );
  sendMail(ctx, mail);
  return jsonResponse({ ok: true });
}

export function emailVerify(
  ctx: AuthHandlerCtx,
  req: Request,
  options: AuthHttpOptions
): SyncResponse {
  const token = parseQueryString(req.uri)['token'];
  if (!token) throw new HttpError('missing_token', 400);

  try {
    ctx.withTx(tx => {
      const row = findVerification(tx, token, PURPOSE);
      const user = tx.db.authUser.email.find(row.identifier);
      if (!user) throw new HttpError('bad_token', 400);
      // The mailbox owner may not be the person who registered the address.
      const session = requestSession(tx, requireConfig(tx), req);
      if (session?.userId !== user.userId)
        throw new HttpError('sign_in_to_verify', 401);
      tx.db.authVerification.delete(row);
      tx.db.authUser.userId.update({
        ...user,
        emailVerified: true,
        updatedAt: tx.timestamp,
      });
    });
  } catch (e) {
    if (e instanceof HttpError) return errorRedirect('/', e.code);
    throw e;
  }

  return redirectResponse(options.emailVerifiedRedirect ?? '/');
}
