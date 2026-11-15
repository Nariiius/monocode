/** Incremental UTF-8 decoding for independently base64-encoded file chunks.
 * Hermes does not always provide TextDecoder. Keep partial code points between
 * reads, and replace malformed input without inventing characters. */
export class Base64TextDecoder {
  private pending = "";

  push(data: string, final = false): string {
    const binary = this.pending + atob(data);
    this.pending = "";
    let out = "";
    for (let at = 0; at < binary.length;) {
      const byte = binary.charCodeAt(at);
      if (byte < 0x80) {
        out += binary[at++];
        continue;
      }
      const size =
        byte >= 0xc2 && byte <= 0xdf
          ? 2
          : byte >= 0xe0 && byte <= 0xef
            ? 3
            : byte >= 0xf0 && byte <= 0xf4
              ? 4
              : 0;
      if (!size) {
        out += "\ufffd";
        at++;
        continue;
      }
      if (at + size > binary.length && !final) {
        this.pending = binary.slice(at);
        break;
      }
      let point = byte & (size === 2 ? 0x1f : size === 3 ? 0x0f : 0x07);
      let used = 1;
      while (used < size && at + used < binary.length) {
        const next = binary.charCodeAt(at + used);
        if (next < 0x80 || next > 0xbf) break;
        point = (point << 6) | (next & 0x3f);
        used++;
      }
      const minimum = size === 2 ? 0x80 : size === 3 ? 0x800 : 0x10000;
      out +=
        used === size &&
        point >= minimum &&
        point <= 0x10ffff &&
        !(point >= 0xd800 && point <= 0xdfff)
          ? String.fromCodePoint(point)
          : "\ufffd";
      at += used;
    }
    return out;
  }
}

export function decodeBase64Text(data: string): string {
  return new Base64TextDecoder().push(data, true);
}
