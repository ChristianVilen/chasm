// Tells Chasm which loopback ports a server's page calls, each once per
// document. It runs in Chasm's own world as each document starts, in every
// frame. What it hears from the page's world (`calls_page.js`) is whatever the page likes.
(() => {
    const MAX = 32;
    const called = new Set();
    const send = (port) => webkit.messageHandlers.chasmCalls.postMessage(port);
    const call = (address) => {
        if (typeof address !== "string" || called.size >= MAX) return;
        let url;
        try {
            url = new URL(address, document.baseURI);
        } catch {
            return;
        }
        // The names and addresses a forwarded port answers to.
        if (!/^(?:http|ws)s?:$/.test(url.protocol)) return;
        if (!/^(?:(?:.*\.)?localhost|127\.0\.0\.1|\[::1\])$/.test(url.hostname)) return;
        const port = url.port ? Number(url.port) : url.protocol.endsWith("s:") ? 443 : 80;
        if (!port || called.has(port)) return;
        called.add(port);
        send(port);
    };
    addEventListener("chasm:call", (e) => call(e.detail), true);
    // An image, script or stylesheet that didn't load.
    addEventListener(
        "error",
        (e) => {
            if (!(e.target instanceof Element)) return;
            const { currentSrc, src, href } = e.target;
            // An SVG element's is an object.
            call(currentSrc || src || (href?.baseVal ?? href));
        },
        true,
    );
    // A page that comes back from the history runs no script again.
    addEventListener("pageshow", (e) => {
        if (e.persisted) called.forEach((port) => send(port));
    });
})();
