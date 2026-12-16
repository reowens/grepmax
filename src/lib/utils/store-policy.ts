import * as path from "node:path";
import type { StoreEntry } from "./stores";

// Like repo-status.ts, ship the same dependency-free code to standalone hooks.
export const { assertOrdinaryStore, excluded, isStoreRefusal, ordinaryStore, readRoutes, STORE_MARKER } =
  require(path.join(__dirname, "../../../plugins/grepmax/hooks/store-policy.js")) as {
    assertOrdinaryStore(file: string): void;
    isStoreRefusal(error: unknown): boolean;
    ordinaryStore(file: string, home?: string): boolean;
    readRoutes(file: string): StoreEntry[];
    excluded(dir: string, records: string, marker: string): boolean;
    STORE_MARKER: string;
  };
