// One disposable context per command. Only metadata crosses CDP. Keep the
// real elements here so a framework replacement invalidates the selection.
(point => {
    const selector = 'a[href],button,input,textarea,select,summary,[role],[tabindex],[onclick],[contenteditable=true]';
    const clean = s => (s || '').replace(/\s+/g,' ').trim().slice(0,120);
    const scan = () => {
        const nodes = [], rows = [], rejected = {};
        let visited = 0, incomplete = false;
        const reject = reason => rejected[reason] = (rejected[reason] || 0) + 1;
        function walk(root) {
            const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
            for (let el; (el = walker.nextNode());) {
                if (++visited > 24000 || rows.length >= 400) { incomplete = true; return; }
                if (el.shadowRoot) walk(el.shadowRoot);
                if (el.localName === 'iframe') reject('frame');
                if (!el.matches(selector)) continue;
                const link = el.matches('a[href]');
                const editor = el.matches('input:not([type]),input[type=text],input[type=search],textarea,[contenteditable=true]');
                const role = el.matches('summary') ? 'disclosuretriangle' : editor ? (el.type === 'search' ? 'searchbox' : 'textbox') :
                    el.getAttribute('role') || (link ? 'link' : el.localName);
                if (!link && !editor && el.tabIndex < 0 && !el.hasAttribute('onclick') &&
                    !/^(button|menuitem|tab|checkbox|switch|radio|option|slider|combobox|summary)$/.test(role)) continue;
                if (el.matches('input[type=hidden],input[type=password],:disabled,[aria-disabled=true]')) { reject('disabled or private'); continue; }
                const r = el.getBoundingClientRect();
                if (!r.width || !r.height || r.bottom <= 0 || r.right <= 0 || r.top >= innerHeight || r.left >= innerWidth) { reject('outside viewport'); continue; }
                if (!point(el)) { reject('hidden or covered'); continue; }
                const evidence = [];
                function add(source, raw, weight) {
                    const text = clean(raw);
                    if (link && el.target === '_blank' && /; opens a new tab$/i.test(text)) {
                        add('link caption',text.replace(/; opens a new tab$/i,''),90);
                    }
                    if (text && text.length < 120 && !evidence.some(e=>e.text===text)) evidence.push({source,text,weight});
                }
                const ids = el.getAttribute('aria-labelledby');
                if (ids) add('labelledby', ids.split(/\s+/).slice(0,8).map(id=>root.getElementById(id)?.textContent).join(' '), 100);
                add('aria', el.getAttribute('aria-label'),100);
                if (el.labels?.length) add('label',el.labels[0].innerText,98);
                if (!editor && !el.matches('select,input') && !el.querySelector('[contenteditable],input,textarea')) add('text',el.innerText,96);
                add('title',el.getAttribute('title'),92);
                add('placeholder',el.getAttribute('placeholder') || el.getAttribute('aria-placeholder'),90);
                add('image',el.querySelector('img[alt]')?.alt,88);
                add('svg',el.querySelector('svg title')?.textContent,86);
                if (el.matches('input[type=search],[role=searchbox]')) add('role','Search',86);
                add('testid',el.getAttribute('data-testid')?.replace(/[-_]/g,' '),52);
                if (link && typeof el.pathname === 'string') {
                    const slug=el.pathname.split('/').filter(Boolean).at(-1);
                    if (/^[a-z-]{2,28}$/.test(slug || '')) add('path',slug.replace(/-/g,' '),40);
                }
                const group = el.closest('nav,aside,header,footer,main,dialog,[role=navigation],[role=menu],[role=dialog],[role=toolbar]');
                const region = clean(group?.getAttribute('aria-label') || group?.getAttribute('role') || group?.localName);
                const safe = link && role === 'link' && el.origin === location.origin && el.protocol === 'https:' &&
                    !el.username && !el.password && el.href !== location.href && (!el.target || el.target === '_self') &&
                    !document.querySelector('base[target]') && !el.closest('form,[contenteditable=true]') &&
                    !el.matches('[download],[onclick],[ping],[aria-haspopup]') && !el.querySelector('button,input,select,textarea,[role=button]');
                const flag = k => ({true:true,false:false})[el.getAttribute('aria-'+k)];
                const x=Math.max(0,Math.floor(r.x)), y=Math.max(0,Math.floor(r.y));
                const bounds = {x,y,width:Math.ceil(Math.min(innerWidth,r.right))-x,height:Math.ceil(Math.min(innerHeight,r.bottom))-y};
                nodes.push(el);
                rows.push({id:nodes.length,role,evidence,region,bounds,href:safe?el.href:null,
                    expanded:role==='disclosuretriangle' ? el.parentElement.open : flag('expanded'),
                    popup:el.getAttribute('aria-haspopup')==='menu', selected:flag('selected'),
                    blocked:link && !safe, focused:root.activeElement===el});
            }
        }
        walk(document);
        return {data:{url:location.href,rows,rejected,incomplete,visited},nodes};
    };
    const initial = scan();
    return {data:initial.data, unchanged() {
        const now=scan();
        return !now.data.incomplete && now.data.url===initial.data.url &&
            now.nodes.every((n,i)=>initial.nodes[i]===n) &&
            JSON.stringify(now.data.rows)===JSON.stringify(initial.data.rows);
    }, candidate(index) {return initial.nodes[index]}, pick(index) {
        const current = scan();
        const selected = initial.data.rows[index];
        if (!selected || current.data.incomplete || current.data.url !== initial.data.url) return null;
        // Layout shifts elsewhere are common while a feed loads. Recheck identity,
        // semantics and competing names, then let the executor verify live geometry.
        const same = current.nodes.indexOf(initial.nodes[index]);
        const signature = ({id,bounds,focused,...semantic}) => JSON.stringify(semantic);
        if (same < 0 || signature(current.data.rows[same]) !== signature(selected)) return null;
        const names = new Set(selected.evidence.map(e=>e.text.toLowerCase()));
        const competitors = data => data.rows.filter(r => r.evidence.some(e=>names.has(e.text.toLowerCase()))).map(signature);
        if (JSON.stringify(competitors(initial.data)) !== JSON.stringify(competitors(current.data))) return null;
        return current.nodes[index];
    }};
})
