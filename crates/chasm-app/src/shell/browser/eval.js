// Runs an agent's code in the page's own world, awaiting a promise, and
// returns `{ok, text, log}` with the value as JSON, or `{ok, error, log}`;
// `log` holds what the page's console got meanwhile. The code, as an async
// function, takes the place of the one line that names it, and sees the
// page's globals; this script's own names start with `__chasm`.
const __chasmDescribe = (el) => {
    const id = el.id ? `#${el.id}` : "";
    const classes = typeof el.className === "string" && el.className.trim() ? `.${el.className.trim().split(/\s+/).join(".")}` : "";
    return `<${el.tagName.toLowerCase()}${id}${classes}>`;
};
// With `cycles`, an object met again below itself is written as a note.
const __chasmJson = (value, cycles = false) => {
    // The path down to `v`: each object written, and what it was made of.
    const above = [];
    return JSON.stringify(
        value,
        function (key, v) {
            // `this` holds `v`, so what is below `this` is done with.
            while (above.length && above[above.length - 1].written !== this) above.pop();
            if (typeof v === "bigint") return `${v}n`;
            if (typeof v === "function") return `[function ${v.name || "anonymous"}]`;
            if (typeof v === "symbol") return v.toString();
            if (v === null || typeof v !== "object") return v;
            if (v === window) return "[Window]";
            if (v instanceof Element) return __chasmDescribe(v);
            if (v instanceof Node) return `[${v.nodeName}]`;
            if (v instanceof Error) return { name: v.name, message: v.message, stack: v.stack };
            if (cycles && above.some((a) => a.from === v)) return "[seen above]";
            let written = v;
            if (v instanceof Map) written = Object.fromEntries([...v].map(([k, x]) => [String(k), x]));
            else if (v instanceof Set || v instanceof NodeList || v instanceof HTMLCollection) written = [...v];
            if (cycles) above.push({ from: v, written });
            return written;
        },
        2,
    );
};
const __chasmShow = (value) => {
    try {
        return __chasmJson(value);
    } catch (e) {
        if (!(e instanceof TypeError) || !/cycl|circular/i.test(e.message)) throw e;
        return __chasmJson(value, true);
    }
};
const __chasmConsole = window[Symbol.for("chasm.console")];
const __chasmBefore = __chasmConsole ? __chasmConsole(false).total : 0;
// What the console got since the code started.
const __chasmLog = () => {
    if (!__chasmConsole) return "";
    const { entries, total } = __chasmConsole(false);
    const fresh = entries.slice(Math.max(0, entries.length - (total - __chasmBefore)));
    return fresh.map((e) => `[${e.level}] ${e.text}`).join("\n");
};
const __chasmAnswer = (answer) => JSON.stringify({ ...answer, log: __chasmLog() });
let __chasmValue;
try {
    __chasmValue = await (
__CHASM_EVAL__
    )();
} catch (e) {
    let error;
    try {
        if (e instanceof Error) {
            // The stack's first lines say where in the page it was thrown.
            // WebKit writes `name@where`; frames from nowhere are chasm's own.
            const stack = (e.stack || "").split("\n").filter((line) => !/@$|^$/.test(line)).slice(0, 8);
            error = [`${e.name}: ${e.message}`, ...stack.map((line) => `    at ${line}`)].join("\n");
        } else {
            error = `Thrown: ${__chasmShow(e)}`;
        }
    } catch {
        error = "Thrown: a value that can't be shown";
    }
    return __chasmAnswer({ ok: false, error });
}
let __chasmText;
try {
    __chasmText = __chasmShow(__chasmValue) ?? "undefined";
} catch (e) {
    return __chasmAnswer({ ok: false, error: `The result can't be shown as JSON: ${e?.message ?? e}` });
}
if (__chasmText.length > 100000) __chasmText = `${__chasmText.slice(0, 100000)}… (cut at 100000 characters)`;
return __chasmAnswer({ ok: true, text: __chasmText });
