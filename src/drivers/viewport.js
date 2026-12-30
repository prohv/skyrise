// Return a tested CSS-pixel point, never an element label or field value.
// A fixed point (e.g. a slider position) must never drift to another pixel.
(function point(el, fixed) {
    if (!el?.isConnected || el.ownerDocument !== document || window !== top ||
        el.matches(':disabled') || el.closest('[hidden],[inert],[aria-hidden=true],[aria-disabled=true]') ||
        !el.checkVisibility({checkOpacity:true, checkVisibilityCSS:true})) return null;
    const root = el.getRootNode();
    const interactive = 'a[href],button,input,select,textarea,summary,[onclick],[role=button],[role=link],[role=menuitem]';
    for (const r of el.getClientRects()) {
        const l = Math.max(0,r.left), t = Math.max(0,r.top);
        const w = Math.min(innerWidth,r.right)-l, h = Math.min(innerHeight,r.bottom)-t;
        if (w < 1 || h < 1) continue;
        for (const [u,v] of [[.5,.5],[.25,.5],[.75,.5],[.5,.25],[.5,.75]]) {
            const x = fixed?.x ?? Math.floor(l+w*u), y = fixed?.y ?? Math.floor(t+h*v);
            if (x < l || y < t || x >= l+w || y >= t+h) continue;
            const hit = root.elementFromPoint(x,y);
            if (!hit || !el.contains(hit)) continue;
            const nested = hit.closest(interactive);
            if (nested && nested !== el && el.contains(nested)) continue;
            return {x,y,left:r.left,top:r.top,width:r.width,height:r.height};
        }
    }
    return null;
})
