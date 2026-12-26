// Tells `calls.js`, in Chasm's own world, of the addresses that the page's
// scripts call by name. It runs in the page's world as each document starts,
// and passes every call on as it came: only the address is read, and what
// becomes of the call is the page's alone.
(() => {
    const { apply, construct } = Reflect;
    const getter = (type, name) => Object.getOwnPropertyDescriptor(type.prototype, name).get;
    const Told = CustomEvent;
    const href = getter(URL, "href");
    const url = getter(Request, "url");
    const { indexOf } = String.prototype;
    const { create } = Object;
    const dispatch = EventTarget.prototype.dispatchEvent;
    const page = document;

    // The getters take only the type's own objects, a frame's too, and run
    // nothing of the page's. Any other object's text could be its code.
    const read = (to) => {
        if (typeof to === "string") return to;
        if (typeof to !== "object" || to === null) return "";
        try {
            return apply(href, to, []);
        } catch {}
        return apply(url, to, []);
    };
    const tell = (to) => {
        try {
            const address = read(to);
            // One that names no host is the page's own server's. A regular
            // expression would show in the page's `RegExp`.
            const host = apply(indexOf, address, ["//"]);
            if (host < 0 || host > 16) return;
            const init = create(null);
            init.detail = address;
            apply(dispatch, page, [new Told("chasm:call", init)]);
        } catch {}
    };
    // A proxy keeps the function's name, length, text and properties.
    const wrap = (on, name, handler) => {
        const own = Object.getOwnPropertyDescriptor(on, name);
        if (typeof own?.value !== "function" || !own.configurable) return;
        const value = new Proxy(own.value, handler);
        Object.defineProperty(on, name, { ...own, value });
        return value;
    };
    const calls = (at) => ({
        apply(f, self, args) {
            tell(args[at]);
            return apply(f, self, args);
        },
    });
    wrap(window, "fetch", calls(0));
    wrap(XMLHttpRequest.prototype, "open", calls(1));
    for (const name of ["WebSocket", "EventSource"]) {
        const type = wrap(window, name, {
            construct(f, args, target) {
                tell(args[0]);
                return construct(f, args, target);
            },
        });
        // An instance names its type through this.
        const own = type && Object.getOwnPropertyDescriptor(type.prototype, "constructor");
        if (own?.configurable) Object.defineProperty(type.prototype, "constructor", { ...own, value: type });
    }
})();
