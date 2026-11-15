export type FileChunk = {
  offset: number;
  length: number;
  total: number;
  etag: string;
  data: string;
};

/** Reject mismatched or malformed chunks before writing any preview content. */
export function validateFileChunk(
  chunk: FileChunk,
  expected: { offset: number; size: number; etag: string; length: number },
) {
  const padding = chunk.data.endsWith("==")
    ? 2
    : chunk.data.endsWith("=")
      ? 1
      : 0;
  const bytes = (chunk.data.length / 4) * 3 - padding;
  if (chunk.etag !== expected.etag || chunk.total !== expected.size)
    throw new Error("The file changed while it was being read.");
  if (
    chunk.offset !== expected.offset ||
    !Number.isSafeInteger(chunk.length) ||
    chunk.length <= 0 ||
    chunk.length > expected.length ||
    chunk.length > expected.size - expected.offset ||
    chunk.data.length % 4 !== 0 ||
    bytes !== chunk.length
  )
    throw new Error(
      "The desktop returned an incomplete file chunk. Try opening the file again.",
    );
}
