export function bytes(n) {
  if (n == null) return "";
  if (n === 0) return "0 B";
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 * 1024) return `${Math.max(1, Math.round(n / 1024))} KB`;
  if (n < 1000 * 1024 ** 2) return `${(n / 1024 ** 2).toFixed(n < 10 * 1024 ** 2 ? 1 : 0)} MB`;
  return `${(n / 1024 ** 3).toFixed(1)} GB`;
}

export function modSize(m) {
  const known = m.files.filter((f) => f.size);
  if (!known.length) return null;
  return known.reduce((s, f) => s + f.size, 0);
}

export function duration(ms) {
  const s = Math.max(1, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  return s % 60 ? `${m}m ${s % 60}s` : `${m}m`;
}

export function ago(ms) {
  const s = Math.round((Date.now() - ms) / 1000);
  if (s < 45) return "just now";
  const m = Math.round(s / 60);
  if (m < 60) return m === 1 ? "a minute ago" : `${m} minutes ago`;
  const h = Math.round(m / 60);
  if (h < 24) return h === 1 ? "an hour ago" : `${h} hours ago`;
  const d = Math.round(h / 24);
  return d === 1 ? "yesterday" : `${d} days ago`;
}

export const effortLabel = { low: "Low", medium: "Medium", high: "High" };

export function plural(n, one, many = `${one}s`) {
  return `${n} ${n === 1 ? one : many}`;
}

/** "ri…@example.com": enough to tell accounts apart on a shared screen. */
export function maskEmail(email) {
  if (!email) return email;
  const at = email.indexOf("@");
  return at < 1 ? email : `${email.slice(0, Math.min(2, at))}…${email.slice(at)}`;
}

/** A folder with the Windows user's own part written as %LOCALAPPDATA% and friends. */
export function shortPath(p) {
  if (!p) return p;
  return p
    .replace(/^[a-z]:\\Users\\[^\\]+\\AppData\\Local(?=\\|$)/i, "%LOCALAPPDATA%")
    .replace(/^[a-z]:\\Users\\[^\\]+\\AppData\\Roaming(?=\\|$)/i, "%APPDATA%")
    .replace(/^[a-z]:\\Users\\[^\\]+(?=\\|$)/i, "%USERPROFILE%");
}
