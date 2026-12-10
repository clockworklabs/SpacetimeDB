import { CODE_PATTERN } from '../../spacetimedb/src/limits.ts';

const ALPHABET = '23456789ABCDEFGHJKMNPQRSTUVWXYZ';
export const CODE_LENGTH = 8;
// The largest multiple of the alphabet size below 256, so every letter is
// equally likely.
const FAIR = 256 - (256 % ALPHABET.length);

export const newCode = () => {
  let code = '';
  while (code.length < CODE_LENGTH) {
    for (const byte of crypto.getRandomValues(new Uint8Array(CODE_LENGTH))) {
      if (byte < FAIR && code.length < CODE_LENGTH)
        code += ALPHABET[byte % ALPHABET.length];
    }
  }
  return code;
};

export const readCode = (input: string) => input.trim().toUpperCase();

export const isCode = (code: string) => CODE_PATTERN.test(code);
