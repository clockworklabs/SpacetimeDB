import { describe, expect, it } from 'vitest';
import { isCode, newCode, readCode } from './codes';

describe('board codes', () => {
  it('new codes always pass the server check', () => {
    for (let i = 0; i < 500; i++) expect(isCode(newCode())).toBe(true);
  });

  it('reads what people type', () => {
    expect(readCode('  k7qx2mpa ')).toBe('K7QX2MPA');
    expect(isCode(readCode('k7qx2mpo'))).toBe(false);
  });
});
