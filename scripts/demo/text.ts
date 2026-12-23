// Text as a shell takes it apart and puts it together.

/** `text` as Bash's printf %q quotes it. */
export function quote(text: string): string {
  if (text === "") return "''";
  if (/[\p{C}\p{Zl}\p{Zp}]/u.test(text)) {
    const names: Record<string, string> = {
      "\x07": "\\a", "\b": "\\b", "\t": "\\t", "\n": "\\n", "\v": "\\v", "\f": "\\f", "\r": "\\r", "\x1b": "\\E",
      "\\": "\\\\", "'": "\\'",
    };
    const quoted = text.replace(/[\p{C}\p{Zl}\p{Zp}\\']/gu, (char) =>
      names[char] ?? [...Buffer.from(char)].map((byte) => `\\${byte.toString(8).padStart(3, "0")}`).join(""));
    return `$'${quoted}'`;
  }
  return text.replace(/[ !"$&'()*,;<>?[\\\]^`{|}]|^#|(?<=^|[:=])~/g, "\\$&");
}

/** The NAME=VALUE lines of `text`, as `IFS='=' read -r name value` reads
 * them: a value loses its = if that is its only one and comes last, and a
 * last line without a newline is left out. */
export function pairs(text: string): [string, string][] {
  return text.replaceAll("\0", "").split("\n").slice(0, -1).map((line) => {
    const at = line.indexOf("=");
    if (at < 0) return [line, ""];
    const value = line.slice(at + 1);
    return [line.slice(0, at), value.indexOf("=") === value.length - 1 ? value.slice(0, -1) : value];
  });
}

/** The values of the NAME=VALUE lines named `name`, a line each. */
export function values(text: string, name: string): string {
  return text.split("\n").filter((line) => line.startsWith(`${name}=`)).map((line) => line.slice(name.length + 1))
    .join("\n").replace(/\n+$/, "");
}

/** The values of `lines` that are NAME=VALUE, by name. */
export function assignments(lines: string[]): Record<string, string> {
  return Object.fromEntries(lines.filter((line) => line.includes("=")).map((line) => {
    const at = line.indexOf("=");
    return [line.slice(0, at), line.slice(at + 1)];
  }));
}

export function dirname(path: string): string {
  const cut = path.replace(/\/+$/, "").replace(/[^/]*$/, "");
  if (cut === "") return path.startsWith("/") ? "/" : ".";
  return cut.replace(/\/+$/, "") || "/";
}

export function basename(path: string): string {
  return path.replace(/\/+$/, "").replace(/^.*\//s, "") || (path.startsWith("/") ? "/" : "");
}

/** What follows the last / of an executable's path. */
export function leaf(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

/** A coordinate, size or scale. */
export const NUMBER = /^([0-9]+\.?[0-9]*|\.[0-9]+)$/;

/** `value` as JSON with a space after each comma and colon. */
export function spacedJson(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(spacedJson).join(", ")}]`;
  if (typeof value !== "object" || value === null) return JSON.stringify(value);
  const fields = Object.entries(value).filter(([, field]) => field !== undefined);
  return `{${fields.map(([name, field]) => `${JSON.stringify(name)}: ${spacedJson(field)}`).join(", ")}}`;
}

/** The same in ASCII alone. */
export function asciiJson(value: unknown): string {
  return spacedJson(value).replace(/[\x7f-\uffff]/g, (unit) => `\\u${unit.charCodeAt(0).toString(16).padStart(4, "0")}`);
}
