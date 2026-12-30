import { describe, expect, test } from 'vitest';
import { ConnectionId, Identity } from '../src';
import {
  hexStringToU128,
  hexStringToU256,
  hexStringToUint8Array,
  uint8ArrayToHexString,
} from '../src/lib/util';

describe('uint8ArrayToHexString', () => {
  test('formats little-endian bytes without mutating input', () => {
    const bytes = new Uint8Array([1, 2, 3]);
    expect(uint8ArrayToHexString(bytes)).toBe('030201');
    expect(Array.from(bytes)).toEqual([1, 2, 3]);
  });

  test('pads single-digit hex bytes and handles empty arrays', () => {
    expect(uint8ArrayToHexString(new Uint8Array([]))).toBe('');
    expect(uint8ArrayToHexString(new Uint8Array([0, 15, 255]))).toBe('ff0f00');
  });

  test('does not mutate a subarray view or its backing buffer', () => {
    const backing = new Uint8Array([9, 1, 2, 3, 8]);
    const view = backing.subarray(1, 4);
    expect(uint8ArrayToHexString(view)).toBe('030201');
    expect(Array.from(backing)).toEqual([9, 1, 2, 3, 8]);
  });
});

describe('hexStringToUint8Array', () => {
  test('parses valid hex strings with or without 0x/0X prefix', () => {
    expect(hexStringToUint8Array('030201')).toEqual(new Uint8Array([1, 2, 3]));
    expect(hexStringToUint8Array('0x030201')).toEqual(
      new Uint8Array([1, 2, 3])
    );
    expect(hexStringToUint8Array('0XFF0f00')).toEqual(
      new Uint8Array([0, 15, 255])
    );
    expect(hexStringToUint8Array('')).toEqual(new Uint8Array([]));
  });

  test('round-trips with uint8ArrayToHexString', () => {
    const samples = [
      new Uint8Array([]),
      new Uint8Array([0]),
      new Uint8Array([0x12, 0x34, 0xab, 0xcd]),
    ];
    for (const sample of samples) {
      expect(hexStringToUint8Array(uint8ArrayToHexString(sample))).toEqual(
        sample
      );
    }
  });

  test.each(['0x123', 'abc', '1'])(
    'rejects odd-length hex string %j',
    input => {
      expect(() => hexStringToUint8Array(input)).toThrow(/even number/i);
    }
  );

  test.each(['0xzz01', '0x1g', '+1', '12 34', '12\n34', '0x0x12'])(
    'rejects non-hex characters in %j',
    input => {
      expect(() => hexStringToUint8Array(input)).toThrow(/non-hex/i);
    }
  );

  test.each(['0x', '0X'])('rejects bare prefix %j', input => {
    expect(() => hexStringToUint8Array(input)).toThrow(/hex digits/i);
  });

  test('Identity and ConnectionId reject malformed hex strings', () => {
    expect(() => new Identity('0x' + '0'.repeat(62) + 'zz')).toThrow(
      /non-hex/i
    );
    expect(() => Identity.fromString('0x123')).toThrow(/even number/i);
    expect(() => hexStringToU256('0x' + '0'.repeat(63))).toThrow(
      /even number/i
    );
    expect(() => ConnectionId.fromString('0x' + '0'.repeat(30) + 'gg')).toThrow(
      /non-hex/i
    );
    expect(() => hexStringToU128('0x123')).toThrow(/even number/i);
  });

  test('Identity and ConnectionId ignore surrounding newlines', () => {
    const identity = '0x' + '1'.repeat(64);
    const connectionId = '0x' + '2'.repeat(32);
    expect(Identity.fromString(`\n${identity}\n`)).toEqual(
      Identity.fromString(identity)
    );
    expect(ConnectionId.fromString(`\n${connectionId}\n`)).toEqual(
      ConnectionId.fromString(connectionId)
    );
  });
});
