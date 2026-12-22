import { expect, test } from "bun:test";
import { basename, dirname, pairs, quote, values } from "../text";

test("quotes as printf %q does", () => {
  const cases: [string, string][] = [
    ["", "''"],
    ["/tmp/a-b_c.d+e@f%g", "/tmp/a-b_c.d+e@f%g"],
    ["a b", "a\\ b"],
    ["a'b\"$`\\", "a\\'b\\\"\\$\\`\\\\"],
    ["x,{a}[b]^!&|;<>()*?", "x\\,\\{a\\}\\[b\\]\\^\\!\\&\\|\\;\\<\\>\\(\\)\\*\\?"],
    ["#a#", "\\#a#"],
    ["~a~:~=~", "\\~a~:\\~=\\~"],
    ["é 日本", "é\\ 日本"],
    ["a'b\nc\\", "$'a\\'b\\nc\\\\'"],
    ["\x1b[0m\x01\x7f", "$'\\E[0m\\001\\177'"],
  ];
  for (const [text, quoted] of cases) expect(quote(text)).toBe(quoted);
});

test("reads NAME=VALUE lines as read does", () => {
  expect(pairs("a=b=\na=b==\na=b=c=\na\n=x\n a = b \nlast=line")).toEqual([
    ["a", "b"], ["a", "b=="], ["a", "b=c="], ["a", ""], ["", "x"], [" a ", " b "],
  ]);
  expect(values("root=/a\nfixture=/b=\n", "fixture")).toBe("/b=");
});

test("splits paths", () => {
  const split = (path: string) => [dirname(path), basename(path)];
  expect(["/", "a", "/a", "a/b/", "a//b", "/a/b"].map(split)).toEqual([
    ["/", "/"], [".", "a"], ["/", "a"], ["a", "b"], ["a", "b"], ["/a", "b"],
  ]);
});
