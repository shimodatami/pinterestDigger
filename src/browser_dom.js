// Read links and image URLs from the rendered document only. Do not inspect
// hidden application state, authentication inputs, storage, or internal APIs.
(() => {
  const seed = location.origin + location.pathname;
  const loginModal = document.querySelector('[data-test-id="login-modal-redesign"]');
  if (/^\/(login|auth|challenge)(\/|$)/i.test(location.pathname) ||
      (loginModal && loginModal.getClientRects().length && getComputedStyle(loginModal).visibility === 'visible')) {
    return { seed, login: true, rows: [] };
  }
  const pinId = path => path.match(/^\/pin\/(?:[^/]*--)?(\d{1,32})\/?$/)?.[1];
  const current = pinId(location.pathname);
  const home = location.pathname === '/';
  if (!current && !home) return { seed, rows: [] };
  // Only the pin's close-up, never an avatar, promoted card or related thumbnail.
  // Signed-in layouts wrap the close-up and its recommendations in relatedPins.
  // Only reject grids nested *inside* the selected close-up, not its ancestors.
  const area = document.querySelector('[data-test-id="closeup-visual-container"] [data-test-id="closeup-image-main"]') ||
    document.querySelector('[data-test-id="pin-closeup-image"]') ||
    document.querySelector('[data-test-id="CloseupMainPin"]');
  const photos = area ? (area.matches('img') ? [area] : [...area.querySelectorAll('img')]) : [];
  const photo = photos.filter(img => img.getClientRects().length && img.naturalWidth &&
    !area.contains(img.closest('[data-test-id="relatedPins"], [data-test-id="related-pins"]')) &&
    getComputedStyle(img).visibility !== 'hidden')
    .sort((a,b) => b.naturalWidth*b.naturalHeight - a.naturalWidth*a.naturalHeight)[0];
  const sources = [];
  if (photo) {
    // Use only variants explicitly offered for this image, never invent CDN paths.
    const choices = (photo.srcset || '').split(',').map(s => s.trim().split(/\s+/))
      .filter(([,d]) => /^\d+(?:\.\d+)?[wx]$/.test(d))
      .sort((a,b) => parseFloat(b[1])-parseFloat(a[1]));
    for (const [src] of choices.slice(0,8)) {
      try { sources.push(new URL(src, document.baseURI).href); } catch {}
    }
    sources.push(photo.currentSrc || photo.src);
  }
  const rows = [];
  const seen = new Set();
  for (const anchor of document.querySelectorAll('a[href*="/pin/"]')) {
    const link = new URL(anchor.href, location.href);
    const id = pinId(link.pathname);
    if (!id || id === current || link.username || link.password) continue;
    // Cards can wrap their image, or link from a sibling inside a shared card.
    const card = anchor.closest('[data-test-id="pin"], [data-test-id="pinWrapper"], article');
    const img = anchor.querySelector('img') || card?.querySelector('img');
    if (home && (!img || !anchor.getClientRects().length ||
        getComputedStyle(anchor).visibility === 'hidden' || anchor.closest('nav,header,[role="navigation"]'))) continue;
    // A lazy card can expose its destination before its preview loads. Only
    // accept link-only cards in the related grid, not arbitrary navigation links.
    const grid = anchor.closest('[data-test-id="relatedPins"], [data-test-id="related-pins"], [data-test-id="pin"], [data-test-id="pinWrapper"]');
    if ((!img && !grid) || seen.has(id)) continue;
    if (!img && (!anchor.getClientRects().length || getComputedStyle(anchor).visibility === 'hidden')) continue;
    seen.add(id);
    rows.push({ pin: link.origin + link.pathname, image: '', name: (img?.alt || anchor.getAttribute('aria-label') || '').slice(0, 160) });
    if (rows.length >= 16) break;
  }
  return { seed, rows, sources: [...new Set(sources)] };
})()
