import {
  commands as browserCommands,
  type DetectedCredentialSource,
  type SavedBrowserLogin,
} from "@/core/browserBindings";
import { Button } from "@/ui/button";
import { Checkbox } from "@/ui/checkbox";
import { Dialog } from "@/ui/dialog";
import { Icon } from "@/ui/Icon";
import { Input } from "@/ui/input";
import { toast } from "@/ui/toast";
import {
  ArrowReloadHorizontalIcon,
  Delete02Icon,
  Key01Icon,
  Search01Icon,
} from "@hugeicons/core-free-icons";
import {
  createMemo,
  createSignal,
  For,
  onSettled,
  Show,
  untrack,
} from "solid-js";

export type ImportedCredentialsNotice = {
  importedLogins: number;
  importedCookies: number;
  domains: string[];
};

type DialogTab = "detect" | "saved";
type DetectKind = "logins" | "cookies";

function formatSavedHost(origin: string): string {
  try {
    return new URL(origin).host;
  } catch {
    return origin;
  }
}

export function BrowserCredentialsDialog(props: {
  tabId: number;
  subTabId: number;
  currentOrigin: string | null;
  preferSavedTab?: boolean;
  initialDetectKind?: DetectKind;
  initialDetectFilter?: string;
  onClose(): void;
  onImported(notice: ImportedCredentialsNotice): void;
  onSavedChanged(): void;
}) {
  let csvInput!: HTMLInputElement;

  const [tab, setTab] = createSignal<DialogTab>(
    untrack(() => props.preferSavedTab) ? "saved" : "detect",
  );
  const [detectKind, setDetectKind] = createSignal<DetectKind>(
    untrack(() => props.initialDetectKind ?? "logins"),
  );
  const [sources, setSources] = createSignal<DetectedCredentialSource[]>([]);
  const [selectedSourceId, setSelectedSourceId] = createSignal<string | null>(
    null,
  );
  const [detecting, setDetecting] = createSignal(true);
  const [detectError, setDetectError] = createSignal<string | null>(null);
  const [detectFilter, setDetectFilter] = createSignal(
    untrack(() => props.initialDetectFilter ?? ""),
  );
  const [selectedLoginIds, setSelectedLoginIds] = createSignal<number[]>([]);
  const [selectedDomains, setSelectedDomains] = createSignal<string[]>([]);
  const [importing, setImporting] = createSignal(false);

  const [savedLogins, setSavedLogins] = createSignal<SavedBrowserLogin[]>([]);
  const [loadingSaved, setLoadingSaved] = createSignal(true);
  const [savedFilter, setSavedFilter] = createSignal("");
  const [fillingId, setFillingId] = createSignal<string | null>(null);
  const [deletingId, setDeletingId] = createSignal<string | null>(null);

  let disposed = false;

  async function scanSystemBrowsers() {
    setDetecting(true);
    setDetectError(null);
    try {
      const detected = await browserCommands.browserDetectCredentialSources();
      if (disposed) return;
      setSources(detected);
      const currentId = selectedSourceId();
      const next =
        detected.find((item) => item.sourceId === currentId) ?? detected[0];
      if (next) {
        selectSource(next);
      } else {
        setSelectedSourceId(null);
        setSelectedLoginIds([]);
        setSelectedDomains([]);
      }
    } catch (reason) {
      if (disposed) return;
      setDetectError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (!disposed) setDetecting(false);
    }
  }

  async function loadSavedLogins() {
    setLoadingSaved(true);
    try {
      const list = await browserCommands.browserSavedLogins();
      if (disposed) return;
      setSavedLogins(list);
    } catch (reason) {
      if (!disposed) {
        toast.error(
          reason instanceof Error
            ? reason.message
            : "Failed to load saved credentials",
        );
      }
    } finally {
      if (!disposed) setLoadingSaved(false);
    }
  }

  function selectSource(source: DetectedCredentialSource) {
    setSelectedSourceId(source.sourceId);
    setSelectedLoginIds([]);
    setSelectedDomains([]);
    let nextKind = detectKind();
    if (
      nextKind === "logins" &&
      source.logins.length === 0 &&
      source.cookieDomains.length > 0
    ) {
      nextKind = "cookies";
      setDetectKind("cookies");
    } else if (
      source.logins.length > 0 &&
      nextKind === "cookies" &&
      source.cookieDomains.length === 0
    ) {
      nextKind = "logins";
      setDetectKind("logins");
    }
    if (
      nextKind === "cookies" &&
      detectFilter().trim().toLowerCase() === "google.com"
    ) {
      const googleHosts = source.cookieDomains
        .filter((d) => {
          const h = d.host.toLowerCase();
          return (
            h === "google.com" ||
            h.endsWith(".google.com") ||
            h === "youtube.com" ||
            h.endsWith(".youtube.com")
          );
        })
        .map((d) => d.host);
      if (googleHosts.length > 0) {
        setSelectedDomains(googleHosts);
      }
    }
  }

  onSettled(() => {
    disposed = false;
    void scanSystemBrowsers();
    void loadSavedLogins();
    return () => {
      disposed = true;
    };
  });

  const activeSource = createMemo(
    () =>
      sources().find((item) => item.sourceId === selectedSourceId()) ?? null,
  );

  const filteredDetectedLogins = createMemo(() => {
    const src = activeSource();
    if (!src) return [];
    const q = detectFilter().trim().toLowerCase();
    if (!q) return src.logins;
    return src.logins.filter(
      (item) =>
        item.origin.toLowerCase().includes(q) ||
        item.username.toLowerCase().includes(q),
    );
  });

  const filteredCookieDomains = createMemo(() => {
    const src = activeSource();
    if (!src) return [];
    const q = detectFilter().trim().toLowerCase();
    if (!q) return src.cookieDomains;
    return src.cookieDomains.filter((item) =>
      item.host.toLowerCase().includes(q),
    );
  });

  const selectedLoginSet = createMemo(() => new Set(selectedLoginIds()));
  const selectedDomainSet = createMemo(() => new Set(selectedDomains()));

  const totalSelectedCount = createMemo(
    () => selectedLoginIds().length + selectedDomains().length,
  );

  function setLoginSelected(id: number, checked: boolean) {
    setSelectedLoginIds((prev) =>
      checked
        ? prev.includes(id)
          ? prev
          : [...prev, id]
        : prev.filter((item) => item !== id),
    );
  }

  function setDomainSelected(host: string, checked: boolean) {
    setSelectedDomains((prev) =>
      checked
        ? prev.includes(host)
          ? prev
          : [...prev, host]
        : prev.filter((item) => item !== host),
    );
  }

  function selectAllVisible() {
    if (detectKind() === "logins") {
      const visibleIds = filteredDetectedLogins().map((item) => item.id);
      setSelectedLoginIds((prev) =>
        Array.from(new Set([...prev, ...visibleIds])),
      );
    } else {
      const visibleHosts = filteredCookieDomains().map((item) => item.host);
      setSelectedDomains((prev) =>
        Array.from(new Set([...prev, ...visibleHosts])),
      );
    }
  }

  function clearSelection() {
    if (detectKind() === "logins") {
      setSelectedLoginIds([]);
    } else {
      setSelectedDomains([]);
    }
  }

  async function importSelected() {
    const src = activeSource();
    if (!src || importing()) return;
    const loginIds = selectedLoginIds();
    const domains = selectedDomains();
    if (loginIds.length === 0 && domains.length === 0) return;

    setImporting(true);
    let importedLogins = 0;
    let importedCookies = 0;
    try {
      if (loginIds.length > 0) {
        const res = await browserCommands.browserImportLogins(
          src.sourceId,
          loginIds,
        );
        importedLogins = res.importedLogins;
      }
      if (domains.length > 0) {
        const res = await browserCommands.browserImportCookies(
          src.sourceId,
          domains,
        );
        importedCookies = res.importedCookies;
      }
      if (disposed) return;

      const summaryParts: string[] = [];
      if (importedLogins > 0) {
        summaryParts.push(
          `${importedLogins} login${importedLogins === 1 ? "" : "s"}`,
        );
      }
      if (importedCookies > 0) {
        summaryParts.push(
          `${importedCookies} cookie${importedCookies === 1 ? "" : "s"}`,
        );
      }
      if (summaryParts.length > 0) {
        toast.success(`Imported ${summaryParts.join(" and ")}`);
      } else {
        toast.info("No new credentials were imported");
      }

      setSelectedLoginIds([]);
      setSelectedDomains([]);
      await loadSavedLogins();
      props.onImported({ importedLogins, importedCookies, domains });
    } catch (reason) {
      if (!disposed) {
        toast.error(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (!disposed) setImporting(false);
    }
  }

  async function handleCsvFile(file: File | undefined) {
    if (!file || importing()) return;
    setImporting(true);
    try {
      const text = await file.text();
      const res = await browserCommands.browserImportCsv(text, file.name);
      if (disposed) return;
      toast.success(
        `Imported ${res.importedLogins} login${res.importedLogins === 1 ? "" : "s"} from CSV`,
      );
      await loadSavedLogins();
      props.onImported({
        importedLogins: res.importedLogins,
        importedCookies: 0,
        domains: [],
      });
    } catch (reason) {
      if (!disposed) {
        toast.error(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (csvInput) csvInput.value = "";
      if (!disposed) setImporting(false);
    }
  }

  const orderedSavedLogins = createMemo(() => {
    const q = savedFilter().trim().toLowerCase();
    const list = q
      ? savedLogins().filter(
          (item) =>
            item.origin.toLowerCase().includes(q) ||
            item.username.toLowerCase().includes(q) ||
            item.sourceBrowser.toLowerCase().includes(q),
        )
      : savedLogins().slice();
    const current = props.currentOrigin;
    return list.sort((a, b) => {
      const aMatch = current !== null && a.origin === current ? 1 : 0;
      const bMatch = current !== null && b.origin === current ? 1 : 0;
      if (aMatch !== bMatch) return bMatch - aMatch;
      return b.updatedAt - a.updatedAt;
    });
  });

  async function fillLogin(login: SavedBrowserLogin) {
    if (fillingId()) return;
    setFillingId(login.id);
    try {
      await browserCommands.browserFillLogin(
        props.tabId,
        props.subTabId,
        login.id,
      );
      if (disposed) return;
      toast.success(`Filled credentials for ${formatSavedHost(login.origin)}`);
      props.onClose();
    } catch (reason) {
      if (!disposed) {
        toast.error(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (!disposed) setFillingId(null);
    }
  }

  async function deleteLogin(login: SavedBrowserLogin) {
    if (deletingId()) return;
    setDeletingId(login.id);
    try {
      await browserCommands.browserDeleteLogin(login.id);
      if (disposed) return;
      setSavedLogins((prev) => prev.filter((item) => item.id !== login.id));
      props.onSavedChanged();
      toast.info(`Removed saved login for ${formatSavedHost(login.origin)}`);
    } catch (reason) {
      if (!disposed) {
        toast.error(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (!disposed) setDeletingId(null);
    }
  }

  return (
    <Dialog
      title="Browser Credentials"
      showCloseButton
      onDismiss={props.onClose}
      class="sm:max-w-2xl max-h-[84vh] grid-rows-[auto_minmax(0,1fr)] gap-4 overflow-hidden"
    >
      <div class="flex min-h-0 min-w-0 flex-col gap-3 overflow-hidden">
        <input
          ref={csvInput}
          type="file"
          accept=".csv,text/csv"
          class="hidden"
          onChange={(e) => void handleCsvFile(e.currentTarget.files?.[0])}
        />

        <div class="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border/60 pb-2">
          <div class="flex items-center gap-1 rounded-md bg-muted/50 p-0.5">
            <Button
              type="button"
              variant={tab() === "detect" ? "secondary" : "ghost"}
              size="sm"
              class="h-7 px-2.5 text-xs"
              onClick={() => setTab("detect")}
            >
              Import from System
            </Button>
            <Button
              type="button"
              variant={tab() === "saved" ? "secondary" : "ghost"}
              size="sm"
              class="h-7 px-2.5 text-xs"
              onClick={() => setTab("saved")}
            >
              Saved in Terux ({savedLogins().length})
            </Button>
          </div>
          <div class="flex items-center gap-1.5">
            <Button
              type="button"
              variant="outline"
              size="sm"
              class="h-7 px-2.5 text-xs"
              disabled={importing()}
              onClick={() => csvInput.click()}
            >
              Import CSV...
            </Button>
            <Show when={tab() === "detect"}>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                class="h-7 px-2 text-xs"
                disabled={detecting()}
                onClick={() => void scanSystemBrowsers()}
              >
                <Icon
                  icon={ArrowReloadHorizontalIcon}
                  size={13}
                  strokeWidth={1.75}
                />
                <span>{detecting() ? "Scanning..." : "Rescan"}</span>
              </Button>
            </Show>
          </div>
        </div>

        <Show when={tab() === "detect"}>
          <div class="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-hidden">
            <Show when={detectError()}>
              {(message) => (
                <div class="shrink-0 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                  {message()}
                </div>
              )}
            </Show>

            <Show
              when={!detecting() || sources().length > 0}
              fallback={
                <div class="py-10 text-center text-xs text-muted-foreground">
                  Scanning installed browsers and profiles...
                </div>
              }
            >
              <Show
                when={sources().length > 0}
                fallback={
                  <div class="rounded-md border border-border/60 bg-muted/20 p-6 text-center text-xs text-muted-foreground">
                    No supported browser profiles were detected on this Mac. Use
                    Import CSV... to import passwords exported from Safari,
                    1Password, or Bitwarden.
                  </div>
                }
              >
                <div class="flex max-h-20 shrink-0 flex-wrap gap-1.5 overflow-y-auto">
                  <For each={sources()}>
                    {(source) => {
                      const active = () =>
                        selectedSourceId() === source.sourceId;
                      const count =
                        source.logins.length + source.cookieDomains.length;
                      return (
                        <button
                          type="button"
                          onClick={() => selectSource(source)}
                          class={[
                            "flex max-w-full items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs transition-colors",
                            active()
                              ? "border-primary bg-primary/10 text-foreground"
                              : "border-border/60 bg-card/40 text-muted-foreground hover:bg-accent hover:text-foreground",
                          ].join(" ")}
                        >
                          <span class="truncate font-medium">
                            {source.browserName}
                          </span>
                          <span class="truncate opacity-70">
                            ({source.profileName})
                          </span>
                          <span class="shrink-0 rounded bg-muted px-1 py-0.5 text-[10px]">
                            {count}
                          </span>
                        </button>
                      );
                    }}
                  </For>
                </div>

                <Show when={activeSource()}>
                  {(src) => (
                    <div class="flex min-h-0 min-w-0 flex-1 flex-col gap-2.5 overflow-hidden">
                      <div class="flex shrink-0 flex-wrap items-center justify-between gap-2">
                        <div class="flex items-center gap-1 rounded-md bg-muted/50 p-0.5">
                          <Button
                            type="button"
                            variant={
                              detectKind() === "logins" ? "secondary" : "ghost"
                            }
                            size="sm"
                            class="h-6.5 px-2 text-xs"
                            onClick={() => setDetectKind("logins")}
                          >
                            Saved Logins ({src().logins.length})
                          </Button>
                          <Button
                            type="button"
                            variant={
                              detectKind() === "cookies" ? "secondary" : "ghost"
                            }
                            size="sm"
                            class="h-6.5 px-2 text-xs"
                            onClick={() => setDetectKind("cookies")}
                          >
                            Signed-in Sessions ({src().cookieDomains.length})
                          </Button>
                        </div>

                        <div class="relative min-w-0 flex-1 sm:max-w-56">
                          <Icon
                            icon={Search01Icon}
                            size={13}
                            strokeWidth={1.75}
                            class="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                          />
                          <Input
                            value={detectFilter()}
                            onInput={(e) =>
                              setDetectFilter(e.currentTarget.value)
                            }
                            placeholder={
                              detectKind() === "logins"
                                ? "Filter sites or usernames..."
                                : "Filter session domains..."
                            }
                            class="h-7 pl-7 text-xs"
                          />
                        </div>
                      </div>

                      <div class="flex shrink-0 flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
                        <span class="min-w-0">
                          Metadata only until import. Keychain prompts once per
                          browser when decrypting selected items.
                        </span>
                        <div class="flex shrink-0 items-center gap-2">
                          <button
                            type="button"
                            class="underline-offset-2 hover:text-foreground hover:underline"
                            onClick={selectAllVisible}
                          >
                            Select all visible
                          </button>
                          <button
                            type="button"
                            class="underline-offset-2 hover:text-foreground hover:underline"
                            onClick={clearSelection}
                          >
                            Clear
                          </button>
                        </div>
                      </div>

                      <div class="min-h-0 flex-1 overflow-y-auto rounded-lg border border-border/60 divide-y divide-border/50">
                        <Show
                          when={detectKind() === "logins"}
                          fallback={
                            <Show
                              when={filteredCookieDomains().length > 0}
                              fallback={
                                <div class="p-6 text-center text-xs text-muted-foreground">
                                  No matching signed-in session domains found.
                                </div>
                              }
                            >
                              <For each={filteredCookieDomains()}>
                                {(domain) => {
                                  const inputId = `cred-cookie-${domain.host}`;
                                  return (
                                    <label
                                      for={inputId}
                                      class="flex cursor-pointer items-center justify-between gap-3 overflow-hidden px-3 py-2 text-xs hover:bg-accent/50"
                                    >
                                      <span class="flex min-w-0 flex-1 items-center gap-2.5">
                                        <Checkbox
                                          id={inputId}
                                          checked={selectedDomainSet().has(
                                            domain.host,
                                          )}
                                          onCheckedChange={(checked) =>
                                            setDomainSelected(
                                              domain.host,
                                              checked,
                                            )
                                          }
                                        />
                                        <span class="truncate font-medium text-foreground">
                                          {domain.host}
                                        </span>
                                      </span>
                                      <span class="shrink-0 text-[11px] text-muted-foreground">
                                        {domain.cookieCount} cookie
                                        {domain.cookieCount === 1 ? "" : "s"}
                                      </span>
                                    </label>
                                  );
                                }}
                              </For>
                            </Show>
                          }
                        >
                          <Show
                            when={filteredDetectedLogins().length > 0}
                            fallback={
                              <div class="p-6 text-center text-xs text-muted-foreground">
                                {src().family === "firefox"
                                  ? "Firefox/Zen passwords require CSV export on macOS (use Import CSV... above), or switch to Signed-in Sessions."
                                  : "No matching saved logins found in this profile."}
                              </div>
                            }
                          >
                            <For each={filteredDetectedLogins()}>
                              {(item) => {
                                const inputId = `cred-login-${item.id}`;
                                return (
                                  <label
                                    for={inputId}
                                    title={item.origin}
                                    class="flex cursor-pointer items-center gap-2.5 overflow-hidden px-3 py-2 text-xs hover:bg-accent/50"
                                  >
                                    <Checkbox
                                      id={inputId}
                                      checked={selectedLoginSet().has(item.id)}
                                      onCheckedChange={(checked) =>
                                        setLoginSelected(item.id, checked)
                                      }
                                    />
                                    <span class="flex min-w-0 flex-1 flex-col gap-0.5">
                                      <span class="truncate font-medium text-foreground">
                                        {formatSavedHost(item.origin)}
                                      </span>
                                      <span class="truncate text-[11px] text-muted-foreground">
                                        {item.username || "(no username)"}
                                      </span>
                                    </span>
                                  </label>
                                );
                              }}
                            </For>
                          </Show>
                        </Show>
                      </div>

                      <div class="flex shrink-0 items-center justify-between gap-2 border-t border-border/60 pt-2.5">
                        <span class="truncate text-xs text-muted-foreground">
                          {selectedLoginIds().length} login
                          {selectedLoginIds().length === 1 ? "" : "s"},{" "}
                          {selectedDomains().length} session domain
                          {selectedDomains().length === 1 ? "" : "s"} selected
                        </span>
                        <div class="flex shrink-0 items-center gap-2">
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            onClick={props.onClose}
                          >
                            Close
                          </Button>
                          <Button
                            type="button"
                            size="sm"
                            disabled={totalSelectedCount() === 0 || importing()}
                            onClick={() => void importSelected()}
                          >
                            {importing()
                              ? "Importing..."
                              : `Import Selected (${totalSelectedCount()})`}
                          </Button>
                        </div>
                      </div>
                    </div>
                  )}
                </Show>
              </Show>
            </Show>
          </div>
        </Show>

        <Show when={tab() === "saved"}>
          <div class="flex min-h-0 min-w-0 flex-1 flex-col gap-3 overflow-hidden">
            <div class="flex shrink-0 flex-wrap items-center justify-between gap-2">
              <div class="relative min-w-0 flex-1 sm:max-w-xs">
                <Icon
                  icon={Search01Icon}
                  size={13}
                  strokeWidth={1.75}
                  class="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                />
                <Input
                  value={savedFilter()}
                  onInput={(e) => setSavedFilter(e.currentTarget.value)}
                  placeholder="Filter saved sites or usernames..."
                  class="h-7 pl-7 text-xs"
                />
              </div>
              <Show when={props.currentOrigin}>
                {(origin) => (
                  <span class="truncate text-[11px] text-muted-foreground">
                    Active site: {origin()}
                  </span>
                )}
              </Show>
            </div>

            <div class="min-h-0 flex-1 overflow-y-auto rounded-lg border border-border/60 divide-y divide-border/50">
              <Show
                when={!loadingSaved() || savedLogins().length > 0}
                fallback={
                  <div class="p-6 text-center text-xs text-muted-foreground">
                    Loading saved logins...
                  </div>
                }
              >
                <Show
                  when={orderedSavedLogins().length > 0}
                  fallback={
                    <div class="p-6 text-center text-xs text-muted-foreground">
                      No saved logins in Terux yet. Switch to Import from System
                      or use Import CSV...
                    </div>
                  }
                >
                  <For each={orderedSavedLogins()}>
                    {(item) => {
                      const matchesCurrent = () =>
                        props.currentOrigin !== null &&
                        item.origin === props.currentOrigin;
                      return (
                        <div class="flex items-center justify-between gap-3 overflow-hidden px-3 py-2 text-xs">
                          <div class="flex min-w-0 flex-1 flex-col gap-0.5">
                            <div class="flex min-w-0 items-center gap-2">
                              <Icon
                                icon={Key01Icon}
                                size={12}
                                strokeWidth={1.75}
                                class="shrink-0 text-muted-foreground"
                              />
                              <span class="truncate font-medium text-foreground">
                                {formatSavedHost(item.origin)}
                              </span>
                              <Show when={matchesCurrent()}>
                                <span class="shrink-0 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                                  This site
                                </span>
                              </Show>
                              <span class="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                {item.sourceBrowser}
                              </span>
                            </div>
                            <span class="truncate pl-5 text-[11px] text-muted-foreground">
                              {item.username || "(no username)"}
                            </span>
                          </div>
                          <div class="flex shrink-0 items-center gap-1.5">
                            <Button
                              type="button"
                              variant={matchesCurrent() ? "default" : "outline"}
                              size="sm"
                              class="h-7 px-2.5 text-xs"
                              disabled={
                                !matchesCurrent() ||
                                fillingId() === item.id ||
                                deletingId() === item.id
                              }
                              title={
                                matchesCurrent()
                                  ? "Fill username and password into active page"
                                  : `Navigate to ${item.origin} to fill this login`
                              }
                              onClick={() => void fillLogin(item)}
                            >
                              {fillingId() === item.id ? "Filling..." : "Fill"}
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon"
                              class="size-7 text-muted-foreground hover:text-destructive"
                              disabled={deletingId() === item.id}
                              aria-label={`Delete login for ${item.username || item.origin}`}
                              title="Delete saved login"
                              onClick={() => void deleteLogin(item)}
                            >
                              <Icon
                                icon={Delete02Icon}
                                size={13}
                                strokeWidth={1.75}
                              />
                            </Button>
                          </div>
                        </div>
                      );
                    }}
                  </For>
                </Show>
              </Show>
            </div>
          </div>
        </Show>
      </div>
    </Dialog>
  );
}
