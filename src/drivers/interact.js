// Fixed operations, evaluated only in a tab validated by the Rust adapter.
// Never return document text. Editor operations return the existing node by reference.
(async ({site, op, value, source}) => {
    if (window !== top || location.href !== source || document.visibilityState !== 'visible') return null;
    const rendered = el => el.getClientRects().length &&
        !el.closest('[inert],[hidden],[aria-hidden=true],[aria-disabled=true]') &&
        (!el.checkVisibility || el.checkVisibility({checkOpacity:true, checkVisibilityCSS:true}));
    const visible = el => {
        if (!rendered(el)) return false;
        const r = el.getBoundingClientRect();
        const l = Math.max(0,r.left), t = Math.max(0,r.top);
        const right = Math.min(innerWidth,r.right), bottom = Math.min(innerHeight,r.bottom);
        return right > l && bottom > t && el.contains(document.elementFromPoint((l+right)/2,(t+bottom)/2));
    };
    const unique = items => items.length === 1 ? items[0] : null;
    if (op === 'result') {
        const seen = new Set(), links = [];
        for (const h of document.querySelectorAll('a[href] h3')) {
            const a = h.closest('a[href]');
            // Google may use opaque /goto handles. Focus the original anchor;
            // never decode the handle, click it or navigate off-site.
            if (a.origin === location.origin && !(a.pathname === '/goto' && new URL(a.href).searchParams.has('url'))) continue;
            if (!visible(h) || a.protocol !== 'https:' ||
                a.hasAttribute('download') || a.closest('nav,[role=navigation],[aria-label="Sponsored" i]') ||
                seen.has(a.href)) continue;
            seen.add(a.href);
            links.push(a);
        }
        const a = links[Number(value)-1];
        if (!a) return false;
        a.focus({preventScroll:true});
        return document.activeElement === a && location.href === source;
    }
    if (op === 'seek') {
        if (document.querySelector('.ad-showing,.ad-interrupting')) return false;
        const media = unique([...document.querySelectorAll('video,audio')].filter(m =>
            m.readyState >= 2 && Number.isFinite(m.duration) && m.duration > 0));
        const time = Number(value);
        if (!media || time >= media.duration || !media.seekable.length ||
            !Array.from({length:media.seekable.length}, (_,i) =>
                time >= media.seekable.start(i) && time <= media.seekable.end(i)).some(Boolean)) return false;
        const src = media.currentSrc;
        media.currentTime = time;
        for (let i=0; i<20; ++i) {
            await new Promise(resolve => setTimeout(resolve,50));
            if (!media.isConnected || location.href !== source || media.currentSrc !== src) return 'unverified';
            if (!media.seeking && Math.abs(media.currentTime-time)<1) return true;
        }
        return 'unverified';
    }
    if (op === 'locate') {
        // Limit to rendered, loaded text. Never select, edit or export the text.
        const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
        const needle = value.toLowerCase();
        let found, count = 0;
        while (walker.nextNode()) {
            if (++count > 12000) return false;
            const node = walker.currentNode, el = node.parentElement;
            if (!el || el.isContentEditable || el.closest('script,style,textarea,form,[role=textbox]') ||
                !node.data.toLowerCase().includes(needle) || !rendered(el)) continue;
            if (found || node.data.toLowerCase().indexOf(needle) !== node.data.toLowerCase().lastIndexOf(needle)) return false;
            found = el;
        }
        if (!found) return false;
        found.scrollIntoView({block:'center', behavior:'instant'});
        await new Promise(resolve => requestAnimationFrame(resolve));
        if (!visible(found) || location.href !== source || !found.innerText.toLowerCase().includes(needle)) return 'unverified';
        found.animate([{outline:'3px solid #ef9000'},{outline:'3px solid transparent'}],{duration:2200});
        return true;
    }
    const fields = [...document.querySelectorAll('textarea,input,[contenteditable=true]')].filter(el => {
        if (el.disabled || el.readOnly || el.closest('[aria-readonly=true]') ||
            (el.tagName === 'INPUT' && !['text','search'].includes(el.type)) || !visible(el)) return false;
        const label = [el.getAttribute('aria-label'),el.placeholder,el.getAttribute('aria-placeholder'),
            ...Array.from(el.labels || [],l => l.innerText)].filter(Boolean).join(' ');
        if (op === 'meeting') return !/verification|security|one.time/i.test(label) && /\b(meeting code|code or nickname|enter a code)\b/i.test(label);
        if (op === 'focus') return /\bsearch (issues|pull requests)\b/i.test(label);
        if (op === 'search') return el.type === 'search' || el.matches('[role=searchbox]') || /\bsearch\b/i.test(label);
        if (op !== 'prompt' || el.matches('input') || /\bsearch\b/i.test(label)) return false;
        if (site === 'gemini') return /prompt.*gemini/i.test(label) || el.matches('.ql-editor[contenteditable=true]');
        if (site === 'chatgpt') return el.id === 'prompt-textarea' || /chat with chatgpt/i.test(label);
        return site === 'deepseek' && el.matches('textarea') && /deepseek/i.test(label);
    });
    const field = unique(fields);
    if (op === 'focus') {
        if (!field) return false;
        field.focus({preventScroll:true});
        return document.activeElement === field && location.href === source;
    }
    return field && !(field.value ?? field.innerText).trim() ? field : null;
})
