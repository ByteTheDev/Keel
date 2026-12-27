const heroMask = document.getElementById('hero-mask')!;
const toggleMaskBtn = document.getElementById('toggle-mask')!;
const spine = document.getElementById('spine')!;
const toggleWmBtn = document.getElementById('toggle-wm')!;

toggleMaskBtn.addEventListener('click', () => {
  const tiled = heroMask.classList.toggle('tiled');
  toggleMaskBtn.textContent = tiled ? 'Mask: Tiled Alpha' : 'Mask: Luminance';
});

toggleWmBtn.addEventListener('click', () => {
  const lr = spine.classList.toggle('lr');
  toggleWmBtn.textContent = lr ? 'Spine: vertical-lr' : 'Spine: vertical-rl';
});
