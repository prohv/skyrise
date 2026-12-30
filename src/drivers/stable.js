// Retry observations only. A throttled background tab must not hang a command.
(async function stable(el, point, fixed, expectedHref) {
    const url = location.href;
    const signature = () => [el.href,el.target,el.type,el.hasAttribute('download'),
        ...['role','aria-label','aria-expanded','aria-selected','aria-checked','aria-pressed']
            .map(key => el.getAttribute(key))];
    const initial = signature();
    let previous = null;
    for (let frame = 0; frame < 8; frame++) {
        const rendered = await new Promise(resolve => {
            const id = requestAnimationFrame(() => { clearTimeout(timer); resolve(true); });
            const timer = setTimeout(() => { cancelAnimationFrame(id); resolve(false); }, 100);
        });
        if (!rendered || !el.isConnected || location.href !== url ||
            (expectedHref && (el.href !== expectedHref || el.hasAttribute('download') ||
                (el.target && el.target !== '_self') || document.querySelector('base[target]'))) ||
            signature().some((v,i) => v !== initial[i])) return null;
        const next = point(el, fixed);
        if (next && previous && Object.keys(next).every(k => next[k] === previous[k])) return next;
        previous = next;
    }
    return null;
})
