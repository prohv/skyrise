// Compose in an isolated world. The page receives neither pixels nor handles.
(async (capture, clip, bounds) => {
    const bytes = Uint8Array.from(atob(capture), ch => ch.charCodeAt(0));
    const bitmap = await createImageBitmap(new Blob([bytes], {type:'image/jpeg'}));
    try {
        if (bitmap.width * bitmap.height > 6_000_000 ||
            Math.abs(bitmap.width / bitmap.height - clip.width / clip.height) > 0.04) {
            return {width:bitmap.width, height:bitmap.height};
        }
        const columns = Math.min(bounds.length, 4);
        const rows = Math.ceil(bounds.length / columns);
        const cellWidth = 256, cellHeight = 202, labelHeight = 28;
        const canvas = new OffscreenCanvas(columns * cellWidth, rows * cellHeight);
        const context = canvas.getContext('2d', { alpha:false });
        context.fillStyle = 'white';
        context.fillRect(0, 0, canvas.width, canvas.height);
        context.font = 'bold 20px sans-serif';
        context.fillStyle = 'black';
        const sx = bitmap.width / clip.width, sy = bitmap.height / clip.height;
        bounds.forEach((bound, i) => {
            const x = (i % columns) * cellWidth, y = Math.floor(i / columns) * cellHeight;
            const ratio = Math.min((cellWidth - 8) / bound.width, (cellHeight - labelHeight - 4) / bound.height);
            const width = bound.width * ratio, height = bound.height * ratio;
            context.fillText(String(i + 1), x + 8, y + 21);
            context.drawImage(bitmap, (bound.x - clip.x) * sx, (bound.y - clip.y) * sy,
                bound.width * sx, bound.height * sy,
                x + (cellWidth - width) / 2, y + labelHeight, width, height);
        });
        const jpeg = new Uint8Array(await (await canvas.convertToBlob({type:'image/jpeg', quality:0.82})).arrayBuffer());
        let payload = '';
        for (let i = 0; i < jpeg.length; i += 16384) {
            payload += String.fromCharCode(...jpeg.subarray(i, i + 16384));
        }
        return {image:'data:image/jpeg;base64,' + btoa(payload), width:canvas.width, height:canvas.height};
    } finally {
        bitmap.close();
    }
})
