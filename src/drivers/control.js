// A second invocation is read-only. Never click again during verification.
(function ({kind, value}, before) {
    let el = this;
    // Frameworks sometimes replace a switch after dispatch. Only read the
    // replacement when the stable id, element type and semantics still match.
    if (before && !el.isConnected && el.id) {
        const next = document.getElementById(el.id);
        if (next && next.localName === el.localName &&
            ["role", "type", "aria-label", "aria-labelledby"].every(k => next.getAttribute(k) === el.getAttribute(k)))
            el = next;
    }
    const verified = {status: "verified"};
    const pending = {status: "pending"};
    const click = {status: "click"};
    if (!el.isConnected || el.ownerDocument !== document || window !== top || el.matches(":disabled,a[href],input[type=submit],input[type=image]") ||
        el.closest('[inert],[hidden],[aria-hidden=true],[aria-disabled=true]')) return null;
    const attr = name => el.getAttribute("aria-" + name);
    const flag = name => ({"true": true, "false": false})[attr(name)];
    const expanded = () => {
        const state = flag("expanded");
        if (attr("haspopup") && attr("controls")) {
            const panel = document.getElementById(attr("controls"));
            const visible = !!panel && !!panel.getClientRects().length &&
                !panel.closest("[hidden],[aria-hidden=true]") &&
                (!panel.checkVisibility || panel.checkVisibility({checkOpacity:true, checkVisibilityCSS:true}));
            if (typeof state === "boolean" && state !== visible) return undefined;
            return visible;
        }
        if (typeof state === "boolean") return state;
    };
    const change = (current, desired) => typeof current !== "boolean" ? null :
        current === desired ? verified : before ? pending : click;

    if (kind === "scroll" && el === document.scrollingElement) {
        const y = el.scrollTop;
        if (before) return (value === "up" ? y < before.y : y > before.y) ? verified : pending;
        const dy = Math.round(innerHeight * 0.8) * (value === "up" ? -1 : 1);
        if (dy < 0 ? y <= 0 : y + el.clientHeight >= el.scrollHeight - 1) return verified;
        window.scrollBy({top: dy, behavior: "instant"});
        return {...pending, y};
    }
    if (!el.getClientRects().length || el.matches("button[type=submit],input[type=submit],button:not([type])") && el.form) return null;
    if (kind === "toggle") {
        if (el.matches("summary") && el.parentElement?.matches("details")) return change(el.parentElement.open, value);
        const state = el.matches("input[type=checkbox]") ? el.checked : flag("checked") ?? flag("pressed") ?? expanded();
        return change(state, value);
    }
    if (kind === "expand") {
        if (el.matches("summary") && el.parentElement?.matches("details")) return change(el.parentElement.open, true);
        return change(expanded(), true);
    }
    if (kind === "focus" && el.matches("textarea,input[type=text],input[type=search],input:not([type]),[contenteditable=true]")) {
        if (el.getRootNode().activeElement === el) return verified;
        if (!before) el.focus();
        return pending;
    }
    if (kind === "select") {
        if (el.matches("select:not([multiple])")) {
            const options = [...el.options].filter(o => !o.matches(":disabled") && o.label.trim().toLowerCase() === value.toLowerCase());
            if (options.length !== 1) return null;
            if (options[0].selected) return verified;
            if (before) return pending;
            el.selectedIndex = options[0].index;
        } else {
            return change(el.matches("input[type=radio]") ? el.checked : flag("selected") ?? flag("checked"), true);
        }
    } else if (kind === "adjust") {
        const native = el.matches("input[type=range]");
        if (!native && !el.matches('[role=slider][aria-valuenow]')) return null;
        const min = Number(native ? el.min || 0 : attr("valuemin") ?? 0);
        const max = Number(native ? el.max || 100 : attr("valuemax") ?? 100);
        const now = Number(native ? el.value : attr("valuenow"));
        const target = value.endsWith("%") ? min + parseFloat(value) * (max - min) / 100 : Number(value);
        if (!(max > min && target >= min && target <= max)) return null;
        if (Math.abs(now - target) <= (native ? 1e-6 : (max - min) * 0.005)) return verified;
        if (before) return pending;
        if (!native) {
            const r = el.getBoundingClientRect();
            if (r.width < 2 || r.height < 2) return null;
            const vertical = attr("orientation") === "vertical";
            const ratio = (target - min) / (max - min);
            const xRatio = getComputedStyle(el).direction === "rtl" ? 1 - ratio : ratio;
            return {...click, x:r.left + (vertical ? r.width / 2 : 1 + xRatio * (r.width - 2)),
                y:r.top + (vertical ? 1 + (1 - ratio) * (r.height - 2) : r.height / 2)};
        }
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, String(target));
    } else return null;
    for (const type of ["input", "change"]) el.dispatchEvent(new Event(type, {bubbles:true}));
    return pending;
})
