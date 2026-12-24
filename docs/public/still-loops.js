// Holds looping pictures, files whose name has `-loop`, on their first frame
// while the reader's system asks for reduced motion.
(() => {
  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const moving = new Map();

  function hold(img) {
    if (moving.has(img)) return;
    // Not decode(), which starts a lazy image that isn't shown.
    if (!img.complete || !img.naturalWidth) {
      img.addEventListener('load', update, { once: true });
      return;
    }
    // A canvas draws an animated image's first frame.
    const canvas = document.createElement('canvas');
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    canvas.getContext('2d').drawImage(img, 0, 0);
    moving.set(img, img.src);
    // docs.css picks the light or dark picture of a pair by its file name.
    img.src = `${canvas.toDataURL()}#${img.src.split('/').pop()}`;
  }

  function update() {
    if (reducedMotion.matches) {
      document.querySelectorAll('main .sl-markdown-content img[src*="-loop"]').forEach(hold);
    } else {
      moving.forEach((src, img) => (img.src = src));
      moving.clear();
    }
  }

  reducedMotion.addEventListener('change', update);
  update();
})();
