import { CODE_PATTERN } from '../../spacetimedb/src/limits.ts';

const ALPHABET = '23456789ABCDEFGHJKMNPQRSTUVWXYZ';
const LENGTH = 8;
// The largest multiple of the alphabet size below 256, so every letter is
// equally likely.
const FAIR = 256 - (256 % ALPHABET.length);

export const newCode = () => {
  let code = '';
  while (code.length < LENGTH) {
    for (const byte of crypto.getRandomValues(new Uint8Array(LENGTH))) {
      if (byte < FAIR && code.length < LENGTH)
        code += ALPHABET[byte % ALPHABET.length];
    }
  }
  return code;
};

export const readCode = (input: string) => input.trim().toUpperCase();

export const isCode = (code: string) => CODE_PATTERN.test(code);
