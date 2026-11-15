import { Directory, File, Paths } from "expo-file-system";
import { useCallback, useEffect, useRef, useState } from "react";

import { makeCommandId } from "@/features/connection/commandId";
import { useConnection } from "@/features/connection/ConnectionProvider";

import { Base64TextDecoder } from "./base64";
import { validateFileChunk, type FileChunk } from "./fileTransfer";
import { fileKind, type FileKind } from "./fileKind";

export type FilePreview = {
  path: string;
  name: string;
  size: number;
  modifiedAt: number;
  etag: string;
  kind: FileKind | "binary";
  mime: string;
  supported: boolean;
  reason: string | null;
  width: number | null;
  height: number | null;
  chunkBytes: number;
  maxPreviewBytes: number;
  rendered?: { svg: string } | null;
};

/** Text previews stop here; the phone is not a 32 MiB editor. */
const MAX_TEXT_BYTES = 6 * 1024 * 1024;

const CACHE = new Directory(Paths.cache, "file-previews");

function cacheFile(name: string) {
  if (!CACHE.exists) CACHE.create({ intermediates: true, idempotent: true });
  const safe = name.replace(/[^a-zA-Z0-9._-]/g, "_").slice(-80) || "preview";
  return new File(CACHE, `${makeCommandId()}-${safe}`);
}

/**
 * Reads a file's preview metadata, then its content: text kinds arrive as a
 * string through the chunk API, image and audio kinds as a cache file. A chunk
 * that reports a changed etag stops the download instead of stitching two
 * versions together, and cancelling keeps nothing behind.
 */
export function useFilePreview({
  projectId,
  path,
  worktreePath,
  enabled,
}: {
  projectId: string;
  path: string;
  worktreePath?: string;
  enabled: boolean;
}) {
  const { command, connected, pairing } = useConnection();
  const desktop = pairing?.desktop.fingerprint;
  const [meta, setMeta] = useState<FilePreview | null>(null);
  const [text, setText] = useState<string | null>(null);
  const [uri, setUri] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState(0);
  const [loading, setLoading] = useState(enabled);
  const generation = useRef(0);
  const held = useRef<File | null>(null);
  const reload = useCallback(async () => {
    const version = ++generation.current;
    const cancelled = () => version !== generation.current;
    const previous = held.current;
    held.current = null;
    try {
      if (previous?.exists) previous.delete();
    } catch {
      /* OS cache cleanup. */
    }
    let file: File | null = null;
    let complete = false;
    // Let the effect that starts the read finish before state follows it.
    await Promise.resolve();
    if (cancelled()) return;
    const kind = fileKind(path);
    setError(null);
    setProgress(0);
    setText(null);
    setUri(null);
    setMeta(null);
    setLoading(true);
    try {
      const preview = await command<FilePreview>("project.preview", {
        projectId,
        path,
        ...(worktreePath ? { worktreePath } : {}),
      });
      if (cancelled()) return;
      setMeta(preview);
      if (!preview.supported) return;
      const asText = kind === "text" || kind === "unknown";
      if (asText) return; // FileScreen reads text with project.file, no extra round trip.
      const wantsFile = ["image", "audio", "video", "pdf"].includes(
        preview.kind,
      );
      if (
        !wantsFile &&
        !["svg", "csv", "tsv", "notebook", "html", "mermaid"].includes(
          preview.kind,
        )
      ) {
        return; // Binary files have no internal preview reader.
      }
      file = wantsFile ? cacheFile(preview.name) : null;
      held.current = file;
      let offset = 0;
      let text = "";
      const decoder = new Base64TextDecoder();
      while (offset < preview.size) {
        if (cancelled()) return;
        if (!wantsFile && offset >= MAX_TEXT_BYTES) {
          throw new Error("This file is too large to preview on the phone.");
        }
        const length = wantsFile
          ? preview.chunkBytes
          : Math.min(preview.chunkBytes, MAX_TEXT_BYTES - offset);
        const chunk = await command<FileChunk>("project.fileChunk", {
          projectId,
          path,
          ...(worktreePath ? { worktreePath } : {}),
          offset,
          length,
          etag: preview.etag,
        });
        if (cancelled()) return;
        validateFileChunk(chunk, {
          offset,
          length,
          size: preview.size,
          etag: preview.etag,
        });
        if (file) {
          file.write(chunk.data, { encoding: "base64", append: offset > 0 });
        } else {
          text += decoder.push(chunk.data);
        }
        offset += chunk.length;
        setProgress(preview.size > 0 ? Math.min(1, offset / preview.size) : 1);
      }
      if (cancelled()) return;
      if (file) {
        if (file.size !== preview.size)
          throw new Error("The file changed while it was being read.");
        setUri(file.uri);
      } else {
        setText(text + decoder.push("", true));
      }
      complete = true;
    } catch (reason) {
      if (!cancelled())
        setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (file && (!complete || cancelled())) {
        if (held.current === file) held.current = null;
        try {
          if (file.exists) file.delete();
        } catch {
          /* OS cache cleanup. */
        }
      }
      if (!cancelled()) setLoading(false);
    }
  }, [command, projectId, path, worktreePath]);
  useEffect(() => {
    if (!enabled || !connected) return;
    // Starts on the next microtask, so the read's state never lands inside the
    // effect that asked for it.
    let active = true;
    const version = generation;
    queueMicrotask(() => {
      if (active) void reload();
    });
    return () => {
      active = false;
      version.current++;
      const file = held.current;
      held.current = null;
      if (file?.exists) {
        try {
          file.delete();
        } catch {
          // A cache file the OS clears in time.
        }
      }
    };
  }, [enabled, connected, desktop, reload, path]);
  return {
    meta,
    text,
    uri,
    error: connected
      ? error
      : "Reconnect to your desktop to preview this file.",
    progress,
    loading,
    reload,
  };
}

export { TEXT_KINDS } from "./fileKind";
export { decodeBase64Text } from "./base64";
