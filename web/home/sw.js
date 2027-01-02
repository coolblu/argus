self.addEventListener("install", event => event.waitUntil(self.skipWaiting()))
self.addEventListener("activate", event => event.waitUntil(self.clients.claim()))

function offline() {
  const vi = self.navigator.language.startsWith("vi")
  const title = vi ? "Chưa thể mở Argus" : "Can’t reach Argus"
  const instructions = vi
    ? "Kiểm tra kết nối mạng và bật Tailscale trên thiết bị này. Máy chạy Argus ở nhà cũng cần kết nối mạng."
    : "Check your connection and turn on Tailscale on this device. Your Argus recorder at home needs to be online too."
  const page = `<!doctype html><html lang="${vi ? "vi" : "en"}"><head><meta charset="utf-8">
    <title>${title}</title><meta name="viewport" content="width=device-width, initial-scale=1">
    <meta name="color-scheme" content="light dark">
    <meta name="theme-color" content="#f8f8f9" media="(prefers-color-scheme: light)">
    <meta name="theme-color" content="#121315" media="(prefers-color-scheme: dark)">
    <style>
      body{margin:0;background:#f8f8f9;color:#191a1d;font:1rem/1.55 system-ui,sans-serif}
      @media(prefers-color-scheme:dark){body{background:#121315;color:#f5f5f6}}
      main{width:min(85%,26rem);margin:17vh auto}
      svg{width:3rem;height:3rem}
      h1{font-size:1.8rem;letter-spacing:-.03em;line-height:1.2}
      p{opacity:.8}
      a{display:inline-block;padding:.8em 1.3em;background:CanvasText;color:Canvas;text-decoration:none;border-radius:.8rem;font-weight:600}
    </style></head><body><main>
    <svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round">
      <circle cx="12" cy="12" r="2"/><path d="M8 8a6 6 0 0 0 0 8m8-8a6 6 0 0 1 0 8M5 5a10 10 0 0 0 0 14M19 5a10 10 0 0 1 0 14"/>
    </svg><h1>${title}</h1><p>${instructions}</p><a href="/">${vi ? "Thử lại" : "Try again"}</a>
    </main></body></html>`
  return new Response(page, { status: 503, headers: {
    "Content-Type": "text/html; charset=utf-8",
    "Cache-Control": "private, no-store",
    "Content-Security-Policy": "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'",
    "Referrer-Policy": "no-referrer",
  } })
}

self.addEventListener("fetch", event => {
  const request = event.request
  if (request.method !== "GET" || request.mode !== "navigate") return
  const url = new URL(request.url)
  if (url.origin !== self.location.origin || url.pathname !== "/") return
  event.respondWith(fetch(request).then(
    response => [502, 503, 504].includes(response.status) ? offline() : response,
    offline
  ))
})

self.addEventListener("push", event => {
  if (event.data?.text() !== "motion") return
  const body = self.navigator.language.startsWith("vi") ? "Phát hiện chuyển động" : "Motion detected"
  event.waitUntil(self.registration.showNotification("Argus", {
    body, icon: "/app-192.png", tag: "argus-motion", renotify: true,
  }))
})

self.addEventListener("notificationclick", event => {
  event.notification.close()
  event.waitUntil((async () => {
    const target = new URL("/#recordings", self.location.origin).href
    const open = await self.clients.matchAll({type:"window", includeUncontrolled:true})
    const found = open.find(client => client.url === target)
    return found ? found.focus() : self.clients.openWindow(target)
  })())
})
