// Lets Pebble open without a connection when it is installed from a website.
// The Android app carries its files with it and does not use this.

const CACHE = 'pebble';

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('fetch', (event) => {
  const url = new URL(event.request.url);
  // Only Pebble's own files, and never the answer of a sign-in.
  if (event.request.method !== 'GET' || url.origin !== location.origin || /[?&](code|error)=/.test(url.search)) return;
  event.respondWith((async () => {
    const cache = await caches.open(CACHE);
    try {
      const response = await fetch(event.request);
      if (response.ok) await cache.put(event.request, response.clone());
      return response;
    } catch (error) {
      const kept = await cache.match(event.request);
      if (kept) return kept;
      throw error;
    }
  })());
});
