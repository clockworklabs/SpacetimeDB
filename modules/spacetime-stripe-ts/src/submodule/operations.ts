import type { ReducerExport } from 'spacetimedb/server';
import * as v from 'valibot';
import { ScheduleAt, Timestamp } from 'spacetimedb';
import {
  Range,
  SenderError,
  stripeWebhookPruneTickTable,
  t,
  WebhookEventStatus,
  type WebhookEventStatusValue,
  spacetimedb,
  vStripeEvent,
  vStripeIdResponse,
  extractExpandableId,
  extractExpandableIdOrNull,
  type ParsedStripeEvent,
  type ProcedureModuleCtx,
  type ReducerModuleCtx,
  type TransactionModuleCtx,
  type WriteCtx,
  type JsonRecord,
  type ModuleTimestamp,
} from './schema.js';
import { verifyStripeSignature } from '@spacetimedb/crypto';
import { adminVerdict, denyIfNotAdmin, requireAdmin } from './auth.js';
import {
  checkoutPaymentStatusRank,
  invoiceStatusRank,
  isStale,
  refundStatusRank,
  subscriptionStatusRank,
} from './event-order.js';
import { buildStripeHttpRequest } from './http.js';
import {
  MAX_WEBHOOK_BODY_LENGTH,
  MAX_WEBHOOK_HEADER_LENGTH,
  MAX_WEBHOOK_METADATA_LENGTH,
  WEBHOOK_EVENT_RETENTION_MICROS,
  WEBHOOK_PRUNE_BATCH,
} from './limits.js';
import {
  assertExhaustive,
  safeJsonParse,
  summarizeIssues,
  throwSenderError,
} from './validation.js';
import { errors } from './errors.js';

export function requireProcedureAdmin(ctx: ProcedureModuleCtx): void {
  const verdict = ctx.withTx(tx => adminVerdict(tx, ctx.sender));
  denyIfNotAdmin(verdict);
}

export function withAdminTx<T>(
  ctx: ProcedureModuleCtx,
  read: (tx: TransactionModuleCtx) => T
): T {
  requireProcedureAdmin(ctx);
  return ctx.withTx(read);
}

const MAX_QUERY_ROWS = 1000;

export function takeRows<T>(rows: Iterable<T>, limit = MAX_QUERY_ROWS): T[] {
  const out: T[] = [];
  for (const row of rows) {
    if (out.length >= limit) break;
    out.push(row);
  }
  return out;
}

export function isRecord(value: unknown): value is JsonRecord {
  return typeof value === 'object' && value !== null;
}

export function maybeString(value: unknown): string | undefined {
  return typeof value === 'string' ? value : undefined;
}

export function maybeBoolean(value: unknown): boolean | undefined {
  return typeof value === 'boolean' ? value : undefined;
}

export function maybeNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value)
    ? value
    : undefined;
}

export function maybeInt(value: unknown): number | undefined {
  const parsed = maybeNumber(value);
  return parsed === undefined || !Number.isInteger(parsed) ? undefined : parsed;
}

export function maybeBigIntFromUnknown(value: unknown): bigint | undefined {
  const parsed = maybeInt(value);
  return parsed === undefined ? undefined : BigInt(parsed);
}

export function maybeId(value: unknown): string | undefined {
  if (typeof value === 'string') return value;
  if (!isRecord(value)) return undefined;
  return maybeString(value.id);
}

export function stripeErrorSuffix(body: string): string {
  const parsed = safeJsonParse(body);
  if (isRecord(parsed)) {
    const errorPayload = isRecord(parsed.error) ? parsed.error : undefined;
    if (errorPayload) {
      const type = maybeString(errorPayload.type);
      const code = maybeString(errorPayload.code);
      const message = maybeString(errorPayload.message);
      const requestLogUrl = maybeString(errorPayload.request_log_url);
      const parts: string[] = [];
      if (type) parts.push(`type=${type}`);
      if (code) parts.push(`code=${code}`);
      if (message)
        parts.push(`msg=${message.replace(/\s+/g, ' ').slice(0, 240)}`);
      if (requestLogUrl) parts.push(`log=${requestLogUrl}`);
      if (parts.length > 0) return `:${parts.join('|')}`;
    }
  }

  const compact = body.replace(/\s+/g, ' ').trim();
  if (!compact) return '';
  return `:body=${compact.slice(0, 240)}`;
}

export function toJsonString(value: unknown): string | undefined {
  if (value === undefined) return undefined;
  try {
    return JSON.stringify(value);
  } catch {
    return undefined;
  }
}

export function metadataInfo(metadata: unknown): {
  metadataJson: string | undefined;
  orgId: string | undefined;
  userId: string | undefined;
} {
  if (!isRecord(metadata)) {
    return { metadataJson: undefined, orgId: undefined, userId: undefined };
  }
  return {
    metadataJson: toJsonString(metadata),
    orgId: maybeString(metadata.orgId),
    userId: maybeString(metadata.userId),
  };
}

export function coerceMetadataFromJson(metadataJson: string | undefined) {
  if (!metadataJson) {
    return { metadataJson: undefined, orgId: undefined, userId: undefined };
  }
  const parsed = safeJsonParse(metadataJson);
  const details = metadataInfo(parsed);
  return {
    metadataJson: details.metadataJson ?? metadataJson,
    orgId: details.orgId,
    userId: details.userId,
  };
}

// Stripe's customer portal can set `cancel_at` to the period end and leave
// `cancel_at_period_end` false.
export function deriveCancelAtPeriodEnd(
  cancelAtUnix: bigint | undefined,
  currentPeriodEndUnix: bigint
): boolean {
  if (cancelAtUnix === undefined || currentPeriodEndUnix <= 0n) return false;
  const tolerance = 5n * 60n;
  const delta =
    cancelAtUnix > currentPeriodEndUnix
      ? cancelAtUnix - currentPeriodEndUnix
      : currentPeriodEndUnix - cancelAtUnix;
  return delta <= tolerance;
}

export function formPairsToBody(
  pairs: Array<[string, string | undefined]>
): string {
  const encoded: string[] = [];
  for (const [key, value] of pairs) {
    if (value === undefined) continue;
    encoded.push(`${encodeURIComponent(key)}=${encodeURIComponent(value)}`);
  }
  return encoded.join('&');
}

export function metadataJsonToFormPairs(
  keyPrefix: string,
  metadataJson: string | undefined
) {
  if (!metadataJson) return [] as Array<[string, string]>;
  const parsed = safeJsonParse(metadataJson);
  if (!isRecord(parsed)) return [] as Array<[string, string]>;

  const out: Array<[string, string]> = [];
  for (const [k, raw] of Object.entries(parsed)) {
    if (raw === undefined || raw === null) continue;
    out.push([`${keyPrefix}[${k}]`, String(raw)]);
  }
  return out;
}

export function upsertCustomerRow(
  ctx: WriteCtx,
  now: ModuleTimestamp,
  args: {
    stripeCustomerId: string;
    deleted?: boolean;
    /** `null` clears the stored value. `undefined` keeps it. */
    email: string | null | undefined;
    name: string | null | undefined;
    metadataJson: string | undefined;
    userId: string | undefined;
    eventCreatedUnix?: bigint;
  }
) {
  const existing = ctx.db.stripeCustomer.stripeCustomerId.find(
    args.stripeCustomerId
  );
  const row = {
    stripeCustomerId: args.stripeCustomerId,
    email:
      args.email === undefined ? existing?.email : (args.email ?? undefined),
    name: args.name === undefined ? existing?.name : (args.name ?? undefined),
    metadataJson: args.metadataJson ?? existing?.metadataJson,
    userId: args.userId ?? existing?.userId,
    eventCreatedUnix: args.eventCreatedUnix ?? existing?.eventCreatedUnix ?? 0n,
    createdAt: existing?.createdAt ?? now,
    updatedAt: now,
    deleted: args.deleted ?? existing?.deleted ?? false,
  };

  if (!existing) {
    ctx.db.stripeCustomer.insert(row);
    return;
  }
  ctx.db.stripeCustomer.stripeCustomerId.update(row);
}

export function upsertSubscriptionRow(
  ctx: WriteCtx,
  now: ModuleTimestamp,
  args: {
    stripeSubscriptionId: string;
    stripeCustomerId: string;
    status: string;
    currentPeriodEndUnix: bigint;
    cancelAtPeriodEnd: boolean;
    cancelAtUnix: bigint | undefined;
    quantity: bigint | undefined;
    priceId: string | undefined;
    metadataJson: string | undefined;
    orgId: string | undefined;
    userId: string | undefined;
    eventCreatedUnix?: bigint;
  }
) {
  const existing = ctx.db.stripeSubscription.stripeSubscriptionId.find(
    args.stripeSubscriptionId
  );
  const row = {
    stripeSubscriptionId: args.stripeSubscriptionId,
    stripeCustomerId: args.stripeCustomerId,
    status: args.status,
    currentPeriodEndUnix: args.currentPeriodEndUnix,
    cancelAtPeriodEnd: args.cancelAtPeriodEnd,
    cancelAtUnix: args.cancelAtUnix,
    quantity: args.quantity,
    priceId: args.priceId ?? existing?.priceId,
    metadataJson: args.metadataJson ?? existing?.metadataJson,
    orgId: args.orgId ?? existing?.orgId,
    userId: args.userId ?? existing?.userId,
    eventCreatedUnix: args.eventCreatedUnix ?? existing?.eventCreatedUnix ?? 0n,
    insertedAt: existing?.insertedAt ?? now,
    updatedAt: now,
  };

  if (existing) ctx.db.stripeSubscription.stripeSubscriptionId.update(row);
  else ctx.db.stripeSubscription.insert(row);
  // Invoice events can arrive before the subscription that names their owner.
  if (row.orgId === existing?.orgId && row.userId === existing?.userId) return;
  for (const invoice of [
    ...ctx.db.stripeInvoice.bySubscription.filter(row.stripeSubscriptionId),
  ]) {
    const filled = {
      ...invoice,
      orgId: invoice.orgId ?? row.orgId,
      userId: invoice.userId ?? row.userId,
    };
    ctx.db.stripeInvoice.stripeInvoiceId.update(filled);
    fillPaymentsFromInvoice(ctx, filled);
  }
}

// A payment event can arrive before its invoice; fill what it could not resolve.
function fillPaymentsFromInvoice(
  ctx: WriteCtx,
  invoice: {
    stripeInvoiceId: string;
    stripeCustomerId: string;
    orgId: string | undefined;
    userId: string | undefined;
  }
): void {
  for (const payment of [
    ...ctx.db.stripePayment.byInvoice.filter(invoice.stripeInvoiceId),
  ]) {
    const filled = {
      ...payment,
      stripeCustomerId: payment.stripeCustomerId ?? invoice.stripeCustomerId,
      orgId: payment.orgId ?? invoice.orgId,
      userId: payment.userId ?? invoice.userId,
    };
    if (
      filled.stripeCustomerId !== payment.stripeCustomerId ||
      filled.orgId !== payment.orgId ||
      filled.userId !== payment.userId
    )
      ctx.db.stripePayment.stripePaymentIntentId.update(filled);
  }
}

export function upsertCheckoutSession(
  ctx: WriteCtx,
  now: ModuleTimestamp,
  args: {
    stripeCheckoutSessionId: string;
    stripeCustomerId: string | undefined;
    status: string;
    paymentStatus: string;
    mode: string;
    metadataJson: string | undefined;
    eventCreatedUnix: bigint;
  }
) {
  const existing = ctx.db.stripeCheckoutSession.stripeCheckoutSessionId.find(
    args.stripeCheckoutSessionId
  );
  const row = {
    stripeCheckoutSessionId: args.stripeCheckoutSessionId,
    stripeCustomerId: args.stripeCustomerId ?? existing?.stripeCustomerId,
    status: args.status,
    paymentStatus: args.paymentStatus,
    mode: args.mode,
    metadataJson: args.metadataJson ?? existing?.metadataJson,
    eventCreatedUnix: args.eventCreatedUnix,
    insertedAt: existing?.insertedAt ?? now,
    updatedAt: now,
  };

  if (!existing) {
    ctx.db.stripeCheckoutSession.insert(row);
    return;
  }
  ctx.db.stripeCheckoutSession.stripeCheckoutSessionId.update(row);
}

function refundedAmount(ctx: WriteCtx, stripePaymentIntentId: string): bigint {
  let total = 0n;
  for (const refund of ctx.db.stripeRefund.byPaymentIntent.filter(
    stripePaymentIntentId
  ))
    if (refund.status !== 'failed' && refund.status !== 'canceled')
      total += refund.amount;
  return total;
}

export function upsertPayment(
  ctx: WriteCtx,
  now: ModuleTimestamp,
  args: {
    stripePaymentIntentId: string;
    stripeCustomerId: string | undefined;
    stripeInvoiceId: string | undefined;
    amount: bigint;
    currency: string;
    status: string;
    createdUnix: bigint;
    metadataJson: string | undefined;
    orgId: string | undefined;
    userId: string | undefined;
  }
) {
  const existing = ctx.db.stripePayment.stripePaymentIntentId.find(
    args.stripePaymentIntentId
  );
  const row = {
    stripePaymentIntentId: args.stripePaymentIntentId,
    stripeCustomerId: args.stripeCustomerId ?? existing?.stripeCustomerId,
    stripeInvoiceId: args.stripeInvoiceId ?? existing?.stripeInvoiceId,
    amount: args.amount,
    amountRefunded: refundedAmount(ctx, args.stripePaymentIntentId),
    currency: args.currency,
    status: args.status,
    createdUnix: args.createdUnix,
    metadataJson: args.metadataJson ?? existing?.metadataJson,
    orgId: args.orgId ?? existing?.orgId,
    userId: args.userId ?? existing?.userId,
    insertedAt: existing?.insertedAt ?? now,
    updatedAt: now,
  };

  if (!existing) {
    ctx.db.stripePayment.insert(row);
    return;
  }
  ctx.db.stripePayment.stripePaymentIntentId.update(row);
}

export function upsertInvoice(
  ctx: WriteCtx,
  now: ModuleTimestamp,
  args: {
    stripeInvoiceId: string;
    stripeCustomerId: string;
    stripeSubscriptionId: string | undefined;
    status: string;
    amountDue: bigint;
    amountPaid: bigint;
    createdUnix: bigint;
    orgId: string | undefined;
    userId: string | undefined;
    eventCreatedUnix: bigint;
  }
) {
  const existing = ctx.db.stripeInvoice.stripeInvoiceId.find(
    args.stripeInvoiceId
  );
  const row = {
    stripeInvoiceId: args.stripeInvoiceId,
    stripeCustomerId: args.stripeCustomerId,
    stripeSubscriptionId:
      args.stripeSubscriptionId ?? existing?.stripeSubscriptionId,
    status: args.status,
    amountDue: args.amountDue,
    amountPaid: args.amountPaid,
    createdUnix: args.createdUnix,
    orgId: args.orgId ?? existing?.orgId,
    userId: args.userId ?? existing?.userId,
    eventCreatedUnix: args.eventCreatedUnix,
    insertedAt: existing?.insertedAt ?? now,
    updatedAt: now,
  };

  if (!existing) {
    ctx.db.stripeInvoice.insert(row);
    return;
  }
  ctx.db.stripeInvoice.stripeInvoiceId.update(row);
}

export function updateWebhookStatus(
  ctx: ReducerModuleCtx,
  eventId: string,
  status: WebhookEventStatusValue,
  errorMessage: string | undefined
) {
  const existing = ctx.db.stripeWebhookEvent.eventId.find(eventId);
  if (!existing) return;

  const isTerminal =
    status.tag === 'Processed' ||
    status.tag === 'Ignored' ||
    status.tag === 'Failed';
  const updated = {
    ...existing,
    status,
    errorMessage,
    processedAt: isTerminal ? ctx.timestamp : existing.processedAt,
  };

  ctx.db.stripeWebhookEvent.eventId.update(updated);
}

export function metadataInfoFromRecord(
  metadata: Record<string, string> | null | undefined
): {
  metadataJson: string | undefined;
  orgId: string | undefined;
  userId: string | undefined;
} {
  if (!metadata)
    return { metadataJson: undefined, orgId: undefined, userId: undefined };
  return {
    metadataJson: toJsonString(metadata),
    orgId: metadata.orgId,
    userId: metadata.userId,
  };
}

export function unixSeconds(timestamp: ModuleTimestamp): bigint {
  return timestamp.microsSinceUnixEpoch / 1_000_000n;
}

export function toBigIntOrZero(n: number | undefined | null): bigint {
  return n === undefined || n === null ? 0n : BigInt(n);
}

export function toBigIntOrUndefined(
  n: number | undefined | null
): bigint | undefined {
  return n === undefined || n === null ? undefined : BigInt(n);
}

const HANDLED_EVENT_TYPES: ReadonlySet<string> = new Set(
  vStripeEvent.options.map(option => option.entries.type.literal)
);

export function applyStripeEvent(
  ctx: ReducerModuleCtx,
  payloadJson: string,
  refreshTies = false
): { status: WebhookEventStatusValue; error: string | undefined } {
  const parsedJson = safeJsonParse(payloadJson);
  if (parsedJson === undefined) {
    return { status: WebhookEventStatus.Failed, error: 'invalid JSON payload' };
  }

  const result = v.safeParse(vStripeEvent, parsedJson);
  if (!result.success) {
    // Distinguish unhandled type (ignore) from handled-but-malformed (fail).
    const eventTypeRaw =
      typeof parsedJson === 'object' && parsedJson !== null
        ? (parsedJson as Record<string, unknown>).type
        : undefined;
    const isHandledType =
      typeof eventTypeRaw === 'string' && HANDLED_EVENT_TYPES.has(eventTypeRaw);
    if (!isHandledType) {
      return { status: WebhookEventStatus.Ignored, error: undefined };
    }
    return {
      status: WebhookEventStatus.Failed,
      error: `payload validation failed: ${summarizeIssues(result.issues)}`,
    };
  }

  return {
    status: dispatchEvent(ctx, result.output, refreshTies),
    error: undefined,
  };
}

type ParsedInvoiceObject = Extract<
  ParsedStripeEvent,
  { type: 'invoice.paid' }
>['data']['object'];

function invoiceSubscriptionId(obj: ParsedInvoiceObject): string | undefined {
  const legacy =
    obj.subscription === undefined
      ? null
      : extractExpandableIdOrNull(obj.subscription);
  const parent = obj.parent?.subscription_details?.subscription;
  return (
    legacy ?? (parent === undefined ? undefined : extractExpandableId(parent))
  );
}

function syncInvoiceEvent(
  ctx: ReducerModuleCtx,
  obj: ParsedInvoiceObject,
  status: string,
  eventCreatedUnix: bigint
): WebhookEventStatusValue {
  const existing = ctx.db.stripeInvoice.stripeInvoiceId.find(obj.id);
  if (
    existing &&
    isStale(
      {
        createdUnix: existing.eventCreatedUnix,
        rank: invoiceStatusRank(existing.status),
      },
      { createdUnix: eventCreatedUnix, rank: invoiceStatusRank(status) }
    )
  )
    return WebhookEventStatus.Ignored;
  const payloadCustomerId = extractExpandableIdOrNull(obj.customer);
  const customerId = existing?.stripeCustomerId ?? payloadCustomerId;
  if (customerId === null) return WebhookEventStatus.Failed;
  const subscriptionId =
    existing?.stripeSubscriptionId ?? invoiceSubscriptionId(obj);
  const subscription = subscriptionId
    ? ctx.db.stripeSubscription.stripeSubscriptionId.find(subscriptionId)
    : undefined;
  // Invoice events can arrive before the subscription. From 2025-03-31.basil
  // the invoice carries the subscription's metadata.
  const subscriptionMetadata = obj.parent?.subscription_details?.metadata;
  const orgId =
    existing?.orgId ?? subscription?.orgId ?? subscriptionMetadata?.orgId;
  const userId =
    existing?.userId ?? subscription?.userId ?? subscriptionMetadata?.userId;
  fillPaymentsFromInvoice(ctx, {
    stripeInvoiceId: obj.id,
    stripeCustomerId: customerId,
    orgId,
    userId,
  });
  upsertInvoice(ctx, ctx.timestamp, {
    stripeInvoiceId: obj.id,
    stripeCustomerId: customerId,
    stripeSubscriptionId: subscriptionId,
    status,
    amountDue: toBigIntOrUndefined(obj.amount_due) ?? existing?.amountDue ?? 0n,
    amountPaid:
      toBigIntOrUndefined(obj.amount_paid) ?? existing?.amountPaid ?? 0n,
    createdUnix:
      toBigIntOrUndefined(obj.created) ?? existing?.createdUnix ?? 0n,
    orgId,
    userId,
    eventCreatedUnix,
  });
  return WebhookEventStatus.Processed;
}

function dispatchEvent(
  ctx: ReducerModuleCtx,
  event: ParsedStripeEvent,
  refreshTies: boolean
): WebhookEventStatusValue {
  const eventCreatedUnix = BigInt(event.created);
  switch (event.type) {
    case 'customer.deleted': {
      const obj = event.data.object;
      const meta = metadataInfoFromRecord(obj.metadata);
      upsertCustomerRow(ctx, ctx.timestamp, {
        stripeCustomerId: obj.id,
        email: obj.email,
        name: obj.name,
        metadataJson: meta.metadataJson,
        userId: meta.userId,
        eventCreatedUnix,
        deleted: true,
      });
      return WebhookEventStatus.Processed;
    }
    case 'customer.created':
    case 'customer.updated': {
      const obj = event.data.object;
      const existing = ctx.db.stripeCustomer.stripeCustomerId.find(obj.id);
      const meta = metadataInfoFromRecord(obj.metadata);
      if (existing?.deleted) {
        // A late creation event can identify a deleted customer without reviving it.
        if (!existing.userId && meta.userId) {
          ctx.db.stripeCustomer.stripeCustomerId.update({
            ...existing,
            userId: meta.userId,
            metadataJson: existing.metadataJson ?? meta.metadataJson,
            updatedAt: ctx.timestamp,
          });
        }
        return WebhookEventStatus.Ignored;
      }
      if (existing && eventCreatedUnix < existing.eventCreatedUnix)
        return WebhookEventStatus.Ignored;
      upsertCustomerRow(ctx, ctx.timestamp, {
        stripeCustomerId: obj.id,
        email: obj.email,
        name: obj.name,
        metadataJson: meta.metadataJson,
        userId: meta.userId,
        eventCreatedUnix,
      });
      return WebhookEventStatus.Processed;
    }
    case 'customer.subscription.created':
    case 'customer.subscription.updated':
    case 'customer.subscription.deleted': {
      const obj = event.data.object;
      const status =
        event.type === 'customer.subscription.deleted'
          ? 'canceled'
          : obj.status;
      const existing = ctx.db.stripeSubscription.stripeSubscriptionId.find(
        obj.id
      );
      if (
        existing &&
        isStale(
          {
            createdUnix: existing.eventCreatedUnix,
            rank: subscriptionStatusRank(existing.status),
          },
          {
            createdUnix: eventCreatedUnix,
            rank: subscriptionStatusRank(status),
          }
        )
      )
        return WebhookEventStatus.Ignored;
      // Stripe event times are whole seconds, so a tie cannot be ordered from
      // the payloads. The HTTP route re-reads the subscription instead.
      if (
        refreshTies &&
        existing?.eventCreatedUnix === eventCreatedUnix &&
        subscriptionStatusRank(existing.status) ===
          subscriptionStatusRank(status)
      )
        return WebhookEventStatus.Received;
      const customerId = extractExpandableId(obj.customer);
      const firstItem = obj.items?.data[0];
      const currentPeriodEnd =
        toBigIntOrUndefined(firstItem?.current_period_end) ??
        toBigIntOrUndefined(obj.current_period_end) ??
        0n;
      const cancelAtUnix = toBigIntOrUndefined(obj.cancel_at);
      const cancelAtPeriodEnd =
        obj.cancel_at_period_end ||
        deriveCancelAtPeriodEnd(cancelAtUnix, currentPeriodEnd);
      const meta = metadataInfoFromRecord(obj.metadata);
      upsertSubscriptionRow(ctx, ctx.timestamp, {
        stripeSubscriptionId: obj.id,
        stripeCustomerId: customerId,
        status,
        currentPeriodEndUnix: currentPeriodEnd,
        cancelAtPeriodEnd,
        cancelAtUnix,
        quantity: toBigIntOrUndefined(firstItem?.quantity),
        priceId: firstItem?.price?.id,
        metadataJson: meta.metadataJson,
        orgId: meta.orgId,
        userId: meta.userId,
        eventCreatedUnix,
      });
      return WebhookEventStatus.Processed;
    }
    case 'checkout.session.completed':
    case 'checkout.session.async_payment_succeeded':
    case 'checkout.session.async_payment_failed': {
      const obj = event.data.object;
      // Stripe reports a failed delayed payment as `unpaid`, the same as a
      // pending one, so the failure is recorded as `failed`.
      const paymentStatus =
        event.type === 'checkout.session.async_payment_failed'
          ? 'failed'
          : obj.payment_status;
      const existing =
        ctx.db.stripeCheckoutSession.stripeCheckoutSessionId.find(obj.id);
      if (
        existing &&
        isStale(
          {
            createdUnix: existing.eventCreatedUnix,
            rank: checkoutPaymentStatusRank(existing.paymentStatus),
          },
          {
            createdUnix: eventCreatedUnix,
            rank: checkoutPaymentStatusRank(paymentStatus),
          }
        )
      )
        return WebhookEventStatus.Ignored;
      const meta = metadataInfoFromRecord(obj.metadata);
      const customerId =
        obj.customer === undefined
          ? undefined
          : (extractExpandableIdOrNull(obj.customer) ?? undefined);
      upsertCheckoutSession(ctx, ctx.timestamp, {
        stripeCheckoutSessionId: obj.id,
        stripeCustomerId: customerId,
        status: obj.status ?? 'complete',
        paymentStatus,
        mode: obj.mode ?? 'payment',
        metadataJson: meta.metadataJson,
        eventCreatedUnix,
      });
      return WebhookEventStatus.Processed;
    }
    case 'invoice.created': {
      const obj = event.data.object;
      return syncInvoiceEvent(
        ctx,
        obj,
        obj.status ?? 'draft',
        eventCreatedUnix
      );
    }
    case 'invoice.finalized':
    case 'invoice.updated':
    case 'invoice.payment_failed': {
      const obj = event.data.object;
      return syncInvoiceEvent(ctx, obj, obj.status ?? 'open', eventCreatedUnix);
    }
    case 'invoice.paid':
    case 'invoice.payment_succeeded': {
      const obj = event.data.object;
      return syncInvoiceEvent(ctx, obj, obj.status ?? 'paid', eventCreatedUnix);
    }
    case 'invoice_payment.paid': {
      // API versions from 2025-03-31.basil link invoice payments here instead
      // of `payment_intent.invoice`.
      const obj = event.data.object;
      if (obj.payment.payment_intent === undefined)
        return WebhookEventStatus.Ignored;
      const paymentIntentId = extractExpandableId(obj.payment.payment_intent);
      const invoiceId = extractExpandableId(obj.invoice);
      const existing =
        ctx.db.stripePayment.stripePaymentIntentId.find(paymentIntentId);
      const invoice = ctx.db.stripeInvoice.stripeInvoiceId.find(invoiceId);
      upsertPayment(ctx, ctx.timestamp, {
        stripePaymentIntentId: paymentIntentId,
        stripeCustomerId: invoice?.stripeCustomerId,
        stripeInvoiceId: invoiceId,
        amount: existing?.amount ?? toBigIntOrZero(obj.amount_paid),
        currency: existing?.currency ?? obj.currency,
        status: 'succeeded',
        createdUnix: existing?.createdUnix ?? BigInt(obj.created),
        metadataJson: undefined,
        orgId: invoice?.orgId,
        userId: invoice?.userId,
      });
      return WebhookEventStatus.Processed;
    }
    case 'payment_intent.succeeded':
    case 'payment_intent.payment_failed': {
      const obj = event.data.object;
      const existing = ctx.db.stripePayment.stripePaymentIntentId.find(obj.id);
      if (
        event.type === 'payment_intent.payment_failed' &&
        existing?.status === 'succeeded'
      ) {
        return WebhookEventStatus.Ignored;
      }
      const invoiceId =
        obj.invoice === undefined
          ? undefined
          : (extractExpandableIdOrNull(obj.invoice) ?? undefined);
      const customerId =
        obj.customer === undefined
          ? null
          : extractExpandableIdOrNull(obj.customer);
      const meta = metadataInfoFromRecord(obj.metadata);
      const invoice = invoiceId
        ? ctx.db.stripeInvoice.stripeInvoiceId.find(invoiceId)
        : undefined;
      upsertPayment(ctx, ctx.timestamp, {
        stripePaymentIntentId: obj.id,
        stripeCustomerId: customerId ?? invoice?.stripeCustomerId,
        stripeInvoiceId: invoiceId,
        amount: toBigIntOrZero(obj.amount),
        currency: obj.currency ?? 'unknown',
        status:
          obj.status ??
          (event.type === 'payment_intent.succeeded'
            ? 'succeeded'
            : 'requires_payment_method'),
        createdUnix: toBigIntOrZero(obj.created),
        metadataJson: meta.metadataJson,
        orgId: meta.orgId ?? invoice?.orgId,
        userId: meta.userId ?? invoice?.userId,
      });
      return WebhookEventStatus.Processed;
    }
    case 'refund.created':
    case 'refund.updated':
    case 'refund.failed':
    case 'charge.refund.updated': {
      const obj = event.data.object;
      const paymentIntentId =
        obj.payment_intent === undefined
          ? null
          : extractExpandableIdOrNull(obj.payment_intent);
      if (paymentIntentId === null) return WebhookEventStatus.Ignored;
      const status =
        event.type === 'refund.failed' ? 'failed' : (obj.status ?? 'pending');
      const existing = ctx.db.stripeRefund.stripeRefundId.find(obj.id);
      if (
        existing &&
        isStale(
          {
            createdUnix: existing.eventCreatedUnix,
            rank: refundStatusRank(existing.status),
          },
          { createdUnix: eventCreatedUnix, rank: refundStatusRank(status) }
        )
      )
        return WebhookEventStatus.Ignored;
      const row = {
        stripeRefundId: obj.id,
        stripePaymentIntentId: paymentIntentId,
        amount: BigInt(obj.amount),
        currency: obj.currency,
        status,
        eventCreatedUnix,
        insertedAt: existing?.insertedAt ?? ctx.timestamp,
        updatedAt: ctx.timestamp,
      };
      if (existing) ctx.db.stripeRefund.stripeRefundId.update(row);
      else ctx.db.stripeRefund.insert(row);
      const payment =
        ctx.db.stripePayment.stripePaymentIntentId.find(paymentIntentId);
      if (payment)
        ctx.db.stripePayment.stripePaymentIntentId.update({
          ...payment,
          amountRefunded: refundedAmount(ctx, paymentIntentId),
          updatedAt: ctx.timestamp,
        });
      return WebhookEventStatus.Processed;
    }
    default:
      return assertExhaustive(event);
  }
}

export function callStripe(
  ctx: Pick<ProcedureModuleCtx, 'http'>,
  args: {
    method: string;
    path: string;
    secretKey: string;
    stripeVersion: string | undefined;
    formBody: string | undefined;
    idempotencyKey: string | undefined;
  }
) {
  let request;
  try {
    request = buildStripeHttpRequest(args);
  } catch (error) {
    throw new SenderError(
      error instanceof Error ? error.message : errors.requestInvalid
    );
  }
  const response = ctx.http.fetch(request.url, {
    method: request.method,
    headers: request.headers,
    body: request.body,
  });
  return {
    status: response.status,
    body: response.text(),
  };
}

export function createCustomerInStripeAndSync(
  ctx: ProcedureModuleCtx,
  args: {
    secretKey: string;
    stripeVersion: string | undefined;
    email: string | undefined;
    name: string | undefined;
    metadataJson: string | undefined;
    idempotencyKey: string | undefined;
  }
): string {
  const formPairs: Array<[string, string | undefined]> = [
    ['email', args.email],
    ['name', args.name],
  ];
  for (const [k, v] of metadataJsonToFormPairs('metadata', args.metadataJson)) {
    formPairs.push([k, v]);
  }

  const result = callStripe(ctx, {
    method: 'POST',
    path: '/v1/customers',
    secretKey: args.secretKey,
    stripeVersion: args.stripeVersion,
    idempotencyKey: args.idempotencyKey
      ? `create_customer_${args.idempotencyKey}`
      : undefined,
    formBody: formPairsToBody(formPairs),
  });
  if (result.status < 200 || result.status >= 300) {
    throwSenderError(
      `${errors.createCustomerFailed}:${result.status}${stripeErrorSuffix(result.body)}`
    );
  }

  const parsedBody = safeJsonParse(result.body);
  const idResult = v.safeParse(vStripeIdResponse, parsedBody);
  if (!idResult.success) {
    throwSenderError(
      `${errors.createCustomerInvalidResponse}:${summarizeIssues(idResult.issues)}`
    );
  }
  const customerId = idResult.output.id;

  const details = coerceMetadataFromJson(args.metadataJson);
  ctx.withTx(tx => {
    upsertCustomerRow(tx, ctx.timestamp, {
      stripeCustomerId: customerId,
      email: args.email,
      name: args.name,
      metadataJson: details.metadataJson,
      userId: details.userId,
    });
  });
  return customerId;
}

const verifiedEvent = v.object({
  id: v.pipe(
    v.string(),
    v.minLength(1),
    v.maxLength(MAX_WEBHOOK_METADATA_LENGTH)
  ),
  type: v.pipe(
    v.string(),
    v.minLength(1),
    v.maxLength(MAX_WEBHOOK_METADATA_LENGTH)
  ),
  created: v.number(),
  livemode: v.optional(v.boolean(), false),
  data: v.object({ object: v.record(v.string(), v.unknown()) }),
});

export type VerifiedStripeEvent = v.InferOutput<typeof verifiedEvent>;

/**
 * Verifies a signed Stripe payload, stores it once by event ID, and applies it.
 * `onEvent` runs in the same transaction when the event is processed or
 * ignored; repeated processed or ignored events skip it. With `refreshTies`, a
 * subscription event that ties the stored row is left `Received` for
 * `applyRefreshedSubscription`.
 */
export function ingestWebhookPayload(
  ctx: ReducerModuleCtx,
  payloadJson: string,
  signatureHeader: string | undefined,
  onEvent?: (event: VerifiedStripeEvent) => void,
  refreshTies = false
):
  | { code: string; httpStatus: number }
  | {
      event: VerifiedStripeEvent;
      status: WebhookEventStatusValue;
      error: string | undefined;
    } {
  if (new TextEncoder().encode(payloadJson).length > MAX_WEBHOOK_BODY_LENGTH)
    return { code: errors.webhookPayloadTooLarge, httpStatus: 413 };
  if ((signatureHeader?.length ?? 0) > MAX_WEBHOOK_HEADER_LENGTH)
    return { code: errors.webhookSignatureTooLarge, httpStatus: 431 };
  const secret = ctx.db.stripeConfig.singleton.find(true)?.webhookSigningSecret;
  if (!secret)
    return { code: errors.webhookSecretNotConfigured, httpStatus: 503 };
  const signature = verifyStripeSignature({
    rawBody: payloadJson,
    signatureHeader: signatureHeader ?? '',
    secret,
    nowSeconds: Number(unixSeconds(ctx.timestamp)),
  });
  if (!signature.ok) {
    return {
      code: `${errors.webhookSignatureMismatch}:${signature.reason}`,
      httpStatus: 401,
    };
  }
  const parsed = v.safeParse(verifiedEvent, safeJsonParse(payloadJson));
  if (!parsed.success)
    return { code: errors.webhookMetadataInvalid, httpStatus: 400 };

  const existing = ctx.db.stripeWebhookEvent.eventId.find(parsed.output.id);
  if (
    existing &&
    (existing.status.tag === 'Processed' || existing.status.tag === 'Ignored')
  ) {
    return {
      event: parsed.output,
      status: existing.status,
      error: existing.errorMessage,
    };
  }
  if (!existing) {
    ctx.db.stripeWebhookEvent.insert({
      eventId: parsed.output.id,
      eventType: parsed.output.type,
      livemode: parsed.output.livemode,
      payloadJson,
      status: WebhookEventStatus.Received,
      errorMessage: undefined,
      receivedAt: ctx.timestamp,
      processedAt: undefined,
    });
  }
  // A redelivery retries the stored payload.
  const event = existing
    ? v.parse(verifiedEvent, JSON.parse(existing.payloadJson))
    : parsed.output;
  const outcome = applyStripeEvent(
    ctx,
    existing?.payloadJson ?? payloadJson,
    refreshTies
  );
  if (outcome.status.tag === 'Processed' || outcome.status.tag === 'Ignored')
    onEvent?.(event);
  updateWebhookStatus(ctx, event.id, outcome.status, outcome.error);
  return { event, ...outcome };
}

export function syncSubscriptionObject(
  ctx: WriteCtx,
  stripeSubscription: JsonRecord,
  eventCreatedUnix?: bigint
): boolean {
  const subscriptionId = maybeString(stripeSubscription.id);
  const customerId = maybeId(stripeSubscription.customer);
  const status = maybeString(stripeSubscription.status);
  if (!subscriptionId || !customerId || !status) {
    throwSenderError(errors.subscriptionPayloadMissingFields);
  }

  const items = isRecord(stripeSubscription.items)
    ? stripeSubscription.items
    : undefined;
  const firstItem = Array.isArray(items?.data) ? items.data[0] : undefined;
  const first = isRecord(firstItem) ? firstItem : undefined;
  const price = isRecord(first?.price) ? first.price : undefined;

  const currentPeriodEnd =
    maybeBigIntFromUnknown(first?.current_period_end) ??
    maybeBigIntFromUnknown(stripeSubscription.current_period_end) ??
    0n;
  const cancelAtUnix = maybeBigIntFromUnknown(stripeSubscription.cancel_at);
  const cancelAtPeriodEnd =
    maybeBoolean(stripeSubscription.cancel_at_period_end) ||
    deriveCancelAtPeriodEnd(cancelAtUnix, currentPeriodEnd);
  const meta = metadataInfo(stripeSubscription.metadata);

  const existing =
    ctx.db.stripeSubscription.stripeSubscriptionId.find(subscriptionId);
  if (
    existing &&
    isStale(
      {
        createdUnix: existing.eventCreatedUnix,
        rank: subscriptionStatusRank(existing.status),
      },
      {
        createdUnix: eventCreatedUnix ?? existing.eventCreatedUnix,
        rank: subscriptionStatusRank(status),
      }
    )
  )
    return false;
  upsertSubscriptionRow(ctx, ctx.timestamp, {
    stripeSubscriptionId: subscriptionId,
    stripeCustomerId: customerId,
    status,
    currentPeriodEndUnix: currentPeriodEnd,
    cancelAtPeriodEnd,
    cancelAtUnix,
    quantity: maybeBigIntFromUnknown(first?.quantity),
    priceId: maybeString(price?.id),
    metadataJson: meta.metadataJson,
    orgId: meta.orgId,
    userId: meta.userId,
    eventCreatedUnix,
  });
  return true;
}

/** Applies the subscription read from Stripe for an event left `Received`. */
export function applyRefreshedSubscription(
  ctx: ReducerModuleCtx,
  event: VerifiedStripeEvent,
  stripeSubscription: JsonRecord,
  onEvent?: (event: VerifiedStripeEvent) => void
): { status: WebhookEventStatusValue; error: string | undefined } {
  const row = ctx.db.stripeWebhookEvent.eventId.find(event.id);
  if (row && row.status.tag !== 'Received')
    return { status: row.status, error: row.errorMessage };
  const status = syncSubscriptionObject(
    ctx,
    stripeSubscription,
    BigInt(event.created)
  )
    ? WebhookEventStatus.Processed
    : WebhookEventStatus.Ignored;
  onEvent?.(event);
  updateWebhookStatus(ctx, event.id, status, undefined);
  return { status, error: undefined };
}

const ingestStripeWebhookArgs = {
  eventId: t.string(),
  eventType: t.string(),
  livemode: t.bool(),
  payloadJson: t.string(),
  signatureHeader: t.option(t.string()),
};
export const ingestStripeWebhook: ReducerExport<
  typeof spacetimedb.schemaType,
  typeof ingestStripeWebhookArgs
> = spacetimedb.reducer(
  ingestStripeWebhookArgs,
  (ctx, { eventId, eventType, livemode, payloadJson, signatureHeader }) => {
    const result = ingestWebhookPayload(ctx, payloadJson, signatureHeader);
    if ('code' in result) throwSenderError(result.code);
    if (
      eventId !== result.event.id ||
      eventType !== result.event.type ||
      livemode !== result.event.livemode
    ) {
      throwSenderError(errors.webhookMetadataMismatch);
    }
    // A Failed event row commits so it can be read and replayed.
  }
);

const replayWebhookEventArgs = { eventId: t.string() };
export const replayWebhookEvent: ReducerExport<
  typeof spacetimedb.schemaType,
  typeof replayWebhookEventArgs
> = spacetimedb.reducer(replayWebhookEventArgs, (ctx, { eventId }) => {
  // Administrators may run this operation over stored events.
  requireAdmin(ctx, ctx.sender);
  const event = ctx.db.stripeWebhookEvent.eventId.find(eventId);
  if (!event) throwSenderError(errors.webhookEventNotFound);
  const outcome = applyStripeEvent(ctx, event.payloadJson);
  updateWebhookStatus(ctx, eventId, outcome.status, outcome.error);
});

const pruneWebhookEventsArgs: {
  arg: typeof stripeWebhookPruneTickTable.rowType;
} = { arg: stripeWebhookPruneTickTable.rowType };
export const pruneWebhookEvents: ReducerExport<
  typeof spacetimedb.schemaType,
  typeof pruneWebhookEventsArgs
> = spacetimedb.reducer(
  { onSchedule: stripeWebhookPruneTickTable },
  pruneWebhookEventsArgs,
  ctx => {
    if (!ctx.senderAuth.isInternal) throwSenderError(errors.notAuthorized);
    const cutoff = new Timestamp(
      ctx.timestamp.microsSinceUnixEpoch - WEBHOOK_EVENT_RETENTION_MICROS
    );
    const expired = takeRows(
      ctx.db.stripeWebhookEvent.byReceivedAt.filter(
        new Range(undefined, { tag: 'excluded', value: cutoff })
      ),
      WEBHOOK_PRUNE_BATCH
    );
    for (const row of expired) ctx.db.stripeWebhookEvent.delete(row);
    if (expired.length === WEBHOOK_PRUNE_BATCH) {
      ctx.db.stripeWebhookPruneTick.insert({
        scheduledId: 0n,
        scheduledAt: ScheduleAt.time(
          ctx.timestamp.microsSinceUnixEpoch + 1_000_000n
        ),
      });
    }
  }
);
