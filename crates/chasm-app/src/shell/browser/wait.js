// Whether the page shows what `chasm browser wait` waits for, looked at
// once: chasm-app asks again and again by its own clock, as a page out of
// view has slow timers and no animation frames, and one that navigates loses
// what it had started. It runs as the body of an async function in chasm's
// own script world, after a line that defines `args`: `target`, a reference
// or CSS selector, or `text`, with `given` as for `agent.js`, and `why` to
// also say what is there unseen. It returns JSON: `{ok: true, shows,
// complete}` with `lost` if a reference's element is gone for good and
// `unseen` what is there but not shown, or `{ok: false, error}` if waiting
// can't help.
//
// Something shows if a user would see it by scrolling: it has a size, and
// neither it nor what it is in is `display: none`, `visibility: hidden`,
// fully transparent or folded to nothing. What lies over it, or a place that
// no scrolling reaches, isn't looked at.

const agent = globalThis.__chasmAgent;
const state = (globalThis.__chasmWait ??= { due: new WeakMap() });

const quote = (text) => JSON.stringify(text);
const squash = (text) => text.replace(/[\u00ad\u200b]/g, "").replace(/\s+/g, " ").trim().toLowerCase();
const refused = (error) => JSON.stringify({ ok: false, error });
const answer = (shows, more) =>
    JSON.stringify({ ok: true, shows, complete: complete && document.readyState === "complete", ...more });

let complete = true;
let matches = () => false;
const wanted = args.text === undefined ? null : squash(args.text);
if (args.target !== undefined) {
    const ref = /^@?e(\d+)$/.exec(args.target.trim());
    if (ref) {
        if (Number(ref[1]) > args.given) return refused(`${args.target} is not a reference from a snapshot of this page.`);
        const el = agent?.refs.get(Number(ref[1]))?.deref();
        if (!el?.isConnected) return answer(false, { lost: true });
        matches = (node) => node === el;
    } else {
        try {
            document.querySelector(args.target);
        } catch {
            return refused(`${quote(args.target)} is neither a reference such as e4 nor a CSS selector.`);
        }
        matches = (node) => node.matches(args.target);
    }
}

const contents = (frame) => {
    try {
        return frame.contentDocument;
    } catch {
        return null;
    }
};

// The clock of a hidden page's animations stands still, so what fades in
// would never show and what fades out never go. Each ends here once it would
// have in view.
function endAnimations(doc, now) {
    for (const animation of doc.getAnimations()) {
        const rate = animation.playbackRate;
        if (animation.playState !== "running" || animation.timeline !== doc.timeline || !(rate > 0)) continue;
        const left = animation.effect?.getComputedTiming().endTime - (animation.currentTime ?? 0);
        if (!Number.isFinite(left)) continue;
        if (!state.due.has(animation)) state.due.set(animation, now + left / rate);
        if (now < state.due.get(animation)) continue;
        state.due.delete(animation);
        try {
            animation.finish();
        } catch {
            // It has no end to go to.
        }
    }
    for (const frame of doc.querySelectorAll("iframe")) {
        const inner = contents(frame);
        if (inner) endAnimations(inner, now);
    }
}
if (document.visibilityState === "hidden") endAnimations(document, performance.now());

const styleOf = (el) => (el.ownerDocument.defaultView || window).getComputedStyle(el);
const sized = (rects) => [...rects].some((r) => r.width > 0 && r.height > 0);
// A line in a drawing has no height or no width.
const hasSize = (el) =>
    el.ownerSVGElement ? [...el.getClientRects()].some((r) => r.width > 0 || r.height > 0) : sized(el.getClientRects());
const positioned = (style) => style.position !== "static" || style.transform !== "none";

// Whether `el` cuts off all it holds, as a folded section does, or a text
// for screen readers alone.
function folds(el, style) {
    if (style.overflowX === "visible" && style.overflowY === "visible") return false;
    if (style.display.startsWith("inline") && style.display !== "inline-block") return false;
    if (style.display === "contents" || el === el.ownerDocument.documentElement || el === el.ownerDocument.body) {
        return false;
    }
    return el.clientWidth === 0 || el.clientHeight === 0 || isDot(el);
}

// As a text for screen readers alone is made to be.
const isDot = (el) => el.clientWidth <= 1 && el.clientHeight <= 1 && el.offsetWidth <= 1 && el.offsetHeight <= 1;

function childrenOf(el) {
    if (el.tagName === "DETAILS" && !el.open) return [...el.children].filter((c) => c.tagName === "SUMMARY").slice(0, 1);
    if (el.shadowRoot) return el.shadowRoot.childNodes;
    if (el.tagName === "SLOT") {
        const assigned = el.assignedNodes({ flatten: true });
        if (assigned.length) return assigned;
    }
    return el.childNodes;
}

// What a form field shows; null for any other element.
function fieldText(el) {
    const options = (all) => [...all].map((o) => o.label || o.text).join(" ");
    if (el.tagName === "TEXTAREA") return el.value || el.placeholder;
    if (el.tagName === "SELECT") return options(el.multiple || el.size > 1 ? el.options : el.selectedOptions);
    if (el.tagName !== "INPUT") return null;
    if (["checkbox", "radio", "range", "color", "file", "image", "hidden"].includes(el.type)) return "";
    if (el.type === "submit") return el.value || "Submit";
    if (el.type === "reset") return el.value || "Reset";
    return (el.type === "password" ? "" : el.value) || el.placeholder;
}

// What these hold shows only where they don't work.
const REPLACED = new Set(["IFRAME", "OBJECT", "VIDEO", "AUDIO", "CANVAS"]);

// Walks what is shown in the order it reads. An element that matches but has
// no size of its own, such as one with `display: contents`, shows if
// something in it does.
function look(doc) {
    const said = [];
    const stack = [{ node: doc.documentElement, shown: true, cut: null, within: false }];
    while (stack.length) {
        const { node, shown, cut, within, pause } = stack.pop();
        if (pause) {
            said.push(" ");
            continue;
        }
        if (!node) continue;
        if (node.nodeType === Node.TEXT_NODE) {
            if (!shown) continue;
            if (!node.data.trim()) {
                said.push(" ");
                continue;
            }
            const range = node.ownerDocument.createRange();
            range.selectNodeContents(node);
            if (!sized(range.getClientRects())) continue;
            if (within) return true;
            said.push(node.data);
            continue;
        }
        if (node.nodeType !== Node.ELEMENT_NODE || agent?.marks.has(node)) continue;
        const style = styleOf(node);
        if (style.display === "none" || Number(style.opacity) === 0) continue;

        // What folds away an element does so to all in it but what is
        // placed by something further out.
        let folded = cut;
        if (folded && (style.position === "fixed" || (style.position === "absolute" && !folded.holds))) folded = null;
        else if (folded && positioned(style)) folded = { holds: true };
        const visible = !folded && style.visibility === "visible";
        const size = visible && hasSize(node) && !(style.overflowX !== "visible" && isDot(node));
        const here = within || matches(node);
        if (here && size) return true;

        const field = fieldText(node);
        if (field !== null) {
            if (size) said.push(" ", field, " ");
            continue;
        }
        const apart = node.tagName === "BR" || !(style.display.startsWith("inline") || style.display === "contents");
        if (apart) {
            said.push(" ");
            stack.push({ pause: true });
        }
        if (node.tagName === "IFRAME" && size) {
            const inner = contents(node);
            if (inner?.readyState !== "complete" && inner) complete = false;
            stack.push({ node: inner?.documentElement, shown: true, cut: null, within: false });
        }
        if (REPLACED.has(node.tagName) || style.contentVisibility === "hidden") continue;
        if (!folded && folds(node, style)) folded = { holds: positioned(style) };
        const children = childrenOf(node);
        for (let i = children.length - 1; i >= 0; i--) {
            stack.push({ node: children[i], shown: visible && !folded, cut: folded, within: here });
        }
    }
    return wanted !== null && squash(said.join("")).includes(wanted);
}

if (look(document)) return answer(true);
let unseen;
if (args.why && args.target !== undefined) {
    const count = [...document.querySelectorAll("*")].filter(matches).length;
    if (count) unseen = count === 1 ? "An element on the page matches, but isn't visible." : `${count} elements on the page match, but none is visible.`;
} else if (args.why && squash(document.documentElement?.textContent ?? "").includes(wanted)) {
    unseen = "The page has the text, but where it isn't visible.";
}
return answer(false, { unseen });
