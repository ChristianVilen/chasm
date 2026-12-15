// What `chasm browser` does on a page: an outline of it with references to
// its elements, and clicks, fills and key presses on them. It runs as the
// body of an async function in chasm's own script world, which shares the
// page's DOM but not its JavaScript, after a line that defines `args`. It
// returns JSON: `{ok: true, text}` or `{ok: false, error}`.
//
// References live in that world, which the page can't see, and each
// document gets a new one, so a reference never outlives its document.
// Input is DOM events, not the system's: the page sees `isTrusted` false,
// and only the defaults written here follow a key press.

const state = (globalThis.__chasmAgent ??= {
    refs: new Map(),
    ids: new WeakMap(),
    // Above every reference the browser's earlier pages gave out.
    next: args.given + 1,
    marks: new WeakSet(),
});

const MAX_LINES = 800;
const MAX_CHARS = 64 * 1024;
const MAX_NODES = 30000;
const MAX_TEXT = 300;
const MAX_NAME = 120;

class Refused extends Error {}

const clip = (text, max) => (text.length > max ? `${text.slice(0, max - 1)}…` : text);
const squash = (text) => (text || "").replace(/\s+/g, " ").trim();
const quote = (text) => JSON.stringify(text);

// --- Roles and names ------------------------------------------------------

const INPUT_ROLES = {
    button: "button",
    submit: "button",
    reset: "button",
    image: "button",
    file: "button",
    checkbox: "checkbox",
    radio: "radio",
    range: "slider",
    number: "spinbutton",
    search: "searchbox",
    color: "button",
};

const TAG_ROLES = {
    BUTTON: "button",
    TEXTAREA: "textbox",
    OPTION: "option",
    H1: "heading",
    H2: "heading",
    H3: "heading",
    H4: "heading",
    H5: "heading",
    H6: "heading",
    NAV: "navigation",
    MAIN: "main",
    HEADER: "banner",
    FOOTER: "contentinfo",
    ASIDE: "complementary",
    FORM: "form",
    ARTICLE: "article",
    DIALOG: "dialog",
    UL: "list",
    OL: "list",
    MENU: "list",
    LI: "listitem",
    TABLE: "table",
    TR: "row",
    TD: "cell",
    TH: "columnheader",
    FIELDSET: "group",
    DETAILS: "group",
    SUMMARY: "button",
    PROGRESS: "progressbar",
    METER: "meter",
    IFRAME: "iframe",
};

// Roles whose name is their text, which the outline shows instead of
// their insides.
const NAMED_BY_TEXT = new Set([
    "button",
    "link",
    "heading",
    "tab",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "checkbox",
    "radio",
    "switch",
    "treeitem",
    "columnheader",
    "rowheader",
    "clickable",
]);

// What can be acted on inside an element named by its text, as a link in
// a heading is; the outline then shows the element's insides too.
const ACTABLE = "a[href],button,input,select,textarea,[contenteditable],[tabindex],[role=button],[role=link],[role=checkbox],[role=radio],[role=switch],[role=tab],[role=menuitem],[role=option],[role=combobox],[role=textbox]";
// Roles that can't hold another control.
const LEAVES = new Set(["button", "link", "checkbox", "radio", "switch", "option"]);

const INTERACTIVE = new Set([
    "button",
    "link",
    "checkbox",
    "radio",
    "switch",
    "tab",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "textbox",
    "searchbox",
    "combobox",
    "slider",
    "spinbutton",
    "treeitem",
    "listbox",
]);

const SKIPPED = new Set(["SCRIPT", "STYLE", "TEMPLATE", "NOSCRIPT", "HEAD", "META", "LINK", "TITLE"]);

function roleOf(el) {
    const explicit = (el.getAttribute("role") || "").trim().split(/\s+/)[0];
    if (explicit && explicit !== "presentation" && explicit !== "none") return explicit;
    const tag = el.tagName;
    if (tag === "A" || tag === "AREA") return el.hasAttribute("href") ? "link" : null;
    if (tag === "INPUT") {
        const type = (el.getAttribute("type") || "text").toLowerCase();
        if (type === "hidden") return null;
        if (el.hasAttribute("list") && !INPUT_ROLES[type]) return "combobox";
        return INPUT_ROLES[type] || "textbox";
    }
    if (tag === "SELECT") return el.multiple || el.size > 1 ? "listbox" : "combobox";
    if (tag === "IMG") return el.getAttribute("alt") === "" ? null : "img";
    if (tag === "SECTION") return el.hasAttribute("aria-label") || el.hasAttribute("aria-labelledby") ? "region" : null;
    if (tag === "svg") return el.getAttribute("aria-label") || el.querySelector("title") ? "img" : null;
    if (el.isContentEditable && !el.parentElement?.isContentEditable) return "textbox";
    return TAG_ROLES[tag] || null;
}

function textOf(el) {
    return squash(el.innerText ?? el.textContent);
}

function nameOf(el, role) {
    const labelledby = el.getAttribute("aria-labelledby");
    if (labelledby) {
        const text = labelledby
            .split(/\s+/)
            .map((id) => document.getElementById(id))
            .filter(Boolean)
            .map((e) => squash(e.textContent))
            .join(" ");
        if (text) return text;
    }
    const label = squash(el.getAttribute("aria-label"));
    if (label) return label;
    if (el.labels?.length) {
        const text = [...el.labels].map((l) => squash(l.innerText ?? l.textContent)).join(" ");
        if (text) return text;
    }
    const tag = el.tagName;
    if (tag === "IMG" || tag === "AREA") return squash(el.getAttribute("alt") || el.getAttribute("title"));
    if (tag === "svg") return squash(el.querySelector("title")?.textContent);
    if (tag === "INPUT" && ["button", "submit", "reset"].includes(el.type)) {
        return el.value || (el.type === "submit" ? "Submit" : el.type === "reset" ? "Reset" : "");
    }
    if (tag === "FIELDSET") return squash(el.querySelector("legend")?.textContent);
    if (tag === "TABLE") return squash(el.caption?.textContent);
    if (NAMED_BY_TEXT.has(role)) {
        const text = textOf(el);
        if (text) return text;
    }
    return squash(el.getAttribute("title") || el.getAttribute("placeholder"));
}

// --- Visibility -----------------------------------------------------------

function displayed(el, style) {
    if (style.display === "none") return false;
    if (el.hidden || el.getAttribute("aria-hidden") === "true" || el.inert) return false;
    return true;
}

function rendered(el) {
    return el.getClientRects().length > 0;
}

function deepActive() {
    let el = document.activeElement;
    while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
    return el;
}

function deepElementFromPoint(x, y) {
    let el = document.elementFromPoint(x, y);
    while (el?.shadowRoot) {
        const inner = el.shadowRoot.elementFromPoint(x, y);
        if (!inner || inner === el) break;
        el = inner;
    }
    return el;
}

// Whether `inner` is `outer` or inside it, through shadow roots.
function within(inner, outer) {
    for (let n = inner; n; n = n.parentNode || n.host) {
        if (n === outer) return true;
    }
    return false;
}

// --- References -----------------------------------------------------------

function refOf(el) {
    let id = state.ids.get(el);
    if (!id) {
        id = state.next++;
        state.ids.set(el, id);
    }
    state.refs.set(id, new WeakRef(el));
    return `e${id}`;
}

function describe(el) {
    const role = roleOf(el) || el.tagName.toLowerCase();
    const name = clip(nameOf(el, role) || (el.tagName === "SELECT" ? "" : textOf(el)), 60);
    const id = state.ids.get(el);
    return `${role}${name ? ` ${quote(name)}` : ""}${id && state.refs.has(id) ? ` (e${id})` : ""}`;
}

function find(target) {
    const ref = /^@?e(\d+)$/.exec(target.trim());
    if (ref) {
        const el = state.refs.get(Number(ref[1]))?.deref();
        if (!el || !el.isConnected) {
            throw new Refused(`${target} is not on the page any more. Take a new snapshot.`);
        }
        return el;
    }
    let all;
    try {
        all = [...document.querySelectorAll(target)];
    } catch {
        throw new Refused(`${quote(target)} is neither a reference such as e4 nor a CSS selector.`);
    }
    if (all.length > 1) all = all.filter(rendered);
    if (all.length === 0) throw new Refused(`No element on the page matches ${quote(target)}.`);
    if (all.length > 1) {
        const some = all.slice(0, 3).map(describe).join(", ");
        throw new Refused(
            `${all.length} elements match ${quote(target)}: ${some}${all.length > 3 ? ", …" : ""}. Use a reference from a snapshot or a narrower selector.`,
        );
    }
    return all[0];
}

// --- Snapshot -------------------------------------------------------------

function states(el, role) {
    const out = [];
    const tag = el.tagName;
    if (role === "heading") {
        const level = el.getAttribute("aria-level") || (/^H(\d)$/.exec(tag) || [])[1];
        if (level) out.push(`level=${level}`);
    }
    const checked = el.getAttribute("aria-checked");
    if (el.checked === true || checked === "true") out.push("checked");
    else if (checked === "mixed" || el.indeterminate) out.push("mixed");
    if (el.matches(":disabled") || el.getAttribute("aria-disabled") === "true") out.push("disabled");
    const expanded = el.getAttribute("aria-expanded") ?? (tag === "SUMMARY" ? String(!!el.parentElement?.open) : null);
    if (expanded === "true") out.push("expanded");
    else if (expanded === "false") out.push("collapsed");
    if ((tag === "OPTION" && el.selected) || el.getAttribute("aria-selected") === "true") out.push("selected");
    if (el.getAttribute("aria-pressed") === "true") out.push("pressed");
    const current = el.getAttribute("aria-current");
    if (current && current !== "false") out.push("current");
    if (el.required || el.getAttribute("aria-required") === "true") out.push("required");
    if (el.readOnly && (tag === "INPUT" || tag === "TEXTAREA")) out.push("readonly");
    if (el.getAttribute("aria-invalid") === "true" || (el.willValidate && el.validity && !el.validity.valid && el.value)) {
        out.push("invalid");
    }
    if (el === deepActive()) out.push("focused");
    return out.map((s) => `[${s}]`);
}

function valueOf(el, role) {
    const tag = el.tagName;
    if (tag === "SELECT") {
        const picked = [...el.selectedOptions].map((o) => squash(o.label || o.text));
        return picked.length ? picked.join(", ") : null;
    }
    if (tag === "INPUT" && el.type === "password") return el.value ? "••••" : null;
    if (tag === "INPUT" && ["checkbox", "radio", "button", "submit", "reset", "image", "file"].includes(el.type)) {
        return null;
    }
    if (tag === "INPUT" || tag === "TEXTAREA") return el.value;
    if (role === "textbox" && el.isContentEditable) return squash(el.innerText);
    const now = el.getAttribute("aria-valuetext") || el.getAttribute("aria-valuenow");
    return now;
}

function snapshot() {
    const lines = [];
    let chars = 0;
    let visited = 0;
    let truncated = null;
    const live = new Set();

    const emit = (depth, text) => {
        if (truncated) return;
        const line = `${"  ".repeat(depth)}- ${text}`;
        if (lines.length >= MAX_LINES || chars + line.length > MAX_CHARS) {
            truncated = `… the outline stops here, after ${lines.length} lines. Use eval or a CSS selector to read further.`;
            return;
        }
        lines.push(line);
        chars += line.length + 1;
    };

    const childrenOf = (node) => {
        if (node.shadowRoot) return node.shadowRoot.childNodes;
        if (node.tagName === "SLOT") {
            const assigned = node.assignedNodes({ flatten: true });
            return assigned.length ? assigned : node.childNodes;
        }
        return node.childNodes;
    };

    // Text under a `quiet` element is already in its line.
    const walkChildren = (node, depth, quiet) => {
        for (const child of childrenOf(node)) {
            if (truncated) return;
            walk(child, depth, quiet);
        }
    };

    const walk = (node, depth, quiet = false) => {
        if (truncated || ++visited > MAX_NODES) {
            truncated ||= `… the outline stops here, after ${MAX_NODES} nodes. Use eval or a CSS selector to read further.`;
            return;
        }
        if (node.nodeType === Node.TEXT_NODE) {
            if (quiet) return;
            const text = squash(node.textContent);
            const parent = node.parentElement || node.parentNode?.host;
            if (text && parent && getComputedStyle(parent).visibility === "visible") {
                emit(depth, `text: ${clip(text, MAX_TEXT)}`);
            }
            return;
        }
        if (node.nodeType !== Node.ELEMENT_NODE || SKIPPED.has(node.tagName) || state.marks.has(node)) return;
        const el = node;
        const style = getComputedStyle(el);
        if (!displayed(el, style)) return;
        const shown = style.visibility === "visible" && (style.display === "contents" || rendered(el));
        let role = shown ? roleOf(el) : null;
        // A generic element the page made clickable by its pointer.
        if (
            shown &&
            !role &&
            el !== document.body &&
            el !== document.documentElement &&
            style.cursor === "pointer" &&
            el.parentElement &&
            getComputedStyle(el.parentElement).cursor !== "pointer"
        ) {
            role = "clickable";
        }
        if (!role && shown && el.tabIndex >= 0 && el.hasAttribute("tabindex")) role = "focusable";
        if (!role) {
            // A label's text is already its control's name.
            const control = el.tagName === "LABEL" ? el.control : null;
            if (control && rendered(control) && (nameOf(control, roleOf(control)) || "").includes(textOf(el))) {
                for (const child of childrenOf(el)) {
                    if (child.nodeType === Node.ELEMENT_NODE) walk(child, depth, quiet);
                }
                return;
            }
            return walkChildren(el, depth, quiet);
        }

        if (role === "iframe") {
            emit(depth, `iframe${el.title ? ` ${quote(clip(el.title, MAX_NAME))}` : ""} (its contents are not read)`);
            return;
        }
        const name = clip(nameOf(el, role), MAX_NAME);
        let line = role + (name ? ` ${quote(name)}` : "");
        if (INTERACTIVE.has(role) || role === "clickable" || role === "focusable") {
            const ref = refOf(el);
            live.add(Number(ref.slice(1)));
            line += ` [ref=${ref}]`;
        }
        const extra = states(el, role);
        if (extra.length) line += ` ${extra.join(" ")}`;
        const value = valueOf(el, role);
        if (value != null && value !== "" && value !== name) line += ` value=${quote(clip(squash(value), MAX_TEXT))}`;
        const placeholder = squash(el.getAttribute("placeholder"));
        if (placeholder && !value && placeholder !== name) line += ` placeholder=${quote(clip(placeholder, MAX_NAME))}`;
        if (role === "link") {
            const href = el.getAttribute("href");
            if (href && !href.startsWith("javascript:")) line += ` href=${quote(clip(href, MAX_NAME))}`;
        }
        if (el.tagName === "SELECT") {
            const options = [...el.options].filter((o) => !o.disabled).map((o) => quote(clip(squash(o.label || o.text), MAX_NAME)));
            if (options.length) line += ` options=[${options.slice(0, 20).join(", ")}${options.length > 20 ? ", …" : ""}]`;
        }
        if (NAMED_BY_TEXT.has(role) && !LEAVES.has(role) && (el.querySelector(ACTABLE) || el.shadowRoot)) {
            emit(depth, line);
            walkChildren(el, depth + 1, true);
            return;
        }
        if (NAMED_BY_TEXT.has(role) || role === "textbox" || role === "img" || el.tagName === "SELECT") {
            emit(depth, line);
            return;
        }
        // A container with only text in it says it on its own line.
        const inner = el.querySelector(
            "a,button,input,select,textarea,[role],[tabindex],[contenteditable],h1,h2,h3,h4,h5,h6,img,svg,iframe,table,ul,ol,li,nav,form,dialog,details,summary,label",
        );
        if (!inner && !el.shadowRoot) {
            const text = textOf(el);
            if (text && text !== name) line += `: ${clip(text, MAX_TEXT)}`;
            emit(depth, line);
            return;
        }
        emit(depth, line);
        walkChildren(el, depth + 1, quiet);
    };

    walk(document.body || document.documentElement, 0);
    // References of elements gone from the page are let go.
    for (const id of state.refs.keys()) {
        const el = state.refs.get(id).deref();
        if (!live.has(id) && (!el || !el.isConnected)) state.refs.delete(id);
    }

    const scroller = document.scrollingElement || document.documentElement;
    const head = [
        `Title: ${document.title ? quote(clip(document.title, MAX_NAME)) : "(none)"}`,
        `URL: ${location.href}`,
        `Viewport: ${innerWidth}x${innerHeight}, scrolled to ${Math.round(scroller.scrollTop)} of ${Math.max(0, scroller.scrollHeight - innerHeight)}`,
        "",
    ];
    if (!lines.length) lines.push("(the page shows nothing)");
    if (truncated) lines.push(truncated);
    return head.concat(lines).join("\n");
}

// --- Acting ---------------------------------------------------------------

// Rings the element for a moment, so whoever watches the page sees what
// was acted on. The amber highlight overlays arbitrary webpage content,
// independently of the surrounding app's colour scheme.
function mark(el) {
    const r = el.getBoundingClientRect();
    const ring = document.createElement("div");
    state.marks.add(ring);
    ring.setAttribute("aria-hidden", "true");
    ring.setAttribute(
        "style",
        `all:initial;position:fixed;z-index:2147483647;pointer-events:none;box-sizing:border-box;` +
            `left:${r.left - 3}px;top:${r.top - 3}px;width:${r.width + 6}px;height:${r.height + 6}px;` +
            `border:2px solid #f59e0b;border-radius:4px;background:rgba(245,158,11,.12);` +
            `transition:opacity .4s ease-out;opacity:1`,
    );
    document.documentElement.appendChild(ring);
    setTimeout(() => {
        ring.style.opacity = "0";
        setTimeout(() => ring.remove(), 450);
    }, 700);
}

function usable(el) {
    if (el.matches(":disabled") || el.closest("[aria-disabled=true]") || el.closest("[inert]")) {
        throw new Refused(`${describe(el)} is disabled.`);
    }
}

// Scrolls `el` into view and returns its centre, refusing one with no box
// or covered by another element there.
function reach(el) {
    el.scrollIntoView({ block: "center", inline: "center", behavior: "instant" });
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) throw new Refused(`${describe(el)} takes no space on the page.`);
    const x = Math.min(Math.max(r.left + r.width / 2, 0), innerWidth - 1);
    const y = Math.min(Math.max(r.top + r.height / 2, 0), innerHeight - 1);
    const hit = deepElementFromPoint(x, y);
    const label = hit?.closest?.("label");
    if (hit && !within(hit, el) && !(label && label.control === el)) {
        throw new Refused(`${describe(hit)} covers ${describe(el)}.`);
    }
    return { x, y, hit: hit || el };
}

function pointer(type, target, x, y) {
    const init = {
        bubbles: true,
        cancelable: true,
        composed: true,
        clientX: x,
        clientY: y,
        button: 0,
        buttons: type.endsWith("down") ? 1 : 0,
        view: window,
    };
    const event = type.startsWith("pointer")
        ? new PointerEvent(type, { ...init, pointerId: 1, pointerType: "mouse", isPrimary: true })
        : new MouseEvent(type, init);
    target.dispatchEvent(event);
}

function click(el) {
    usable(el);
    const { x, y, hit } = reach(el);
    // As it was before the click changed it.
    const what = describe(el);
    mark(el);
    pointer("pointerdown", hit, x, y);
    pointer("mousedown", hit, x, y);
    if (el.tabIndex >= 0 || el.isContentEditable) el.focus({ preventScroll: true });
    pointer("pointerup", hit, x, y);
    pointer("mouseup", hit, x, y);
    if (typeof el.click === "function") el.click();
    else pointer("click", hit, x, y);
    return `Clicked ${what}.`;
}

const TEXT_INPUTS = ["text", "search", "email", "url", "tel", "password", "number", "date", "datetime-local", "month", "week", "time", ""];

function setValue(el, value) {
    const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, value);
    el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: value }));
}

// Types `text` where the caret is, as the system's text input would.
function insert(el, text) {
    if (document.execCommand("insertText", false, text)) return;
    if (el.isContentEditable) {
        document.getSelection()?.getRangeAt(0)?.insertNode(document.createTextNode(text));
        el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: text }));
        return;
    }
    const start = el.selectionStart ?? el.value.length;
    const end = el.selectionEnd ?? el.value.length;
    setValue(el, el.value.slice(0, start) + text + el.value.slice(end));
}

function fill(el, text) {
    usable(el);
    const tag = el.tagName;
    if (tag === "SELECT") {
        const options = [...el.options];
        const option =
            options.find((o) => o.value === text) ||
            options.find((o) => squash(o.label || o.text) === squash(text)) ||
            options.find((o) => squash(o.label || o.text).toLowerCase() === squash(text).toLowerCase());
        if (!option) {
            const some = options.slice(0, 10).map((o) => quote(squash(o.label || o.text))).join(", ");
            throw new Refused(`${describe(el)} has no option ${quote(text)}. Its options: ${some}.`);
        }
        if (option.matches(":disabled")) {
            throw new Refused(`The option ${quote(squash(option.label || option.text))} of ${describe(el)} is disabled.`);
        }
        reach(el);
        mark(el);
        el.value = option.value;
        el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
        el.dispatchEvent(new Event("change", { bubbles: true }));
        return `Chose ${quote(squash(option.label || option.text))} in ${describe(el)}.`;
    }
    const field = tag === "TEXTAREA" || (tag === "INPUT" && TEXT_INPUTS.includes(el.type));
    if (!field && !el.isContentEditable) {
        throw new Refused(`${describe(el)} is not a text field.${tag === "INPUT" ? " Click it instead." : ""}`);
    }
    if (el.readOnly) throw new Refused(`${describe(el)} is read-only.`);
    reach(el);
    mark(el);
    el.focus({ preventScroll: true });
    if (field) {
        try {
            el.select();
        } catch {}
        const before = el.value;
        const typed = text
            ? document.execCommand("insertText", false, text)
            : document.execCommand("delete", false);
        // Inputs such as dates take no typing; their value is set instead.
        // What the page made of typed text, as a mask does, stays.
        if (!typed || (el.value === before && before !== text)) setValue(el, text);
        el.dispatchEvent(new Event("change", { bubbles: true }));
        if (el.value !== text) return `Filled ${describe(el)}. It now holds ${quote(clip(el.value, MAX_TEXT))}.`;
    } else {
        const range = document.createRange();
        range.selectNodeContents(el);
        const selection = document.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        if (!(text ? document.execCommand("insertText", false, text) : document.execCommand("delete", false))) {
            el.textContent = text;
            el.dispatchEvent(new InputEvent("input", { bubbles: true, composed: true, inputType: "insertText", data: text }));
        }
    }
    return `Filled ${describe(el)}.`;
}

const KEYS = {
    enter: ["Enter", "Enter", 13],
    return: ["Enter", "Enter", 13],
    tab: ["Tab", "Tab", 9],
    escape: ["Escape", "Escape", 27],
    esc: ["Escape", "Escape", 27],
    backspace: ["Backspace", "Backspace", 8],
    delete: ["Delete", "Delete", 46],
    space: [" ", "Space", 32],
    arrowup: ["ArrowUp", "ArrowUp", 38],
    arrowdown: ["ArrowDown", "ArrowDown", 40],
    arrowleft: ["ArrowLeft", "ArrowLeft", 37],
    arrowright: ["ArrowRight", "ArrowRight", 39],
    up: ["ArrowUp", "ArrowUp", 38],
    down: ["ArrowDown", "ArrowDown", 40],
    left: ["ArrowLeft", "ArrowLeft", 37],
    right: ["ArrowRight", "ArrowRight", 39],
    home: ["Home", "Home", 36],
    end: ["End", "End", 35],
    pageup: ["PageUp", "PageUp", 33],
    pagedown: ["PageDown", "PageDown", 34],
};

const MODIFIERS = {
    shift: "shiftKey",
    control: "ctrlKey",
    ctrl: "ctrlKey",
    alt: "altKey",
    option: "altKey",
    meta: "metaKey",
    cmd: "metaKey",
    command: "metaKey",
};

function parseKey(text) {
    const parts = text.split("+");
    // `+` itself, alone or after modifiers.
    if (parts.at(-1) === "" && parts.length > 1) {
        parts.splice(-2, 2, "+");
    }
    const mods = { shiftKey: false, ctrlKey: false, altKey: false, metaKey: false };
    for (const part of parts.slice(0, -1)) {
        const mod = MODIFIERS[part.toLowerCase()];
        if (!mod) throw new Refused(`${quote(part)} is not a modifier: use Shift, Control, Alt or Meta.`);
        mods[mod] = true;
    }
    const last = parts.at(-1);
    const named = KEYS[last.toLowerCase()];
    if (named) return { key: named[0], code: named[1], keyCode: named[2], ...mods };
    if (/^F([1-9]|1[0-9]|2[0-4])$/i.test(last)) {
        const n = Number(last.slice(1));
        return { key: `F${n}`, code: `F${n}`, keyCode: 111 + n, ...mods };
    }
    if ([...last].length !== 1) {
        throw new Refused(`${quote(last)} is not a key. Use one character or a name such as Enter, Tab, Escape or ArrowDown.`);
    }
    const upper = last.toUpperCase();
    const code = /[a-z]/i.test(last) ? `Key${upper}` : /\d/.test(last) ? `Digit${last}` : "";
    const key = mods.shiftKey && /[a-z]/i.test(last) ? upper : last;
    return { key, code, keyCode: upper.charCodeAt(0), ...mods };
}

function keyEvent(type, target, k) {
    const event = new KeyboardEvent(type, {
        key: k.key,
        code: k.code,
        shiftKey: k.shiftKey,
        ctrlKey: k.ctrlKey,
        altKey: k.altKey,
        metaKey: k.metaKey,
        bubbles: true,
        cancelable: true,
        composed: true,
        view: window,
    });
    // Older listeners read the key's number.
    for (const name of ["keyCode", "which"]) Object.defineProperty(event, name, { get: () => k.keyCode });
    return target.dispatchEvent(event);
}

function editable(el) {
    if (el.isContentEditable) return true;
    const field = el.tagName === "TEXTAREA" || (el.tagName === "INPUT" && TEXT_INPUTS.includes(el.type));
    return field && !el.readOnly && !el.matches(":disabled");
}

function tabbable() {
    return [...document.querySelectorAll("a[href],button,input,select,textarea,summary,[tabindex],[contenteditable]")].filter(
        (e) => e.tabIndex >= 0 && !e.disabled && rendered(e) && getComputedStyle(e).visibility === "visible",
    );
}

// What a key does once the page let its keydown through.
function keyDefault(el, k) {
    const plain = !k.ctrlKey && !k.metaKey && !k.altKey;
    const role = roleOf(el);
    const activates = ["button", "link", "checkbox", "radio", "switch", "tab", "menuitem", "option"].includes(role);
    if (k.key === "Tab" && !k.ctrlKey && !k.metaKey && !k.altKey) {
        const all = tabbable();
        const at = all.indexOf(el);
        const next = all[(at + (k.shiftKey ? -1 : 1) + all.length + (at < 0 && k.shiftKey ? 1 : 0)) % all.length];
        if (next) {
            next.focus();
            return ` Focus moved to ${describe(next)}.`;
        }
        return "";
    }
    if (k.key === "Enter" && plain) {
        if (el.tagName === "TEXTAREA" || el.isContentEditable) {
            insert(el, "\n");
            return "";
        }
        if (el.tagName === "INPUT" && el.form && editable(el)) {
            el.dispatchEvent(new Event("change", { bubbles: true }));
            const form = el.form;
            const invalid = form.noValidate ? null : [...form.elements].find((e) => e.willValidate && !e.validity.valid);
            form.requestSubmit();
            if (invalid) return ` The form didn't submit: ${describe(invalid)} is invalid (${invalid.validationMessage}).`;
            return " It submitted the form.";
        }
        if (activates && role !== "checkbox" && role !== "radio" && role !== "switch") {
            el.click();
            return ` It activated ${describe(el)}.`;
        }
        return "";
    }
    if (k.key === " " && plain && activates && !editable(el)) {
        el.click();
        return ` It activated ${describe(el)}.`;
    }
    if (plain && editable(el)) {
        if (k.key.length === 1) {
            insert(el, k.key);
        } else if (k.key === "Backspace" || k.key === "Delete") {
            if (!document.execCommand(k.key === "Backspace" ? "delete" : "forwardDelete", false) && !el.isContentEditable) {
                let start = el.selectionStart ?? el.value.length;
                let end = el.selectionEnd ?? start;
                if (start === end) k.key === "Backspace" ? (start = Math.max(0, start - 1)) : (end += 1);
                setValue(el, el.value.slice(0, start) + el.value.slice(end));
            }
        }
    }
    return "";
}

function press(target, key) {
    const k = parseKey(key);
    let el = target ? find(target) : deepActive();
    if (!el || el === document.documentElement) el = document.body;
    if (target) {
        usable(el);
        reach(el);
        if (deepActive() !== el) el.focus({ preventScroll: true });
    }
    if (el !== document.body) mark(el);
    const typed = k.key.length === 1 && !k.ctrlKey && !k.metaKey;
    let note = "";
    if (keyEvent("keydown", el, k)) {
        if (typed || k.key === "Enter") keyEvent("keypress", el, k);
        note = keyDefault(el, k);
    } else {
        note = " The page cancelled it.";
    }
    keyEvent("keyup", el, k);
    return `Pressed ${key} on ${el === document.body ? "the page" : describe(el)}.${note}`;
}

try {
    let text;
    switch (args.op) {
        case "snapshot":
            text = snapshot();
            break;
        case "click":
            text = click(find(args.target));
            break;
        case "fill":
            text = fill(find(args.target), args.text);
            break;
        case "press":
            text = press(args.target, args.key);
            break;
        default:
            throw new Error(`unknown operation ${args.op}`);
    }
    return JSON.stringify({ ok: true, text, given: state.next - 1 });
} catch (e) {
    const error = e instanceof Refused ? e.message : `${e?.name || "Error"}: ${e?.message ?? e}`;
    return JSON.stringify({ ok: false, error, given: state.next - 1 });
}
