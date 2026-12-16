import type { Stats } from "node:fs";
import * as fs from "node:fs";
import * as path from "node:path";
import ignore, { type Ignore } from "ignore";
import { MAX_FILE_SIZE_BYTES } from "../../config";
import { isIndexableFile } from "../utils/file-utils";
import { STORE_MARKER } from "../utils/store-policy";
import { isPathWithin } from "../utils/path-containment";
import { DEFAULT_IGNORE_PATTERNS } from "./ignore-patterns";
import {
  PRIVATE_MARKER,
  PRIVATE_REFUSAL,
  privateRootBlocked,
  privateRootExcluded,
} from "./private-root";

export type FilePolicyResult =
  | { status: "indexable"; stat: Stats }
  | { status: "excluded"; reason: string }
  | { status: "missing" }
  | { status: "error"; error: unknown; protectedPath: string };

export type DirectoryPolicyResult =
  | { status: "traverse" }
  | { status: "excluded"; reason: string }
  | { status: "missing" }
  | { status: "error"; error: unknown; protectedPath: string };

/** Patterns applied from the project root at any depth, before any policy file. */
export const ROOT_IGNORE_PATTERNS = [
  ...DEFAULT_IGNORE_PATTERNS,
  ".git",
  ".gmax",
];

// Keep in sync with walk/patterns.rs. Never used for source indexing.
const MAX_PDF_BYTES = 16 * 1024 * 1024;

type IgnoreScope = { dir: string; filter: Ignore | null; rules: string };

export class IgnorePolicyReadError extends Error {
  constructor(
    readonly protectedPath: string,
    readonly cause: unknown,
  ) {
    super(`Unable to read ignore policy under ${protectedPath}`);
    this.name = "IgnorePolicyReadError";
  }
}

export class ProjectFilePolicy {
  readonly projectRoot: string;
  private canonicalRoot: string | null;
  private readonly rootFilter: Ignore;
  private readonly ignoreFiles: string[];
  private readonly ignoreCache = new Map<string, Promise<IgnoreScope>>();
  // Scopes whose ignore files have finished loading, for synchronous checks.
  private readonly loadedScopes = new Map<string, IgnoreScope>();

  constructor(
    projectRoot: string,
    options: { additionalPatterns?: string[]; ignoreFiles?: string[] } = {},
  ) {
    this.projectRoot = path.resolve(projectRoot);
    try {
      this.canonicalRoot = fs.realpathSync(this.projectRoot);
    } catch {
      // Root availability is classified by the walker. Construction must not
      // turn a transient mount/root failure into a permanently wedged watcher.
      this.canonicalRoot = null;
    }
    this.ignoreFiles = options.ignoreFiles ?? [".gitignore", ".gmaxignore"];
    this.rootFilter = ignore().add([
      ...ROOT_IGNORE_PATTERNS,
      ...(options.additionalPatterns ?? []),
    ]);
  }

  isPolicyFile(absPath: string): boolean {
    const name = path.basename(absPath);
    return name === PRIVATE_MARKER || name === STORE_MARKER || this.ignoreFiles.includes(name);
  }

  invalidateIgnoreCache(): void {
    this.ignoreCache.clear();
    this.loadedScopes.clear();
  }

  /**
   * Synchronous, best-effort ignore check against policy already in memory:
   * the default patterns plus every .gitignore/.gmaxignore scope an earlier
   * classify has loaded. Never touches the filesystem, so it is safe on the
   * watcher's event path. `false` only means "not provably ignored yet" —
   * callers must still classify before indexing. A directory is checked as
   * `classifyDirectory` checks it: its own policy files do not apply.
   */
  isIgnoredByLoadedPolicy(absPath: string, isDirectory = false): boolean {
    const resolved = path.resolve(absPath);
    if (!this.isLexicallyContained(resolved)) return true;
    const rootRelative = this.relative(resolved);
    if (!rootRelative) return false;
    const suffix = isDirectory ? "/" : "";
    if (this.rootFilter.ignores(rootRelative + suffix)) return true;
    for (const dir of this.scopeDirectories(path.dirname(resolved))) {
      const scope = this.loadedScopes.get(dir);
      if (!scope?.filter) continue;
      const relative = path
        .relative(scope.dir, resolved)
        .split(path.sep)
        .join("/");
      if (relative && scope.filter.ignores(relative + suffix)) return true;
    }
    return false;
  }

  /** The raw rules of one directory's own policy files, read and cached the
   * same way classification reads them. Throws IgnorePolicyReadError. */
  async ignoreRules(dir: string): Promise<string> {
    if (privateRootBlocked(dir)) return "";
    return (await this.loadIgnoreScope(path.resolve(dir))).rules;
  }

  isLexicallyContained(absPath: string): boolean {
    return isPathWithin(this.projectRoot, path.resolve(absPath));
  }

  normalizeEventPath(absPath: string): string | null {
    const resolved = path.resolve(absPath);
    if (this.isLexicallyContained(resolved)) return resolved;
    if (!this.canonicalRoot || !isPathWithin(this.canonicalRoot, resolved)) {
      return null;
    }
    return path.resolve(
      this.projectRoot,
      path.relative(this.canonicalRoot, resolved),
    );
  }

  private relative(absPath: string): string {
    return path.relative(this.projectRoot, absPath).split(path.sep).join("/");
  }

  private async loadIgnoreScope(dir: string): Promise<IgnoreScope> {
    const existing = this.ignoreCache.get(dir);
    if (existing) return existing;
    const pending = (async () => {
      let filter: Ignore | null = null;
      const rules: string[] = [];
      for (const fileName of this.ignoreFiles) {
        try {
          const content = await fs.promises.readFile(
            path.join(dir, fileName),
            "utf8",
          );
          if (!filter) filter = ignore();
          filter.add(content);
          rules.push(content);
        } catch (err) {
          if ((err as NodeJS.ErrnoException).code !== "ENOENT") {
            throw new IgnorePolicyReadError(dir, err);
          }
        }
      }
      return { dir, filter, rules: rules.join("\n") };
    })();
    this.ignoreCache.set(dir, pending);
    void pending.then(
      (scope) => {
        if (this.ignoreCache.get(dir) === pending) {
          this.loadedScopes.set(dir, scope);
        }
      },
      () => {
        if (this.ignoreCache.get(dir) === pending) {
          this.ignoreCache.delete(dir);
        }
      },
    );
    return pending;
  }

  private scopeDirectories(throughDir: string): string[] {
    const relative = path.relative(this.projectRoot, throughDir);
    if (!relative) return [this.projectRoot];
    const parts = relative.split(path.sep).filter(Boolean);
    const dirs = [this.projectRoot];
    let current = this.projectRoot;
    for (const part of parts) {
      current = path.join(current, part);
      dirs.push(current);
    }
    return dirs;
  }

  private async classifyPath(
    absPath: string,
  ): Promise<
    | { status: "present"; stat: Stats; resolved: string }
    | { status: "excluded"; reason: string }
    | { status: "missing" }
    | { status: "error"; error: unknown; protectedPath: string }
  > {
    const resolved = path.resolve(absPath);
    if (!this.isLexicallyContained(resolved)) {
      return { status: "excluded", reason: "outside project root" };
    }
    try {
      const stat = await fs.promises.lstat(resolved);
      const isRoot = resolved === this.projectRoot;
      if (stat.isSymbolicLink() && !isRoot) {
        return { status: "excluded", reason: "symbolic link" };
      }
      const canonical = await fs.promises.realpath(resolved);
      if (!this.canonicalRoot) {
        this.canonicalRoot = await fs.promises.realpath(this.projectRoot);
      }
      const expected = path.resolve(
        this.canonicalRoot,
        path.relative(this.projectRoot, resolved),
      );
      if (canonical !== expected) {
        return { status: "excluded", reason: "symlinked ancestor" };
      }
      const target = isRoot && stat.isSymbolicLink()
        ? await fs.promises.stat(resolved)
        : stat;
      // Recheck even when a watcher's ignore scopes are already cached.
      const blocked = target.isDirectory()
        ? privateRootExcluded(resolved, canonical)
        : privateRootExcluded(path.dirname(resolved), path.dirname(canonical));
      if (blocked) return { status: "excluded", reason: PRIVATE_REFUSAL };
      return { status: "present", stat: target, resolved };
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") {
        return { status: "missing" };
      }
      return { status: "error", error: err, protectedPath: resolved };
    }
  }

  private async ignoredByPolicy(
    absPath: string,
    isDirectory: boolean,
    loadThroughDir: string,
    includeLastScope: boolean,
  ): Promise<string | null> {
    const rootRelative = this.relative(absPath);
    const rootTest = isDirectory ? `${rootRelative}/` : rootRelative;
    if (rootRelative && this.rootFilter.ignores(rootTest)) {
      return "default ignore policy";
    }

    const dirs = this.scopeDirectories(loadThroughDir);
    const scopes = await Promise.all(
      dirs.map((dir) => this.loadIgnoreScope(dir)),
    );
    const applicable = includeLastScope ? scopes : scopes.slice(0, -1);
    for (const scope of applicable) {
      if (!scope.filter) continue;
      const relative = path
        .relative(scope.dir, absPath)
        .split(path.sep)
        .join("/");
      if (!relative) continue;
      const testPath = isDirectory ? `${relative}/` : relative;
      if (scope.filter.ignores(testPath)) return "project ignore policy";
    }
    return null;
  }

  async classifyFile(absPath: string): Promise<FilePolicyResult> {
    return this.classifyCandidate(absPath, false);
  }

  /** Eligibility only. A registered root and explicit owner request are
   * separate prerequisites. No ordinary walker calls this method. */
  async classifyPdfCandidate(absPath: string): Promise<FilePolicyResult> {
    return this.classifyCandidate(absPath, true);
  }

  private async classifyCandidate(
    absPath: string,
    pdf: boolean,
  ): Promise<FilePolicyResult> {
    if (this.isPolicyFile(absPath)) {
      return { status: "excluded", reason: "ignore policy file" };
    }
    const classified = await this.classifyPath(absPath);
    if (classified.status !== "present") return classified;
    if (!classified.stat.isFile()) {
      return { status: "excluded", reason: "not a regular file" };
    }
    try {
      if (pdf && (await fs.promises.realpath(this.projectRoot)) !== this.projectRoot)
        return { status: "excluded", reason: "ambiguous PDF root" };
      const ignored = await this.ignoredByPolicy(
        classified.resolved,
        false,
        path.dirname(classified.resolved),
        true,
      );
      if (ignored) return { status: "excluded", reason: ignored };
    } catch (error) {
      return {
        status: "error",
        error,
        protectedPath:
          error instanceof IgnorePolicyReadError
            ? error.protectedPath
            : path.dirname(classified.resolved),
      };
    }
    if (pdf) {
      if (path.extname(classified.resolved).toLowerCase() !== ".pdf")
        return { status: "excluded", reason: "not a PDF" };
      if (!classified.stat.size || classified.stat.size > MAX_PDF_BYTES)
        return { status: "excluded", reason: "invalid PDF size" };
      return { status: "indexable", stat: classified.stat };
    }
    if (!isIndexableFile(classified.resolved, classified.stat.size)) {
      return { status: "excluded", reason: "non-indexable file" };
    }
    if (
      classified.stat.size === 0 ||
      classified.stat.size > MAX_FILE_SIZE_BYTES
    ) {
      return { status: "excluded", reason: "invalid file size" };
    }
    return { status: "indexable", stat: classified.stat };
  }

  async classifyDirectory(absPath: string): Promise<DirectoryPolicyResult> {
    const classified = await this.classifyPath(absPath);
    if (classified.status !== "present") return classified;
    if (!classified.stat.isDirectory()) {
      return { status: "excluded", reason: "not a directory" };
    }
    try {
      const ignored = await this.ignoredByPolicy(
        classified.resolved,
        true,
        classified.resolved,
        false,
      );
      if (ignored) return { status: "excluded", reason: ignored };
    } catch (error) {
      return {
        status: "error",
        error,
        protectedPath:
          error instanceof IgnorePolicyReadError
            ? error.protectedPath
            : classified.resolved,
      };
    }
    return { status: "traverse" };
  }
}
