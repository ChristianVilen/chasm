// Tells Chasm where the text is that the user has selected on the page, for
// a button beside it, and reads that text once asked. It runs in Chasm's own
// world as the page's document starts, so the page can neither see it nor
// send what it sends. Only the user's own mouse and keys lead to a report,
// and a report says where, never what: Chasm reads the text itself, with the
// picture of the page it goes with.
//
// Text in frames, in closed shadow roots and in fields and editors isn't
// reported. A selection that starts and ends in different shadow roots is
// read as the page around them has it.
(() => {
    const MAX_TEXT = 32 * 1024;
    const MAX_NEAR = 200;
    const MAX_NODES = 10000;
    const MAX_RECTS = 400;
    // After a double-click, so that a third click selects the paragraph
    // instead of landing on the button.
    const DOUBLE_CLICK_WAIT = 500;

    const squash = (text) => text.replace(/\s+/g, " ");
    // Half a character, as a cut can leave, isn't valid in Chasm's JSON.
    const whole = (text) => text.toWellFormed?.() ?? text;
    const shown = (el) =>
        el.checkVisibility?.() ?? !/^(?:SCRIPT|STYLE|NOSCRIPT|TEMPLATE)$/i.test(el.tagName);

    // The open shadow roots around the last press.
    let roots = [];

    const selectedRange = () => {
        const selection = getSelection();
        if (!selection?.rangeCount) return null;
        const inside = roots.filter((root) => root.isConnected);
        let ends;
        try {
            [ends] = selection.getComposedRanges({ shadowRoots: inside });
        } catch {
            try {
                // As Safari 17 takes them.
                [ends] = selection.getComposedRanges(...inside);
            } catch {}
        }
        if (!ends || ends.startContainer.getRootNode() !== ends.endContainer.getRootNode())
            ends = selection.getRangeAt(0);
        const range = document.createRange();
        range.setStart(ends.startContainer, ends.startOffset);
        range.setEnd(ends.endContainer, ends.endOffset);
        return range.collapsed ? null : range;
    };

    const typedInto = (node) => {
        const el = node instanceof Element ? node : node.parentElement;
        return !!el && (el.isContentEditable || !!el.closest("input, textarea, select"));
    };

    const activeElement = () => {
        let el = document.activeElement;
        while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
        return el;
    };

    // The text nodes in `range`, each with where its selected part starts
    // and ends.
    const pieces = (range) => {
        const { startContainer: start, endContainer: end } = range;
        const walker = document.createTreeWalker(
            range.commonAncestorContainer,
            NodeFilter.SHOW_TEXT,
        );
        walker.currentNode = start;
        const found = [];
        let node = start instanceof Text ? start : walker.nextNode();
        for (let i = 0; node && i < MAX_NODES; i++, node = walker.nextNode()) {
            if (!range.intersectsNode(node)) {
                if (range.comparePoint(node, 0) > 0) break;
                continue;
            }
            const from = node === start ? range.startOffset : 0;
            const to = node === end ? range.endOffset : node.length;
            if (node.data.slice(from, to).trim()) found.push({ node, from, to });
        }
        return found;
    };

    // Where `pieces` show, from the top left of what is in view: a rectangle
    // for each line, without what is scrolled away or covered.
    const lines = (pieces) => {
        const { width, height, offsetLeft: left, offsetTop: top } = visualViewport;
        const found = [];
        const range = document.createRange();
        for (const { node, from, to } of pieces) {
            range.setStart(node, from);
            range.setEnd(node, to);
            for (const r of range.getClientRects()) {
                const x = Math.max(r.left, left), y = Math.max(r.top, top);
                const right = Math.min(r.right, left + width);
                const bottom = Math.min(r.bottom, top + height);
                if (right - x < 1 || bottom - y < 1) continue;
                const at = [(x + right) / 2, (y + bottom) / 2];
                const parent = node.parentElement ?? node.getRootNode().host;
                const hit = node.getRootNode().elementFromPoint(...at);
                const through = getComputedStyle(parent).pointerEvents === "none";
                if (!through && !(hit && parent.contains(hit))) continue;
                found.push([x - left, y - top, right - x, bottom - y]);
                if (found.length >= MAX_RECTS) return found;
            }
        }
        return found;
    };

    const around = (found) => {
        const x = Math.min(...found.map((r) => r[0]));
        const y = Math.min(...found.map((r) => r[1]));
        const right = Math.max(...found.map((r) => r[0] + r[2]));
        const bottom = Math.max(...found.map((r) => r[1] + r[3]));
        return [x, y, right - x, bottom - y];
    };

    const block = (el) => {
        while (el && /^(?:inline|contents)/.test(getComputedStyle(el).display))
            el = el.parentElement;
        return el;
    };

    // The page's text from `offset` in `node` on, or up to it.
    const near = (node, offset, back) => {
        const walker = document.createTreeWalker(node.getRootNode(), NodeFilter.SHOW_TEXT);
        walker.currentNode = node;
        let text = squash(back ? node.data.slice(0, offset) : node.data.slice(offset));
        let last = block(node.parentElement);
        for (let i = 0; i < 200 && text.length < MAX_NEAR; i++) {
            const next = back ? walker.previousNode() : walker.nextNode();
            if (!next) break;
            if (!next.parentElement || !shown(next.parentElement)) continue;
            const here = block(next.parentElement);
            const gap = here === last ? "" : " ";
            last = here;
            text = squash(back ? next.data + gap + text : text + gap + next.data);
        }
        return whole((back ? text.slice(-MAX_NEAR) : text.slice(0, MAX_NEAR)).trim());
    };

    // The last heading at or before `node`.
    const heading = (node) => {
        for (let from = node; from; from = from.getRootNode().host) {
            let last = "";
            const all = from.getRootNode().querySelectorAll("h1,h2,h3,h4,h5,h6,[role=heading]");
            for (const h of all) {
                if (!(h.compareDocumentPosition(from) & Node.DOCUMENT_POSITION_FOLLOWING)) break;
                if (shown(h)) last = squash(h.textContent).trim() || last;
            }
            if (last) return whole(last.slice(0, MAX_NEAR));
        }
        return "";
    };

    const selected = () => {
        const range = selectedRange();
        if (!range || typedInto(range.startContainer) || typedInto(range.endContainer)) return null;
        // An editor that draws its own selection has the keys in a field.
        const active = activeElement();
        if (active && active !== document.body && typedInto(active)) return null;
        const found = pieces(range);
        const rects = lines(found);
        // As copying has it.
        const text = (String(getSelection()).trim() || String(range).trim());
        return rects.length && text ? { found, rects, text } : null;
    };

    // What the user selected, read along with the page's picture.
    globalThis.chasmSelection = () => {
        const now = selected();
        if (!now) return null;
        const { found, rects, text } = now;
        const first = found[0], last = found[found.length - 1];
        return {
            text: whole(text.slice(0, MAX_TEXT)),
            length: text.length,
            heading: heading(first.node),
            before: near(first.node, first.from, true),
            after: near(last.node, last.to, false),
            region: around(rects),
        };
    };

    const send = (where) => webkit.messageHandlers.chasmSelection.postMessage(where);
    let told = false;
    let timer = 0;
    let pressed = false;
    // When the user last did what can select text, how long after it a
    // change is still theirs, and how long to wait for more.
    let act = { at: -Infinity, span: 0, wait: 0 };

    const hide = () => {
        clearTimeout(timer);
        timer = 0;
        if (told) send("");
        told = false;
    };
    const offer = () => {
        timer = 0;
        const now = selected();
        if (!now) return hide();
        const { rects } = now;
        const { width, height } = visualViewport;
        told = true;
        send(JSON.stringify([width, height, ...rects[0], ...rects[rects.length - 1]]));
    };
    const settle = () => {
        clearTimeout(timer);
        timer = setTimeout(offer, act.wait);
    };

    let changed = false;
    const on = (kind, heard) =>
        addEventListener(kind, (e) => e.isTrusted && heard(e), { capture: true, passive: true });
    on("mousedown", (e) => {
        if (e.button !== 0) return;
        roots = e.composedPath().filter((node) => node instanceof ShadowRoot);
        pressed = true;
        changed = false;
        hide();
    });
    on("mouseup", (e) => {
        if (e.button !== 0) return;
        pressed = false;
        const wait = e.detail === 2 ? DOUBLE_CLICK_WAIT : 50;
        // The change itself can be told of after the release.
        act = { at: performance.now(), span: 300, wait };
        if (changed) settle();
    });
    // Of a press that drags what is selected no release is told.
    on("dragstart", () => (pressed = false));
    on("keydown", (e) => {
        if (/^(?:Shift|Control|Alt|Meta|CapsLock)$/.test(e.key)) return;
        const all = (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "a";
        if (all || (e.shiftKey && /^(?:Arrow|Home|End|Page)/.test(e.key))) {
            pressed = false;
            act = { at: performance.now(), span: 1000, wait: 250 };
        } else if (!e.metaKey && !e.ctrlKey) {
            hide();
        }
    });
    on("selectionchange", () => {
        changed = true;
        if (pressed) return;
        hide();
        if (performance.now() - act.at < act.span) settle();
    });
    // The page can still be scrolling as a drag past its edge ends.
    on("scroll", () => (timer ? settle() : hide()));
    on("resize", hide);
    on("pagehide", hide);
    // Of the document before this one nothing is selected any more.
    send("");
})();
