import { inner } from "numkong";
import { describe, expect, it } from "vitest";
import { createMaxSimScorer, maxSim } from "../src/lib/workers/colbert-math";

describe("MaxSim scoring", () => {
  it("sums each query token's best document match for arrays and typed views", () => {
    const query = [
      [1, 0],
      [0, 1],
    ];
    const docs = [
      [0.5, 0.25],
      [-1, 0.75],
    ];
    expect(maxSim(query, docs)).toBe(1.25);
    const backing = new Float32Array([99, 0.5, 0.25, -1, 0.75, 99]);
    expect(
      maxSim(
        query.map((row) => new Float32Array(row)),
        [backing.subarray(1, 3), backing.subarray(3, 5)],
      ),
    ).toBe(1.25);
    expect(Array.from(backing)).toEqual([99, 0.5, 0.25, -1, 0.75, 99]);
  });

  it("retains negative best matches instead of clamping them to zero", () => {
    expect(
      maxSim(
        [
          [1, 0],
          [0, 1],
        ],
        [
          [-2, -3],
          [-1, -4],
        ],
      ),
    ).toBe(-4);
  });

  it("uses only shared dimensions for ragged query and document rows", () => {
    expect(maxSim([[1, 2], [3]], [[2], [1, 4, 99]])).toBe(15);
  });

  it("handles empty matrices and empty token rows", () => {
    expect(maxSim([], [[1]])).toBe(0);
    expect(maxSim([[1]], [])).toBe(0);
    expect(maxSim([[], [1]], [[], [2]])).toBe(2);
  });

  it("matches an independent scalar reference on 48d inputs", () => {
    const query = Array.from({ length: 32 }, (_, i) =>
      Float32Array.from({ length: 48 }, (_, d) => Math.sin(i * 48 + d) / 8),
    );
    const docs = Array.from({ length: 128 }, (_, i) =>
      Float32Array.from({ length: 48 }, (_, d) => Math.cos(i * 48 + d) / 8),
    );
    const expected = query.reduce(
      (total, q) =>
        total +
        Math.max(
          ...docs.map((doc) =>
            q.reduce((dot, value, d) => dot + value * doc[d], 0),
          ),
        ),
      0,
    );
    expect(maxSim(query, docs)).toBeCloseTo(expected, 5);
  });

  it("scores every document token while reusing a packed query", () => {
    const query = Array.from({ length: 8 }, (_, i) =>
      Float32Array.from({ length: 48 }, (_, d) => Math.sin(i * 48 + d)),
    );
    const score = createMaxSimScorer(query);
    for (const count of [128, 8, 512, 3, 0, 32]) {
      const docs = Array.from({ length: count }, (_, i) =>
        Float32Array.from({ length: 48 }, (_, d) => Math.cos(i * 48 + d)),
      );
      const expected =
        docs.length === 0
          ? 0
          : query.reduce(
              (sum, q) => sum + Math.max(...docs.map((d) => inner(q, d))),
              0,
            );
      expect(score(docs)).toBe(expected);
    }
  });

  it("retains pairwise handling of non-finite 48d inputs", () => {
    const query = Array.from({ length: 8 }, () => new Float32Array(48).fill(1));
    const docs = Array.from({ length: 16 }, () => new Float32Array(48).fill(1));
    docs[0][0] = NaN;
    expect(maxSim(query, docs)).toBe(384);
    query[0][0] = NaN;
    expect(maxSim(query, docs)).toBe(336);
  });
});
