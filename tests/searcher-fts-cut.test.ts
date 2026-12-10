import { describe, expect, it } from "vitest";
import { settledFtsRows } from "../src/lib/search/searcher";

type Row = { id: string; _score: number };

/** LanceDB's answer: the top `limit` by score, ties at the cut in any order. */
function store(rows: Row[], tieOrder: "asc" | "desc") {
  const calls: number[] = [];
  const fetch = async (limit: number) => {
    calls.push(limit);
    const sorted = [...rows].sort(
      (a, b) =>
        b._score - a._score ||
        (tieOrder === "asc" ? a.id.localeCompare(b.id) : b.id.localeCompare(a.id)),
    );
    return sorted.slice(0, limit) as never[];
  };
  return { fetch, calls };
}

describe("settledFtsRows", () => {
  const rows: Row[] = [
    ...Array.from({ length: 499 }, (_, i) => ({ id: `a${String(i).padStart(3, "0")}`, _score: 10 + i })),
    { id: "tie-1", _score: 5 },
    { id: "tie-2", _score: 5 },
    ...Array.from({ length: 100 }, (_, i) => ({ id: `z${i}`, _score: 1 })),
  ];

  it("keeps the same row at a tied cut whichever order LanceDB returns", async () => {
    const a = await settledFtsRows(store(rows, "asc").fetch, 500);
    const b = await settledFtsRows(store(rows, "desc").fetch, 500);
    expect(a.map((r) => r.id)).toEqual(b.map((r) => r.id));
    expect(a).toHaveLength(500);
    expect(a[499].id).toBe("tie-1");
  });

  it("fetches more while the tie reaches the end of the fetch", async () => {
    const wide: Row[] = [
      ...Array.from({ length: 450 }, (_, i) => ({ id: `a${i}`, _score: 100 + i })),
      ...Array.from({ length: 200 }, (_, i) => ({ id: `t${String(i).padStart(3, "0")}`, _score: 5 })),
    ];
    const s = store(wide, "desc");
    const out = await settledFtsRows(s.fetch, 500);
    expect(s.calls).toEqual([564, 1128]);
    expect(out[499].id).toBe("t049");
  });
});
