// Run inside a CDP isolated world so page scripts cannot override these APIs.
((page) => {
    if (window !== top || location.href !== page || location.protocol !== 'https:' ||
        document.visibilityState !== 'visible' || !visualViewport ||
        visualViewport.scale !== 1 || visualViewport.offsetLeft || visualViewport.offsetTop) return null;
    const sensitive = /\b(auth|account|login|log.in|sign.in|signup|sign.up|password|banking|billing|payment|checkout|wallet|private)\b/i;
    let address;
    try {
        address = decodeURIComponent(location.hostname + location.pathname + location.search + location.hash);
    } catch {
        return null;
    }
    if (sensitive.test(address) || sensitive.test(document.title) ||
        document.querySelector('iframe,frame,embed,object,[role=dialog],dialog[open],[contenteditable]:not([contenteditable=false]),textarea,input:not([type=search]):not([type=hidden])')) return null;
    for (const form of document.forms) {
        if (form.getAttribute('role') !== 'search' || sensitive.test(form.action)) return null;
    }
    return {generation:performance.timeOrigin, scroll_x:scrollX, scroll_y:scrollY, width:innerWidth,
        height:innerHeight, dpr:devicePixelRatio};
})
