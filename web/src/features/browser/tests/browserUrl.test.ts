import {
  fileUrlToPath,
  isWebArtifactPath,
  pathToFileUrl,
} from "@/features/browser/lib/artifact";
import {
  isAllowedBrowserUrl,
  isAllowedExternalUrl,
  normalizeBrowserInput,
  shouldRequestRemoteSuggest,
} from "@/features/browser/lib/browserUrl";
import { describe, expect, it } from "vitest";

describe("web artifact path and file URL helpers", () => {
  it("recognizes supported artifact extensions case-insensitively", () => {
    for (const path of [
      "/tmp/index.html",
      "report.HTM",
      "C:\\work\\chart.Svg",
      "spec.PDF",
    ]) {
      expect(isWebArtifactPath(path)).toBe(true);
    }
    for (const path of ["/tmp/main.ts", "README.md", "photo.png", "Makefile"]) {
      expect(isWebArtifactPath(path)).toBe(false);
    }
  });

  it("round-trips POSIX and Windows paths through percent-encoded file URLs", () => {
    const posix = "/Users/dev/my site/report #1?.html";
    const posixUrl = pathToFileUrl(posix);
    expect(posixUrl).toBe("file:///Users/dev/my%20site/report%20%231%3F.html");
    expect(fileUrlToPath(posixUrl)).toBe(posix);

    const win = "C:\\work\\web build\\app.html";
    const winUrl = pathToFileUrl(win);
    expect(winUrl).toBe("file:///C:/work/web%20build/app.html");
    expect(fileUrlToPath(winUrl)).toBe("C:/work/web build/app.html");

    const tildeUrl = pathToFileUrl("~/site/demo.html");
    expect(tildeUrl).toBe("file:///~/site/demo.html");
    expect(fileUrlToPath(tildeUrl)).toBe("~/site/demo.html");

    expect(fileUrlToPath("https://example.com/a.html")).toBeNull();
  });
});

describe("browser URL validation and input normalization", () => {
  it("allows http, https, and web-artifact file URLs while rejecting internal/unsafe ones", () => {
    expect(isAllowedBrowserUrl("https://example.com/docs")).toBe(true);
    expect(isAllowedBrowserUrl("http://localhost:5173")).toBe(true);
    expect(isAllowedBrowserUrl("file:///Users/dev/index.html")).toBe(true);
    expect(isAllowedExternalUrl("file:///Users/dev/index.html")).toBe(false);

    for (const bad of [
      "javascript:alert(1)",
      "data:text/html,<h1>hi</h1>",
      "tauri://localhost/index.html",
      "https://user:pass@example.com",
      "http://asset.localhost/a.png",
      "http://terax-state.localhost/topic",
      "file:///Users/dev/notes.txt",
    ]) {
      expect(isAllowedBrowserUrl(bad)).toBe(false);
    }
  });

  it("normalizes ports, localhost, bare domains, local artifacts, and falls back to Google search", () => {
    const tauriOrigin = "tauri://localhost";
    expect(normalizeBrowserInput(":5173", tauriOrigin)).toBe(
      "http://localhost:5173",
    );
    expect(normalizeBrowserInput("localhost:3000/app", tauriOrigin)).toBe(
      "http://localhost:3000/app",
    );
    expect(
      normalizeBrowserInput("localhost:3000/app", "http://localhost:3000"),
    ).toBeNull();
    expect(normalizeBrowserInput("127.0.0.1:8080", tauriOrigin)).toBe(
      "http://127.0.0.1:8080",
    );
    expect(normalizeBrowserInput("example.com/docs", tauriOrigin)).toBe(
      "https://example.com/docs",
    );
    expect(normalizeBrowserInput("file:///tmp/demo.html", tauriOrigin)).toBe(
      "file:///tmp/demo.html",
    );
    expect(normalizeBrowserInput("/tmp/my report.html", tauriOrigin)).toBe(
      "file:///tmp/my%20report.html",
    );
    expect(normalizeBrowserInput("~/docs/spec.pdf", tauriOrigin)).toBe(
      "file:///~/docs/spec.pdf",
    );

    expect(normalizeBrowserInput("weather", tauriOrigin)).toBe(
      "https://www.google.com/search?q=weather",
    );
    expect(
      normalizeBrowserInput("rust tauri multiwebview & macOS", tauriOrigin),
    ).toBe(
      "https://www.google.com/search?q=rust%20tauri%20multiwebview%20%26%20macOS",
    );
    expect(normalizeBrowserInput("c++ vector vs array", tauriOrigin)).toBe(
      "https://www.google.com/search?q=c%2B%2B%20vector%20vs%20array",
    );

    expect(normalizeBrowserInput("", tauriOrigin)).toBeNull();
    expect(normalizeBrowserInput("   ", tauriOrigin)).toBeNull();
    expect(
      normalizeBrowserInput("javascript:alert(1)", tauriOrigin),
    ).toBeNull();
    expect(
      normalizeBrowserInput("data:text/html,test", tauriOrigin),
    ).toBeNull();
    expect(normalizeBrowserInput("/etc/passwd", tauriOrigin)).toBeNull();
    expect(normalizeBrowserInput("~/notes.txt", tauriOrigin)).toBeNull();
    expect(normalizeBrowserInput("tauri.localhost", tauriOrigin)).toBeNull();
  });

  it("gates remote search suggestions away from URLs, ports, localhost, and private paths", () => {
    for (const blocked of [
      "",
      "a",
      "https://github.com/login",
      "http://localhost:3000",
      "github.com",
      "docs.rs/tokio",
      "localhost",
      "localhost:5173",
      ":5173",
      "127.0.0.1:8080",
      "/Users/alice/secret.html",
      "~/Desktop/index.html",
      "C:\\Users\\demo\\a.html",
      "javascript:alert(1)",
      "tauri.localhost",
    ]) {
      expect(shouldRequestRemoteSuggest(blocked)).toBe(false);
    }

    for (const allowed of [
      "ru",
      "rust tokio tutorial",
      "solidjs createEffect vs react 19.1",
    ]) {
      expect(shouldRequestRemoteSuggest(allowed)).toBe(true);
    }
  });
});
