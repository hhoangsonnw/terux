const WEB_ARTIFACT_EXTENSION_RE = /\.(html|htm|svg|pdf)$/i;

export function isWebArtifactPath(path: string): boolean {
  return WEB_ARTIFACT_EXTENSION_RE.test(path.trim());
}

export function pathToFileUrl(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const segments = normalized.split("/");
  const encoded = segments
    .map((segment, index) =>
      index === 0 && /^[A-Za-z]:$/.test(segment)
        ? segment
        : encodeURIComponent(segment),
    )
    .join("/");
  if (encoded.startsWith("/")) return `file://${encoded}`;
  return `file:///${encoded}`;
}

export function fileUrlToPath(rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (!/^file:\/\//i.test(trimmed)) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "file:") return null;
    const decoded = decodeURIComponent(parsed.pathname);
    if (decoded.startsWith("/~/")) return `~/${decoded.slice(3)}`;
    if (/^\/[A-Za-z]:\//.test(decoded)) return decoded.slice(1);
    return decoded || null;
  } catch {
    return null;
  }
}
