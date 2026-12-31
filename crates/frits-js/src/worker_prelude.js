// A dedicated worker has a global scope, not a window and not a document. Only the APIs implemented
// by this engine are installed here; in particular DOM, timers, network and nested Worker APIs stay
// absent instead of inheriting capabilities from the window prelude.
(function () {
  var text = function (value) {
    try { return typeof value === 'string' ? value : String(value); }
    catch (error) { return '[unprintable value]'; }
  };
  var join = function (args) {
    var out = [];
    for (var i = 0; i < args.length; i++) out.push(text(args[i]));
    return out.join(' ');
  };
  var log = function (level) {
    return function () { __fritsConsole(level, join(arguments)); };
  };
  globalThis.console = { log: log(0), info: log(3), debug: log(0), warn: log(1), error: log(2) };

  var raw_location = __fritsUrl();
  var match = /^([a-zA-Z][a-zA-Z0-9+.-]*:)?\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#[\s\S]*)?$/.exec(raw_location) || [];
  var authority = match[2] || '', host = authority, port = '';
  var colon = host.lastIndexOf(':');
  if (colon > 0 && host.indexOf(']') < colon) { port = host.slice(colon + 1); host = host.slice(0, colon); }
  var scheme = match[1] || '', path = match[3] || '', query = match[4] || '', hash = match[5] || '';
  var location = {
    href: raw_location, protocol: scheme, host: authority, hostname: host, port: port,
    pathname: path, search: query, hash: hash,
    origin: scheme === 'file:' ? 'null' : scheme + '//' + authority,
    toString: function () { return raw_location; }
  };
  Object.defineProperty(globalThis, 'location', { value: location, enumerable: true });
  globalThis.self = globalThis;

  function Event(type, init) {
    if (!(this instanceof Event)) return new Event(type, init);
    init = init || {};
    this.type = String(type); this.bubbles = !!init.bubbles;
    this.cancelable = !!init.cancelable; this.defaultPrevented = false;
  }
  Event.prototype.preventDefault = function () { if (this.cancelable) this.defaultPrevented = true; };
  function MessageEvent(type, init) {
    if (!(this instanceof MessageEvent)) return new MessageEvent(type, init);
    Event.call(this, type, init); init = init || {};
    this.data = init.data === undefined ? null : init.data;
    this.origin = init.origin || ''; this.source = init.source || null;
  }
  MessageEvent.prototype = Object.create(Event.prototype);
  MessageEvent.prototype.constructor = MessageEvent;
  globalThis.Event = Event;
  globalThis.MessageEvent = MessageEvent;

  var listeners = {};
  globalThis.onmessage = null;
  globalThis.onmessageerror = null;
  var listen = function (type, fn, options) {
    type = text(type);
    if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
    var list = listeners[type] = listeners[type] || [];
    for (var i = 0; i < list.length; i++) if (list[i].fn === fn) return;
    list.push({ fn: fn, once: !!(options && options.once) });
  };
  var forget = function (type, fn) {
    var list = listeners[text(type)]; if (!list) return;
    for (var i = 0; i < list.length; i++) if (list[i].fn === fn) { list.splice(i, 1); return; }
  };
  globalThis.addEventListener = listen;
  globalThis.removeEventListener = forget;
  var emit = function (type, event) {
    event.target = globalThis; event.currentTarget = globalThis;
    var list = (listeners[type] || []).slice();
    for (var i = 0; i < list.length; i++) {
      var held = list[i]; if (held.once) forget(type, held.fn);
      if (typeof held.fn === 'function') held.fn.call(globalThis, event);
      else held.fn.handleEvent(event);
    }
    var handler = globalThis['on' + type];
    if (typeof handler === 'function') handler.call(globalThis, event);
  };

  globalThis.postMessage = function (data, transfer) {
    if (transfer && transfer.length) {
      var error = new Error('Transfer lists are not supported by this engine.');
      error.name = 'NotSupportedError'; throw error;
    }
    __fritsWorkerPost(0, __fritsMessageEncode(data));
  };
  globalThis.__fritsWorkerReceive = function (raw) {
    var data = __fritsMessageDecode(raw);
    var event = new MessageEvent('message', { origin: location.origin });
    event.data = data;
    emit('message', event);
  };
})();
