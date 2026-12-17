// Return only live nodes from WhatsApp Web. Strings signal a hard stop, null means loading.
((stage, contact) => {
    if (location.origin !== "https://web.whatsapp.com" || window !== top) return "wrong site";
    const normalize = text => text.trim().normalize("NFC").toLowerCase();
    const matches = node => node && normalize(node.title) === normalize(contact);
    const visible = el => el.getClientRects().length && !el.closest('[hidden],[inert],[aria-hidden="true"]');
    const find = selector => [...document.querySelectorAll(selector)].filter(visible);

    if (stage === "editor") {
        const header = find('#main header span[title]')[0];
        if (!matches(header)) return null;
        const editors = find('#main footer [contenteditable="true"][role="textbox"]');
        return editors.length === 1 ? editors[0] : null;
    }

    const fields = find('#side [contenteditable="true"][data-tab="3"], #side [contenteditable="true"][aria-label*="search" i]');
    if (fields.length !== 1) return null;
    const query = normalize(fields[0].innerText);
    if (stage === "search") {
        if (query && query !== normalize(contact)) return "search already in use";
        return query ? "ready" : fields[0];
    }
    if (query !== normalize(contact)) return "search changed";
    if (find('#pane-side [aria-busy="true"], #pane-side [role="progressbar"]').length) return null;
    const names = find('#pane-side [role="listitem"], #pane-side [data-testid="cell-frame-container"], #pane-side [role="row"]')
        .map(row => row.querySelector('span[title]')).filter(name => matches(name) && visible(name));
    // A row and its nested cell may describe the same node.
    const unique = new Set(names);
    if (unique.size > 1) return "ambiguous contact";
    return names[0] ?? null;
})
