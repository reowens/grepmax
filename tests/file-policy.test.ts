import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  IgnorePolicyReadError,
  ProjectFilePolicy,
} from "../src/lib/index/file-policy";
import { privateRootBlocked, privateRootExcluded } from "../src/lib/index/private-root";
import { readFileSnapshot } from "../src/lib/utils/file-utils";
import { createWalkState, walk } from "../src/lib/index/walker";

describe("ProjectFilePolicy", () => {
  let root: string;

  beforeEach(() => {
    root = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-policy-"));
  });

  afterEach(() => {
    fs.rmSync(root, { recursive: true, force: true });
  });

  function write(relative: string, content = "export const value = 1;\n") {
    const target = path.join(root, relative);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
    return target;
  }

  it("keeps PDF candidates separate from source walks and honors exclusions", async () => {
    root = fs.realpathSync(root);
    write(".gmaxignore", "ignored.pdf\n");
    const file = write("reports/labs.PDF");
    const large = write("large.pdf");
    fs.truncateSync(large, 16 * 1024 * 1024 + 1);
    const policy = new ProjectFilePolicy(root);
    const candidate = async (name: string) =>
      (await policy.classifyPdfCandidate(name)).status;
    expect((await policy.classifyFile(file)).status).toBe("excluded");
    expect(await candidate(file)).toBe("indexable");
    for (const excluded of [
      write("notes.ts"), write("ignored.pdf"), write("empty.pdf", ""), large,
    ]) {
      expect(await candidate(excluded)).toBe("excluded");
    }
    write("reports/.gmax-private", "");
    expect(await candidate(file)).toBe("excluded");
    write("store/.gmax-protected-store", "");
    expect(await candidate(write("store/report.pdf"))).toBe("excluded");
  });

  it("checks host records for both path spellings and refuses malformed host state", () => {
    const host = path.join(root, ".gmax", "private-roots");
    const protectedRoot = path.join(root, "protected");
    const nested = path.join(protectedRoot, "child");
    const alias = path.join(root, "alias");
    const key = createHash("sha256").update(protectedRoot).digest("hex");
    fs.mkdirSync(host, { recursive: true });
    fs.writeFileSync(path.join(host, key), "");
    expect(privateRootExcluded(nested, alias, root)).toBe(true);
    expect(privateRootExcluded(alias, nested, root)).toBe(true);
    expect(privateRootExcluded(alias, alias, root)).toBe(false);
    fs.rmSync(host, { recursive: true });
    fs.writeFileSync(host, "");
    expect(() => privateRootExcluded(alias, alias, root)).toThrow(/private root policy/);
  });

  it("prunes marked subtrees even after loading their ignore rules", async () => {
    const file = write("nested/src/main.ts");
    const sibling = write("sibling.ts");
    const policy = new ProjectFilePolicy(root);
    expect((await policy.classifyFile(file)).status).toBe("indexable");
    const marker = write("nested/.gmax-private", "");
    expect(policy.isPolicyFile(marker)).toBe(true);
    expect((await policy.classifyDirectory(path.dirname(marker))).status).toBe("excluded");
    expect((await policy.classifyFile(file)).status).toBe("excluded");
    expect((await policy.classifyFile(sibling)).status).toBe("indexable");

    const alias = path.join(root, "alias");
    fs.symlinkSync(path.dirname(file), alias, "junction");
    const nested = new ProjectFilePolicy(alias);
    expect((await nested.classifyFile(path.join(alias, "main.ts"))).status).toBe("excluded");
  });

  it("keeps private sources out of parent walks, aliased roots and delayed snapshots", async () => {
    root = fs.realpathSync(root);
    const file = write("vault/src/notes.ts");
    const visible = write("ordinary.ts");
    const policy = new ProjectFilePolicy(root);
    expect((await policy.classifyFile(file)).status).toBe("indexable");
    write("vault/.gmax-private", "");
    const alias = path.join(root, "alias");
    fs.symlinkSync(path.dirname(file), alias, "junction");
    const walked: string[] = [];
    for await (const entry of walk(root, { policy })) walked.push(entry);
    expect(walked).toEqual([path.basename(visible)]);
    for (const [projectRoot, source] of [[root, file], [alias, path.join(alias, "notes.ts")]]) {
      await expect(readFileSnapshot(source, { projectRoot })).rejects.toThrow(/private root policy/);
    }
    expect(privateRootBlocked(path.join(alias, "gone", "nested"))).toBe(true);
    expect((await readFileSnapshot(visible, { projectRoot: root })).size).toBeGreaterThan(0);
  });

  it("refuses a dangling project alias even below a missing directory", () => {
    const alias = path.join(root, "alias");
    fs.symlinkSync(path.join(root, "gone"), alias, "junction");
    expect(privateRootBlocked(path.join(alias, "src"))).toBe(true);
  });

  it.each([
    ["src/main.ts", "indexable"],
    ["secrets.ts", "excluded"],
    ["credentials.json", "excluded"],
    ["src/schema.generated.ts", "excluded"],
    ["fixtures/example.ts", "excluded"],
    ["node_modules/pkg/index.ts", "excluded"],
  ])("classifies %s as %s", async (relative, status) => {
    const target = write(relative);
    const policy = new ProjectFilePolicy(root);
    expect((await policy.classifyFile(target)).status).toBe(status);
  });

  it("answers synchronous ignore checks from policy already in memory", async () => {
    write(".gitignore", ".runlist/\n");
    const policy = new ProjectFilePolicy(root);
    const lockFile = path.join(root, ".runlist/locks/a/owner.json");

    // Default patterns need no filesystem access.
    expect(
      policy.isIgnoredByLoadedPolicy(
        path.join(root, "node_modules/pkg/index.ts"),
      ),
    ).toBe(true);
    expect(policy.isIgnoredByLoadedPolicy(path.join(root, "src/main.ts"))).toBe(
      false,
    );
    // The project's .gitignore is not consulted until a classify loads it.
    expect(policy.isIgnoredByLoadedPolicy(lockFile)).toBe(false);

    await policy.classifyFile(write("src/main.ts"));
    expect(policy.isIgnoredByLoadedPolicy(lockFile)).toBe(true);
    expect(policy.isIgnoredByLoadedPolicy(path.join(root, "src/main.ts"))).toBe(
      false,
    );

    policy.invalidateIgnoreCache();
    expect(policy.isIgnoredByLoadedPolicy(lockFile)).toBe(false);
  });

  it("applies additive nested ignore files", async () => {
    write(".gitignore", "ignored-root.ts\n");
    write("packages/api/.gmaxignore", "private.ts\n");
    const rootIgnored = write("ignored-root.ts");
    const nestedIgnored = write("packages/api/private.ts");
    const included = write("packages/api/public.ts");
    const policy = new ProjectFilePolicy(root);

    expect((await policy.classifyFile(rootIgnored)).status).toBe("excluded");
    expect((await policy.classifyFile(nestedIgnored)).status).toBe("excluded");
    expect((await policy.classifyFile(included)).status).toBe("indexable");
  });

  it("invalidates cached ignore policy", async () => {
    const target = write("src/private.ts");
    const policy = new ProjectFilePolicy(root);
    expect((await policy.classifyFile(target)).status).toBe("indexable");

    write(".gitignore", "src/private.ts\n");
    expect((await policy.classifyFile(target)).status).toBe("indexable");
    policy.invalidateIgnoreCache();
    expect((await policy.classifyFile(target)).status).toBe("excluded");
  });

  it("returns an error when ignore policy cannot be read authoritatively", async () => {
    const target = write("src/main.ts");
    const policy = new ProjectFilePolicy(root);
    const error = new Error("permission denied") as NodeJS.ErrnoException;
    error.code = "EACCES";
    const policyError = new IgnorePolicyReadError(root, error);
    (policy as any).loadIgnoreScope = async () => {
      throw policyError;
    };

    const result = await policy.classifyFile(target);

    expect(result.status).toBe("error");
    if (result.status === "error") {
      expect(result.protectedPath).toBe(root);
      expect(result.error).toBe(policyError);
    }
  });

  it("evicts rejected ignore reads so a transient failure can recover", async () => {
    const target = write("src/main.ts");
    const policy = new ProjectFilePolicy(root);
    const originalRead = fs.promises.readFile.bind(fs.promises);
    let failed = false;
    const readSpy = vi
      .spyOn(fs.promises, "readFile")
      .mockImplementation(
        async (...args: Parameters<typeof fs.promises.readFile>) => {
          if (!failed && String(args[0]).endsWith(".gitignore")) {
            failed = true;
            const error = new Error(
              "temporary I/O failure",
            ) as NodeJS.ErrnoException;
            error.code = "EIO";
            throw error;
          }
          return (await originalRead(...(args as [fs.PathLike, any]))) as
            | string
            | Buffer<ArrayBuffer>;
        },
      );

    expect((await policy.classifyFile(target)).status).toBe("error");
    expect((await policy.classifyFile(target)).status).toBe("indexable");
    readSpy.mockRestore();
  });

  it("distinguishes missing paths and outside paths", async () => {
    const policy = new ProjectFilePolicy(root);
    expect(
      (await policy.classifyFile(path.join(root, "missing.ts"))).status,
    ).toBe("missing");
    expect(
      (await policy.classifyFile(path.join(path.dirname(root), "outside.ts")))
        .status,
    ).toBe("excluded");
  });

  it("traverses a symlinked project root without allowing descendant symlinks", async () => {
    const source = write("src/main.ts");
    const alias = `${root}-alias`;
    fs.symlinkSync(root, alias, "dir");
    try {
      const policy = new ProjectFilePolicy(alias);
      const state = createWalkState();
      const files: string[] = [];
      for await (const file of walk(alias, { policy, state })) files.push(file);

      expect(files).toEqual([path.relative(root, source)]);
      expect(state.rootComplete).toBe(true);
    } finally {
      fs.unlinkSync(alias);
    }
  });

  it("turns an unavailable root into an incomplete scan instead of throwing", async () => {
    const missingRoot = path.join(root, "unavailable");
    const policy = new ProjectFilePolicy(missingRoot);
    const state = createWalkState();
    const files: string[] = [];
    for await (const file of walk(missingRoot, { policy, state })) {
      files.push(file);
    }

    expect(files).toEqual([]);
    expect(state.rootComplete).toBe(false);
  });
});
