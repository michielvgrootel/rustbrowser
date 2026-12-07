// The window, as far as a page is concerned. Everything here is built out of the `__orb…` natives in
// realm.rs, which are the only way a script reaches anything outside itself.
(function () {
  // A value as the person who wrote `console.log(obj)` would want to read it.
  var text = function (v) {
    try { return typeof v === 'string' ? v : String(v); }
    catch (e) { return '[a ' + typeof v + ' that will not stringify]'; }
  };
  var join = function (args) {
    var out = [];
    for (var i = 0; i < args.length; i++) out.push(text(args[i]));
    return out.join(' ');
  };
  var at = eval; // indirect, so that a string timer runs as global code rather than in here

  var log_at = function (level) {
    return function () { __orbConsole(level, join(arguments)); };
  };
  globalThis.console = {
    log: log_at(0), warn: log_at(1), error: log_at(2), info: log_at(3), debug: log_at(0),
    trace: log_at(0), dir: log_at(0), table: log_at(0), group: log_at(0), groupCollapsed: log_at(0),
    groupEnd: function () {}, time: function () {}, timeEnd: function () {}, count: function () {},
    assert: function (ok) {
      if (!ok) __orbConsole(2, 'Assertion failed: ' + join([].slice.call(arguments, 1)));
    }
  };

  // Timers. The callback stays in `held` and never crosses to the engine: the engine is told an id
  // and a delay, and comes back with the id when it is due.
  var held = [];
  var seq = 1;
  globalThis.__orbFire = function (id) {
    var timer = held[id];
    if (!timer) return;
    if (!timer.every) held[id] = undefined;
    timer.fn();
  };
  var schedule = function (fn, ms, every) {
    var id = seq++;
    held[id] = { every: !!every, fn: typeof fn === 'function' ? fn : function () { at(text(fn)); } };
    var delay = Number(ms);
    __orbArm(id, isFinite(delay) && delay > 0 ? Math.floor(delay) : 0, !!every);
    return id;
  };
  globalThis.setTimeout = function (fn, ms) { return schedule(fn, ms, false); };
  globalThis.setInterval = function (fn, ms) { return schedule(fn, ms, true); };
  var dismiss = function (id) { if (held[id]) held[id] = undefined; __orbCancel(Number(id) || 0); };
  globalThis.clearTimeout = function (id) { dismiss(id); };
  globalThis.clearInterval = function (id) { dismiss(id); };
  // A frame callback is a sixteenth of a second away in a browser that paints no frames either,
  // which is what a lazy-loading page waiting on one is actually asking for.
  globalThis.requestAnimationFrame = function (fn) { return schedule(fn, 16, false); };
  globalThis.cancelAnimationFrame = function (id) { dismiss(id); };
  globalThis.queueMicrotask = function (fn) { Promise.resolve().then(function () { fn(); }); };

  var t0 = Date.now();
  globalThis.performance = { now: function () { return Date.now() - t0; }, timeOrigin: t0 };

  // The events a document can get without a DOM: the two the engine is able to answer for, because
  // it is the engine that knows when a document has finished.
  var listeners = {};
  var on = function (type, fn) {
    if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
    var list = listeners[text(type)] = listeners[text(type)] || [];
    list.push(fn);
  };
  var off = function (type, fn) {
    var list = listeners[text(type)];
    if (!list) return;
    var i = list.indexOf(fn);
    if (i >= 0) list.splice(i, 1);
  };
  var state = 'loading';
  var fire = function (type) {
    var list = (listeners[text(type)] || []).slice();
    var event = {
      type: text(type), target: globalThis, currentTarget: globalThis, timeStamp: Date.now(),
      preventDefault: function () {}, stopPropagation: function () {},
      stopImmediatePropagation: function () {}
    };
    for (var i = 0; i < list.length; i++) {
      try {
        var fn = list[i];
        if (typeof fn === 'function') fn.call(globalThis, event); else fn.handleEvent(event);
      } catch (e) { __orbConsole(2, 'Uncaught ' + text(e)); }
    }
  };

  // `location`, read out of the address the engine holds rather than stored anywhere, so it cannot
  // disagree with the document the next script belongs to.
  var split = function () {
    var m = /^([a-zA-Z][a-zA-Z0-9+\-.]*:)?\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#[\s\S]*)?$/.exec(__orbUrl()) || [];
    var auth = m[2] || '';
    var sign = auth.lastIndexOf('@');
    var host = sign < 0 ? auth : auth.slice(sign + 1);
    var port = '';
    var colon = host.lastIndexOf(':');
    if (colon > 0 && host.indexOf(']') < colon) { port = host.slice(colon + 1); host = host.slice(0, colon); }
    return { scheme: m[1] || '', host: host, port: port, path: m[3] || '', query: m[4] || '', hash: m[5] || '' };
  };
  var rebuild = function (p) {
    return p.scheme + '//' + p.host + (p.port ? ':' + p.port : '') + p.path + p.query + p.hash;
  };
  var go = function (patch) { var p = split(); patch(p); __orbNavigate(rebuild(p)); };
  var origin_of = function (p) { return p.scheme + '//' + p.host + (p.port ? ':' + p.port : ''); };
  var location = {
    get href() { return __orbUrl(); },
    set href(v) { __orbNavigate(text(v)); },
    get protocol() { return split().scheme; },
    set protocol(v) { go(function (p) { p.scheme = text(v); }); },
    get host() { var p = split(); return p.port ? p.host + ':' + p.port : p.host; },
    set host(v) { go(function (p) { p.host = text(v); p.port = ''; }); },
    get hostname() { return split().host; },
    set hostname(v) { go(function (p) { p.host = text(v); }); },
    get port() { return split().port; },
    set port(v) { go(function (p) { p.port = text(v); }); },
    get pathname() { return split().path; },
    set pathname(v) { go(function (p) { p.path = text(v); }); },
    get search() { return split().query; },
    set search(v) { go(function (p) { p.query = text(v); }); },
    get hash() { return split().hash; },
    set hash(v) { go(function (p) { p.hash = text(v); }); },
    get origin() { return origin_of(split()); },
    get ancestorOrigins() { return []; },
    assign: function (v) { __orbNavigate(text(v)); },
    replace: function (v) { __orbNavigate(text(v)); },
    reload: function () { __orbReload(); },
    toString: function () { return __orbUrl(); }
  };
  // A getter, so that `location = "…"` is a navigation rather than the replacing of an object no
  // page is allowed to replace.
  Object.defineProperty(globalThis, 'location', {
    get: function () { return location; },
    set: function (v) { __orbNavigate(text(v)); },
    enumerable: true
  });

  globalThis.document = {
    get cookie() { return __orbCookie(); },
    set cookie(v) { __orbSetCookie(text(v)); },
    get URL() { return __orbUrl(); },
    get documentURI() { return __orbUrl(); },
    get title() { return __orbTitle(); },
    set title(v) { __orbSetTitle(text(v)); },
    get readyState() { return state; },
    get characterSet() { return 'UTF-8'; },
    get compatibility() { return 'CSS1Compat'; },
    referrer: '',
    hidden: false,
    addEventListener: on,
    removeEventListener: off,
    hasFocus: function () { return true; }
  };

  globalThis.navigator = {
    get userAgent() { return __orbUserAgent(); },
    appCodeName: 'Mozilla', appName: 'Netscape', appVersion: '', platform: 'MacIntel',
    vendor: '', product: 'Gecko', cookieEnabled: true, onLine: true, doNotTrack: null,
    hardwareConcurrency: 4, maxTouchPoints: 0, language: 'en-US', languages: ['en-US'],
    sendBeacon: function () { return false; },
    javaEnabled: function () { return false; }
  };

  globalThis.addEventListener = on;
  globalThis.removeEventListener = off;
  globalThis.dispatchEvent = function (event) { if (event && event.type) fire(event.type); return true; };
  // The engine runs these at the two moments they mean: the first when the document's own scripts
  // have all run, the second when everything the document named has come back. Split in two
  // because a page's images are not a reason to hold up its `DOMContentLoaded`. The state moves
  // first: a listener that asks what the document is doing while it is being told should get the
  // answer the specification gives it.
  globalThis.__orbReady = function () {
    state = 'interactive';
    fire('DOMContentLoaded');
  };

  globalThis.__orbLoad = function () {
    state = 'complete';
    fire('load');
  };

  // Dialogues this browser has no window for. The words still reach the console, which is where a
  // page's message belongs when nobody is there to answer it.
  globalThis.alert = function (m) { __orbConsole(1, 'alert: ' + text(m)); };
  globalThis.confirm = function (m) { __orbConsole(1, 'confirm: ' + text(m)); return false; };
  globalThis.prompt = function (m) { __orbConsole(1, 'prompt: ' + text(m)); return null; };

  globalThis.window = globalThis;
  globalThis.self = globalThis;
  globalThis.top = globalThis;
  globalThis.parent = globalThis;
  globalThis.frames = globalThis;
  globalThis.frameElement = null;
  globalThis.length = 0;
})();

