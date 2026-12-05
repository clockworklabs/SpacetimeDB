// A minimal reader for the ustar archives that SpacetimeDB releases ship:
// regular files and directories, with their modes. It skips other entry types
// (links, pax headers), which those archives don't use.

export interface TarFile {
  path: string;
  mode: number;
  data: Uint8Array;
}

export function readTar(bytes: Uint8Array): TarFile[] {
  const files: TarFile[] = [];
  const decoder = new TextDecoder();
  const field = (start: number, length: number) => {
    const raw = bytes.subarray(start, start + length);
    const end = raw.indexOf(0);
    return decoder.decode(end === -1 ? raw : raw.subarray(0, end));
  };
  let offset = 0;
  while (offset + 512 <= bytes.length) {
    // Two empty blocks end the archive; one is enough to stop.
    if (bytes[offset] === 0) break;
    const name = field(offset, 100);
    const mode = parseInt(field(offset + 100, 8).trim() || '0', 8);
    const size = parseInt(field(offset + 124, 12).trim() || '0', 8);
    const type = String.fromCharCode(bytes[offset + 156] || 48); // '0'
    const prefix = field(offset + 345, 155);
    const path = (prefix ? `${prefix}/${name}` : name).replace(/^\.\//, '');
    const start = offset + 512;
    if (type === '0' && path) {
      files.push({ path, mode, data: bytes.subarray(start, start + size) });
    }
    offset = start + Math.ceil(size / 512) * 512;
  }
  return files;
}
