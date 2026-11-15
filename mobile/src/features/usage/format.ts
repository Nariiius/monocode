/** Token, cost and freshness text for the usage screens.
 *
 * Costs here are API-equivalent estimates: the desktop's Usage view says the
 * same, and a subscription bill is not this number.
 */

const UNITS = ["", "k", "M", "B", "T"];

/** `1234` → `1.2k`, `980` → `980`, `0` → `0`. */
export function formatTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return "0";
  let value = tokens;
  let unit = 0;
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000;
    unit += 1;
  }
  if (unit === 0) return String(Math.round(value));
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 1;
  return `${value.toFixed(digits).replace(/\.0$/, "")}${UNITS[unit]}`;
}

/** `0.25` → `$0.25`, `12` → `$12.00`, an unknown cost → `—`. */
export function formatUsd(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return "—";
  if (value > 0 && value < 0.01) return "<$0.01";
  return `$${value.toFixed(2)}`;
}

/** `0.42` → `42%`; absent ratios read as zero rather than as a dash. */
export function formatPercent(ratio: number | null | undefined): string {
  if (ratio == null || !Number.isFinite(ratio)) return "0%";
  return `${Math.round(ratio * 100)}%`;
}

/** "Updated 3 min ago", "Not scanned yet" when the desktop never imported. */
export function formatFreshness(importedAt: number | null, now = Date.now()) {
  if (!importedAt) return "Not scanned yet";
  const seconds = Math.max(0, Math.round((now - importedAt) / 1000));
  if (seconds < 60) return "Updated just now";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `Updated ${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `Updated ${hours} h ago`;
  return `Updated ${Math.round(hours / 24)} d ago`;
}

/** `2026-01-05` → `Jan 5`, read as text so a phone's zone can't shift it. */
export function formatDay(date: string): string {
  const [year, month, day] = date.split("-").map(Number);
  if (!year || !month || !day) return date;
  const names = [
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "May",
    "Jun",
    "Jul",
    "Aug",
    "Sep",
    "Oct",
    "Nov",
    "Dec",
  ];
  return `${names[month - 1] ?? ""} ${day}`;
}
