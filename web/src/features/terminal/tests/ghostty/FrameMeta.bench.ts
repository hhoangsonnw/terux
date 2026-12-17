import { decodeNativeFrame } from "@/features/terminal/ghostty/core/nativeFrame";
import { bench, describe } from "vitest";

type Scenario = {
  readonly name: string;
  readonly markers: number;
  readonly matches: number;
  readonly withSelection: boolean;
  readonly events: number;
};

const SCENARIOS: readonly Scenario[] = [
  {
    name: "streaming_plain (0 markers, 0 spans)",
    markers: 0,
    matches: 0,
    withSelection: false,
    events: 0,
  },
  {
    name: "blocks_400_markers (400 markers, 2 ev)",
    markers: 400,
    matches: 0,
    withSelection: false,
    events: 2,
  },
  {
    name: "blocks_2048_markers (2048 markers, sel)",
    markers: 2048,
    matches: 0,
    withSelection: true,
    events: 0,
  },
  {
    name: "search_2048_spans (2048 spans, 500 mk)",
    markers: 500,
    matches: 2048,
    withSelection: false,
    events: 0,
  },
];

function emptyFrame(): Uint8Array {
  const bytes = new Uint8Array(42);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, bytes.length, true);
  bytes.set([0x54, 0x56, 0x54, 1], 4);
  view.setUint16(10, 120, true);
  view.setUint16(12, 40, true);
  view.setUint32(14, 1, true);
  return bytes;
}

function attachMeta(base: Uint8Array, meta: Uint8Array): Uint8Array {
  const out = new Uint8Array(base.length + 4 + meta.length);
  out.set(base);
  const view = new DataView(out.buffer);
  view.setUint32(0, out.length, true);
  view.setUint32(base.length, meta.length, true);
  out.set(meta, base.length + 4);
  return out;
}

function buildJsonMeta(s: Scenario): Uint8Array {
  const markers = Array.from({ length: s.markers }, (_, i) => ({
    id: i + 1,
    line: i * 3,
    column: i % 80,
  }));
  const searchMatches = Array.from({ length: s.matches }, (_, i) => ({
    row: i % 40,
    startColumn: (i * 5) % 100,
    endColumn: ((i * 5) % 100) + 6,
    selected: i === 0,
  }));
  const events = Array.from({ length: s.events }, (_, i) =>
    i % 2 === 0
      ? { type: "prompt-start", marker: i + 1 }
      : { type: "end-of-input", command: "cargo test --locked", marker: i + 1 },
  );
  return new TextEncoder().encode(
    JSON.stringify({
      modes: [1, 7, 12, 25, 1000, 1006, 2004],
      ansiModes: [4],
      kittyFlags: 1,
      history: 4500,
      offset: 0,
      origin: 4500,
      cursorLine: 4538,
      cursorColumn: 24,
      markers,
      search: {
        active: s.matches > 0,
        pending: false,
        complete: true,
        generation: 3,
        totalMatches: s.matches,
        selectedIndex: s.matches > 0 ? 0 : -1,
      },
      searchMatches,
      selection: s.withSelection
        ? {
            anchor: { line: 4510, column: 4 },
            focus: { line: 4522, column: 48 },
            rectangular: false,
          }
        : null,
      selectionSeq: 9,
      eventStart: 1,
      events,
    }),
  );
}

function buildBinaryMeta(s: Scenario): Uint8Array {
  const encoder = new TextEncoder();
  const parts: number[] = [];
  const u16 = (v: number) => parts.push(v & 0xff, (v >>> 8) & 0xff);
  const u32 = (v: number) =>
    parts.push(
      v & 0xff,
      (v >>> 8) & 0xff,
      (v >>> 16) & 0xff,
      (v >>> 24) & 0xff,
    );
  const i32 = (v: number) => u32(v | 0);
  const u64 = (v: number) => {
    u32(v >>> 0);
    u32(Math.floor(v / 4294967296) >>> 0);
  };
  const str = (text: string) => {
    const raw = encoder.encode(text);
    u32(raw.length);
    for (const b of raw) parts.push(b);
  };

  parts.push(0x54, 0x4d, 0x44, 0x01);
  parts.push((s.withSelection ? 1 : 0) | (s.matches > 0 ? 4 : 0) | 16, 1);
  u16(24);
  u32(0);
  u32(4500);
  u32(4500);
  u32(4538);
  u32(9);
  u32(3);
  u32(s.matches);
  i32(s.matches > 0 ? 0 : -1);
  u64(1);

  if (s.withSelection) {
    u32(4510);
    u16(4);
    u32(4522);
    u16(48);
  }
  const dec = [1, 7, 12, 25, 1000, 1006, 2004];
  u16(dec.length);
  for (const m of dec) u16(m);
  u16(1);
  u16(4);
  u16(s.markers);
  for (let i = 0; i < s.markers; i++) {
    u32(i + 1);
    u32(i * 3);
    u16(i % 80);
  }
  u16(s.matches);
  for (let i = 0; i < s.matches; i++) {
    u16(i % 40);
    u16((i * 5) % 100);
    u16(((i * 5) % 100) + 6);
    parts.push(i === 0 ? 1 : 0);
  }
  u16(s.events);
  for (let i = 0; i < s.events; i++) {
    if (i % 2 === 0) {
      parts.push(5, 1);
      u32(i + 1);
    } else {
      parts.push(7, 1);
      u32(i + 1);
      str("cargo test --locked");
    }
  }
  return new Uint8Array(parts);
}

const base = emptyFrame();
let sink = 0;

for (const s of SCENARIOS) {
  const jsonPacket = attachMeta(base, buildJsonMeta(s));
  const binPacket = attachMeta(base, buildBinaryMeta(s));

  describe(s.name, () => {
    bench("legacy JSON metadata decode", () => {
      const frame = decodeNativeFrame(jsonPacket);
      sink += frame.metadata?.markers?.length ?? 0;
    });

    bench("TMD v1 binary metadata decode", () => {
      const frame = decodeNativeFrame(binPacket);
      sink += frame.metadata?.markers?.length ?? 0;
    });
  });
}
void sink;
