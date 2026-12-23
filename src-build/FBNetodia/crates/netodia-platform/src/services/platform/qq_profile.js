// Read rendered playlist links only. No login frames, request or storage access.
(() => {
    if (location.origin !== "https://y.qq.com" ||
        !/^\/n\/ryqq(?:_v2)?\/profile\/(?:like\/playlist|create)\/?$/.test(location.pathname) ||
        location.search || location.hash || document.readyState !== "complete") return null;
    const visible = a => a.getClientRects().length &&
        a.checkVisibility({visibilityProperty:true, opacityProperty:true}) &&
        !a.closest("[hidden],[aria-hidden=true]");
    const links = Array.from(document.querySelectorAll("a[href]")).filter(visible);
    const route = a => {
        try {
            const url = new URL(a.href, location.href);
            return url.origin === location.origin ? url.pathname : "";
        } catch { return ""; }
    };
    // Require both personal navigation tabs. A redirect, login screen or discovery page
    // cannot be mistaken for an authenticated empty collection.
    if (!links.some(a => /\/profile\/create\/?$/.test(route(a))) ||
        !links.some(a => /\/profile\/like\/(?:song|playlist)\/?$/.test(route(a)))) return null;
    const rows = new Map();
    for (const a of links) {
        if (a.closest("footer,header,aside,nav")) continue;
        const id = /^\/n\/ryqq(?:_v2)?\/playlist\/([1-9]\d{0,19})\/?$/.exec(route(a))?.[1];
        if (!id || rows.has(id)) continue;
        const name = (a.innerText?.trim() || a.title || a.querySelector("img")?.alt || "")
            .trim().replace(/\s+/g, " ");
        if (!name || name.length > 200 || /^(播放|播放全部|查看详情)$/.test(name)) continue;
        rows.set(id, name);
        if (rows.size === 200) break;
    }
    if (rows.size) return Array.from(rows);
    const zero = links.some(a => route(a) === location.pathname && /歌单\s*[\(（]?\s*0[\)）]?$/.test(a.innerText.trim()));
    return zero || Array.from(document.querySelectorAll("main p,.mod_data_none,.data_none__txt,[class*='empty']"))
        .some(el => visible(el) && /暂无|没有|还没/.test(el.innerText)) ? [] : null;
})()
