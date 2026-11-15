import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  useFilePreview,
  type FilePreview,
} from "@/features/files/useFilePreview";
const app = vi.hoisted(() => ({
  command: vi.fn(),
  connected: true,
  files: new Map<string, string>(),
}));
vi.mock("@/features/connection/ConnectionProvider", () => ({
  useConnection: () => ({
    command: app.command,
    connected: app.connected,
    pairing: { desktop: { fingerprint: "desktop" } },
  }),
}));
vi.mock("expo-file-system", () => ({
  Paths: { cache: "cache" },
  Directory: class {
    uri: string;
    exists = true;
    constructor(parent: string, name: string) {
      this.uri = `${parent}/${name}`;
    }
    create() {}
  },
  File: class {
    uri: string;
    constructor(parent: { uri: string }, name: string) {
      this.uri = `${parent.uri}/${name}`;
    }
    get exists() {
      return app.files.has(this.uri);
    }
    get size() {
      return app.files.get(this.uri)?.length ?? 0;
    }
    write(data: string, options: { append: boolean }) {
      app.files.set(
        this.uri,
        (options.append ? (app.files.get(this.uri) ?? "") : "") + atob(data),
      );
    }
    delete() {
      app.files.delete(this.uri);
    }
  },
}));
let preview: ReturnType<typeof useFilePreview>;
function Read({ path }: { path: string }) {
  preview = useFilePreview({ projectId: "project", path, enabled: true });
  return null;
}
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  app.command.mockReset();
  app.connected = true;
  app.files.clear();
  root = createRoot(document.createElement("div"));
});
afterEach(async () => {
  await act(async () => root.unmount());
});
function metadata(path: string): FilePreview {
  return {
    path,
    name: path,
    kind: "pdf",
    mime: "application/pdf",
    etag: path,
    size: 3,
    supported: true,
    reason: null,
    modifiedAt: 1,
    width: null,
    height: null,
    chunkBytes: 3,
    maxPreviewBytes: 32 * 1024 * 1024,
  };
}
const chunk = (path: string) => ({
  offset: 0,
  length: 3,
  total: 3,
  etag: path,
  data: btoa("pdf"),
});
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}
it("ignores a previous file's metadata when navigation finishes out of order", async () => {
  const old = deferred<FilePreview>();
  app.command.mockImplementation(
    async (method: string, params: { path: string }) =>
      method === "project.preview"
        ? params.path === "old.pdf"
          ? old.promise
          : metadata(params.path)
        : chunk(params.path),
  );
  await act(async () => root.render(<Read path="old.pdf" />));
  await act(async () => root.render(<Read path="new.pdf" />));
  expect(preview.meta?.path).toBe("new.pdf");
  expect(preview.uri).toContain("new.pdf");
  await act(async () => old.resolve(metadata("old.pdf")));
  expect(preview.meta?.path).toBe("new.pdf");
  expect(app.files.size).toBe(1);
});
it("cancels an in-flight download on disconnect without leaving a partial cache file", async () => {
  const data = deferred<ReturnType<typeof chunk>>();
  app.command.mockImplementation(async (method: string) =>
    method === "project.preview" ? metadata("file.pdf") : data.promise,
  );
  await act(async () => root.render(<Read path="file.pdf" />));
  app.connected = false;
  await act(async () => root.render(<Read path="file.pdf" />));
  await act(async () => data.resolve(chunk("file.pdf")));
  expect(preview.uri).toBeNull();
  expect(preview.error).toContain("Reconnect");
  expect(app.files.size).toBe(0);
});
it("cleans up changed-file failures and replaces the cache on reload", async () => {
  let changed = true;
  app.command.mockImplementation(async (method: string) =>
    method === "project.preview"
      ? metadata("file.pdf")
      : { ...chunk("file.pdf"), etag: changed ? "changed" : "file.pdf" },
  );
  await act(async () => root.render(<Read path="file.pdf" />));
  expect(preview.error).toContain("changed");
  expect(app.files.size).toBe(0);
  changed = false;
  await act(async () => preview.reload());
  const previous = preview.uri;
  expect(app.files.has(previous!)).toBe(true);
  await act(async () => preview.reload());
  expect(app.files.has(previous!)).toBe(false);
  expect(app.files.size).toBe(1);
});
