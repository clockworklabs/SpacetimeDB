import {
  ConnectionId,
  Identity,
  TimeDuration,
  Timestamp,
  Uuid,
} from 'spacetimedb';
import { SenderError } from 'spacetimedb/server';
import { errors, failures } from './errors.js';
import type { WorkflowEvent } from './types.js';

const MAX_RESULT_BYTES = 65_536;

// Matched by field: the server and client bundles have separate class copies.
const SPACETIME_TYPES = [
  ['$timestamp', Timestamp, '__timestamp_micros_since_unix_epoch__'],
  ['$duration', TimeDuration, '__time_duration_micros__'],
  ['$identity', Identity, '__identity__'],
  ['$connectionId', ConnectionId, '__connection_id__'],
  ['$uuid', Uuid, '__uuid__'],
] as const;

export function requireSync(value: unknown): void {
  if (
    typeof (value as { then?: unknown } | null | undefined)?.then === 'function'
  ) {
    throw new SenderError(failures.asyncStep);
  }
}

function serialize(value: unknown): string | undefined {
  requireSync(value);
  return JSON.stringify(
    value,
    function (this: Record<string, unknown>, key: string) {
      // The raw value, before JSON.stringify applies any toJSON method.
      const item = this[key];
      if (item === undefined && Array.isArray(this)) {
        throw new SenderError(`${failures.unsupportedValue}:undefined`);
      }
      if (typeof item === 'bigint') return { $bigint: item.toString() };
      if (typeof item === 'number' && !Number.isFinite(item)) {
        throw new SenderError(`${failures.unsupportedValue}:${item}`);
      }
      if (typeof item === 'function' || typeof item === 'symbol') {
        throw new SenderError(`${failures.unsupportedValue}:${typeof item}`);
      }
      if (item === null || typeof item !== 'object') return item;
      if (Array.isArray(item)) return item;
      const fields = Object.keys(item);
      const proto = Object.getPrototypeOf(item);
      if (proto === Object.prototype || proto === null) {
        // Escape user keys that overlap the tags for saved values.
        if (fields.some(field => field.startsWith('$'))) {
          return {
            $object: Object.entries(item).filter(
              ([, value]) => value !== undefined
            ),
          };
        }
        return item;
      }
      const only = (item as Record<string, unknown>)[fields[0]];
      if (fields.length === 1 && typeof only === 'bigint') {
        const known = SPACETIME_TYPES.find(
          ([, , field]) => field === fields[0]
        );
        if (known) return { [known[0]]: only.toString() };
      }
      if (item instanceof Uint8Array && proto === Uint8Array.prototype) {
        return {
          $bytes: Array.from(item, b => b.toString(16).padStart(2, '0')).join(
            ''
          ),
        };
      }
      throw new SenderError(
        `${failures.unsupportedValue}:${item.constructor?.name ?? 'object'}`
      );
    }
  );
}

export function encodeResult(value: unknown): string | undefined {
  const json = serialize(value);
  if (
    json !== undefined &&
    new TextEncoder().encode(json).byteLength > MAX_RESULT_BYTES
  ) {
    throw new SenderError(failures.resultTooLarge);
  }
  return json;
}

export function decodeResult(json: string | undefined): unknown {
  if (json === undefined || json === '') return undefined;
  return JSON.parse(json, (_key, item) => {
    if (item === null || typeof item !== 'object' || Array.isArray(item)) {
      return item;
    }
    if (Array.isArray(item.$object)) return Object.fromEntries(item.$object);
    if (typeof item.$bigint === 'string') return BigInt(item.$bigint);
    if (typeof item.$bytes === 'string') {
      return Uint8Array.from(item.$bytes.match(/../g) ?? [], (h: string) =>
        parseInt(h, 16)
      );
    }
    for (const [tag, type] of SPACETIME_TYPES) {
      if (typeof item[tag] === 'string') return new type(BigInt(item[tag]));
    }
    return item;
  });
}

export function eventValue<T>(event: WorkflowEvent<T>, value: unknown): T {
  if (!event.validate(value)) throw new SenderError(errors.invalidEvent);
  return value;
}
