// @ts-check

/// <reference path="types.d.ts" />

import { utf8_decode, utf8_encode } from 'spacetime:internal_builtins';

globalThis.TextEncoder = class TextEncoder {
  constructor() {}

  get encoding() {
    return 'utf-8';
  }

  encode(input = '') {
    return utf8_encode(input);
  }
};

globalThis.TextDecoder = class TextDecoder {
  /** @type {string} */
  #encoding;

  /** @type {boolean} */
  #fatal;

  /** @type {Uint8Array | undefined} */
  #pending;

  /**
   * @argument {string} label
   * @argument {any} options
   */
  constructor(label = 'utf-8', options = {}) {
    if (label !== 'utf-8') {
      throw new RangeError('The encoding label provided is invalid');
    }
    this.#encoding = label;
    this.#fatal = !!options.fatal;
    if (options.ignoreBOM) {
      throw new TypeError("Option 'ignoreBOM' not supported");
    }
  }

  get encoding() {
    return this.#encoding;
  }
  get fatal() {
    return this.#fatal;
  }
  get ignoreBOM() {
    return false;
  }

  /**
   * @argument {any} input
   * @argument {any} options
   */
  decode(input = new Uint8Array(), options = {}) {
    if (input instanceof ArrayBuffer || input instanceof SharedArrayBuffer) {
      input = new Uint8Array(input);
    }
    if (this.#pending) {
      if (!ArrayBuffer.isView(input)) {
        throw new TypeError("Expected an ArrayBuffer or a view");
      }
      const bytes = new Uint8Array(this.#pending.length + input.byteLength);
      bytes.set(this.#pending);
      bytes.set(new Uint8Array(input.buffer, input.byteOffset, input.byteLength), this.#pending.length);
      this.#pending = undefined;
      input = bytes;
    }
    const result = utf8_decode(input, this.#fatal, !!options.stream);
    if (typeof result === 'string') return result;
    this.#pending = result[1];
    return result[0];
  }
};
