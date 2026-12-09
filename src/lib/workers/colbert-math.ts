import { inner } from "numkong";
import { preparePackedMaxSim } from "./colbert-packed";

export function maxSim(
  queryEmbeddings: number[][] | Float32Array[],
  docEmbeddings: number[][] | Float32Array[],
): number {
  if (queryEmbeddings.length === 0 || docEmbeddings.length === 0) {
    return 0;
  }
  return createMaxSimScorer(queryEmbeddings)(docEmbeddings);
}

/** Prepare one query for synchronous scoring of a document batch. */
export function createMaxSimScorer(
  queryEmbeddings: number[][] | Float32Array[],
): (document: number[][] | Float32Array[]) => number {
  if (queryEmbeddings.length === 0) return () => 0;
  const qVecs = queryEmbeddings.map((v) =>
    v instanceof Float32Array ? v : new Float32Array(v),
  );
  // Packing overhead outweighs batching for tiny queries.
  const packed = qVecs.length >= 4 ? preparePackedMaxSim(qVecs) : undefined;
  return (docEmbeddings) => {
    // Every document token counts. Keep the original views: ordinary 48d
    // pairs need no subarray allocations.
    const dVecs: Float32Array[] = [];
    for (const vec of docEmbeddings) {
      dVecs.push(vec instanceof Float32Array ? vec : new Float32Array(vec));
    }
    if (dVecs.length === 0) return 0;
    const packedScore = packed?.(dVecs);
    if (packedScore !== undefined) return packedScore;

    let totalScore = 0;
    for (const qVec of qVecs) {
      let maxDotProduct = -Infinity;
      for (const dVec of dVecs) {
        const dot =
          qVec.length === dVec.length
            ? inner(qVec, dVec)
            : inner(
                qVec.subarray(0, Math.min(qVec.length, dVec.length)),
                dVec.subarray(0, Math.min(qVec.length, dVec.length)),
              );
        if (dot > maxDotProduct) maxDotProduct = dot;
      }
      if (maxDotProduct === -Infinity) maxDotProduct = 0;
      totalScore += maxDotProduct;
    }

    return totalScore;
  };
}

export function cosineSim(
  a: number[] | Float32Array,
  b: number[] | Float32Array,
): number {
  const aVec = a instanceof Float32Array ? a : new Float32Array(a);
  const bVec = b instanceof Float32Array ? b : new Float32Array(b);

  const dim = Math.min(aVec.length, bVec.length);
  if (aVec.length !== bVec.length) {
    return inner(aVec.subarray(0, dim), bVec.subarray(0, dim));
  }
  return inner(aVec, bVec);
}
