(// Isolated-world composition. No mutation or screenshot bytes in the page world.
async (capture, clip, marks, masks) => {
  const bytes = Uint8Array.from(atob(capture), (c) => c.charCodeAt(0));
  const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
  try {
    if (
      bitmap.width * bitmap.height > 6000000 ||
      Math.abs(bitmap.width / bitmap.height - clip.width / clip.height) > 0.04
    )
      return {};
    const width = Math.min(bitmap.width, 1280),
      height = Math.round((width * bitmap.height) / bitmap.width);
    const canvas = new OffscreenCanvas(width, height);
    const ctx = canvas.getContext('2d', { alpha: false });
    ctx.drawImage(bitmap, 0, 0, width, height);
    ctx.fillStyle = '#242a34';
    for (const [x, y, w, h] of masks) {
      ctx.fillRect(
        Math.floor((x * width) / clip.width) - 5,
        Math.floor((y * height) / clip.height) - 5,
        Math.ceil((w * width) / clip.width) + 10,
        Math.ceil((h * height) / clip.height) + 10,
      );
    }
    ctx.font = 'bold 15px sans-serif';
    ctx.textAlign = 'center';
    const occupied = [];
    marks.forEach((b, i) => {
      const x = (b.x * width) / clip.width,
        y = (b.y * height) / clip.height;
      const w = (b.width * width) / clip.width,
        h = (b.height * height) / clip.height;
      ctx.strokeStyle = '#007dff';
      ctx.lineWidth = 1.5;
      ctx.strokeRect(x, y, w, h);
      const locations = [
        [x - 26, y],
        [x, y - 21],
        [x + w, y],
        [x, y + h],
        [x, y],
      ];
      const [a, t] = locations.find(
        ([a, t]) =>
          a >= 0 &&
          t >= 0 &&
          a + 26 <= width &&
          t + 21 <= height &&
          !occupied.some(([l, u]) => Math.abs(l - a) < 26 && Math.abs(u - t) < 21),
      ) || [Math.min(x, width - 26), Math.min(y, height - 21)];
      occupied.push([a, t]);
      ctx.fillStyle = '#00265e';
      ctx.fillRect(a, t, 25, 20);
      ctx.fillStyle = '#fff';
      ctx.fillText(String(i + 1), a + 12, t + 15);
    });
    const jpeg = new Uint8Array(
      await (await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.85 })).arrayBuffer(),
    );
    let payload = '';
    for (let i = 0; i < jpeg.length; i += 16384)
      payload += String.fromCharCode(...jpeg.subarray(i, i + 16384));
    return { image: 'data:image/jpeg;base64,' + btoa(payload), width, height };
  } finally {
    bitmap.close();
  }
})
