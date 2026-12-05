import type { MetaCache } from "../store/meta-cache";
import type { VectorDB } from "../store/vector-db";
import { isMarkdownFile } from "../utils/file-utils";
import type { ProjectFilePolicy } from "./file-policy";
import { readMarkdownDocStatus } from "./markdown-status";
import type { WalkState } from "./walker";

export async function refreshMarkdownDocStatus(
  policy: ProjectFilePolicy,
  metaCache: MetaCache,
  vectorDb: VectorDB,
  cachedPaths: ReadonlySet<string>,
  vectorPaths: ReadonlySet<string>,
  state: WalkState,
  aborted: () => boolean,
): Promise<void> {
  const root = policy.projectRoot;
  const files = new Map<string, string>();
  let started = false;
  let failed = false;
  for (const file of cachedPaths) {
    if (aborted()) return;
    if (!vectorPaths.has(file) || !isMarkdownFile(file)) continue;
    const cached = metaCache.get(file);
    if (!cached || cached.docStatusRefresh === "indexed") continue;
    if (!started) {
      if (metaCache.hasDocStatusRefresh(root)) return;
      if (!(await vectorDb.hasDocStatusColumn())) {
        throw new Error(
          "Markdown status refresh requires the doc_status column",
        );
      }
      const directory = await policy.classifyDirectory(root);
      if (directory.status === "error") throw directory.error;
      if (directory.status !== "traverse") return;
      started = true;
    }
    try {
      const classified = await policy.classifyFile(file);
      if (classified.status === "error") throw classified.error;
      // Ordinary reconciliation retires unavailable/excluded rows. Preserve
      // their work if the file is re-included before that deletion commits.
      if (
        classified.status !== "indexable" ||
        (await readMarkdownDocStatus(file, root))
      ) {
        files.set(file, cached.hash);
      }
    } catch (error) {
      failed = true;
      state.errors.push({ path: file, error });
    }
  }
  // Keep the old marker absent for an incomplete scan or interrupted project.
  // The transaction publishes the marker and all refresh work together.
  if (!started || failed || aborted()) return;
  const directory = await policy.classifyDirectory(root);
  if (directory.status === "error") throw directory.error;
  if (directory.status === "traverse" && !aborted())
    await metaCache.commitDocStatusRefresh(root, files);
}
