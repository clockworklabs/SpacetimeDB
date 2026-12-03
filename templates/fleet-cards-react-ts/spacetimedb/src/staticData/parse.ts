import { SenderError } from 'spacetimedb/server';

export function fail(message: string): never {
  throw new SenderError(message);
}

export function record(value: unknown, name: string) {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    fail(`${name} must be an object`);
  }
  return value as Record<string, unknown>;
}

export function only(
  value: Record<string, unknown>,
  name: string,
  keys: readonly string[]
) {
  const unknown = Object.keys(value).find(key => !keys.includes(key));
  if (unknown) fail(`${name} has an unknown field ${unknown}`);
  return value;
}

export function list(value: unknown, name: string) {
  if (!Array.isArray(value)) fail(`${name} must be a list`);
  return value as unknown[];
}

export function text(value: unknown, name: string) {
  if (typeof value !== 'string' || value.trim() === '') {
    fail(`${name} must be text`);
  }
  return value;
}

export function whole(value: unknown, name: string, min = 0, max = 255) {
  if (
    !Number.isInteger(value) ||
    (value as number) < min ||
    (value as number) > max
  ) {
    fail(`${name} must be a whole number from ${min} to ${max}`);
  }
  return value as number;
}

export function seconds(value: unknown, name: string) {
  if (typeof value !== 'number' || !(value >= 0)) {
    fail(`${name} must be a number of seconds`);
  }
  return value;
}

export function code<T extends number>(
  value: unknown,
  name: string,
  codes: Record<string, T>,
  max = 255
) {
  whole(value, name, 1, max);
  if (!Object.values(codes).includes(value as T)) {
    fail(`${name}: ${value} is not a known code`);
  }
  return value as T;
}

export function oneOf<T extends string>(
  value: unknown,
  name: string,
  options: readonly T[]
) {
  if (!options.includes(value as T)) {
    fail(`${name} must be one of ${options.join(', ')}`);
  }
  return value as T;
}
