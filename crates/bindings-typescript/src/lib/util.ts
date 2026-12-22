import type { AlgebraicType } from './algebraic_type.ts';
import type { Typespace } from './autogen/types.ts';
import BinaryReader from './binary_reader.ts';
import BinaryWriter from './binary_writer.ts';
import type { ParamsObj } from './reducers.ts';
import type { ColumnBuilder, TypeBuilder } from './type_builders.ts';
import type { CamelCase, SnakeCase } from './type_util.ts';

export function deepEqual(obj1: unknown, obj2: unknown): boolean {
  if (obj1 === obj2) return true;
  if (
    typeof obj1 !== 'object' ||
    obj1 === null ||
    typeof obj2 !== 'object' ||
    obj2 === null
  ) {
    return false;
  }

  let firstKey = 0;
  if (obj1 instanceof Uint8Array && obj2 instanceof Uint8Array) {
    if (obj1.length !== obj2.length) return false;
    for (let i = 0; i < obj1.length; i++) {
      if (obj1[i] !== obj2[i]) return false;
    }
    // Typed-array indices precede other enumerable keys and are already equal.
    firstKey = obj1.length;
  }

  const keys1 = Object.keys(obj1);
  const keys2 = Object.keys(obj2);
  if (keys1.length !== keys2.length) return false;

  const values1 = obj1 as Record<string, unknown>;
  const values2 = obj2 as Record<string, unknown>;
  for (let i = firstKey; i < keys1.length; i++) {
    const key = keys1[i];
    if (
      !Object.prototype.propertyIsEnumerable.call(obj2, key) ||
      !deepEqual(values1[key], values2[key])
    ) {
      return false;
    }
  }
  return true;
}

const HEX_DIGITS = '0123456789abcdef';

// Pre-rendered two-character hex representation for every byte value.
const HEX_BYTE_STRINGS: readonly string[] = Array.from(
  { length: 256 },
  (_, byte) => HEX_DIGITS[byte >> 4] + HEX_DIGITS[byte & 0x0f]
);

// Lookup table mapping ASCII character codes to their nibble value, or -1 for
// anything that is not a hexadecimal digit.
const HEX_NIBBLE_VALUES = new Int8Array(128).fill(-1);
for (let i = 0; i < 10; i++) {
  HEX_NIBBLE_VALUES[0x30 + i] = i; // '0'..'9'
}
for (let i = 0; i < 6; i++) {
  HEX_NIBBLE_VALUES[0x41 + i] = 10 + i; // 'A'..'F'
  HEX_NIBBLE_VALUES[0x61 + i] = 10 + i; // 'a'..'f'
}

function hexNibbleAt(str: string, index: number): number {
  const code = str.charCodeAt(index);
  const value = code < HEX_NIBBLE_VALUES.length ? HEX_NIBBLE_VALUES[code] : -1;
  if (value < 0) {
    throw new Error(
      `Invalid hex string: unexpected character ${JSON.stringify(str[index])} at index ${index}`
    );
  }
  return value;
}

/**
 * Format a little-endian byte array as a big-endian hexadecimal string.
 *
 * Does not mutate `array`.
 */
export function uint8ArrayToHexString(array: Uint8Array): string {
  let result = '';
  for (let i = array.length - 1; i >= 0; i--) {
    result += HEX_BYTE_STRINGS[array[i]];
  }
  return result;
}

export function uint8ArrayToU128(array: Uint8Array): bigint {
  if (array.length != 16) {
    throw new Error(`Uint8Array is not 16 bytes long: ${array}`);
  }
  return new BinaryReader(array).readU128();
}

export function uint8ArrayToU256(array: Uint8Array): bigint {
  if (array.length != 32) {
    throw new Error(`Uint8Array is not 32 bytes long: [${array}]`);
  }
  return new BinaryReader(array).readU256();
}

/**
 * Parse a hexadecimal string (with an optional `0x` prefix) into a
 * little-endian byte array.
 *
 * Throws if the string has an odd number of digits or contains any character
 * that is not a hexadecimal digit.
 */
export function hexStringToUint8Array(str: string): Uint8Array {
  let offset = 0;
  if (
    str.length >= 2 &&
    str.charCodeAt(0) === 0x30 &&
    (str.charCodeAt(1) === 0x78 || str.charCodeAt(1) === 0x58)
  ) {
    offset = 2;
  }
  const hexLength = str.length - offset;
  if (hexLength % 2 !== 0) {
    throw new Error(
      `Invalid hex string: expected an even number of hex digits, got ${hexLength}`
    );
  }
  const byteLength = hexLength / 2;
  const data = new Uint8Array(byteLength);
  for (let byteIndex = 0; byteIndex < byteLength; byteIndex++) {
    const high = hexNibbleAt(str, offset + byteIndex * 2);
    const low = hexNibbleAt(str, offset + byteIndex * 2 + 1);
    data[byteLength - 1 - byteIndex] = (high << 4) | low;
  }
  return data;
}

export function hexStringToU128(str: string): bigint {
  return uint8ArrayToU128(hexStringToUint8Array(str));
}

export function hexStringToU256(str: string): bigint {
  return uint8ArrayToU256(hexStringToUint8Array(str));
}

export function u128ToUint8Array(data: bigint): Uint8Array {
  const writer = new BinaryWriter(16);
  writer.writeU128(data);
  return writer.getBuffer();
}

function bigintToHexString(data: bigint, byteLength: number): string {
  const limit = 1n << BigInt(byteLength * 8);
  if (data < 0n || data >= limit) {
    throw new RangeError(
      `Value ${data} is out of range for a ${byteLength}-byte unsigned integer`
    );
  }
  return data.toString(16).padStart(byteLength * 2, '0');
}

export function u128ToHexString(data: bigint): string {
  return bigintToHexString(data, 16);
}

export function u256ToUint8Array(data: bigint): Uint8Array {
  const writer = new BinaryWriter(32);
  writer.writeU256(data);
  return writer.getBuffer();
}

export function u256ToHexString(data: bigint): string {
  return bigintToHexString(data, 32);
}

/**
 * Coerces a value that should be a `bigint` — but may arrive as a `number`
 * or decimal string after passing through JSON — into a `bigint`.
 *
 * Every other type is rejected up front: bare `BigInt()` would silently
 * accept booleans (`true` → `1n`), arrays (`[42]` → `42n`) and empty
 * strings (`'' ` → `0n`), turning malformed payloads into valid-looking
 * ids instead of failing early.
 *
 * @param value The value to coerce
 * @param what Type name used in the error message (e.g. `'ConnectionId'`)
 */
export function coerceToBigInt(value: unknown, what: string): bigint {
  if (typeof value === 'bigint') return value;
  if (typeof value === 'number') return BigInt(value);
  if (typeof value === 'string' && value.trim() !== '') return BigInt(value);
  throw new TypeError(
    `Cannot convert ${typeof value} to ${what}: expected bigint, integer number, or decimal string`
  );
}

/**
 * Converts a string to PascalCase (UpperCamelCase).
 * @param str The string to convert
 * @returns The converted string
 */
export function toPascalCase(s: string): string {
  const str = toCamelCase(s);
  return str.charAt(0).toUpperCase() + str.slice(1);
}

/**
 * Type safe conversion from a string like "some_identifier-name" to "someIdentifierName".
 * @param str The string to convert
 * @returns The converted string
 */
export function toCamelCase<T extends string>(s: T): CamelCase<T> {
  const str = s
    .replace(/[-_]+/g, '_') // collapse runs to a single separator (no backtracking issue)
    .replace(/_([a-zA-Z0-9])/g, (_, c) => c.toUpperCase());
  return (str.charAt(0).toLowerCase() + str.slice(1)) as CamelCase<T>;
}

/** Type safe conversion from a string like "some_Identifier-name" to "some_identifier_name".
 * @param str The string to convert
 * @returns The converted string
 */
export function toSnakeCase<T extends string>(str: T): SnakeCase<T> {
  return str
    .replace(/([A-Z])/g, '_$1') // insert underscores before capitals
    .replace(/[-\s]+/g, '_') // replace spaces and dashes with underscores
    .toLowerCase() as SnakeCase<T>;
}

export function bsatnBaseSize(typespace: Typespace, ty: AlgebraicType): number {
  const assumedArrayLength = 4;
  while (ty.tag === 'Ref') ty = typespace.types[ty.value];
  if (ty.tag === 'Product') {
    let sum = 0;
    for (const { algebraicType: elem } of ty.value.elements) {
      sum += bsatnBaseSize(typespace, elem);
    }
    return sum;
  } else if (ty.tag === 'Sum') {
    let min = Infinity;
    for (const { algebraicType: vari } of ty.value.variants) {
      const vSize = bsatnBaseSize(typespace, vari);
      if (vSize < min) min = vSize;
    }
    if (min === Infinity) min = 0;
    return 4 + min;
  } else if (ty.tag == 'Array') {
    return 4 + assumedArrayLength * bsatnBaseSize(typespace, ty.value);
  }
  return {
    String: 4 + assumedArrayLength,
    Sum: 1,
    Bool: 1,
    I8: 1,
    U8: 1,
    I16: 2,
    U16: 2,
    I32: 4,
    U32: 4,
    F32: 4,
    I64: 8,
    U64: 8,
    F64: 8,
    I128: 16,
    U128: 16,
    I256: 32,
    U256: 32,
  }[ty.tag];
}

export type CoerceTypeBuilder<
  Col extends TypeBuilder<any, any> | ColumnBuilder<any, any, any>,
> = Col extends ColumnBuilder<any, any> ? Col['typeBuilder'] : Col;

export type CoerceParams<Params extends ParamsObj> = {
  [k in keyof Params & string]: CoerceTypeBuilder<Params[k]>;
};

export function coerceParams<Params extends ParamsObj>(
  params: Params
): CoerceParams<Params> {
  return Object.fromEntries(
    Object.entries(params).map(([n, c]) => [
      n,
      'typeBuilder' in c ? c.typeBuilder : c,
    ])
  ) as CoerceParams<Params>;
}

export const hasOwn: <K extends PropertyKey>(
  o: object,
  k: K
) => o is K extends PropertyKey ? { [k in K]: unknown } : never =
  Object.hasOwn as any;
