// Runs in WebKit's isolated client world. Avoid text, attribute values,
// URLs and custom element names, including in selectors.
(() => {
    const { width, height, offsetLeft: left, offsetTop: top } = visualViewport;
    const elements = [];
    const round = n => Math.round(n * 10) / 10;
    const selector = node => {
        const parts = [];
        for (; node && parts.length < 3; node = node.parentElement) {
            let tag = node.localName;
            if (node === document.body) {
                parts.unshift("body");
                break;
            }
            if (!/^[a-z][a-z0-9]{0,15}$/.test(tag)) tag = "*";
            let i = 1, prev = node.previousElementSibling;
            while (prev && i <= 100) {
                i++;
                prev = prev.previousElementSibling;
            }
            parts.unshift(prev ? tag : tag + ":nth-child(" + i + ")");
        }
        return parts.join(" > ");
    };
    const walker = document.createTreeWalker(document.documentElement, NodeFilter.SHOW_ELEMENT);
    for (let i = 0; i < 3000 && elements.length < 384; i++) {
        const node = walker.nextNode();
        if (!node) break;
        const r = node.getBoundingClientRect();
        const x = r.x - left, y = r.y - top;
        const x2 = Math.min(x + r.width, width), y2 = Math.min(y + r.height, height);
        if (x2 <= Math.max(0, x) || y2 <= Math.max(0, y)) continue;
        const css = getComputedStyle(node);
        if (css.visibility !== "visible" || css.opacity === "0") continue;
        const hit = document.elementFromPoint(left + (Math.max(0, x) + x2) / 2,
                                              top + (Math.max(0, y) + y2) / 2);
        if (!node.contains(hit)) continue;
        const el = {selector: selector(node), bounds: [x,y,r.width,r.height].map(round),
                    display: css.display};
        for (const key of ["padding","margin","gap","fontSize","lineHeight"]) {
            const value = css[key];
            if (value && value !== "0px" && value !== "normal" && value.length <= 48 &&
                /^[0-9. px%-]+$/.test(value)) el[key] = value;
        }
        if (css.display.includes("flex")) el.direction = css.flexDirection;
        elements.push(el);
    }
    return JSON.stringify({width, height, elements, scroll: [scrollX, scrollY]});
})()
