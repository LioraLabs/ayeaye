self.addEventListener('push', event => {
  const message = event.data ? event.data.json() : {};
  event.waitUntil(self.registration.showNotification(message.title || 'Aye, Aye', {
    body: message.body || '', icon: '/icon-192.png',
    data: {pane: message.pane}
  }));
});

self.addEventListener('notificationclick', event => {
  event.notification.close();
  const pane = event.notification.data?.pane;
  const url = typeof pane === 'string' && pane ? '/#pane='+encodeURIComponent(pane) : '/';
  event.waitUntil(clients.matchAll({type: 'window', includeUncontrolled: true}).then(async windows => {
    const app = windows.find(w => new URL(w.url).pathname === '/');
    if(app){
      if(url==='/') return app.focus();
      const target = new URL(app.url);
      target.hash = url.slice(1);
      const navigated = await app.navigate(target.href);
      if(navigated) return navigated.focus();
    }
    return clients.openWindow(url);
  }));
});
