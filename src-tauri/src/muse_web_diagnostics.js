(() => {
  if (window !== window.top || location.protocol !== 'https:' ||
      !(location.hostname === 'muse.ai' || location.hostname.endsWith('.muse.ai'))) return;

  const maxEvents = 32;
  const events = [];
  let sawErrorScreen = false;
  const record = (kind, method, value, status = 0) => {
    try {
      const url = new URL(value, location.href);
      if (url.protocol !== 'https:' && url.protocol !== 'http:') return;
      events.push({
        kind, method, status, at_ms: Date.now(),
        host: url.hostname.slice(0, 253),
        path: url.pathname.slice(0, 512),
      });
      if (events.length > maxEvents) events.shift();
    } catch (_) {}
  };

  const fetch = window.fetch;
  if (typeof fetch === 'function') {
    window.fetch = function(input, init) {
      const pending = fetch.apply(this, arguments);
      try {
        const url = typeof input === 'string' || input instanceof URL ? input : input.url;
        const method = init?.method || input?.method || 'GET';
        pending.then(
          (response) => {
            if (response.status >= 400) record('fetch', method, response.url || url, response.status);
          },
          (error) => {
            if (error?.name !== 'AbortError') record('fetch', method, url);
          },
        );
      } catch (_) {}
      return pending;
    };
  }

  if (typeof XMLHttpRequest === 'function') {
    const { open, send } = XMLHttpRequest.prototype;
    const requests = new WeakMap();
    XMLHttpRequest.prototype.open = function(method, url) {
      const result = open.apply(this, arguments);
      requests.set(this, { method, url });
      return result;
    };
    XMLHttpRequest.prototype.send = function() {
      const request = requests.get(this);
      if (request) {
        const types = ['load', 'error', 'timeout', 'abort'];
        const cleanup = () => types.forEach((type) => this.removeEventListener(type, onFinished));
        const onFinished = (event) => {
          cleanup();
          if (event.type !== 'abort' && (this.status >= 400 || this.status === 0)) {
            record('xhr', request.method, this.responseURL || request.url, this.status);
          }
        };
        types.forEach((type) => this.addEventListener(type, onFinished));
        try {
          return send.apply(this, arguments);
        } catch (error) {
          cleanup();
          throw error;
        }
      }
      return send.apply(this, arguments);
    };
  }

  const recordTiming = (entry) => {
    if (entry.responseStatus >= 400 && !['fetch', 'xmlhttprequest'].includes(entry.initiatorType)) {
      record(entry.entryType === 'navigation' ? 'document' : 'resource', 'GET', entry.name, entry.responseStatus);
    }
  };
  let resourceObserver;
  try {
    resourceObserver = new PerformanceObserver((list) => list.getEntries().forEach(recordTiming));
    resourceObserver.observe({ type: 'resource', buffered: true });
    const navigation = new PerformanceObserver((list) => list.getEntries().forEach(recordTiming));
    navigation.observe({ type: 'navigation', buffered: true });
  } catch (_) {}
  window.addEventListener('error', (event) => {
    const element = event.target;
    if (!element || !['SCRIPT', 'LINK', 'IMG', 'IFRAME'].includes(element.tagName)) return;
    // Some WebKit resource timings omit responseStatus, for example on cross-origin errors.
    const url = element.currentSrc || element.src || element.href;
    const timing = performance.getEntriesByName(url, 'resource').at(-1);
    if (!(timing?.responseStatus >= 400)) record('resource', 'GET', url);
  }, true);

  window.__maamReadMuseWebDiagnostics = () => {
    resourceObserver?.takeRecords().forEach(recordTiming);
    const hasErrorScreen = [...document.querySelectorAll('h1, h2, h3, [role="heading"]')].some((heading) =>
      /^(?:应用程序错误|應用程式錯誤|应用出错|Application error(?::.*)?|Something went wrong)$/i.test(heading.textContent.trim()) &&
      heading.getClientRects().length > 0);
    if (hasErrorScreen && !sawErrorScreen) record('error_screen', '', location.href);
    sawErrorScreen = hasErrorScreen;
    return events.splice(0);
  };
})();
