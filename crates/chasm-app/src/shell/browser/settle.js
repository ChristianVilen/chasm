// Runs in a page before its picture is taken: waits until the
// page has laid itself out at `args.size`, if given, and finishes the
// animations that would end soon. The clock of a hidden page's animations
// stands still, so what fades in would stay invisible. Those that end later
// or never, such as spinners and countdowns, stay where they are.
// One that shows in its pane is left alone while anyone can see it, but not
// once its window is minimised, covered or on another Space.
const SOON = 2000;

if (args.inView && document.visibilityState === "visible")
    return JSON.stringify({ ok: true, text: "" });

// Settles after the page's next rendering update, in which it hears of a new
// size first. A hidden page has these, but no animation frames.
const rendered = () => new Promise((done) => {
    const observer = new ResizeObserver(() => {
        observer.disconnect();
        done();
    });
    observer.observe(document.documentElement);
});

const until = performance.now() + 3000;
const laidOut = ([width, height]) =>
    Math.abs(innerWidth - width) <= 1 && Math.abs(innerHeight - height) <= 1;
while (args.size && !laidOut(args.size)) {
    if (performance.now() > until) {
        const error = `The page stayed at ${innerWidth}x${innerHeight}. Try again.`;
        return JSON.stringify({ ok: false, error });
    }
    await rendered();
}

const documents = (root) => [root, ...[...root.querySelectorAll("iframe")]
    .flatMap((frame) => frame.contentDocument ? documents(frame.contentDocument) : [])];
const animations = () => documents(document).flatMap((d) =>
    d.getAnimations().filter((a) => a.playState === "running" && a.timeline === d.timeline));
const endsSoon = (animation) => {
    const { endTime } = animation.effect.getComputedTiming();
    return endTime - (animation.currentTime ?? 0) <= SOON;
};
// One that ends may start the next, a few times over.
for (let i = 0; i < 5; i++) {
    await rendered();
    const ending = animations().filter(endsSoon);
    if (!ending.length) break;
    for (const animation of ending) {
        try {
            animation.finish();
        } catch {
            // It has no end to go to, as with a playback rate of 0.
        }
    }
}
// WebKit paints a moving element where it last drew it, which can be long ago,
// unless its animation is set to a time.
for (const animation of animations())
    if (animation.currentTime !== null) animation.currentTime = animation.currentTime;
await rendered();
return JSON.stringify({ ok: true, text: "" });
