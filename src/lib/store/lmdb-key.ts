const isKeyControl = (unit: number) => unit <= 4;

/**
 * The lmdb key for a string such as a path or a project root.
 * ordered-binary writes a string of 64 or more UTF-16 units as plain UTF-8,
 * so a character 0 to 4 in it does not read back (1 to 3 read as an array,
 * 4 is dropped). Each such character gets the 4 escape shorter keys get, so
 * the stored bytes are the escaped form and `readKey` returns the string
 * itself.
 */
export function lmdbKey(value: string): string {
  if (value.length < 64) return value;
  let out = "";
  for (let i = 0; i < value.length; i++) {
    const unit = value.charCodeAt(i);
    out += isKeyControl(unit) ? `\x04${value[i]}` : value[i];
  }
  return out;
}

/**
 * The key an older gmax wrote for a long string holding a character 0 to 4,
 * which reads back as another key. Not returned when the string holds a 4
 * before a 0 to 4, since those bytes can be another string's escaped key.
 */
export function legacyLmdbKey(value: string): string | undefined {
  if (value.length < 64) return undefined;
  let control = false;
  for (let i = 0; i < value.length; i++) {
    const unit = value.charCodeAt(i);
    if (!isKeyControl(unit)) continue;
    control = true;
    if (unit === 4 && isKeyControl(value.charCodeAt(i + 1))) return undefined;
  }
  return control ? value : undefined;
}
