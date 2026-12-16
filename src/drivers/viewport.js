(() => {
    const labels = new Set();
    const selector = 'a[href],button,input,select,textarea,[role],[contenteditable=true],summary';
    let inspected = 0;
    for (const el of document.querySelectorAll(selector)) {
        if (++inspected > 512 || labels.size >= 128) break;
        const rect = el.getBoundingClientRect();
        if (!rect.width || !rect.height || rect.top >= innerHeight || rect.bottom <= 0 ||
            rect.left >= innerWidth || rect.right <= 0 || el.closest('[hidden],[aria-hidden=true]')) continue;
        const label = el.getAttribute('aria-label') || el.title || el.labels?.[0]?.textContent ||
            (el.matches('a,button,summary,[role=tab],[role=menuitem]') ? el.textContent : '');
        if (label) labels.add(label.trim().slice(0, 120));
    }
    return {url:location.href, title:document.title, labels:[...labels]};
})()
