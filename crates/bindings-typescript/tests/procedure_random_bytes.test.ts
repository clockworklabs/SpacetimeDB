import { describe, expect, it, vi } from 'vitest';
import { Identity } from '../src/lib/identity.ts';
import { Timestamp } from '../src/lib/timestamp.ts';
import { type DatastoreBackend } from '../src/server/backend.ts';
import { MAX_PROCEDURE_RANDOM_BYTES } from '../src/server/index.ts';
import { ProcedureCtxImpl } from '../src/server/procedures.ts';
import { HandlerContextImpl } from '../src/server/runtime.ts';
import { TestDatastoreBackend } from '../src/server/test-utils/backend.ts';

function makeStubBackend(
  procedureRandomBytes: (length: number) => Uint8Array
): DatastoreBackend {
  return {
    identity: () => 0n,
    getJwtPayload: () => new Uint8Array(),
    tableIdFromName: () => 0,
    indexIdFromName: () => 0,
    datastoreTableRowCount: () => 0n,
    datastoreTableScanBsatn: () => 0,
    datastoreInsertBsatn: () => 0,
    datastoreDeleteAllByEqBsatn: () => 0,
    datastoreIndexScanPointBsatn: () => 0,
    datastoreIndexScanRangeBsatn: () => 0,
    datastoreDeleteByIndexScanPointBsatn: () => 0,
    datastoreDeleteByIndexScanRangeBsatn: () => 0,
    datastoreUpdateBsatn: () => 0,
    datastoreClear: () => {},
    rowIterBsatnAdvance: () => 0,
    rowIterBsatnClose: () => {},
    procedureStartMutTx: () => 0n,
    procedureCommitMutTx: () => {},
    procedureAbortMutTx: () => {},
    procedureHttpRequest: () => [new Uint8Array(), new Uint8Array()],
    procedureRandomBytes,
  };
}

describe('ProcedureCtx.randomBytes', () => {
  it('delegates valid lengths to the backend and rejects invalid lengths', () => {
    const backendFn = vi.fn((length: number) => {
      const out = new Uint8Array(length);
      if (length > 0) {
        globalThis.crypto.getRandomValues(out);
      }
      return out;
    });
    const ctx = new ProcedureCtxImpl(
      Identity.fromString('0'.repeat(64)),
      new Timestamp(0n),
      null,
      () => ({}) as any,
      makeStubBackend(backendFn)
    );

    expect(ctx.randomBytes(0)).toEqual(new Uint8Array(0));
    const first = ctx.randomBytes(32);
    const second = ctx.randomBytes(32);
    expect(first).toBeInstanceOf(Uint8Array);
    expect(first.length).toBe(32);
    expect(first).not.toEqual(new Uint8Array(32));
    expect(first).not.toEqual(second);

    const maxBytes = ctx.randomBytes(MAX_PROCEDURE_RANDOM_BYTES);
    expect(maxBytes.length).toBe(MAX_PROCEDURE_RANDOM_BYTES);
    expect(backendFn).toHaveBeenCalledTimes(4);

    expect(() => ctx.randomBytes(-1)).toThrow(RangeError);
    expect(() => ctx.randomBytes(1.5)).toThrow(RangeError);
    expect(() => ctx.randomBytes(Number.NaN)).toThrow(RangeError);
    expect(() => ctx.randomBytes(MAX_PROCEDURE_RANDOM_BYTES + 1)).toThrow(
      RangeError
    );
    expect(() => ctx.randomBytes('32' as unknown as number)).toThrow(TypeError);
    expect(backendFn).toHaveBeenCalledTimes(4);
  });
});

describe('HandlerContext.randomBytes and TestDatastoreBackend', () => {
  it('delegates valid lengths through HandlerContextImpl and TestDatastoreBackend', () => {
    const testBackend = new TestDatastoreBackend({} as any, {} as any, 0n);
    const ctx = new HandlerContextImpl(
      Identity.fromString('0'.repeat(64)),
      new Timestamp(0n),
      new Uint8Array(),
      () => ({}) as any,
      [],
      testBackend
    );

    expect(ctx.randomBytes(0)).toEqual(new Uint8Array(0));
    const first = ctx.randomBytes(32);
    const second = ctx.randomBytes(32);
    expect(first).toBeInstanceOf(Uint8Array);
    expect(first.length).toBe(32);
    expect(first).not.toEqual(new Uint8Array(32));
    expect(first).not.toEqual(second);

    expect(() => ctx.randomBytes(-1)).toThrow(RangeError);
    expect(() => ctx.randomBytes(MAX_PROCEDURE_RANDOM_BYTES + 1)).toThrow(
      RangeError
    );
    expect(() => ctx.randomBytes('32' as unknown as number)).toThrow(TypeError);
  });
});
