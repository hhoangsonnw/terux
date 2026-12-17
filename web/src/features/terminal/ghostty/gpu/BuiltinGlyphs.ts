/**
 * Procedural ("builtin") glyphs: box drawing, block elements, braille,
 * powerline separators and a few legacy-computing shapes are drawn from the
 * cell geometry instead of the font, as Ghostty, kitty, Alacritty and Windows
 * Terminal do. Fonts draw these characters with side bearings and rounded
 * metrics, so borders show gaps between rows and columns; a procedural glyph
 * fills exactly its cell and joins its neighbours at every size and ratio.
 *
 * This module is pure: it turns a code point and a whole-pixel cell size into
 * a coverage mask. The WebGPU and WebGL atlases upload that mask like any other
 * glyph, so both renderers draw the same pixels. Bold and italic never change a
 * builtin glyph.
 */
import { SpriteMask } from "./builtin/SpriteMask";
import {
  drawBlockElement,
  drawBraille,
  isBlockElement,
  isBraille,
} from "./builtin/blockElements";
import { drawBoxDrawing, isBoxDrawing } from "./builtin/boxDrawing";
import {
  isLazyBuiltin,
  lazyBuiltinDraw,
  lazyBuiltinFailed,
  lazyBuiltinPending,
} from "./builtin/lazyGlyphs";
import { drawPowerline, isPowerline } from "./builtin/powerline";
import { builtinLineThickness, type SpriteSpec } from "./builtin/spriteSpec";
import {
  ensureBuiltinGlyphWasm,
  getBuiltinGlyphWasm,
  isWasmGlyphsDisabled,
} from "./builtin/wasmGlyphs";
import type { TerminalFontMetrics } from "./terminalVisuals";

export { builtinLineThickness };

/** The cell a font's builtin glyphs fill, in the metrics' device pixels. */
export function builtinGlyphSpec(metrics: TerminalFontMetrics): SpriteSpec {
  return {
    width: metrics.deviceCellWidth,
    height: metrics.deviceCellHeight,
    thickness: builtinLineThickness(metrics.font.size * metrics.scale),
  };
}

/** Whether `codepoint` is drawn procedurally rather than from the font. */
export function isBuiltinGlyph(codepoint: number): boolean {
  if (codepoint < 0x2500) return false;
  return (
    isBoxDrawing(codepoint) ||
    isBlockElement(codepoint) ||
    isBraille(codepoint) ||
    isPowerline(codepoint) ||
    (isLazyBuiltin(codepoint) && !lazyBuiltinFailed())
  );
}

/**
 * True while `codepoint` is a builtin glyph whose drawing code is still loading
 * (`lazyGlyphs.ts`); the first call starts the load. The caller draws nothing
 * for now: terminals rebuild their atlases when the code arrives.
 */
export function builtinGlyphPending(codepoint: number): boolean {
  return isLazyBuiltin(codepoint) && lazyBuiltinPending();
}

/**
 * Draws builtin glyphs for one cell size. The returned mask (`width * height`
 * coverage bytes, row-major, top row first) lives in the renderer's or shared
 * WASM scratch buffer and is valid until the next render call. A rarely used
 * glyph (`lazyGlyphs.ts`) returns null until its code has loaded
 * (`builtinGlyphPending`).
 */
export class BuiltinGlyphRenderer {
  private mask: SpriteMask | null = null;
  private wasmView: Uint8Array | null = null;
  private wasmBuffer: ArrayBuffer | null = null;
  private readonly pixelLen: number;
  private readonly useWasm: boolean;

  constructor(readonly spec: SpriteSpec) {
    this.pixelLen = spec.width * spec.height;
    this.useWasm = !isWasmGlyphsDisabled();
    if (this.useWasm) ensureBuiltinGlyphWasm();
  }

  /** Scratch memory held by this renderer. */
  get byteSize(): number {
    return this.mask ? this.mask.byteSize : this.pixelLen;
  }

  render(codepoint: number): Uint8Array | null {
    if (codepoint < 0x2500) return null;
    const { spec } = this;
    if (this.useWasm) {
      const wasm = getBuiltinGlyphWasm();
      if (wasm) {
        const renderedLen =
          wasm.renderDirect(
            codepoint,
            spec.width,
            spec.height,
            spec.thickness,
          ) >>> 0;
        if (renderedLen > 0 && renderedLen === this.pixelLen) {
          const buffer = wasm.buffer;
          if (this.wasmBuffer !== buffer || !this.wasmView) {
            this.wasmBuffer = buffer;
            this.wasmView = new Uint8Array(buffer, wasm.ptr, this.pixelLen);
          }
          return this.wasmView;
        }
      }
    }
    if (!isBuiltinGlyph(codepoint)) return null;
    let mask = this.mask;
    if (!mask) {
      mask = new SpriteMask(spec.width, spec.height);
      this.mask = mask;
    }
    if (isLazyBuiltin(codepoint)) {
      const draw = lazyBuiltinDraw();
      if (!draw) return null;
      mask.clear();
      draw(mask, spec, codepoint);
      return mask.data;
    }
    mask.clear();
    if (isBoxDrawing(codepoint)) drawBoxDrawing(mask, spec, codepoint);
    else if (isBlockElement(codepoint)) drawBlockElement(mask, spec, codepoint);
    else if (isBraille(codepoint)) drawBraille(mask, spec, codepoint);
    else drawPowerline(mask, spec, codepoint);
    return mask.data;
  }
}
