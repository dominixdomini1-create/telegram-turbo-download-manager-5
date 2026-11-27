const U = ["B", "KB", "MB", "GB", "TB"];
export function fmtBytes(n: number, d = 1): string {
  if (!isFinite(n) || n <= 0) return "0 B";
  let i = 0;
  while (n >= 1024 && i < U.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i === 0 ? 0 : d)} ${U[i]}`;
}
export const fmtSpeed = (bps: number) => `${fmtBytes(bps, 2)}/s`;
export function fmtEta(s: number | null): string {
  if (s === null || !isFinite(s)) return "—";
  s = Math.round(s);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
export const fmtDuration = (ms: number) => fmtEta(ms / 1000);
export function fmtTime(ms: number, lang: string): string {
  return new Date(ms).toLocaleString(lang === "ar" ? "ar-u-nu-latn" : "en-GB", { dateStyle: "medium", timeStyle: "short" });
}
