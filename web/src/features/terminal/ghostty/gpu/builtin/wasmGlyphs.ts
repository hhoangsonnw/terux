export const WASM_GLYPHS_STORAGE_KEY = "terax.experimental.wasm-glyphs";

export type WasmGlyphKernel = {
  readonly buffer: ArrayBuffer;
  readonly ptr: number;
  renderDirect(
    codepoint: number,
    width: number,
    height: number,
    thickness: number,
  ): number;
};

type WasmExports = {
  memory: WebAssembly.Memory;
  glyph_buf_ptr(): number;
  render_builtin_glyph(
    codepoint: number,
    width: number,
    height: number,
    thickness: number,
  ): number;
};

let kernel: WasmGlyphKernel | null = null;
let loading: Promise<WasmGlyphKernel | null> | null = null;
let failed = false;

export function isWasmGlyphsDisabled(): boolean {
  try {
    return (
      typeof localStorage !== "undefined" &&
      localStorage.getItem(WASM_GLYPHS_STORAGE_KEY) === "off"
    );
  } catch {
    return false;
  }
}

function bindExports(exports: WebAssembly.Exports): WasmGlyphKernel {
  const { memory, glyph_buf_ptr, render_builtin_glyph } =
    exports as unknown as WasmExports;
  const ptr = glyph_buf_ptr() >>> 0;
  return {
    get buffer() {
      return memory.buffer;
    },
    ptr,
    renderDirect: render_builtin_glyph,
  };
}

export async function loadBuiltinGlyphWasm(
  bytes?: BufferSource,
): Promise<WasmGlyphKernel | null> {
  if (bytes) {
    const result = await WebAssembly.instantiate(bytes);
    kernel = bindExports(result.instance.exports);
    failed = false;
    loading = Promise.resolve(kernel);
    return kernel;
  }
  if (kernel) return kernel;
  if (failed || isWasmGlyphsDisabled()) return null;
  if (typeof WebAssembly !== "object" || typeof fetch !== "function") {
    return null;
  }
  loading ??= (async () => {
    try {
      const url = new URL("./terax-glyphs.wasm", import.meta.url).href;
      const response = await fetch(url);
      if (!response.ok) throw new Error(String(response.status));
      const fallback = response.clone();
      let instance: WebAssembly.Instance;
      try {
        ({ instance } = await WebAssembly.instantiateStreaming(response));
        void fallback.body?.cancel();
      } catch {
        ({ instance } = await WebAssembly.instantiate(
          await fallback.arrayBuffer(),
        ));
      }
      kernel = bindExports(instance.exports);
      return kernel;
    } catch {
      failed = true;
      return null;
    }
  })();
  return loading;
}

export function ensureBuiltinGlyphWasm(): void {
  if (kernel || loading || failed || isWasmGlyphsDisabled()) return;
  void loadBuiltinGlyphWasm();
}

export function getBuiltinGlyphWasm(): WasmGlyphKernel | null {
  return kernel;
}

export function resetBuiltinGlyphWasmForTest(): void {
  kernel = null;
  loading = null;
  failed = false;
}
