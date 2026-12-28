import { sha256 } from '@spacetimedb/crypto';

export function prepareFileBytes(input: Uint8Array | number[]) {
  const bytes = Array.isArray(input) ? new Uint8Array(input) : input;
  let sha256Hex = '';
  for (const byte of sha256(bytes))
    sha256Hex += byte.toString(16).padStart(2, '0');
  return { bytes, sha256Hex };
}
