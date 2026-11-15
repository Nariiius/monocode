/** What a path opens as, from its extension. Mirrors the desktop's handler
 *  mapping and FORMAT-SUPPORT.md; unknown extensions are left to the desktop,
 *  which can read the content and say whether it is text. */
export type FileKind =
  | "text"
  | "markdown"
  | "image"
  | "svg"
  | "pdf"
  | "csv"
  | "tsv"
  | "notebook"
  | "html"
  | "mermaid"
  | "audio"
  | "video"
  | "unknown";

const KINDS: Record<string, FileKind> = {
  md: "markdown",
  mdx: "markdown",
  markdown: "markdown",
  svg: "svg",
  pdf: "pdf",
  csv: "csv",
  tsv: "tsv",
  ipynb: "notebook",
  htm: "html",
  html: "html",
  mmd: "mermaid",
  mermaid: "mermaid",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  avif: "image",
  bmp: "image",
  ico: "image",
  mp3: "audio",
  wav: "audio",
  m4a: "audio",
  aac: "audio",
  ogg: "audio",
  flac: "audio",
  mp4: "video",
  m4v: "video",
  mov: "video",
  webm: "video",
  ogv: "video",
  avi: "video",
  mkv: "video",
  mpg: "video",
  mpeg: "video",
  "3gp": "video",
  "3g2": "video",
};

/** The extension's kind, or `unknown` for a file the desktop must inspect. */
export function fileKind(path: string): FileKind {
  const name = path.split(/[\\/]/).pop() ?? path;
  if (!name.includes(".")) return "unknown";
  const extension = name.slice(name.lastIndexOf(".") + 1).toLowerCase();
  return KINDS[extension] ?? "unknown";
}

/** Kinds whose bytes are read as text, so they can go through the chunk API
 *  into a string rather than a cache file. */
export const TEXT_KINDS: FileKind[] = [
  "markdown",
  "svg",
  "csv",
  "tsv",
  "notebook",
  "html",
  "mermaid",
  "text",
  "unknown",
];
