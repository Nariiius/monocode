// Vitest setup: happy-dom 20 does not populate the bare `localStorage`
// global in this setup, which 100+ test files rely on. Provide an
// in-memory Storage only when the environment did not. Node-environment
// tests are unaffected beyond gaining the same missing global they would
// have under a DOM environment.
class MemoryStorage {
  private map = new Map<string, string>();

  get length(): number {
    return this.map.size;
  }

  clear(): void {
    this.map.clear();
  }

  getItem(key: string): string | null {
    return this.map.get(String(key)) ?? null;
  }

  key(index: number): string | null {
    return [...this.map.keys()][index] ?? null;
  }

  removeItem(key: string): void {
    this.map.delete(String(key));
  }

  setItem(key: string, value: string): void {
    this.map.set(String(key), String(value));
  }
}

const globalRecord = globalThis as unknown as Record<string, unknown>;
if (typeof globalRecord.localStorage === "undefined") {
  const fromWindow = (
    globalRecord.window as { localStorage?: unknown } | undefined
  )?.localStorage;
  Object.defineProperty(globalThis, "localStorage", {
    value: fromWindow ?? new MemoryStorage(),
    configurable: true,
    writable: true,
  });
}
