// Keeps the page's recent console messages and uncaught errors for
// `chasm browser console`. It runs in the page's own world as each document
// starts, before the page's scripts, and passes every call on to the
// console it wraps. `window[Symbol.for("chasm.console")](clear)` reads them,
// with how many there were in all.
(() => {
    const KEY = Symbol.for("chasm.console");
    if (window[KEY]) return;
    const MAX = 300;
    const MAX_TEXT = 4000;
    const entries = [];
    let dropped = 0;
    // Every message kept since the document started, cleared or not.
    let total = 0;

    const shown = (value, depth = 0, seen = new WeakSet()) => {
        if (typeof value === "string") return value;
        if (value instanceof Error) {
            const stack = value.stack ? `\n${value.stack}` : "";
            return `${value.name}: ${value.message}${stack}`;
        }
        if (value === null || typeof value !== "object") {
            return typeof value === "function" ? `[function ${value.name || "anonymous"}]` : String(value);
        }
        if (value instanceof Element) {
            const id = value.id ? `#${value.id}` : "";
            return `<${value.tagName.toLowerCase()}${id}>`;
        }
        if (seen.has(value) || depth > 3) return Array.isArray(value) ? "[…]" : "{…}";
        seen.add(value);
        try {
            if (Array.isArray(value)) return `[${value.slice(0, 50).map((v) => shown(v, depth + 1, seen)).join(", ")}]`;
            // A getter is left uncalled, as the page's own code may count on it.
            const pairs = Object.keys(value)
                .slice(0, 50)
                .map((k) => {
                    const own = Object.getOwnPropertyDescriptor(value, k);
                    if (!own || !("value" in own)) return `${k}: [getter]`;
                    const v = own.value;
                    return `${k}: ${typeof v === "string" ? JSON.stringify(v) : shown(v, depth + 1, seen)}`;
                });
            return `{${pairs.join(", ")}}`;
        } catch {
            return Object.prototype.toString.call(value);
        }
    };

    const push = (level, text) => {
        entries.push({ level, text: text.length > MAX_TEXT ? `${text.slice(0, MAX_TEXT)}…` : text });
        total++;
        if (entries.length > MAX) {
            entries.shift();
            dropped++;
        }
    };

    for (const level of ["log", "info", "warn", "error", "debug"]) {
        const original = console[level];
        console[level] = function (...values) {
            try {
                push(level, values.map((v) => shown(v)).join(" "));
            } catch {}
            return original.apply(this, values);
        };
    }

    addEventListener(
        "error",
        (e) => {
            if (e.target && e.target !== window) {
                const source = e.target.src || e.target.href || "";
                push("error", `Failed to load <${e.target.tagName?.toLowerCase()}> ${source}`);
            } else if (e.error) {
                push("error", `Uncaught ${shown(e.error)}`);
            } else {
                push("error", `Uncaught ${e.message} (${e.filename}:${e.lineno}:${e.colno})`);
            }
        },
        true,
    );
    addEventListener("unhandledrejection", (e) => push("error", `Unhandled rejection: ${shown(e.reason)}`));

    Object.defineProperty(window, KEY, {
        value: (clear) => {
            const read = { entries: entries.slice(), dropped, total };
            if (clear) {
                entries.length = 0;
                dropped = 0;
            }
            return read;
        },
    });
})();
