import { type DocStatus, isDocStatus } from "../store/types";
import { readFileSnapshot } from "../utils/file-utils";

// Read a top-level scalar from a closed leading frontmatter block. Undefined
// distinguishes a partial read of an open block from a confirmed absent status.
export function markdownDocStatus(
  content: string,
  complete = true,
): DocStatus | null | undefined {
  const opening = /^\uFEFF?---[ \t]*\r?\n/.exec(content);
  if (!opening) return null;
  const afterOpening = content.slice(opening[0].length);
  const closing = /^---[ \t]*(?:\r?\n|$)/m.exec(afterOpening);
  if (!closing) return complete ? null : undefined;

  const header = afterOpening.slice(0, closing.index);
  const keys = header.match(/^(?:status|"status"|'status')[ \t]*:.*$/gm);
  if (keys?.length !== 1) return null;

  const scalar =
    /:[ \t]+(?:"([a-z]+)"|'([a-z]+)'|([a-z]+))(?:[ \t]+#.*)?[ \t]*$/.exec(
      keys[0],
    );
  const status = scalar && (scalar[1] ?? scalar[2] ?? scalar[3]);
  return isDocStatus(status) ? status : null;
}

export async function readMarkdownDocStatus(
  file: string,
  projectRoot: string,
): Promise<DocStatus | null> {
  const head = await readFileSnapshot(file, { projectRoot, maxBytes: 4096 });
  const complete = head.buffer.length === head.size;
  // A truncated line could appear to be a delimiter. Consider only whole lines.
  const buffer = complete
    ? head.buffer
    : head.buffer.subarray(0, head.buffer.lastIndexOf(10) + 1);
  if (buffer.length > 0 || complete) {
    const status = markdownDocStatus(buffer.toString("utf8"), complete);
    if (status !== undefined) return status;
  }
  const snapshot = await readFileSnapshot(file, { projectRoot });
  return markdownDocStatus(snapshot.buffer.toString("utf8")) ?? null;
}
