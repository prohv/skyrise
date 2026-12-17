// No page globals or persistent handles. On the second call return only the same live link.
((expected = null) => {
    if (window !== top || location.protocol !== 'https:' || document.querySelector('base[target]')) return null;
    const clean = text => (text || '').replace(/\s+/g, ' ').trim().slice(0, 120);
    const hidden = '[hidden],[inert],[aria-hidden=true],[aria-disabled=true],nav,[role=navigation],form,[contenteditable=true]';
    const visible = el => {
        if (!el || el.closest(hidden)) return false;
        const r = el.getBoundingClientRect();
        return r.width > 1 && r.height > 1 && r.bottom > 0 && r.right > 0 &&
            r.top < innerHeight && r.left < innerWidth &&
            (!el.checkVisibility || el.checkVisibility({checkOpacity:true, checkVisibilityCSS:true}));
    };
    const heading = 'h1,h2,h3,h4,[role=heading]';
    const cards = new Map();
    let inspected = 0;
    for (const link of document.querySelectorAll('a[href]')) {
        if (++inspected > 800 || cards.size >= 64) break;
        if (link.origin !== location.origin || link.href === location.href || link.username || link.password ||
            link.hasAttribute('download') || (link.target && link.target !== '_self') ||
            link.matches('[role=button],[aria-haspopup]') || !visible(link) ||
            link.querySelector('button,input,textarea,select,[role=button],[contenteditable=true]')) continue;

        const article = link.closest('article,[role=article]');
        const group = article || link.closest('figure,li,[role=listitem],[role=gridcell]');
        const time = link.querySelector('time');
        const title = link.querySelector(heading) || link.closest(heading);
        const photo = link.querySelector('img');
        const size = visible(photo) && photo.getBoundingClientRect();
        const image = size && size.width >= 64 && size.height >= 48;
        // A timestamp is usually the permalink. Other links in a post can point to profiles.
        const post = article && time;
        if (!post && !image && !title && !(group && group.querySelector('a[href]') === link && !article)) continue;
        const kind = post ? 'post' : title ? 'article' : image ? 'image' : 'card';
        // A timestamp alone gives the model no evidence and can change mid-command.
        const label = clean(link.getAttribute('aria-label') || link.title || (post ? '' : link.innerText));
        const caption = group?.querySelector('figcaption') || group?.querySelector(heading);
        const parts = [image && clean(photo.alt), title && clean(title.innerText),
            visible(caption) && clean(caption.innerText), label];
        if (post) {
            // Read a short excerpt from this post only. Never read inputs or the whole feed.
            const body = article.querySelector('p,[lang]') || article.querySelector('[dir=auto]:not(a)');
            if (visible(body) && !body.closest('a,button,form') && !body.querySelector('input,textarea,select,[contenteditable=true]')) parts.unshift(clean(body.innerText));
        }
        const text = [...new Set(parts.filter(Boolean))].join(' | ').slice(0, 180);
        const rect = (post ? article : image ? photo : link).getBoundingClientRect();
        const item = {href:link.href, kind, text, image:!!image};
        const previous = cards.get(link.href);
        // News cards often have separate thumbnail and headline links to the same article.
        if (previous && (previous.item.kind === 'article' && kind === 'image' ||
            previous.item.kind === 'image' && kind === 'article')) {
            const thumbnail = image ? {item, link, x:rect.left, y:rect.top} : previous;
            const headline = image ? previous.item : item;
            thumbnail.item.kind = 'article';
            thumbnail.item.text = [...new Set([headline.text, thumbnail.item.text].filter(Boolean))].join(' | ').slice(0, 180);
            cards.set(link.href, thumbnail);
        } else if (!previous || post || (!previous.item.image && image && previous.item.kind !== 'post')) {
            cards.set(link.href, {item, link, x:rect.left, y:rect.top});
        }
    }
    const sorted = [...cards.values()].sort((a,b) => a.y - b.y || a.x - b.x);
    if (!expected) return {url:location.href, items:sorted.map(row => row.item)};
    const row = sorted[expected.index];
    if (!row || location.href !== expected.page || row.item.href !== expected.href ||
        row.item.kind !== expected.kind || row.item.image !== expected.image || row.item.text !== expected.text) return null;
    return row.link;
})
