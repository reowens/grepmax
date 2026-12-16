// Compare the two protocol eras' Gmax identity fields against each side's
// own verified version. Never reserialize a message or rewrite tool output.
const modern = "io.modelcontextprotocol/serverInfo";

export function serverInfoBatch(lines, version) {
  const fields = [];
  const normalized = lines.map((line, index) => {
    if (!line.includes('serverInfo"')) return line;
    const { result } = JSON.parse(line);
    if (!result) return line;
    for (const [owner, key] of [[result, "serverInfo"], [result._meta, modern]]) {
      if (!owner || !Object.hasOwn(owner, key)) continue;
      const info = owner[key];
      if (info?.name !== "gmax" || info.version !== version)
        throw new Error(`Expected ${key} for gmax ${version} in reply ${index}`);
      const field = `"${key}":{"name":"gmax","version":${JSON.stringify(version)}}`;
      const at = line.indexOf(field);
      if (at < 0 || at !== line.lastIndexOf(field))
        throw new Error(`Ambiguous or malformed ${key} in reply ${index}`);
      fields.push({ index, key, version });
      line = line.replace(field, `"${key}":{"name":"gmax","version":"<verified>"}`);
    }
    return line;
  });
  return { lines: normalized, fields };
}
