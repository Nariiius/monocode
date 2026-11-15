import { describe, expect, it } from "vitest";

import { validateFileChunk } from "@/features/files/fileTransfer";
import { fileKind } from "@/features/files/fileKind";
import { parseTable } from "@/features/files/preview/csv";
import { Base64TextDecoder, decodeBase64Text } from "@/features/files/base64";
import { previewHtml } from "@/features/files/preview/html";

describe("file kinds", () => {
  it("matches the desktop's extension tables", () => {
    expect(fileKind("a/b/App.tsx")).toBe("unknown");
    expect(fileKind("README.md")).toBe("markdown");
    expect(fileKind("notes.mdx")).toBe("markdown");
    expect(fileKind("notes.markdown")).toBe("markdown");
    expect(fileKind("logo.svg")).toBe("svg");
    expect(fileKind("report.PDF")).toBe("pdf");
    expect(fileKind("table.csv")).toBe("csv");
    expect(fileKind("data.tsv")).toBe("tsv");
    expect(fileKind("notes.ipynb")).toBe("notebook");
    expect(fileKind("page.htm")).toBe("html");
    expect(fileKind("page.html")).toBe("html");
    expect(fileKind("diagram.mmd")).toBe("mermaid");
    expect(fileKind("diagram.mermaid")).toBe("mermaid");
    for (const name of ["a.png", "a.jpg", "a.jpeg", "a.gif", "a.webp", "a.avif", "a.bmp", "a.ico"])
      expect(fileKind(name)).toBe("image");
    for (const name of ["a.mp3", "a.wav", "a.m4a", "a.aac", "a.ogg", "a.flac"])
      expect(fileKind(name)).toBe("audio");
    for (const name of ["a.mp4", "a.m4v", "a.mov", "a.webm", "a.ogv", "a.avi", "a.mkv", "a.mpg", "a.3gp"])
      expect(fileKind(name)).toBe("video");
    expect(fileKind("Makefile")).toBe("unknown");
    expect(fileKind("archive.tar.gz")).toBe("unknown");
  });
});

describe("CSV parser", () => {
  it("reads quotes, doubled quotes, CRLF, a BOM and ragged rows", () => {
    const table = parseTable('\uFEFFname,note\r\n"Smith, J","said ""hi"""\r\nOnly\r\n');
    expect(table.header).toEqual(["name", "note"]);
    expect(table.rows).toEqual([
      ["Smith, J", 'said "hi"'],
      ["Only", ""],
    ]);
    expect(table.truncated).toBe(false);
  });

  it("keeps newlines inside quoted fields and reads tabs", () => {
    const table = parseTable('a,b\n"line one\nline two",2');
    expect(table.rows[0]![0]).toBe("line one\nline two");
    const tsv = parseTable("x\ty\n1\t2", "\t");
    expect(tsv.header).toEqual(["x", "y"]);
    expect(tsv.rows).toEqual([["1", "2"]]);
  });

  it("caps rows and columns but counts every row", () => {
    const body = Array.from({ length: 2_500 }, (_, index) => `r${index}`).join("\n");
    const table = parseTable(`h\n${body}`);
    expect(table.rows).toHaveLength(2_000);
    expect(table.totalRows).toBe(2_500);
    expect(table.truncated).toBe(true);
  });
});

describe("base64 text", () => {
  it("preserves code points across every possible chunk boundary", () => {
    const text = "héllo — 世界 👋";
    const binary = String.fromCharCode(...new TextEncoder().encode(text));
    for (let at = 0; at <= binary.length; at++) {
      const decoder = new Base64TextDecoder();
      expect(decoder.push(btoa(binary.slice(0, at))) + decoder.push(btoa(binary.slice(at)), true)).toBe(text);
    }
  });
  it("replaces incomplete and invalid UTF-8", () => {
    expect(decodeBase64Text(btoa("\xf0\x9f"))).toBe("\ufffd");
    expect(decodeBase64Text(btoa("\xffA"))).toBe("\ufffdA");
  });
  it("decodes UTF-8, including multi-byte characters", () => {
    const bytes = new TextEncoder().encode("héllo — 世界");
    let binary = "";
    for (const byte of bytes) binary += String.fromCharCode(byte);
    expect(decodeBase64Text(btoa(binary))).toBe("héllo — 世界");
  });
});

it("places the HTML resource policy before project-controlled markup", () => {
  const project = '<script>alert(1)</script><iframe src="https://example.com"></iframe>';
  const html = previewHtml(project);
  expect(html.indexOf("Content-Security-Policy")).toBeLessThan(html.indexOf(project));
  for (const policy of ["script-src 'none'", "default-src 'none'", "base-uri 'none'", "form-action 'none'", "frame-src 'none'"])
    expect(html).toContain(policy);
});

it("rejects changed, skipped, truncated and oversized file chunks", () => {
  const expected = { offset: 3, size: 10, etag: "version", length: 3 };
  const chunk = { offset: 3, total: 10, etag: "version", length: 3, data: btoa("abc") };
  expect(() => validateFileChunk(chunk, expected)).not.toThrow();
  for (const change of [{ offset: 0 }, { total: 11 }, { etag: "new-version" }, { length: 0 }, { length: 4 }, { data: btoa("ab") }]) {
    expect(() => validateFileChunk({ ...chunk, ...change }, expected)).toThrow();
  }
});
