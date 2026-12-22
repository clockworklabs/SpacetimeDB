import { describe, expect, it } from 'vitest';
import { ConnectionId } from '../src/lib/connection_id';
import { Identity } from '../src/lib/identity';
import { ModuleContext, tablesToSchema } from '../src/lib/schema';
import { table } from '../src/lib/table';
import { t } from '../src/lib/type_builders';
import {
  hexStringToU128,
  hexStringToU256,
  hexStringToUint8Array,
  u128ToHexString,
  u256ToHexString,
  uint8ArrayToHexString,
} from '../src/lib/util';
import {
  evaluateBooleanExpr,
  makeQueryBuilder,
  toComparableValue,
} from '../src/server/query';

describe('uint8ArrayToHexString', () => {
  it('formats little-endian bytes as big-endian hex', () => {
    expect(uint8ArrayToHexString(new Uint8Array([0x01, 0x02, 0x03]))).toBe(
      '030201'
    );
    expect(uint8ArrayToHexString(new Uint8Array([]))).toBe('');
    expect(uint8ArrayToHexString(new Uint8Array([0x00, 0xff]))).toBe('ff00');
  });

  it('does not reorder the input array', () => {
    const bytes = new Uint8Array([0x01, 0x02, 0x03]);
    expect(uint8ArrayToHexString(bytes)).toBe('030201');
    expect(Array.from(bytes)).toEqual([0x01, 0x02, 0x03]);
  });

  it('renders every byte value with two lower-case digits', () => {
    const bytes = new Uint8Array(256);
    for (let i = 0; i < bytes.length; i++) bytes[i] = i;
    const hex = uint8ArrayToHexString(bytes);
    expect(hex).toHaveLength(512);
    expect(hex.slice(0, 4)).toBe('fffe');
    expect(hex.slice(-4)).toBe('0100');
    expect(hex).toMatch(/^[0-9a-f]+$/);
  });
});

describe('hexStringToUint8Array', () => {
  it('parses hex into little-endian bytes', () => {
    expect(Array.from(hexStringToUint8Array('0x0102'))).toEqual([0x02, 0x01]);
    expect(Array.from(hexStringToUint8Array('0102'))).toEqual([0x02, 0x01]);
    expect(Array.from(hexStringToUint8Array('0XABCD'))).toEqual([0xcd, 0xab]);
    expect(Array.from(hexStringToUint8Array('0x'))).toEqual([]);
    expect(Array.from(hexStringToUint8Array(''))).toEqual([]);
  });

  it('round-trips with uint8ArrayToHexString', () => {
    const samples = ['', '00', 'ff', '0102', 'deadbeef', '0'.repeat(64)];
    for (const sample of samples) {
      expect(uint8ArrayToHexString(hexStringToUint8Array(sample))).toBe(sample);
    }
    const bytes = new Uint8Array(64);
    for (let i = 0; i < bytes.length; i++) bytes[i] = (i * 37 + 11) & 0xff;
    const hex = uint8ArrayToHexString(bytes);
    expect(Array.from(hexStringToUint8Array(hex))).toEqual(Array.from(bytes));
  });

  it('rejects odd-length input instead of mispairing digits', () => {
    expect(() => hexStringToUint8Array('0x123')).toThrow(/even number/);
    expect(() => hexStringToUint8Array('abc')).toThrow(/even number/);
  });

  it('rejects non-hex characters instead of silently producing zeros', () => {
    expect(() => hexStringToUint8Array('0xzz01')).toThrow(/Invalid hex/);
    expect(() => hexStringToUint8Array('0x01g2')).toThrow(/Invalid hex/);
    expect(() => hexStringToUint8Array('0x 102')).toThrow(/Invalid hex/);
    expect(() => hexStringToUint8Array('0x-1')).toThrow(/Invalid hex/);
  });
});

describe('u128 / u256 hex helpers', () => {
  it('pads u128 values to 32 hex digits', () => {
    expect(u128ToHexString(0n)).toBe('0'.repeat(32));
    expect(u128ToHexString(1n)).toBe('0'.repeat(31) + '1');
    expect(u128ToHexString((1n << 128n) - 1n)).toBe('f'.repeat(32));
    expect(hexStringToU128('0x' + 'f'.repeat(32))).toBe((1n << 128n) - 1n);
  });

  it('pads u256 values to 64 hex digits', () => {
    expect(u256ToHexString(0n)).toBe('0'.repeat(64));
    expect(u256ToHexString(1n)).toBe('0'.repeat(63) + '1');
    expect(u256ToHexString((1n << 256n) - 1n)).toBe('f'.repeat(64));
    expect(hexStringToU256('0x' + 'f'.repeat(64))).toBe((1n << 256n) - 1n);
  });

  it('rejects values that do not fit the unsigned integer width', () => {
    expect(() => u128ToHexString(-1n)).toThrow(RangeError);
    expect(() => u128ToHexString(1n << 128n)).toThrow(RangeError);
    expect(() => u256ToHexString(-1n)).toThrow(RangeError);
    expect(() => u256ToHexString(1n << 256n)).toThrow(RangeError);
  });
});

describe('Identity and ConnectionId parsing and comparison', () => {
  it('rejects malformed hex in Identity constructors', () => {
    expect(() => new Identity('0x' + '0'.repeat(62) + 'zz')).toThrow(
      /Invalid hex/
    );
    expect(() => new Identity('0x' + '0'.repeat(63))).toThrow(/even number/);
  });

  it('compares ids without formatting them to hex', () => {
    const alice = new Identity(0x1234n);
    const aliceCopy = new Identity(0x1234n);
    const bob = new Identity(0x5678n);
    expect(alice.isEqual(aliceCopy)).toBe(true);
    expect(alice.isEqual(bob)).toBe(false);
    expect(toComparableValue(alice)).toBe(0x1234n);
    expect(toComparableValue(alice)).toBe(toComparableValue(aliceCopy));
    expect(toComparableValue(alice) < toComparableValue(bob)).toBe(true);

    const conn = new ConnectionId(0x4321n);
    expect(toComparableValue(conn)).toBe(0x4321n);
    expect(new ConnectionId(0x4321n).isEqual(conn)).toBe(true);
    expect(new ConnectionId(0x4322n).isEqual(conn)).toBe(false);
  });

  it('evaluates identity and connection-id predicates against rows', () => {
    const peopleTable = table(
      { name: 'hex_people' },
      {
        id: t.identity(),
        connectionId: t.connectionId(),
        name: t.string(),
      }
    );
    const schema = tablesToSchema(new ModuleContext(), {
      people: peopleTable,
    });
    const qb = makeQueryBuilder(schema);
    const alice = new Identity(0x1234n);
    const bob = new Identity(0x5678n);
    const conn = new ConnectionId(0xaaa0n);
    const conn2 = new ConnectionId(0xbbb0n);

    const byId = qb.people.where(row => row.id.eq(alice)) as any;
    expect(
      evaluateBooleanExpr(byId.whereClause, {
        id: new Identity(0x1234n),
        connectionId: conn,
        name: 'alice',
      })
    ).toBe(true);
    expect(
      evaluateBooleanExpr(byId.whereClause, {
        id: bob,
        connectionId: conn,
        name: 'bob',
      })
    ).toBe(false);

    const byConn = qb.people.where(row => row.connectionId.eq(conn)) as any;
    expect(
      evaluateBooleanExpr(byConn.whereClause, {
        id: alice,
        connectionId: new ConnectionId(0xaaa0n),
        name: 'alice',
      })
    ).toBe(true);
    expect(
      evaluateBooleanExpr(byConn.whereClause, {
        id: alice,
        connectionId: conn2,
        name: 'alice',
      })
    ).toBe(false);
  });
});
