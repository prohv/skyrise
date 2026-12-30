(// Run inside a CDP isolated world so page scripts cannot override these APIs.
(page, viewport = false) => {
  if (
    window !== top ||
    location.href !== page ||
    location.protocol !== 'https:' ||
    document.visibilityState !== 'visible' ||
    !visualViewport ||
    visualViewport.scale !== 1 ||
    visualViewport.offsetLeft ||
    visualViewport.offsetTop
  )
    return null;
  const sensitive =
    /\b(auth|account|login|log.in|sign.in|signup|sign.up|password|banking|billing|payment|checkout|wallet|private)\b/i;
  let address;
  try {
    address = decodeURIComponent(location.hostname + location.pathname + location.search + location.hash);
  } catch {
    return null;
  }
  if (sensitive.test(address) || sensitive.test(document.title)) return null;
  const masks = [];
  if (!viewport) {
    if (
      document.querySelector(
        'iframe,frame,embed,object,[role=dialog],dialog[open],[contenteditable]:not([contenteditable=false]),textarea,input:not([type=search]):not([type=hidden])',
      )
    )
      return null;
    for (const form of document.forms) {
      if (form.getAttribute('role') !== 'search' || sensitive.test(form.action)) return null;
    }
  } else {
    // Never send pixels from a form, embedded document or editor. Check
    // the same rectangles after capture and discard on any movement.
    const mask = (el) => {
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height || r.right <= 0 || r.bottom <= 0 || r.x >= innerWidth || r.y >= innerHeight)
        return;
      masks.push([Math.floor(r.x), Math.floor(r.y), Math.ceil(r.width), Math.ceil(r.height)]);
    };
    const inspect = (root) => {
      if (root.querySelector('[role=dialog],dialog[open]')) return false;
      for (const el of root.querySelectorAll(
        'iframe,frame,embed,object,form,[contenteditable]:not([contenteditable=false]),textarea,input:not([type=hidden])',
      )) {
        if (el.type === 'password' && el.value) return false;
        if (el.matches('form') && el.getAttribute('role') === 'search') continue;
        if (
          el.matches('input,textarea') &&
          !el.value &&
          (el.type === 'search' ||
            el.closest('[role=search]') ||
            /search/i.test(el.getAttribute('aria-label') || ''))
        )
          continue;
        mask(el);
      }
      for (const el of root.querySelectorAll('*')) if (el.shadowRoot && !inspect(el.shadowRoot)) return false;
      return true;
    };
    if (!inspect(document) || masks.length > 100) return null;
  }
  return {
    masks,
    generation: performance.timeOrigin,
    scroll_x: scrollX,
    scroll_y: scrollY,
    width: innerWidth,
    height: innerHeight,
    dpr: devicePixelRatio,
  };
})
