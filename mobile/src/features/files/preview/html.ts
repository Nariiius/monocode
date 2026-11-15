/** Place the policy before any project markup, including malformed documents.
 * Scripts, frames, forms and remote/file resources stay disabled. */
export function previewHtml(source: string): string {
  return `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-src 'none'; object-src 'none';"><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${source}</body></html>`;
}
