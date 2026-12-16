// Fixed CDP expression. Arguments are serialized data, never generated JavaScript.
(request => {
    const site = location.hostname;
    const music = site === 'music.youtube.com';
    if (location.protocol !== 'https:' || !['www.youtube.com', 'youtube.com', 'music.youtube.com'].includes(site))
        return {error: 'Not on YouTube or YouTube Music'};

    const player = document.querySelector('#movie_player') || document.querySelector('ytmusic-player #player, #player-api .html5-video-player');
    const video = player?.querySelector('video.html5-main-video, video') ||
        document.querySelector('ytmusic-player video, #player video.html5-main-video');
    const ad = !!document.querySelector('.html5-video-player.ad-showing, .html5-video-player.ad-interrupting');
    const current = player?.getVideoData?.()?.video_id || null;
    const watchId = url => url.origin === location.origin && url.pathname === '/watch'
        ? url.searchParams.get('v') : null;
    const urlId = watchId(new URL(location.href));
    const valid = id => typeof id === 'string' && /^[\w-]{11}$/.test(id);
    const bar = music && document.querySelector('ytmusic-player-bar a[href*="watch"]');
    const id = current || (bar && watchId(new URL(bar.href))) || urlId;
    const ready = !!video && video.readyState >= 2 && !ad && valid(id);
    const playing = ready && !video.paused && !video.ended;
    const state = {id, identified: valid(current), src: video?.currentSrc, playing, time: video?.currentTime, rate: video?.playbackRate, ad, ready};

    if (request.op === 'state') return state;
    if (request.op === 'speed') {
        if (!ready || id !== request.id) return {error: 'Player changed or is not ready'};
        video.playbackRate = request.rate;
        return {id};
    }
    if (request.op === 'rateInfo') return {url: location.href, site, path: location.pathname, title: document.title.slice(0, 90),
        current: ready ? id : null, rate: ready ? video.playbackRate : null, playing, items: []};
    if (request.op === 'probe') return {
        focused: document.hasFocus(), visible: !document.hidden, playing, ready
    };
    if (request.op === 'result') {
        const expected = new URL(request.url);
        const key = music ? 'q' : 'search_query';
        if (location.origin !== expected.origin || location.pathname !== expected.pathname ||
            new URL(location.href).searchParams.get(key) !== expected.searchParams.get(key))
            return {pending: true};
    }
    if (request.op === 'pick' && request.url !== location.href)
        return {error: 'Page changed before selection'};

    // Inspect only rendered content cards, excluding ads, hidden SPA pages, player controls and queues.
    const selector = music
        ? 'ytmusic-responsive-list-item-renderer, ytmusic-two-row-item-renderer, ytmusic-card-shelf-renderer'
        : 'ytd-video-renderer, ytd-rich-item-renderer, ytd-compact-video-renderer, yt-lockup-view-model, ytd-grid-video-renderer';
    const items = [];
    const seen = new Set();
    for (const card of document.querySelectorAll(selector)) {
        if (card.closest('[hidden], [aria-hidden="true"], ytd-ad-slot-renderer, ytd-promoted-sparkles-web-renderer, ytmusic-player-queue, ytmusic-player-bar') ||
            card.querySelector('ytd-ad-slot-renderer, [aria-label*="Sponsored" i]') || !card.getClientRects().length) continue;
        if (request.op === 'result' && !card.closest(music ? 'ytmusic-search-page, ytmusic-shelf-renderer, ytmusic-card-shelf-renderer' : 'ytd-search, ytd-video-renderer')) continue;
        let anchor, key;
        for (const link of card.querySelectorAll('a[href*="watch"]')) {
            const candidate = watchId(new URL(link.href, location.href));
            if (valid(candidate)) { anchor = link; key = candidate; break; }
        }
        // Some Music song rows expose a watch endpoint but no title anchor.
        if (!key && music) {
            const data = card.data;
            key = data?.playlistItemData?.videoId || data?.navigationEndpoint?.watchEndpoint?.videoId ||
                card.querySelector('ytmusic-play-button-renderer')?.data?.playNavigationEndpoint?.watchEndpoint?.videoId;
        }
        if (!valid(key) || seen.has(key)) continue;
        seen.add(key);
        const label = card.querySelector('#video-title, .yt-lockup-metadata-view-model__title, .title, h3');
        const title = (label?.textContent?.trim() || anchor?.getAttribute('aria-label') ||
            card.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 96);
        if (!title) continue;
        if (request.op === 'pick' || request.op === 'result') {
            if (request.op === 'pick' && key !== request.id) continue;
            // Retain only a same-origin watch target, never an artist, album or menu link.
            const previousSrc = video?.currentSrc;
            if (anchor && (!anchor.target || anchor.target === '_self')) anchor.click();
            else location.assign('/watch?v=' + encodeURIComponent(key));
            return {id: key, title, previous: id, previousSrc};
        }
        const artist = card.querySelector('#channel-name, .yt-content-metadata-view-model__metadata-row, .subtitle, .secondary-flex-columns');
        const by = artist?.textContent?.replace(/\s+/g, ' ').trim().slice(0, 42);
        items.push({id: key, title: by ? title + ' ? ' + by : title});
        if (items.length === 12) break;
    }
    if (request.op === 'pick') return {error: 'Chosen item is no longer rendered'};
    if (request.op === 'result') return {pending: true};
    return {url: location.href, site, path: location.pathname, title: document.title.slice(0, 90),
        current: ready ? id : null, rate: ready ? video.playbackRate : null, playing, items};
})
