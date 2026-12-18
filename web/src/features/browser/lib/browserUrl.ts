import { fileUrlToPath, isWebArtifactPath, pathToFileUrl } from "./artifact";

const RESERVED_HOSTS = new Set([
  "asset.localhost",
  "tauri.localhost",
  "ipc.localhost",
  "terax-pty.localhost",
  "terax-state.localhost",
]);

const IPV4_RE = /^\d{1,3}(?:\.\d{1,3}){3}$/;
const LOCAL_PATH_RE = /^(?:\/|~\/|~\\|[A-Za-z]:[/\\])/;
const NON_HTTP_SCHEME_RE =
  /^(?:javascript|data|file|about|blob|mailto|tel|view-source):/i;
const BARE_DOMAIN_RE = /^[a-z0-9.-]+\.[a-z]{2,}$/i;

export type PortPreset = {
  port: number;
  label: string;
};

// Curated dev-server ports ordered by frontend then backend frequency.
export const PORT_PRESETS: readonly PortPreset[] = [
  { port: 5173, label: "Vite" },
  { port: 5174, label: "Vite (alt)" },
  { port: 3000, label: "Next.js" },
  { port: 3001, label: "Next.js (alt)" },
  { port: 4173, label: "Vite preview" },
  { port: 4200, label: "Angular" },
  { port: 4321, label: "Astro" },
  { port: 5500, label: "Live Server" },
  { port: 6006, label: "Storybook" },
  { port: 8080, label: "Webpack" },
  { port: 8081, label: "Metro" },
  { port: 8000, label: "Django / FastAPI" },
  { port: 8888, label: "Jupyter" },
  { port: 5000, label: "Flask" },
  { port: 7860, label: "Gradio" },
  { port: 11434, label: "Ollama" },
];

export function isAllowedExternalUrl(
  rawUrl: string,
  appOrigin = typeof location === "undefined" ? "" : location.origin,
): boolean {
  try {
    const url = new URL(rawUrl);
    return (
      (url.protocol === "http:" || url.protocol === "https:") &&
      !url.username &&
      !url.password &&
      !RESERVED_HOSTS.has(url.hostname.toLowerCase().replace(/\.$/, "")) &&
      url.origin !== appOrigin
    );
  } catch {
    return false;
  }
}

export function isAllowedBrowserUrl(
  rawUrl: string,
  appOrigin = typeof location === "undefined" ? "" : location.origin,
): boolean {
  if (isAllowedExternalUrl(rawUrl, appOrigin)) return true;
  const localPath = fileUrlToPath(rawUrl);
  return localPath !== null && isWebArtifactPath(localPath);
}

export function normalizeBrowserInput(
  raw: string,
  appOrigin = typeof location === "undefined" ? "" : location.origin,
): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  if (/^:\d+(?:[/?#]|$)/.test(trimmed)) {
    const candidate = `http://localhost${trimmed}`;
    return isAllowedBrowserUrl(candidate, appOrigin) ? candidate : null;
  }

  if (/^https?:\/\//i.test(trimmed) || /^file:\/\//i.test(trimmed)) {
    return isAllowedBrowserUrl(trimmed, appOrigin) ? trimmed : null;
  }

  // Resolve local paths before search fallback so private paths are never sent to Google.
  if (LOCAL_PATH_RE.test(trimmed)) {
    return isWebArtifactPath(trimmed) ? pathToFileUrl(trimmed) : null;
  }

  const portHostMatch = /^(\[::1\]|[^\s:/?#]+):(\d+(?:[/?#][^\s]*)?)$/.exec(
    trimmed,
  );
  if (portHostMatch) {
    const host = portHostMatch[1].toLowerCase();
    const scheme =
      host === "localhost" ||
      host.endsWith(".localhost") ||
      host === "[::1]" ||
      host === "0.0.0.0" ||
      IPV4_RE.test(host)
        ? "http"
        : "https";
    const candidate = `${scheme}://${trimmed}`;
    return isAllowedBrowserUrl(candidate, appOrigin) ? candidate : null;
  }

  if (/^[a-zA-Z][a-zA-Z\d+.-]*:/.test(trimmed)) {
    return null;
  }

  if (
    /^localhost(?:[/?#]|$)/i.test(trimmed) ||
    /^\[::1\](?::\d+)?(?:[/?#]|$)/.test(trimmed) ||
    /^\d{1,3}(?:\.\d{1,3}){3}(?:[/?#]|$)/.test(trimmed) ||
    /^[a-z0-9-]+\.localhost(?:[/?#]|$)/i.test(trimmed)
  ) {
    const candidate = `http://${trimmed}`;
    return isAllowedBrowserUrl(candidate, appOrigin) ? candidate : null;
  }

  if (!/\s/.test(trimmed) && /^[\w.-]+\.[a-z]{2,}(?:[/?#]|$)/i.test(trimmed)) {
    const candidate = `https://${trimmed}`;
    return isAllowedBrowserUrl(candidate, appOrigin) ? candidate : null;
  }

  return `https://www.google.com/search?q=${encodeURIComponent(trimmed)}`;
}

export function shouldRequestRemoteSuggest(raw: string): boolean {
  const trimmed = raw.trim();
  if (trimmed.length < 2 || trimmed.length > 200) return false;
  if (LOCAL_PATH_RE.test(trimmed) || trimmed.startsWith(":")) return false;
  if (trimmed.includes("://") || NON_HTTP_SCHEME_RE.test(trimmed)) return false;
  if (/\s/.test(trimmed)) return true;

  if (trimmed.includes("/") || trimmed.includes("\\")) return false;
  const beforeFragment = trimmed.split(/[?#]/, 1)[0] ?? trimmed;
  const hostPart = beforeFragment.startsWith("[")
    ? beforeFragment
    : (beforeFragment.split(":", 1)[0] ?? beforeFragment);
  const normalized = hostPart.replace(/\.+$/, "").toLowerCase();
  if (
    normalized === "localhost" ||
    normalized === "[::1]" ||
    RESERVED_HOSTS.has(normalized) ||
    IPV4_RE.test(normalized)
  ) {
    return false;
  }
  if (beforeFragment.includes(":")) return false;
  return !(
    !beforeFragment.startsWith(".") &&
    !beforeFragment.endsWith(".") &&
    BARE_DOMAIN_RE.test(normalized)
  );
}

export async function probeUrl(url: string): Promise<boolean> {
  try {
    await fetch(url, {
      method: "GET",
      mode: "no-cors",
      cache: "no-store",
      signal: AbortSignal.timeout(900),
    });
    return true;
  } catch {
    return false;
  }
}
