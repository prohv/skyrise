// Retain node identity in a command-scoped CDP remote object, with no page globals.
((navigation = null) => {
  // Compare complete names. Never infer a destination from a partial word.
  const sectionName = name => name.toLowerCase().replace(/^(?:view )?(?:my|your) /, '').replace(/ page$/, '');
  function scan() {
    if (window !== top || location.protocol !== 'https:' || document.querySelector('base[target]')) return null;
    const clean = text => (text || '').replace(/\s+/g, ' ').trim().slice(0, 120);
    const hidden = '[hidden],[inert],[aria-hidden=true],[aria-disabled=true],form,[contenteditable=true]' +
        (navigation ? '' : ',nav,[role=navigation]');
    const modal = [...document.querySelectorAll(':modal,[role=dialog][aria-modal=true]')]
        .filter(el => el.matches?.(':modal,[role=dialog][aria-modal=true]') && el.getClientRects().length).at(-1);
    const bounds = el => {
        if (!el || el.closest(hidden) || (modal && !modal.contains(el))) return null;
        const r = el.getBoundingClientRect();
        const left = Math.max(0, r.left), top = Math.max(0, r.top);
        const right = Math.min(innerWidth, r.right), bottom = Math.min(innerHeight, r.bottom);
        if (right - left <= 1 || bottom - top <= 1 ||
            (el.checkVisibility && !el.checkVisibility({checkOpacity:true, checkVisibilityCSS:true}))) return null;
        if (document.elementFromPoint && ![0.5, 0.25, 0.75].some(offset => {
            const hit = document.elementFromPoint((left + right) / 2, top + (bottom - top) * offset);
            return hit && (el.contains(hit) || hit.contains(el));
        })) return null;
        return {x:Math.round(left), y:Math.round(top), width:Math.round(right-left), height:Math.round(bottom-top)};
    };
    const heading = 'h1,h2,h3,h4,[role=heading]';
    const cards = new Map();
    const imageSources = new Map();
    let inspected = 0;
    let incomplete = false;
    for (const link of document.querySelectorAll('a[href]')) {
        if (++inspected > 800 || cards.size >= 65) {
            incomplete = true;
            break;
        }
        if (link.origin !== location.origin || link.href === location.href || link.username || link.password ||
            link.hasAttribute('download') || (link.target && link.target !== '_self') ||
            link.matches('[role=button],[aria-haspopup]') ||
            link.querySelector('button,input,textarea,select,[role=button],[contenteditable=true]')) continue;
        const linkBounds = bounds(link);
        if (!linkBounds) continue;

        if (navigation) {
            if (link.protocol !== 'https:' || link.hasAttribute('onclick') || link.hasAttribute('ping')) continue;
            const labelledBy = navigation.section && link.getAttribute('aria-labelledby');
            const accessible = labelledBy && labelledBy.split(/\s+/).map(id => document.getElementById(id)?.textContent || '').join(' ').trim();
            const text = (accessible || link.getAttribute('aria-label') || link.innerText || link.title ||
                link.querySelector('img')?.alt || '').replace(/\s+/g, ' ').trim();
            if (text.length > 120) continue;
            // A matching sidebar title must also be a conversation link.
            if (navigation.site === 'chatgpt' && !/^\/(?:g\/[^/]+\/)?c\/[\w-]+\/?$/.test(link.pathname)) continue;
            if (navigation.site === 'gemini' && !/^\/(?:u\/\d+\/)?app\/[\w-]+\/?$/.test(link.pathname)) continue;
            if (navigation.site === 'deepseek' && !/^\/a\/chat\/s\/[\w-]+\/?$/.test(link.pathname)) continue;
            if (navigation.path) {
                if (link.pathname !== navigation.path) continue;
            } else if (navigation.channel) {
                if (!['youtube.com','www.youtube.com'].includes(location.hostname) ||
                    location.pathname !== '/watch' ||
                    !link.closest('ytd-watch-metadata #owner, ytd-video-owner-renderer') ||
                    !/^\/(?:@[^/]+|channel\/[^/]+)\/?$/.test(link.pathname)) continue;
            } else if (navigation.section) {
                if (!sectionName(text) || sectionName(text) !== sectionName(navigation.label)) continue;
            } else if (text.toLowerCase() !== navigation.label) continue;
            const item = {href:link.href, kind:'card', text, image:false, bounds:linkBounds};
            if (!cards.has(link.href)) cards.set(link.href, {link, item});
            // Two destinations are enough to reject an ambiguous label.
            if (cards.size > 1) break;
            continue;
        }

        const article = link.closest('article,[role=article]');
        const group = article || link.closest('figure,li,[role=listitem],[role=gridcell]');
        const time = link.querySelector('time');
        const title = link.querySelector(heading) || link.closest(heading);
        const pictures = group?.querySelectorAll?.('img');
        const photo = link.querySelector('img') || (!article && pictures?.length === 1 &&
            group.querySelectorAll('a[href]').length === 1 && group.querySelector('a[href]') === link &&
            !pictures[0].closest('button,[role=button],a[href]') ? pictures[0] : null);
        const size = photo?.getBoundingClientRect();
        const pictureBounds = size?.width >= 64 && size.height >= 48 &&
            (!('naturalWidth' in photo) || photo.naturalWidth > 0) ? bounds(photo) : null;
        const image = pictureBounds !== null;
        // A timestamp is usually the permalink. Other links in a post can point to profiles.
        const post = article && time;
        if (!post && !image && !title && !(group && group.querySelector('a[href]') === link && !article)) continue;
        const kind = post ? 'post' : title ? 'article' : image ? 'image' : 'card';
        // A timestamp alone gives the model no evidence and can change mid-command.
        const label = clean(link.getAttribute('aria-label') || link.title || (post ? '' : link.innerText));
        const caption = group?.querySelector('figcaption') || group?.querySelector(heading);
        const parts = [image && clean(photo.alt), title && clean(title.innerText),
            bounds(caption) && clean(caption.innerText), label];
        if (post) {
            // Read a short excerpt from this post only. Never read inputs or the whole feed.
            const body = article.querySelector('p,[lang]') || article.querySelector('[dir=auto]:not(a)');
            if (bounds(body) && !body.closest('a,button,form') && !body.querySelector('input,textarea,select,[contenteditable=true]')) parts.unshift(clean(body.innerText));
        }
        const text = [...new Set(parts.filter(Boolean))].join(' | ').slice(0, 180);
        const rect = pictureBounds || (post && bounds(article)) || linkBounds;
        const source = image && photo.currentSrc || null;
        if (source && !imageSources.has(source)) imageSources.set(source, imageSources.size + 1);
        const item = {href:link.href, kind, text, image, bounds:rect, image_source:imageSources.get(source) ?? null};
        const row = {item, link, photo:image ? photo : null, source};
        const previous = cards.get(link.href);
        // News cards often have separate thumbnail and headline links to the same article.
        if (previous && (previous.item.kind === 'article' && kind === 'image' ||
            previous.item.kind === 'image' && kind === 'article')) {
            const thumbnail = image ? row : previous;
            const headline = image ? previous.item : item;
            thumbnail.item.kind = 'article';
            thumbnail.item.text = [...new Set([headline.text, thumbnail.item.text].filter(Boolean))].join(' | ').slice(0, 180);
            cards.set(link.href, thumbnail);
        } else if (!previous || post || (!previous.item.image && image && previous.item.kind !== 'post')) {
            cards.set(link.href, row);
        }
    }
    const rows = [...cards.values()]
        .sort((a,b) => a.item.bounds.y - b.item.bounds.y || a.item.bounds.x - b.item.bounds.x)
        .slice(0, 64);
    const viewport = window.visualViewport;
    return {rows, data:{
        url:location.href, items:rows.map(row => row.item), inspected,
        incomplete:incomplete || cards.size > rows.length,
        rtl: window.getComputedStyle?.(modal || document.querySelector('main,[role=main]') || document.documentElement)?.direction === 'rtl',
        viewport:[innerWidth, innerHeight, window.scrollX || 0, window.scrollY || 0, window.devicePixelRatio || 1,
            viewport?.offsetLeft || 0, viewport?.offsetTop || 0, viewport?.scale || 1],
    }};
  }
  const original = scan();
  if (!original) return null;
  const ownerDocument = document;
  const unchanged = () => {
      const current = scan();
      return !!current && document === ownerDocument &&
          JSON.stringify(current.data) === JSON.stringify(original.data) &&
          current.rows.every((row, i) => row.link === original.rows[i].link &&
              row.photo === original.rows[i].photo && row.source === original.rows[i].source);
  };
  return {
      data:original.data,
      unchanged,
      pick(index) {
          return unchanged() ? original.rows[index]?.link || null : null;
      }
  };
})
