// The window, as far as a page is concerned. Everything here is built out of the `__frits…` natives in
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
    return function () { __fritsConsole(level, join(arguments)); };
  };
  globalThis.console = {
    log: log_at(0), warn: log_at(1), error: log_at(2), info: log_at(3), debug: log_at(0),
    trace: log_at(0), dir: log_at(0), table: log_at(0), group: log_at(0), groupCollapsed: log_at(0),
    groupEnd: function () {}, time: function () {}, timeEnd: function () {}, count: function () {},
    assert: function (ok) {
      if (!ok) __fritsConsole(2, 'Assertion failed: ' + join([].slice.call(arguments, 1)));
    }
  };

  // Timers. The callback stays in `held` and never crosses to the engine: the engine is told an id
  // and a delay, and comes back with the id when it is due.
  var held = [];
  var seq = 1;
  globalThis.__fritsFire = function (id) {
    var timer = held[id];
    if (!timer) return;
    if (!timer.every) held[id] = undefined;
    timer.fn();
  };
  var schedule = function (fn, ms, every) {
    var id = seq++;
    held[id] = { every: !!every, fn: typeof fn === 'function' ? fn : function () { at(text(fn)); } };
    var delay = Number(ms);
    __fritsArm(id, isFinite(delay) && delay > 0 ? Math.floor(delay) : 0, !!every);
    return id;
  };
  globalThis.setTimeout = function (fn, ms) { return schedule(fn, ms, false); };
  globalThis.setInterval = function (fn, ms) { return schedule(fn, ms, true); };
  var dismiss = function (id) { if (held[id]) held[id] = undefined; __fritsCancel(Number(id) || 0); };
  globalThis.clearTimeout = function (id) { dismiss(id); };
  globalThis.clearInterval = function (id) { dismiss(id); };
  // A frame callback is a sixteenth of a second away in a browser that paints no frames either,
  // which is what a lazy-loading page waiting on one is actually asking for.
  globalThis.requestAnimationFrame = function (fn) { return schedule(fn, 16, false); };
  globalThis.cancelAnimationFrame = function (id) { dismiss(id); };
  globalThis.queueMicrotask = function (fn) { Promise.resolve().then(function () { fn(); }); };

  var t0 = Date.now();
  globalThis.performance = { now: function () { return Date.now() - t0; }, timeOrigin: t0 };

  // The window's dimensions and media queries belong to the page the engine is running, not to a
  // constant in this realm. Read them through the native on every access: a resize between two
  // scripts must be visible to both `innerWidth` and an existing MediaQueryList.
  var media_state = function () { return __fritsMedia(); };
  Object.defineProperties(globalThis, {
    innerWidth: { get: function () { return media_state().width; }, enumerable: true },
    innerHeight: { get: function () { return media_state().height; }, enumerable: true },
    devicePixelRatio: { get: function () { return media_state().dppx; }, enumerable: true }
  });
  globalThis.matchMedia = function (query) {
    var mediaQuery = text(query);
    return {
      media: mediaQuery,
      get matches() { return __fritsMatchMedia(mediaQuery); }
    };
  };

  // Boa has Error, but not the DOMException constructor that browser bundles use for feature
  // detection. Keep the constructor and its prototype real: core-js reads both before it decides
  // whether it needs to install its own polyfill.
  if (typeof globalThis.DOMException === 'undefined') {
    var DOMException = function (message, name) {
      if (!(this instanceof DOMException)) return new DOMException(message, name);
      this.name = name === undefined ? 'Error' : String(name);
      this.message = message === undefined ? '' : String(message);
      this.code = 0;
    };
    DOMException.prototype = Object.create(Error.prototype);
    DOMException.prototype.constructor = DOMException;
    globalThis.DOMException = DOMException;
  }

  // Web Storage. The two global objects are stable for the life of the realm, while every method
  // reads the current origin's snapshot from the engine. Writes update that snapshot immediately
  // and send an effect to the profile (localStorage) or this tab (sessionStorage).
  var storage_token = {};
  var Storage = function (area, token) {
    if (token !== storage_token) throw new TypeError('Illegal constructor');
    Object.defineProperty(this, '__area', { value: area });
  };
  var storage_area = function (self) {
    if (!(self instanceof Storage)) throw new TypeError('Illegal invocation');
    return self.__area;
  };
  Storage.prototype.getItem = function (key) {
    return __fritsStorageRead(storage_area(this), 2, text(key));
  };
  Storage.prototype.setItem = function (key, value) {
    __fritsStorageWrite(storage_area(this), 0, text(key), text(value));
  };
  Storage.prototype.removeItem = function (key) {
    __fritsStorageWrite(storage_area(this), 1, text(key), '');
  };
  Storage.prototype.clear = function () {
    __fritsStorageWrite(storage_area(this), 2, '', '');
  };
  Storage.prototype.key = function (index) {
    return __fritsStorageRead(storage_area(this), 1, Number(index) >>> 0);
  };
  Object.defineProperty(Storage.prototype, 'length', {
    get: function () { return __fritsStorageRead(storage_area(this), 0, 0); }
  });
  Storage.prototype.toString = function () { return '[object Storage]'; };
  globalThis.Storage = Storage;

  var local_storage = new Storage(0, storage_token);
  var session_storage = new Storage(1, storage_token);
  var storage_getter = function (area, storage) {
    return function () {
      if (!__fritsStorageAvailable()) {
        var name = area === 0 ? 'localStorage' : 'sessionStorage';
        throw new DOMException("Failed to read the '" + name + "' property from 'Window': storage is disabled for this origin.", 'SecurityError');
      }
      return storage;
    };
  };
  Object.defineProperties(globalThis, {
    localStorage: { get: storage_getter(0, local_storage), enumerable: true },
    sessionStorage: { get: storage_getter(1, session_storage), enumerable: true }
  });

  // Event constructors used by first-party bundles as well as by pages dispatching their own
  // messages. The dispatcher below decorates the object with its target and propagation state, so
  // `dispatchEvent(event)` delivers that same object rather than a copy with only its type intact.
  var Event = function (type, init) {
    if (!(this instanceof Event)) return new Event(type, init);
    init = init || {};
    this.type = String(type);
    this.bubbles = !!init.bubbles;
    this.cancelable = !!init.cancelable;
    this.composed = !!init.composed;
    this.isTrusted = false;
    this.defaultPrevented = false;
    this._propagationStopped = false;
    this._immediatePropagationStopped = false;
  };
  Event.prototype.preventDefault = function () {
    if (this.cancelable) this.defaultPrevented = true;
  };
  Event.prototype.stopPropagation = function () { this._propagationStopped = true; };
  Event.prototype.stopImmediatePropagation = function () {
    this._propagationStopped = true;
    this._immediatePropagationStopped = true;
  };
  var CustomEvent = function (type, init) {
    if (!(this instanceof CustomEvent)) return new CustomEvent(type, init);
    Event.call(this, type, init);
    this.detail = init && init.detail !== undefined ? init.detail : null;
  };
  CustomEvent.prototype = Object.create(Event.prototype);
  CustomEvent.prototype.constructor = CustomEvent;
  globalThis.Event = Event;
  globalThis.CustomEvent = CustomEvent;

  // --- What the page hears when something happens ----------------------------------------------
  //
  // The engine is the only thing that knows a pointer was released or a key pressed, so it supplies
  // those events and their target. A page can dispatch its own Event through the same path; everything
  // after that is settled in here, where a listener is still a function that can be called.
  //
  // Listeners live by the node they were hung on. The document's own — which are also the window's, the
  // two having never been told apart in this prelude — go in `listeners`, and the document is the last
  // stop an event makes. An event goes down the tree first, outermost element first, because that is
  // where a capture listener belongs, and back up afterwards, which is where all the others are.
  //
  // The pointer gets all three of the tellings a button can have: the press, the release, and the click
  // when the two happen on one and the same element. A press is not a half-click waiting to become one —
  // it is where a page that watches the pointer rather than the reader does its work, and it is the
  // moment the keyboard ordinarily changes hands, which is why the engine asks about it before it focuses
  // anything. A release is told wherever it happens, since that is where the pointer was when the reader
  // let go; whether the press was in the same place is what decides the click, and nothing else.
  //
  // The keyboard gets the same pair of tellings, for the same reason: the shell is told a key pressed and
  // a key let go, and the engine passes both on. Each carries the modifiers as they stand *after* the key
  // it is about — `shiftKey` on the release of the shift key itself is false, the way `buttons` on a
  // release is the button already dropped — and a key the shell cannot name, a bare modifier whose
  // characters AppKit keeps to itself, is never pressed in the first place and so is never let go either.
  //
  // What is *not* dispatched is as deliberate as what is. There is no `mousemove`, and that one costs
  // more than the silence — a motion is a hundred reports a second, and each of them here is a wait on
  // the realm's thread, which the engine cannot make cheaper without learning who is listening, which is
  // precisely what it is not allowed to know. An `onclick` attribute is not read either — a page whose
  // handlers are all written into its tags has not been listened for yet. None of these are a silence a
  // page has to guess at: the engine says in its own list of what it can do that it cannot.
  //
  // The keyboard also gets told when it changes hands, under the two names the DOM uses for it: the
  // element that held it hears `blur` and the one that has it now hears `focus`, the first told before the
  // second and each naming the other as its `relatedTarget`. These are the only tellings that arrive
  // *after* the engine has done the thing rather than before it, and that is the whole of their shape: the
  // press, the `Tab` or the `Escape` that moved the ring was already put to the page, and a second asking
  // about the move itself would be a question the engine could no longer act on the answer to. So they come
  // not cancelable, and they do not travel — `focusin` and `focusout`, the pair that does travel, are not
  // dispatched, and a document that wants to watch the keyboard listens to these in the capture phase.

  var listeners = {};           // the window's and the document's, together as they have always been
  var on_element = new Map();   // node id -> the same shape, for the elements the engine points at
  // `onload` and `onerror` are properties, rather than attributes. Keep the original handler and
  // the stable listener registered with the dispatcher so replacing one does not duplicate it.
  var property_handlers = new Map();
  var NO_NODE = 4294967295;     // `frits_js::NO_NODE`: no element at all, so the document is the target

  var num = function (v) { return typeof v === 'number' ? v : 0; };
  var say = function (v) { return v === undefined || v === null ? '' : text(v); };
  // The element on the other side of a keyboard move, or nothing when there was no other side. `NO_NODE`
  // is the number the engine sends when nobody is on that side, and a page reads `relatedTarget` as an
  // element or as `null` — never as the window, which is what `upon_target` answers a missing target with.
  var beside = function (node) {
    return typeof node === 'number' && node !== NO_NODE ? wrap(node) : null;
  };
  var heard_by = function (node) {
    return node === NO_NODE ? listeners : on_element.get(node);
  };
  var wants = function (options, name) {
    // `true` as the third argument is the old shape of it, and `capture` the only field of the new
    // shape this engine has a use for. `passive` is accepted and means nothing, there being no scroll
    // here to keep smooth.
    return options === true ? name === 'capture' : !!(options && options[name]);
  };
  var hear = function (node, type, fn, options) {
    if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
    var where;
    if (node === NO_NODE) where = listeners;
    else {
      where = on_element.get(node);
      if (!where) { where = {}; on_element.set(node, where); }
    }
    var list = where[text(type)] = where[text(type)] || [];
    list.push({ fn: fn, capture: wants(options, 'capture'), once: wants(options, 'once') });
  };
  var forget = function (node, type, fn) {
    var where = heard_by(node), list = where && where[text(type)];
    if (!list) return;
    for (var i = 0; i < list.length; i++) {
      if (list[i].fn === fn) { list.splice(i, 1); return; }
    }
  };
  var on = function (type, fn, options) { hear(NO_NODE, type, fn, options); };
  var off = function (type, fn) { forget(NO_NODE, type, fn); };
  var handler_get = function (node, type) {
    var all = property_handlers.get(node), held = all && all[type];
    return held ? held.fn : null;
  };
  var handler_set = function (node, type, value) {
    var all = property_handlers.get(node) || {}, old = all[type];
    if (old) {
      forget(node, type, old.listener);
      delete all[type];
    }
    if (typeof value === 'function' || (value && typeof value.handleEvent === 'function')) {
      var listener = function (event) {
        if (typeof value === 'function') value.call(this, event);
        else value.handleEvent(event);
      };
      all[type] = { fn: value, listener: listener };
      hear(node, type, listener);
    }
    if (Object.keys(all).length) property_handlers.set(node, all);
    else property_handlers.delete(node);
  };
  // Whose listeners are running — which is what `currentTarget` answers with — and which way past them
  // the event is travelling, which is what `eventPhase` answers with.
  var upon = NO_NODE, down = false;
  var upon_target = function (node) { return node === NO_NODE ? globalThis : wrap(node); };

  // The engine's way in. `row` is what happened as the engine could say it — a type, the node it
  // happened to, and the fields of that kind of happening — and what comes back is the one thing the
  // engine has to learn from a page: whether it refuses to let the engine do what the event was heading
  // for.
  globalThis.__fritsDispatch = function (row) {
    stale();
    read();
    var type = text(row.type);
    var hit = typeof row.node === 'number' ? row.node : NO_NODE;
    var cancel = row.cancelable === undefined ? true : !!row.cancelable;
    // Whether this event travels past the element it landed on. The engine says so per event rather than
    // this being read off the name, because it is a fact about the kind of happening: `blur` and `focus`
    // belong to the element the keyboard left and the one it came to, and to nobody written around them.
    var travels = row.source ? !!row.source.bubbles : (row.bubbles === undefined ? true : !!row.bubbles);
    // The element the event landed on and every element written around it, outermost first. The
    // document is not an element and has no row of its own, so the walk stops below it and the
    // document is told separately, last of all.
    var path = [];
    for (var at = hit; ; ) {
      var here = rows.get(at);
      if (!here) break;
      path.push(at);
      at = here.parent;
    }
    path.reverse();

    var going = {
      carry: row.source ? !row.source._propagationStopped : true,
      here: row.source ? !row.source._immediatePropagationStopped : true,
      refused: row.source ? !!row.source.defaultPrevented : false
    };
    // What every event says about itself, and then only what this kind of event can know. A click has
    // no `key` and a key press has no `clientX`: leaving the field out leaves the page reading
    // `undefined` for it, which is what a browser's event answers with too, while a zero would be a
    // pointer at the top-left corner of the window that nobody put there.
    var event = row.source || {
      type: type, target: upon_target(hit), relatedTarget: beside(row.relatedTarget),
      bubbles: travels, cancelable: cancel, composed: false, isTrusted: true,
      detail: num(row.detail), view: globalThis,
      get currentTarget() { return upon_target(upon); },
      get eventPhase() { return upon === hit ? 2 : (down ? 1 : 3); },
      get defaultPrevented() { return going.refused; },
      // Taken once, here, rather than looked up again each time it is read: the moment a thing happened
      // does not move because a page asked twice. And measured from the realm's own start, which is what
      // `performance` is measured from too — a page working out how old an event is subtracts one from
      // the other and gets an age, rather than a date minus an age.
      timeStamp: performance.now(),
      preventDefault: function () { if (cancel) going.refused = true; },
      stopPropagation: function () { going.carry = false; },
      stopImmediatePropagation: function () { going.carry = false; going.here = false; }
    };
    if (row.source) {
      // A page-created event keeps its identity and its own detail. Only the dispatch-time fields
      // are replaced; in particular, `detail` on a CustomEvent is not coerced to a number.
      event.type = type;
      event.target = upon_target(hit);
      event.relatedTarget = beside(row.relatedTarget);
      event.bubbles = travels;
      event.cancelable = cancel;
      event.isTrusted = false;
      event.timeStamp = performance.now();
      Object.defineProperties(event, {
        currentTarget: { configurable: true, get: function () { return upon_target(upon); } },
        eventPhase: { configurable: true, get: function () { return upon === hit ? 2 : (down ? 1 : 3); } },
        defaultPrevented: { configurable: true, get: function () { return going.refused; } },
        preventDefault: { configurable: true, writable: true, value: function () { if (cancel) going.refused = true; } },
        stopPropagation: { configurable: true, writable: true, value: function () { going.carry = false; } },
        stopImmediatePropagation: { configurable: true, writable: true, value: function () { going.carry = false; going.here = false; } }
      });
    }
    // The branch is the kind of happening and not whether one field happens to be missing: an `input`
    // event, a `DOMContentLoaded` and a message the page sent itself have neither a pointer nor a key to
    // report, and reading `undefined` through `num` would have handed every one of them a pointer in the
    // window's top-left corner and a button in the reader's hand.
    if (!row.source && (type === 'keydown' || type === 'keyup')) {
      event.key = text(row.key); event.code = say(row.code);
      event.ctrlKey = !!row.ctrlKey; event.shiftKey = !!row.shiftKey;
      event.altKey = !!row.altKey; event.metaKey = !!row.metaKey;
      event.repeat = false; event.isComposing = false;
      // `keyCode` and `charCode` are deliberately absent rather than answered with `0`: this engine is
      // told a key's *name* and never a code, and `0` is itself the code for a key — a page reading it
      // would act on a key that was not pressed. `undefined` at least sends the page looking.
    } else if (!row.source && (type === 'click' || type === 'mousedown' || type === 'mouseup')) {
      event.clientX = num(row.clientX); event.clientY = num(row.clientY);
      event.button = num(row.button);
      // `button` is which button this event is about; `buttons` is which ones are still held once it has
      // happened. A press leaves its own button in the hand, a release has already let go of it, and a
      // click — a press and a release with nothing between them — reports nothing held at all. The
      // numbering a page compares against is not the numbering a shell arrives with: `0`, `1`, `2` are
      // left, middle and right, and the bits they stand for are `1`, `4` and `2`.
      event.buttons = type === 'mousedown' ? [1, 4, 2][num(row.button)] || 0 : 0;
    }

    var tell = function (node, capture) {
      var where = heard_by(node), list = where && where[type];
      if (!list || !list.length) return;
      upon = node; down = capture; going.here = true;
      // A copy goes round, as the specification's does: a listener that hangs another one on the same
      // node while this event is still travelling is not this event's business.
      //
      // And the two ways to stop an event stay the two different things they are. `stopPropagation()`
      // keeps it off the elements *above* this one — the walk that calls this checks `carry` between one
      // node and the next — while the listeners written behind it on this same node still have their
      // turn. Only `stopImmediatePropagation()` clears `here` as well, which is the whole of what that
      // second one is for; hushing the neighbours here would cost a page its own delegation.
      var round = list.slice();
      for (var i = 0; i < round.length; i++) {
        if (!going.here) return;
        var held = round[i];
        if (held.capture !== capture) continue;
        if (held.once) forget(node, type, held.fn);
        try {
          if (typeof held.fn === 'function') held.fn.call(upon_target(node), event);
          else held.fn.handleEvent(event);
        } catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
      }
    };

    // Down first, outermost in — which is what a capture listener is for: hearing it before the element
    // the pointer landed on does. The document's own come first of all, it being the outermost thing
    // there is here.
    tell(NO_NODE, true);
    for (var i = 0; i < path.length && going.carry; i++) tell(path[i], true);
    // Up again, and the document last of all: the stop a delegated page lives on, and the reason
    // `document.addEventListener('click', …)` hears a click on an element it was never asked to name.
    if (travels) {
      for (var i = path.length - 1; i >= 0 && going.carry; i--) tell(path[i], false);
      if (going.carry) tell(NO_NODE, false);
    } else {
      // An event that does not travel is no less the element's own event, so the element still has its
      // listeners called and the elements around it do not — their only turn at one of these was on the
      // way down, which is exactly why a document watching the keyboard has to listen in the capture
      // phase. `stopPropagation()` asks for nothing here, there being nobody above left to keep silent.
      tell(hit, false);
    }
    return going.refused;
  };

  var state = 'loading';
  // The way a whole-document event is told, now that there is a way to tell one at all. The document's
  // two own moments come through here as nothing a page can refuse — the engine's next step does not
  // depend on a page objecting to being told its document has arrived — and so does a page's own event,
  // unless the page wrote `cancelable` into it.
  var fire = function (type, cancelable, source, node) {
    return globalThis.__fritsDispatch({
      type: text(type), node: node === undefined ? NO_NODE : node,
      cancelable: !!cancelable, source: source
    });
  };
  var dispatch = function (event, node) {
    if (!event || !event.type) return true;
    return !fire(event.type, event.cancelable, event, node);
  };

  // `location`, read out of the address the engine holds rather than stored anywhere, so it cannot
  // disagree with the document the next script belongs to.
  var split = function () {
    var m = /^([a-zA-Z][a-zA-Z0-9+\-.]*:)?\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#[\s\S]*)?$/.exec(__fritsUrl()) || [];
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
  var go = function (patch) { var p = split(); patch(p); __fritsNavigate(rebuild(p)); };
  var origin_of = function (p) { return p.scheme + '//' + p.host + (p.port ? ':' + p.port : ''); };
  var location = {
    get href() { return __fritsUrl(); },
    set href(v) { __fritsNavigate(text(v)); },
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
    assign: function (v) { __fritsNavigate(text(v)); },
    replace: function (v) { __fritsNavigate(text(v)); },
    reload: function () { __fritsReload(); },
    toString: function () { return __fritsUrl(); }
  };
  // A getter, so that `location = "…"` is a navigation rather than the replacing of an object no
  // page is allowed to replace.
  Object.defineProperty(globalThis, 'location', {
    get: function () { return location; },
    set: function (v) { __fritsNavigate(text(v)); },
    enumerable: true
  });

  // --- An address a page can hold in its hand ---------------------------------------------------
  //
  // `location` is the address the document was reached by and the only one a script can leave by. A
  // `URL` is an address a page picks up, takes apart or repairs without going anywhere: no request, no
  // navigation, nothing reaching the engine at all. The two are cut out of the same pieces below,
  // because an address that meant one thing to `location.href` and another to `new URL(href)` would be
  // two addresses wearing one string.
  //
  // What parses is what a browser parses: an absolute address of any scheme — a `mailto:` or a `data:`
  // with no host to speak of included — and, with a base named, the relative forms a page really
  // writes: `//host/p`, `/p`, `?q`, `#h`, `p`, and `./p` with the dots walked out of the path. A
  // relative address with no base named is a failure rather than a guess, as it is in a browser: the
  // document's own address would be the obvious stand-in, and would leave a page that forgot to name
  // one reading a working answer built out of the wrong place.
  //
  // The shape of an address and the rule for joining one to a base are therefore told twice in this
  // browser: once here, and once in `frits-net`, whose parser decides what a request is actually sent to.
  // That is deliberate rather than an oversight — the realm may not reach into the network stage, and a
  // page's `URL` only ever answers with a string, which the engine then resolves for itself. It is why
  // the addresses in `tests/script.rs` are the ones `frits-net`'s own tests turn on, so that the two
  // tellings drifting apart shows up on one of them rather than on a site.
  var SPACE_EDGES = /^[\x00-\x20]+|[\x00-\x20]+$/g;  // an address's edges are nothing
  var LINE_BREAKS = /[\t\n\r]/g;                     // and its line breaks were never part of it
  var SCHEME_FIRST = /^([A-Za-z][A-Za-z0-9+\-.]*:)([\s\S]*)$/;
  var FIGURES = /^\d+$/;
  var DEFAULTS = { http: '80', https: '443', ws: '80', wss: '443', ftp: '21' };
  var SPECIAL = ['http', 'https', 'ws', 'wss', 'ftp', 'file'];
  // The characters no part of an address may hold plain. `#` and `?` are not among them, because where
  // they stand is what decides which piece they belong to, and a `%` is left as it was written so that
  // an address that arrived already encoded is not encoded a second time on top of itself.
  var UNTIDY = /[\x00-\x20"<>\x7f`{}^|]/g;

  var tidy = function (input) {
    return text(input).replace(LINE_BREAKS, '').replace(SPACE_EDGES, '');
  };
  var percent = function (ch) {
    var code = ch.charCodeAt(0).toString(16);
    return ('%' + (code.length < 2 ? '0' : '') + code).toUpperCase();
  };
  var made_safe = function (part) {
    return String(part === undefined || part === null ? '' : part).replace(UNTIDY, percent);
  };
  // The two characters that are structure where a page is writing them as content: an address with a
  // query has no room for a second `?` inside its path, and none for a `#` ahead of its fragment.
  var in_path = function (part) { return made_safe(part).replace(/\?/g, '%3F').replace(/#/g, '%23'); };
  var in_query = function (part) { return made_safe(part).replace(/#/g, '%23'); };

  // RFC 3986 §5.2.4: the `.` and `..` a path is written with are walked out of it, which is the whole
  // of what makes `a/../b` and `b` one place on a server rather than two.
  var unravel = function (path) {
    var bits = path.split('/'), out = [], last = bits.length - 1;
    // The empty first bit of a rooted path is not a directory to leave, and a `..` that would walk out
    // of the root simply stays where it was.
    var floor = path.charAt(0) === '/' ? 1 : 0;
    for (var i = 0; i <= last; i++) {
      var bit = bits[i];
      if (bit === '.') {
        if (i === last) out.push('');
        continue;
      }
      if (bit === '..') {
        if (out.length > floor) out.pop();
        if (i === last) out.push('');
        continue;
      }
      out.push(bit);
    }
    return out.join('/');
  };

  // An address cut into the pieces every one of its properties is read from. `null` is the answer for
  // an address that is not one at all: there is no half-parsed remainder to hand back, because a page
  // reading `host` out of `https://` would be reading a fact nobody ever wrote.
  var break_apart = function (input) {
    var m = SCHEME_FIRST.exec(input);
    if (!m) return null;
    var scheme = m[1].slice(0, -1).toLowerCase();
    var rest = m[2], authority = '', path = '', query = '', fragment = '', rooted = false;
    if (rest.slice(0, 2) === '//') {
      rooted = true;
      var body = rest.slice(2), end = body.length;
      for (var i = 0; i < body.length; i++) {
        var ch = body.charAt(i);
        if (ch === '/' || ch === '?' || ch === '#') { end = i; break; }
      }
      authority = body.slice(0, end);
      rest = body.slice(end);
    }
    var hash_at = rest.indexOf('#');
    if (hash_at >= 0) { fragment = rest.slice(hash_at); rest = rest.slice(0, hash_at); }
    var query_at = rest.indexOf('?');
    if (query_at >= 0) { query = rest.slice(query_at); rest = rest.slice(0, query_at); }
    path = rest;

    var user = '', pass = '', host = '', port = '';
    if (rooted) {
      var at = authority.lastIndexOf('@');
      if (at >= 0) {
        var creds = authority.slice(0, at);
        authority = authority.slice(at + 1);
        var colon = creds.indexOf(':');
        if (colon < 0) user = creds;
        else { user = creds.slice(0, colon); pass = creds.slice(colon + 1); }
      }
      // A bracketed address keeps the colons inside its brackets to itself; only a colon written after
      // the closing bracket introduces a port.
      var after = authority.indexOf(']') + 1;
      var split = authority.indexOf(':', after);
      if (split < 0) host = authority;
      else { host = authority.slice(0, split); port = authority.slice(split + 1); }
      host = host.toLowerCase();
      if (port !== '') {
        if (!FIGURES.test(port)) return null;
        if (Number(port) > 65535) return null;
        // A port the scheme would use anyway is not written down, so that two ways of naming one server
        // are one address: `https://example.com:443/a` is `https://example.com/a`.
        if (DEFAULTS[scheme] === port) port = '';
      }
      path = unravel(path);
      if (path === '' && SPECIAL.indexOf(scheme) >= 0) path = '/';
    }
    return {
      scheme: scheme, user: user, pass: pass, host: host, port: port,
      path: made_safe(path), query: made_safe(query), fragment: made_safe(fragment), rooted: rooted
    };
  };
  // The pieces back into an address — the port only when it is not the scheme's own, the credentials
  // only when there are any, and the path exactly as it stands.
  var stitch = function (p) {
    var out = p.scheme + ':';
    if (p.rooted) {
      out += '//';
      if (p.user !== '' || p.pass !== '') {
        out += made_safe(p.user) + (p.pass !== '' ? ':' + made_safe(p.pass) : '') + '@';
      }
      out += p.host + (p.port !== '' ? ':' + p.port : '');
    }
    return out + p.path + p.query + p.fragment;
  };
  // Only an address with a host of its own has an origin. Everything else — a `mailto:`, a `data:`, a
  // `file:` — answers the string `'null'`, which is what a browser answers and what a page comparing
  // two of them then reads as *not the same place*, rather than as the same nowhere.
  var where_from = function (p) {
    if (!p.rooted || SPECIAL.indexOf(p.scheme) < 0 || p.scheme === 'file') return 'null';
    return p.scheme + '://' + p.host + (p.port !== '' ? ':' + p.port : '');
  };
  var its_directory = function (path) {
    var at = path.lastIndexOf('/');
    return at < 0 ? '' : path.slice(0, at + 1);
  };

  // A relative address read against a base. How much of the base survives is decided by the first
  // character or two of what was written: a `//` takes the scheme and nothing else, a `/` takes the
  // host and drops the path, a `?` or a `#` takes everything up to the piece the page rewrote, and
  // anything else replaces the last piece of the base's path with what was written. Every shape ends up
  // back through `break_apart`, so that there is one parser rather than one per shape.
  var onto = function (relative, base) {
    if (!base) return null;
    // An address with no authority — `about:blank`, a `mailto:` — has no directory for a relative one
    // to sit in, and a page that tries is told so rather than sent somewhere invented.
    if (!base.rooted && base.scheme !== 'file') return null;
    var head = base.scheme + '://' + base.host + (base.port !== '' ? ':' + base.port : '');
    if (!base.rooted) head = base.scheme + ':';
    if (relative === '') return break_apart(head + base.path + base.query);
    var lead = relative.charAt(0);
    if (lead === '/' && relative.charAt(1) === '/') return break_apart(base.scheme + ':' + relative);
    if (lead === '/') return break_apart(head + relative);
    if (lead === '?') return break_apart(head + base.path + relative);
    if (lead === '#') return break_apart(head + base.path + base.query + relative);
    return break_apart(head + its_directory(base.path) + relative);
  };

  var an_address = function (input, base) {
    var written = tidy(input);
    var parsed = break_apart(written);
    if (parsed) return parsed;
    // A base is read as an address itself, which is what lets a page hand over another `URL` rather
    // than the string of one — and makes a base that is not an address fail here, rather than
    // half-way along a join onto pieces that were never parsed.
    return onto(written, base === undefined || base === null ? null : an_address(base, null));
  };

  function URL(input, base) {
    if (!(this instanceof URL)) throw new TypeError('URL must be constructed with new');
    var pieces = an_address(input, base);
    if (!pieces) throw new TypeError('invalid URL: ' + text(input));
    this.__url = pieces;
  }
  // Where a page may not write its way into: a path, a query or a fragment belongs to an address that
  // has somewhere for one, and an address whose whole rest is one opaque path — `mailto:`, `data:` —
  // has nowhere to put a piece of it.
  var has_a_path = function (p) { return p.rooted || p.scheme === 'file'; };

  // Every piece reads out of the one table of pieces the constructor parsed, and every piece writes
  // back into it, so that `url.href` is always the address the pieces make rather than a string that
  // was remembered and has since fallen behind them. A write that is not an address — a port of `x`, a
  // host of `a b` — leaves the address as it stood, which is what a browser does and what keeps a page
  // from navigating to a half-written one.
  Object.defineProperties(URL.prototype, {
    href: {
      get: function () { return stitch(this.__url); },
      set: function (v) {
        var pieces = break_apart(tidy(v));
        if (pieces) this.__url = pieces;
      }
    },
    origin: { get: function () { return where_from(this.__url); } },
    protocol: {
      get: function () { return this.__url.scheme + ':'; },
      set: function (v) {
        var p = this.__url, written = tidy(v).toLowerCase().replace(/:+$/, '');
        // One scheme may be swapped for another only where the two are interchangeable — the address
        // keeps its host and path — which is the short list the specification keeps, and the reason a
        // page cannot turn an `https:` address into a `javascript:` one by writing its `protocol`.
        if (SPECIAL.indexOf(p.scheme) < 0 || SPECIAL.indexOf(written) < 0 || written === '') return;
        p.scheme = written;
        if (DEFAULTS[written] === p.port) p.port = '';
      }
    },
    username: {
      get: function () { return this.__url.user; },
      set: function (v) { if (this.__url.rooted) this.__url.user = made_safe(v); }
    },
    password: {
      get: function () { return this.__url.pass; },
      set: function (v) { if (this.__url.rooted) this.__url.pass = made_safe(v); }
    },
    host: {
      get: function () {
        var p = this.__url;
        return p.port !== '' ? p.host + ':' + p.port : p.host;
      },
      set: function (v) {
        var p = this.__url, written = tidy(v);
        // `host` is the host and its port together, and nothing else: a path, a credential or a space
        // in what was written is not a host, and the address stands as it was. An international name is
        // kept as it was written rather than punycoded — there is no IDNA here to do it with.
        if (!p.rooted || written === '' || /[\s@/?#]/.test(written)) return;
        var other = break_apart(p.scheme + '://' + written);
        if (!other) return;
        p.host = other.host;
        p.port = other.port;
      }
    },
    hostname: {
      get: function () { return this.__url.host; },
      set: function (v) {
        var p = this.__url, written = tidy(v).toLowerCase();
        if (!p.rooted || written === '' || /[\s@/?#:]/.test(written)) return;
        p.host = written;
      }
    },
    port: {
      get: function () { return this.__url.port; },
      set: function (v) {
        var p = this.__url, written = tidy(v);
        if (!p.rooted) return;
        if (written === '') { p.port = ''; return; }
        if (!FIGURES.test(written) || Number(written) > 65535) return;
        p.port = DEFAULTS[p.scheme] === written ? '' : written;
      }
    },
    pathname: {
      get: function () { return this.__url.path; },
      set: function (v) {
        var p = this.__url;
        if (!has_a_path(p)) return;
        var written = tidy(v);
        if (written === '') { p.path = SPECIAL.indexOf(p.scheme) >= 0 ? '/' : ''; return; }
        // A path is written `/x` or `/x/y`; a page that leaves the slash off meant the same thing.
        if (written.charAt(0) !== '/') written = '/' + written;
        p.path = in_path(unravel(written));
      }
    },
    search: {
      get: function () { return this.__url.query; },
      set: function (v) {
        var written = tidy(v);
        if (written === '') { this.__url.query = ''; return; }
        if (written.charAt(0) === '?') written = written.slice(1);
        this.__url.query = '?' + in_query(written);
      }
    },
    hash: {
      get: function () { return this.__url.fragment; },
      set: function (v) {
        var written = tidy(v);
        if (written === '') { this.__url.fragment = ''; return; }
        if (written.charAt(0) === '#') written = written.slice(1);
        this.__url.fragment = '#' + made_safe(written);
      }
    },
    // The query's pairs, and the same object every time it is asked for: a page holding
    // `var q = url.searchParams` and setting a pair on it has rewritten the address, which is the
    // liveness the specification asks for and the reason a `URL` and its parameters cannot be two
    // things kept in step.
    searchParams: { get: function () {
      var self = this;
      if (!this.__params) this.__params = a_view_of(
        function () { var q = self.__url.query; return q.charAt(0) === '?' ? q.slice(1) : q; },
        function (written) { self.__url.query = written === '' ? '' : '?' + written; }
      );
      return this.__params;
    } }
  });
  URL.prototype.toString = function () { return stitch(this.__url); };
  URL.prototype.toJSON = function () { return stitch(this.__url); };
  URL.canParse = function (input, base) {
    // The same question the constructor asks, answered with a `true` rather than with a throw — which
    // is what a page that is sniffing for a usable address was writing a `try` for.
    return an_address(input, base) !== null;
  };

  // --- A query's pairs -------------------------------------------------------------------------
  //
  // `URLSearchParams` is what a query string is when a page would rather hold its pairs than keep
  // cutting the string open itself: a list of names and values that reads a query in and writes one
  // out. It is also what a `URL`'s `searchParams` answers with, except that there the list is not a
  // copy of the query but the query itself, which is the whole of why a page can set one pair and read
  // a new `href` on the line after it.
  //
  // The codings are `application/x-www-form-urlencoded`, which is what a form has been sending from the
  // beginning and what an address's query is written with: `+` for a space, `%XX` for the rest, and a
  // stray `%` kept for the character it is rather than treated as a broken escape — a page that wrote
  // `?note=100%` is answered `100%`, not an error about its own address.
  var UNFORM = /[!'()~]/g;
  var said = function (v) { return v === undefined || v === null ? '' : text(v); };
  var spelled = function (ch) { return '%' + ch.charCodeAt(0).toString(16).toUpperCase(); };
  // `encodeURIComponent` and the form serializer differ only in spelling: a space goes to `+` rather
  // than `%20`, and five characters that `encodeURIComponent` lets through unreserved are written out.
  var wrote_pair = function (v) {
    return encodeURIComponent(said(v)).replace(/%20/g, '+').replace(UNFORM, spelled);
  };
  var read_pair = function (v) {
    var written = String(v).replace(/\+/g, ' ');
    try { return decodeURIComponent(written); }
    catch (e) { return written; }
  };
  var its_pairs = function (query) {
    var list = [];
    var parts = String(query === undefined || query === null ? '' : query).split('&');
    for (var i = 0; i < parts.length; i++) {
      if (parts[i] === '') continue;
      var at = parts[i].indexOf('=');
      if (at < 0) list.push([read_pair(parts[i]), '']);
      else list.push([read_pair(parts[i].slice(0, at)), read_pair(parts[i].slice(at + 1))]);
    }
    return list;
  };
  var wrote_query = function (list) {
    var out = [];
    for (var i = 0; i < list.length; i++) out.push(wrote_pair(list[i][0]) + '=' + wrote_pair(list[i][1]));
    return out.join('&');
  };
  // What a page may hand a `URLSearchParams`: a query as it stands, another of these, a `URL` (whose
  // query this becomes), a list of pairs, or an object whose properties are the pairs.
  var a_query_of = function (init) {
    if (init === undefined || init === null) return '';
    if (init instanceof URLSearchParams) return init.toString();
    if (init instanceof URL) return init.search.replace(/^\?/, '');
    if (Object.prototype.toString.call(init) === '[object Array]' || Array.isArray(init)) {
      var out = [];
      for (var i = 0; i < init.length; i++) {
        var pair = init[i];
        if (!pair || pair.length === undefined) {
          throw new TypeError('a list of parameters wants a name and a value in each of its items');
        }
        out.push(wrote_pair(pair[0]) + '=' + wrote_pair(pair[1]));
      }
      return out.join('&');
    }
    if (typeof init === 'object') {
      var names = Object.keys(init), pairs = [];
      for (var k = 0; k < names.length; k++) {
        pairs.push(wrote_pair(names[k]) + '=' + wrote_pair(init[names[k]]));
      }
      return pairs.join('&');
    }
    return said(init).replace(/^\?/, '');
  };

  function URLSearchParams(init) {
    if (!(this instanceof URLSearchParams)) {
      throw new TypeError('URLSearchParams must be constructed with new');
    }
    var kept = a_query_of(init);
    // The one place a query is kept. A standalone object holds it in the line above; the view a `URL`
    // hands out puts the address's own query here instead, which is the whole of the difference between
    // the two — everything below reads and writes through this and cannot tell them apart.
    this.__held = function (written) {
      if (written === undefined) return kept;
      kept = written;
      return kept;
    };
    this.__seen = null;
    this.__pairs = null;
  }
  var a_view_of = function (read, write) {
    var view = new URLSearchParams();
    view.__held = function (written) {
      if (written === undefined) return read();
      write(written);
      return written;
    };
    return view;
  };
  // The pairs behind one of these: taken out of the query the first time they are asked for, and again
  // whenever the query has moved underneath them — which is what a `URL` writing its own `search` does
  // to a `searchParams` a page is still holding.
  var the_pairs = function (self) {
    var now = self.__held();
    if (self.__pairs === null || now !== self.__seen) {
      self.__seen = now;
      self.__pairs = its_pairs(now);
    }
    return self.__pairs;
  };
  // Every change is written straight back rather than kept up on the object, so that the address and
  // its parameters are one query that happens to have two ways of being read.
  var settle_the_pairs = function (self, list) {
    self.__pairs = list;
    self.__seen = self.__held(wrote_query(list));
    return list;
  };
  var pair_up = function (name, value) { return [said(name), said(value)]; };
  var walked = function (list) {
    var at = 0;
    var walker = { next: function () {
      if (at >= list.length) return { value: undefined, done: true };
      var bit = list[at];
      at += 1;
      return { value: bit, done: false };
    } };
    // An iterator that is iterable itself, which is what lets `Array.from(params)`, `[...params]` and a
    // `for (const pair of params)` all work off the one list.
    walker[Symbol.iterator] = function () { return walker; };
    return walker;
  };

  Object.defineProperties(URLSearchParams.prototype, {
    size: { get: function () { return the_pairs(this).length; } }
  });
  URLSearchParams.prototype.append = function (name, value) {
    settle_the_pairs(this, the_pairs(this).concat([pair_up(name, value)]));
  };
  // Both shapes of it: `delete(name)` takes every pair of that name off, and `delete(name, value)` —
  // the second argument newer pages write — only the ones still holding that value.
  var left_after = function (list, name, value) {
    var exact = value === undefined || value === null ? null : said(value);
    return list.filter(function (pair) {
      return pair[0] !== name || (exact !== null && pair[1] !== exact);
    });
  };
  URLSearchParams.prototype.delete = function (name, value) {
    settle_the_pairs(this, left_after(the_pairs(this), said(name), value));
  };
  URLSearchParams.prototype.get = function (name) {
    var wanted = said(name), list = the_pairs(this);
    for (var i = 0; i < list.length; i++) if (list[i][0] === wanted) return list[i][1];
    return null;
  };
  URLSearchParams.prototype.getAll = function (name) {
    var wanted = said(name);
    return the_pairs(this).filter(function (p) { return p[0] === wanted; })
      .map(function (p) { return p[1]; });
  };
  URLSearchParams.prototype.has = function (name, value) {
    var wanted = said(name), exact = value === undefined || value === null ? null : said(value);
    var list = the_pairs(this);
    for (var i = 0; i < list.length; i++) {
      if (list[i][0] === wanted && (exact === null || list[i][1] === exact)) return true;
    }
    return false;
  };
  URLSearchParams.prototype.set = function (name, value) {
    var wanted = said(name), wrote = said(value), out = [], once = false;
    var list = the_pairs(this);
    for (var i = 0; i < list.length; i++) {
      if (list[i][0] !== wanted) { out.push(list[i]); continue; }
      // The first of them takes the new value where the rest are dropped: a name that stood for three
      // values standing for one is a different query, not the same one amended.
      if (!once) { out.push([wanted, wrote]); once = true; }
    }
    if (!once) out.push([wanted, wrote]);
    settle_the_pairs(this, out);
  };
  URLSearchParams.prototype.sort = function () {
    // By name and, among one name's pairs, in the order the page wrote them — which is what a *stable*
    // sort is, and what a page comparing two sorted lists is relying on.
    var list = the_pairs(this), ruled = [], out = [];
    for (var i = 0; i < list.length; i++) ruled.push([list[i], i]);
    ruled.sort(function (a, b) { return a[0][0] < b[0][0] ? -1 : a[0][0] > b[0][0] ? 1 : a[1] - b[1]; });
    for (var j = 0; j < ruled.length; j++) out.push(ruled[j][0]);
    settle_the_pairs(this, out);
  };
  URLSearchParams.prototype.forEach = function (fn, who) {
    var list = the_pairs(this).slice();
    for (var i = 0; i < list.length; i++) fn.call(who, list[i][1], list[i][0], this);
  };
  URLSearchParams.prototype.keys = function () {
    var list = the_pairs(this), only = [];
    for (var i = 0; i < list.length; i++) only.push(list[i][0]);
    return walked(only);
  };
  URLSearchParams.prototype.values = function () {
    var list = the_pairs(this), only = [];
    for (var i = 0; i < list.length; i++) only.push(list[i][1]);
    return walked(only);
  };
  URLSearchParams.prototype.entries = function () { return walked(the_pairs(this).slice()); };
  URLSearchParams.prototype[Symbol.iterator] = function () { return this.entries(); };
  URLSearchParams.prototype.toString = function () { return wrote_query(the_pairs(this)); };

  // --- The document, as far as a script can reach ---------------------------------------------
  //
  // The engine sends one row per element — tag, `id`, classes, attributes, text, and where the
  // element sits in the tree — in document order, and only when a script asks for an element. The
  // rows are not the document; they are what the engine has to say about it. A page changes the
  // document by naming what it wants changed, and the change goes back to the engine as an effect
  // rather than being written into these rows, which is what keeps one answer to any question about
  // what an element holds. There is no `innerHTML` here: that would mean a parser for a fragment,
  // and a page reaching for one is told so rather than handed something that quietly does nothing.
  //
  // The selector grammar read here is a tag, `#id`, `.class` and `[attr]`/`[attr="value"]` written
  // together as one compound (`a.big#main[href]`), compounds separated by a space to mean
  // "anywhere inside", and alternatives separated by a comma. `>`, `+`, `~` and `:hover` are
  // answered with an error rather than with an empty list, because "nothing on this page matches
  // that" is a thing a page would go on believing, and it is not true.
  var rows = null;   // node id -> the row as the engine wrote it
  var order = null;  // node ids, in document order
  var given = null;  // node id -> the element object already handed out, so that one element read
                     // twice is one object rather than two that happen to agree
  // What the elements the page has *made* are, keyed by the number the realm invented for them.
  // An element made and never put anywhere lives here and nowhere else: the engine is told nothing
  // about it, so it is not in the document, not findable by `getElementById`, and costs the
  // document nothing at all — which is what a page that builds a list and throws half of it away
  // deserves, and what one that builds ten thousand elements a second does not deserve to pay for.
  var made = null;

  // Move every realm-side association when the engine assigns a real node id to a made element.
  // This is separate from reading the document because a script may insert an element and never
  // read the DOM again before its load event arrives; the listener must still follow the node.
  var adopt = function () {
    if (!given) given = new Map();
    if (!made) made = new Map();
    var adopted = __fritsAdopted();
    for (var i = 0; i < adopted.length; i += 2) {
      var was = adopted[i], now = adopted[i + 1];
      var held = given.get(was);
      if (held) {
        given.delete(was);
        given.set(now, held);
        held.__node = now;
      }
      var held_listeners = on_element.get(was);
      if (held_listeners) {
        on_element.delete(was);
        on_element.set(now, held_listeners);
      }
      var held_handlers = property_handlers.get(was);
      if (held_handlers) {
        property_handlers.delete(was);
        property_handlers.set(now, held_handlers);
      }
      made.delete(was);
    }
  };
  var read = function () {
    if (rows) return;
    rows = new Map(); order = [];
    adopt();
    var list = __fritsDocument();
    for (var j = 0; j < list.length; j++) {
      rows.set(list[j].node, list[j]);
      order.push(list[j].node);
    }
  };
  // The rows are the realm's copy of a document the engine owns, and the engine writes into it: a
  // character the reader typed is in the field before the page is told about it, and the reader's place
  // inside a field moves with an arrow key that tells the page nothing at all. So every request starts by
  // throwing the copy away — which is what `__fritsForget` below is for — and whoever asks a question
  // afterwards gets the document as it is now rather than as it was when the page first looked. What is
  // *not* dropped is `given` — an element the page holds in a variable is one object for as long as the
  // document lives, and two lookups of the same element still have to be `===` to each other.
  var stale = function () { rows = null; };
  // The engine's way of saying *look again*. Everything comes in through here — a script, a timer's
  // callback, an event — because the engine may have written into the document since the last of them, and
  // a telling is not the only thing it does. A dispatch goes through it twice over, which costs nothing:
  // the rows are read again at the first element asked for, out of the same page either way.
  globalThis.__fritsForget = function () { stale(); adopt(); };
  // What an element the page has made answers with, in the same shape the engine's own rows have.
  // Every getter below reads a row and never learns which of the two tables it came from, which is
  // the whole reason the made elements are given a row at all rather than a special case per getter.
  var made_text = function (node) {
    var m = made.get(node);
    if (!m) return '';
    var s = m.text;
    for (var i = 0; i < m.kids.length; i++) s += made_text(m.kids[i]);
    return s;
  };
  var made_row = function (node, m) {
    var classes = String(m.attrs['class'] || '').split(/\s+/)
      .filter(function (c) { return c !== ''; });
    return {
      node: node,
      tag: m.tag,
      parent: m.parent === undefined ? NO_NODE : m.parent,
      children: m.kids,
      id: m.attrs['id'] || '',
      class: classes,
      attrs: m.attrs,
      text: made_text(node),
      selection: null
    };
  };
  var row_of = function (node) {
    read();
    var m = made.get(node);
    if (m) return made_row(node, m);
    return rows.get(node);
  };

  // --- Writing -----------------------------------------------------------------------------------
  //
  // Two kinds of node get written to here, and the difference between them is whether the engine has
  // been told the node exists yet. An element the page has made and put nowhere is a description in
  // `made`, and writing to it changes the description; an element the document holds is a node, and
  // writing to it is an effect the engine carries out. Everything below works out which of the two it
  // is doing, so that a page writing `el.textContent` on the line before it appends `el` and one
  // writing it on the line after get the same answer — which is the only way a page can be told that
  // the order it wrote things in means nothing.

  // An element the page has made, becoming a node. This is the one and only moment the engine hears
  // of one, which is why an element made and never put anywhere costs the document nothing.
  var build = function (node) {
    var m = made.get(node);
    if (!m || m.built) return;
    m.built = true;
    __fritsBuild(node, m.kind === 3, m.tag, m.text);
    for (var name in m.attrs) __fritsMark(node, name, m.attrs[name]);
  };

  // A write is visible to the script that wrote it.
  //
  // The engine is not told anything until the script returns, and the rows it sent are a moment old
  // by then — so a page reading what it has just written would read what was there before, which is
  // the one thing nobody means by writing something. Every write below therefore changes the row it
  // is writing to as well as asking the engine to change the document, and the two agree because
  // they are the same change made in the two places that have to know about it.
  //
  // A node the page has made is not in `rows` at all and answers from its own description instead,
  // which is why `row_for` hands back nothing for one: there is no row to correct.
  var row_for = function (node) {
    read();
    if (made.has(node)) return null;
    return rows.get(node) || null;
  };
  var note_attr = function (node, name, value) {
    var r = row_for(node);
    if (!r) return;
    r.attrs[name] = value;
    // The two the row keeps a second copy of, because the cascade reads `class` out of the split
    // list rather than out of the attribute and a page reading `className` reads that same list.
    if (name === 'class') {
      r.class = String(value)
        .split(/\s+/)
        .filter(function (c) { return c !== ''; });
    } else if (name === 'id') {
      r.id = String(value);
    }
  };
  var forget_attr = function (node, name) {
    var r = row_for(node);
    if (!r) return;
    delete r.attrs[name];
    if (name === 'class') r.class = [];
    if (name === 'id') r.id = '';
  };
  var note_text = function (node, text) {
    var r = row_for(node);
    if (r) r.text = text;
  };

  var write_text = function (node, text) {
    var m = made.get(node);
    if (m && !m.built) {
      // Writing words over an element empties it, exactly as it does in a DOM: the children go and
      // one text node takes their place, so `m.kids` goes with them rather than surviving behind.
      m.text = text;
      m.kids = [];
      // The node `childNodes` hands out for these words is the same node every time, so it moves
      // with them rather than being left holding what was written before.
      if (m.words) {
        if (text === '') m.words = undefined;
        else m.words.textContent = text;
      }
      return;
    }
    note_text(node, text);
    __fritsWords(node, text);
  };

  var write_attr = function (node, name, value) {
    var m = made.get(node);
    if (m && !m.built) {
      m.attrs[name] = value;
      return;
    }
    note_attr(node, name, value);
    __fritsMark(node, name, value);
  };

  var write_unattr = function (node, name) {
    var m = made.get(node);
    if (m && !m.built) {
      delete m.attrs[name];
      return;
    }
    forget_attr(node, name);
    __fritsUnmark(node, name);
  };

  // Where a parent keeps its children: the description of one the page made, or the row of one the
  // document holds. One of the two and never both, which is the same bargain `row_for` makes, and
  // the reason a page can append to an element it has just made and one that has been there all
  // along with the same call.
  var kids_of = function (node) {
    var m = made.get(node);
    if (m) return m.kids;
    var r = row_for(node);
    return r ? r.children : null;
  };

  // Put a node into a parent. `before` names the sibling it goes in front of, and is undefined for
  // an append. Both are built first, because a node the engine has never heard of cannot be linked
  // to one it has.
  var put = function (parent, child, before) {
    build(parent);
    build(child);
    __fritsPut(parent, child, before);
    var kids = kids_of(parent);
    if (kids) {
      var at = kids.indexOf(child);
      if (at >= 0) kids.splice(at, 1);
      var where =
        before === undefined || before === null ? -1 : kids.indexOf(before);
      if (where < 0) kids.push(child);
      else kids.splice(where, 0, child);
    }
    var own = made.get(child);
    if (own) own.parent = parent;
    var cr = row_for(child);
    if (cr) cr.parent = parent;
  };

  // Take a node out. A node the engine was never told of has nothing to take, and saying so is the
  // whole of it — there is no effect to carry and no child to splice out of a description.
  var take = function (parent, child) {
    var m = made.get(child);
    if (m && !m.built) return;
    __fritsTake(parent, child);
    var kids = kids_of(parent);
    if (kids) {
      var at = kids.indexOf(child);
      if (at >= 0) kids.splice(at, 1);
    }
    var own = made.get(child);
    if (own) own.parent = undefined;
    var cr = row_for(child);
    if (cr) cr.parent = NO_NODE;
  };

  var cannot = function () {
    throw new Error('a script cannot change this document; there is nothing here to write to');
  };

  function Element(node) { this.__node = node; }

  var wrap = function (node) {
    var row = row_of(node);
    if (!row) return null;
    var seen = given.get(node);
    if (seen) return seen;
    var made = new Element(node);
    given.set(node, made);
    return made;
  };
  var some = function (list) {
    var out = [];
    for (var i = 0; i < list.length; i++) out.push(wrap(list[i]));
    return out;
  };
  var holds = function (attrs, name) {
    return Object.prototype.hasOwnProperty.call(attrs, name);
  };
  // One compound: `tag`, `#id`, `.class`, `[attr]` and `[attr="value"]`, in any order and as many
  // times as they were written. Whatever the walk cannot account for — a combinator, a
  // pseudo-class, a character out of place — leaves part of the piece unparsed, and an unparsed
  // piece is an error rather than a match on nothing.
  var PIECE = /([#.])([\w-]+)|(\*)|([a-zA-Z][\w-]*)|\[\s*([\w-]+)\s*(?:=\s*(?:"([^"]*)"|'([^']*)'|([^\]\s"]+)))?\s*\]/g;
  var unreadable = function (selector) {
    return new SyntaxError('this engine cannot read the selector "' + selector + '"');
  };
  var compound = function (bit, selector) {
    var c = { tag: '', any: false, id: '', class: [], attr: [] };
    PIECE.lastIndex = 0;
    var pos = 0, m;
    while ((m = PIECE.exec(bit))) {
      if (m.index !== pos) break;
      pos = m.index + m[0].length;
      if (m[1] === '#') { if (c.id) throw unreadable(selector); c.id = m[2]; }
      else if (m[1] === '.') { c.class.push(m[2]); }
      else if (m[3]) { c.any = true; }
      else if (m[4]) { if (c.tag) throw unreadable(selector); c.tag = m[4].toLowerCase(); }
      else {
        c.attr.push([m[5].toLowerCase(), m[6] !== undefined ? m[6]
          : m[7] !== undefined ? m[7] : m[8] !== undefined ? m[8] : null]);
      }
    }
    if (pos !== bit.length) throw unreadable(selector);
    if (!c.any && !c.tag && !c.id && !c.class.length && !c.attr.length) throw unreadable(selector);
    return c;
  };
  // A selector is a list of chains; a chain is the compounds of one alternative, left to right,
  // every one of them meaning "somewhere inside the one before it".
  var parse = function (selector) {
    var parts = String(selector).split(','), list = [];
    for (var p = 0; p < parts.length; p++) {
      var written = parts[p].trim();
      if (written === '') throw unreadable(selector);
      var bits = written.split(/\s+/), chain = [];
      for (var b = 0; b < bits.length; b++) chain.push(compound(bits[b], selector));
      list.push(chain);
    }
    return list;
  };
  var hits = function (row, c) {
    if (!row || !c) return false;
    if (c.tag && row.tag !== c.tag) return false;
    if (c.id && row.id !== c.id) return false;
    for (var i = 0; i < c.class.length; i++) if (row.class.indexOf(c.class[i]) < 0) return false;
    for (var j = 0; j < c.attr.length; j++) {
      var name = c.attr[j][0], want = c.attr[j][1];
      var have = holds(row.attrs, name) ? row.attrs[name] : undefined;
      if (have === undefined) return false;
      if (want !== null && have !== want) return false;
    }
    return true;
  };
  // Right to left, which is how a selector is really matched: the last compound has to describe the
  // element itself, and each compound before it some element above it — in order, but not touching,
  // which is all a space between two compounds has ever meant.
  var matches_chain = function (node, chains) {
    for (var k = 0; k < chains.length; k++) {
      var chain = chains[k], i = chain.length - 1;
      var row = row_of(node);
      if (!hits(row, chain[i])) continue;
      for (var up = row.parent; i > 0;) {
        var above = row_of(up);
        if (!above) break;
        if (hits(above, chain[i - 1])) i--;
        up = above.parent;
      }
      if (i === 0) return true;
    }
    return false;
  };
  // Everything inside `node`, in document order, `node` itself not among it.
  var below = function (node) {
    read();
    var out = [], stack = [], row = rows.get(node);
    if (!row) return out;
    for (var i = row.children.length - 1; i >= 0; i--) stack.push(row.children[i]);
    while (stack.length) {
      var at = stack.pop();
      out.push(at);
      var here = rows.get(at);
      if (here) for (var j = here.children.length - 1; j >= 0; j--) stack.push(here.children[j]);
    }
    return out;
  };
  var looked = function (root, chain) {
    var list = root === undefined ? (read(), order) : below(root), out = [];
    for (var i = 0; i < list.length; i++) if (matches_chain(list[i], chain)) out.push(wrap(list[i]));
    return out;
  };
  var looked_one = function (root, chain) {
    var list = root === undefined ? (read(), order) : below(root);
    for (var i = 0; i < list.length; i++) if (matches_chain(list[i], chain)) return wrap(list[i]);
    return null;
  };
  var by_id = function (wanted) {
    // An element with no `id` has an empty one, and no page is asking for that.
    if (wanted === '') return null;
    read();
    for (var i = 0; i < order.length; i++) {
      if (rows.get(order[i]).id === wanted) return wrap(order[i]);
    }
    return null;
  };
  var by_tag = function (tag) {
    read();
    var out = [];
    for (var i = 0; i < order.length; i++) {
      if (tag === '*' || rows.get(order[i]).tag === tag) out.push(wrap(order[i]));
    }
    return out;
  };
  var by_class = function (names) {
    read();
    var wanted = String(names).trim().split(/\s+/).filter(function (c) { return c !== ''; });
    var out = [];
    for (var i = 0; i < order.length; i++) {
      var row = rows.get(order[i]), every = wanted.length > 0;
      for (var j = 0; j < wanted.length; j++) {
        if (row.class.indexOf(wanted[j]) < 0) { every = false; break; }
      }
      if (every) out.push(wrap(order[i]));
    }
    return out;
  };
  // The first element of a given tag in the document, which is how `document.body` and
  // `document.head` are answered without the engine being asked to name them.
  var by_first = function (tag) {
    read();
    for (var i = 0; i < order.length; i++) if (rows.get(order[i]).tag === tag) return wrap(order[i]);
    return null;
  };
  // What one `<option>` answers with: the `value` the page wrote it, or its own words where the page wrote
  // none, the source's indentation dropped. These are the words the form sends, so a page reading them and
  // a form sending them cannot be told apart.
  // Named DOM collections keep their numeric entries and also answer name/id lookups. Repeated
  // names become an array, which is the collection shape form code expects for groups such as
  // `products[]` rather than silently keeping only the last control.
  var named_items = function (list) {
    var groups = new Map();
    for (var i = 0; i < list.length; i++) {
      var item = list[i];
      var name = item.getAttribute('name') || item.id;
      if (!name) continue;
      if (!groups.has(name)) groups.set(name, []);
      groups.get(name).push(item);
    }
    groups.forEach(function (items, name) {
      list[name] = items.length === 1 ? items[0] : items;
    });
    return list;
  };
  var word_of = function (option) {
    return holds(option.attrs, 'value') ? option.attrs.value : String(option.text).trim();
  };
  // The options a `<select>` offers its reader, in the order the page wrote them: everything inside the
  // select that is an `<option>`, an `<optgroup>` walked through rather than answered because a group's
  // options belong to the select the group stands in. This is the list the engine steps the keyboard down
  // and paints, so the one a page counts is the one a reader reads down.
  var its_options = function (node) {
    var under = below(node), list = [];
    for (var i = 0; i < under.length; i++) {
      var option = rows.get(under[i]);
      if (option && option.tag === 'option') list.push(under[i]);
    }
    return list;
  };
  // Where a `<select>` stands among its own options: the last of them wearing the `selected` mark, or the
  // first of them where the page marked none. The engine has written that mark into the document before a
  // script is asked anything — `mark_default_options` says the first-option rule once, at load — so the
  // fallback here is a second telling of one rule rather than a rule of the realm's own, and it is the
  // same rule that decides what the form sends. Where a page marks two, which no page means, it stands at
  // the last of them. A select with no options stands at nothing at all, and says `-1` rather than the
  // first of an empty list.
  var stood_at = function (list) {
    var at = -1;
    for (var i = 0; i < list.length; i++) {
      if (holds(rows.get(list[i]).attrs, 'selected')) at = i;
    }
    return at >= 0 ? at : (list.length ? 0 : -1);
  };
  // The row of the option a select stands at, and nothing where it has no options to stand at.
  var stood_upon = function (node) {
    var list = its_options(node), at = stood_at(list);
    return at < 0 ? null : rows.get(list[at]);
  };
  // The `<select>` an option belongs to: the nearest element above it that is one, `<optgroup>` and
  // everything else walked through — the same bargain the engine's `select_of` makes.
  var select_over = function (node) {
    var above = row_of(node);
    var at = above ? above.parent : NO_NODE;
    for (;;) {
      var row = row_of(at);
      if (!row) return null;
      if (row.tag === 'select') return at;
      at = row.parent;
    }
  };
  // Whether an option is the one its select stands at, which is what `option.selected` means. Asked of the
  // select rather than of the mark alone, so that asking an option and asking the select's
  // `selectedIndex` cannot disagree — a select the page left unmarked stands at its first option and says
  // so both ways. An option with no select above it, which is a `<datalist>`'s, has no select to answer
  // for it and is what the page wrote it: the mark as it stands.
  var stands_here = function (node, row) {
    var select = select_over(node);
    if (select === null) return holds(row.attrs, 'selected');
    var list = its_options(select);
    return list[stood_at(list)] === node;
  };
  // The words the reader writes into a control: a `<textarea>`'s are its own text, which is where the
  // engine puts their typing, and an `<input>`'s are its `value`, which is where the engine puts those.
  // One telling of it, because both what a page reads as `value` and where it thinks the reader's place
  // is standing have to be counted out of the very same words.
  var held_words = function (row) {
    if (row.tag === 'textarea') return String(row.text);
    return holds(row.attrs, 'value') ? String(row.attrs.value) : '';
  };
  // Which controls the reader writes words into, and so have a place among those words for a caret to
  // stand in: a `<textarea>`, and an `<input>` whose `type` is one of the names this engine takes text
  // for — nothing written being the first of them, as it is in the engine. `frits-layout`'s
  // `TEXTUAL_TYPES` told a second time, being the same list that decides where the engine will let a
  // caret go at all: a page is not given a place in a field no reader can put one in.
  var WRITTEN_INTO = ['', 'text', 'search', 'email', 'tel', 'url', 'password', 'number'];
  var written_into = function (row) {
    if (row.tag === 'textarea') return true;
    if (row.tag !== 'input') return false;
    var typ = String(holds(row.attrs, 'type') ? row.attrs.type : '').trim().toLowerCase();
    return WRITTEN_INTO.indexOf(typ) >= 0;
  };
  // Which controls a reader *settles* rather than writes into: the two boxes that stand either marked or
  // not, and nothing else beside them. What the engine lets a press or the space bar do to a control, told
  // a second time here — a press ticks a checkbox over, and takes a radio's mark off the others written with
  // its name — being the only controls with a state of that shape for a page to ask after.
  var SETTLED = ['checkbox', 'radio'];
  var settles = function (row) {
    if (row.tag !== 'input') return false;
    var typ = String(holds(row.attrs, 'type') ? row.attrs.type : '').trim().toLowerCase();
    return SETTLED.indexOf(typ) >= 0;
  };
  // Where the reader's place stands in a field's words, as the two ends of a choice and equal when the
  // reader stands somewhere choosing nothing. The engine sends the pair for the one field the keyboard
  // is in, measured the way its caret is; for every other field the answer is the engine's own answer
  // for a field nobody has written in — the place at the end of what it holds, where a reader is put
  // the moment they enter one. Counted in characters rather than in the pairs a screen spells an emoji
  // with, because characters are what the engine counts the words it paints in.
  var the_place = function (row) {
    if (row.selection) return row.selection;
    var at = Array.from(held_words(row)).length;
    return [at, at];
  };
  // What one element will tell a script. Every one of these is read out of the row the engine sent
  // rather than stored, so there is nowhere for the two to disagree; and the ones a page would normally
  // write say what cannot be done instead of doing nothing.
  Object.defineProperties(Element.prototype, {
    nodeType: { get: function () {
      var m = made.get(this.__node);
      return m && m.kind ? m.kind : 1;
    } },
    tagName: { get: function () { var r = row_of(this.__node); return r ? r.tag.toUpperCase() : ''; } },
    nodeName: { get: function () { var r = row_of(this.__node); return r ? r.tag.toUpperCase() : ''; } },
    localName: { get: function () { var r = row_of(this.__node); return r ? r.tag : ''; } },
    id: {
      get: function () { var r = row_of(this.__node); return r ? r.id : ''; },
      set: function (v) { write_attr(this.__node, 'id', text(v)); }
    },
    className: {
      get: function () { var r = row_of(this.__node); return r ? r.class.join(' ') : ''; },
      set: function (v) { write_attr(this.__node, 'class', text(v)); }
    },
    // `src` is an attribute reflection, not a separate JavaScript property. In particular, assigning
    // it before a script is inserted must become the `src` attribute the engine later fetches.
    src: {
      get: function () {
        var r = row_of(this.__node);
        return r && holds(r.attrs, 'src') ? String(r.attrs.src) : '';
      },
      set: function (v) { write_attr(this.__node, 'src', text(v)); }
    },
    href: {
      get: function () {
        var r = row_of(this.__node);
        if (!r || !holds(r.attrs, 'href')) return '';
        var raw = String(r.attrs.href);
        try { return new URL(raw, __fritsUrl()).href; }
        catch (e) { return raw; }
      },
      set: function (v) { write_attr(this.__node, 'href', text(v)); }
    },
    rel: {
      get: function () {
        var r = row_of(this.__node);
        return r && holds(r.attrs, 'rel') ? String(r.attrs.rel) : '';
      },
      set: function (v) { write_attr(this.__node, 'rel', text(v)); }
    },
    onload: {
      get: function () { return handler_get(this.__node, 'load'); },
      set: function (v) { handler_set(this.__node, 'load', v); }
    },
    onerror: {
      get: function () { return handler_get(this.__node, 'error'); },
      set: function (v) { handler_set(this.__node, 'error', v); }
    },
    textContent: {
      get: function () { var r = row_of(this.__node); return r ? r.text : ''; },
      set: function (v) { write_text(this.__node, text(v)); }
    },
    // What a control holds, in the shape a page reaches for in an `input` or `change` handler. Only the
    // things a reader writes into or settles have one: on a paragraph, `value` is not a thing, and
    // answering `''` there would tell a page it was looking at an empty field. A `<textarea>`'s words are
    // its own text, which is where the reader's typing goes; an `<input>`'s are its `value`, which is
    // where the engine puts it. A password answers with the characters, not the bullets — the bullets are
    // what the page shows a person, and a script reading the field wants what the form would send. A
    // `<select>` holds no words of its own but the answer of the option it stands at, so it reads that
    // out of its options; an `<option>` answers with its own words the same way, so that a page walking
    // the list lays hands on what the form will send rather than on a row of `undefined`.
    value: { get: function () {
      var r = row_of(this.__node);
      if (!r) return undefined;
      if (r.tag === 'textarea') return held_words(r);
      if (r.tag === 'select') {
        var stood = stood_upon(this.__node);
        return stood ? word_of(stood) : '';
      }
      if (r.tag === 'option') return word_of(r);
      if (r.tag !== 'input') return undefined;
      return held_words(r);
    }, set: cannot },
    // Where the reader's place stands among a field's words, which is the one thing about a choice a
    // page could not otherwise see: `value.slice(selectionStart, selectionEnd)` are the words the reader
    // means. The two ends, the lower first, counted in characters of the very words `value` answers, and
    // equal when the reader stands somewhere choosing nothing — which is likewise the answer of a field
    // nobody has written in, whose place stands at the end of its words. A checkbox, a `<select>` and a
    // paragraph have no words a reader is writing, so have no place to stand and answer nothing, as they
    // do for `value`. Read and not written, like the rest of the document — the reader puts their own
    // place, with the pointer or the keys — and there is no `setSelectionRange` here for a page to
    // pretend otherwise with.
    selectionStart: { get: function () {
      var r = row_of(this.__node);
      return r && written_into(r) ? the_place(r)[0] : undefined;
    }, set: cannot },
    selectionEnd: { get: function () {
      var r = row_of(this.__node);
      return r && written_into(r) ? the_place(r)[1] : undefined;
    }, set: cannot },
    // The list itself, for the page that wants more of it than the answer: `options` being the options in
    // the order the page wrote them, `length` how many there are, and `selectedIndex` where the select
    // stands among them — the same one answer `value` gives, told as a place rather than as words. One
    // answer is all a select here has, so `selectedIndex` is one number and not a list, and `multiple` is
    // taken and set down again. `options` is an array rather than a collection of its own, the way this
    // realm already answers `querySelectorAll`: it counts, it indexes and it walks, and `item` and
    // `namedItem` are not among it — a page that calls one gets `not a function` for its trouble. On
    // anything but a select none of these three is a thing, exactly as `value` is not.
    options: { get: function () {
      var r = row_of(this.__node);
      return r && r.tag === 'select' ? some(its_options(this.__node)) : undefined;
    }, set: cannot },
    length: { get: function () {
      var r = row_of(this.__node);
      return r && r.tag === 'select' ? its_options(this.__node).length : undefined;
    }, set: cannot },
    selectedIndex: { get: function () {
      var r = row_of(this.__node);
      return r && r.tag === 'select' ? stood_at(its_options(this.__node)) : undefined;
    }, set: cannot },
    // Whether this option is the one its select stands at: the mark the cascade paints, the choice the form
    // sends, and the place `selectedIndex` points at — three tellings of one attribute, which is what the
    // engine moves with the reader's choice. An option no `<select>` stands over has no select to answer
    // for it and says what the page wrote it with.
    selected: { get: function () {
      var r = row_of(this.__node);
      return r && r.tag === 'option' ? stands_here(this.__node, r) : undefined;
    }, set: cannot },
    // Whether a reader has settled this box. The mark lives in the document exactly as a field's words do:
    // the engine writes the `checked` attribute before it says either of the two tellings a settling has,
    // which is what keeps the tick the painter draws, the `:checked` a page styled, the words a form sends
    // and this answer four readings of one mark rather than four marks to keep in step. A radio taking its
    // group's mark leaves the others of that name answering false to this same question, the engine having
    // taken their marks off in the document before it said anything at all. Only the two boxes a reader
    // settles have such a thing: a field one writes into, a `<select>` and a paragraph answer nothing, as
    // they answer nothing for `value`. Read and not written, like the rest of the document — a box is
    // settled by a reader with a press or the space bar, and a script has no hand in it.
    checked: { get: function () {
      var r = row_of(this.__node);
      return r && settles(r) ? holds(r.attrs, 'checked') : undefined;
    }, set: cannot },
    // The class list, now something a page can change rather than only read. Every one of these
    // writes the whole list back as the `class` attribute rather than keeping a list of its own,
    // because the attribute is the one place the classes live: the cascade reads it, `className`
    // answers from it, and a list kept beside it would be a second truth to keep in step with the
    // first. Reading it afresh each time is what makes `el.classList.add('a'); el.classList.length`
    // say one rather than nought.
    classList: { get: function () {
      var self = this;
      var names = function () {
        var r = row_of(self.__node);
        return r ? r.class.slice() : [];
      };
      var keep = function (list) { write_attr(self.__node, 'class', list.join(' ')); };
      return {
        get length() { return names().length; },
        item: function (i) { return names()[i]; },
        values: function () { return names()[Symbol.iterator](); },
        contains: function (c) { return names().indexOf(String(c)) >= 0; },
        add: function () {
          var have = names();
          for (var i = 0; i < arguments.length; i++) {
            var one = String(arguments[i]);
            if (one !== '' && have.indexOf(one) < 0) have.push(one);
          }
          keep(have);
        },
        remove: function () {
          var have = names();
          for (var i = 0; i < arguments.length; i++) {
            var at = have.indexOf(String(arguments[i]));
            if (at >= 0) have.splice(at, 1);
          }
          keep(have);
        },
        toggle: function (name, force) {
          var have = names();
          var at = have.indexOf(String(name));
          var on = force === undefined ? at < 0 : !!force;
          if (on && at < 0) have.push(String(name));
          if (!on && at >= 0) have.splice(at, 1);
          keep(have);
          return on;
        },
        toString: function () { return names().join(' '); }
      };
    } },
    elements: { get: function () {
      var r = row_of(this.__node);
      if (!r || r.tag !== 'form') return undefined;
      return named_items(this.querySelectorAll('input,select,textarea,button,fieldset,object,output'));
    } },
    children: { get: function () { var r = row_of(this.__node); return some(r ? r.children : []); } },
    firstElementChild: { get: function () {
      var r = row_of(this.__node);
      return r && r.children.length ? wrap(r.children[0]) : null;
    } },
    lastElementChild: { get: function () {
      var r = row_of(this.__node);
      return r && r.children.length ? wrap(r.children[r.children.length - 1]) : null;
    } },
    parentNode: { get: function () { var r = row_of(this.__node); return r ? wrap(r.parent) : null; } },
    parentElement: { get: function () { var r = row_of(this.__node); return r ? wrap(r.parent) : null; } }
  });

  // Attribute names are lowercased on both sides, which is what an HTML document does with them —
  // a page asking for `HREF` is not asking for a different attribute than one asking for `href`.
  Element.prototype.getAttribute = function (name) {
    var r = row_of(this.__node);
    if (!r) return null;
    var key = String(name).toLowerCase();
    return holds(r.attrs, key) ? r.attrs[key] : null;
  };
  Element.prototype.hasAttribute = function (name) { return this.getAttribute(name) !== null; };
  Element.prototype.matches = function (selector) { return matches_chain(this.__node, parse(selector)); };
  Element.prototype.closest = function (selector) {
    var chains = parse(selector), at = this.__node;
    for (;;) {
      var row = row_of(at);
      if (!row) return null;
      if (matches_chain(at, chains)) return wrap(at);
      at = row.parent;
    }
  };
  Element.prototype.querySelector = function (selector) {
    return looked_one(this.__node, parse(selector));
  };
  Element.prototype.querySelectorAll = function (selector) {
    return looked(this.__node, parse(selector));
  };
  Element.prototype.contains = function (other) {
    var node = other ? other.__node : undefined;
    if (node === undefined) return false;
    for (;;) {
      if (node === this.__node) return true;
      var row = row_of(node);
      if (!row) return false;
      node = row.parent;
    }
  };
  // --- The tree, written ------------------------------------------------------------------------
  //
  // These are the four a page builds a document with. Each one takes the node or nodes it was given
  // and hands them to `put` or `take`, which work out whether the engine has heard of them yet — so
  // the same call builds an element that has never been anywhere and moves one that has.

  /// An element, or a text node, put in as the last child. The node itself is handed back rather
  /// than nothing, which is what makes `parent.appendChild(make('li')).textContent = 'x'` a thing
  /// a page can write.
  Element.prototype.appendChild = function (child) {
    var node = child ? child.__node : undefined;
    if (node === undefined) throw new TypeError('appendChild wants a node of this document');
    put(this.__node, node, undefined);
    return child;
  };
  /// The variadic `ParentNode.append` form. Strings become text nodes just as they do in a DOM;
  /// elements and text nodes go through the same insertion path as `appendChild`.
  Element.prototype.append = function () {
    for (var i = 0; i < arguments.length; i++) {
      var child = arguments[i];
      if (child && child.__node !== undefined) this.appendChild(child);
      else this.appendChild(globalThis.document.createTextNode(text(child)));
    }
  };
  /// A node put in front of `before`, which is how a page puts something at the head of a list.
  Element.prototype.insertBefore = function (child, before) {
    var node = child ? child.__node : undefined;
    if (node === undefined) throw new TypeError('insertBefore wants a node of this document');
    var where = before && before.__node !== undefined ? before.__node : undefined;
    put(this.__node, node, where);
    return child;
  };
  /// A child taken out. It is handed back rather than dropped, so that a page can put it somewhere
  /// else — which is what moving a node means here, there being no `move` of its own.
  Element.prototype.removeChild = function (child) {
    var node = child ? child.__node : undefined;
    if (node === undefined) throw new TypeError('removeChild wants a node of this document');
    take(this.__node, node);
    return child;
  };
  /// Remove this element from its parent. A detached element has nothing to take, which makes
  /// repeated cleanup harmless; webpack's script loader uses this after its load or error event.
  Element.prototype.remove = function () {
    var row = row_of(this.__node);
    if (!row || row.parent === NO_NODE) return;
    take(row.parent, this.__node);
  };
  /// One child for another, in the same place. The new node takes the old one's *position* rather
  /// than going to the end of the list, which is what `replace` has ever meant — a list that grew a
  /// new entry at the bottom every time something was swapped for it would be a list in the wrong
  /// order, and a page reading `firstChild` back would be reading the wrong end of it.
  Element.prototype.replaceChild = function (fresh, old) {
    var node = fresh ? fresh.__node : undefined;
    var gone = old ? old.__node : undefined;
    if (node === undefined || gone === undefined) {
      throw new TypeError('replaceChild wants two nodes of this document');
    }
    // In front of the one being replaced, and then the one being replaced goes: the two together
    // leave the new node standing exactly where the old one stood.
    put(this.__node, node, gone);
    take(this.__node, gone);
    return old;
  };
  /// An attribute, written as the page named it and lowercased the way HTML lowercases them.
  Element.prototype.setAttribute = function (name, value) {
    write_attr(this.__node, String(name).toLowerCase(), text(value));
  };
  /// An attribute taken away — the only way to say the opposite of a flag, `checked` and `selected`
  /// meaning *present*.
  Element.prototype.removeAttribute = function (name) {
    write_unattr(this.__node, String(name).toLowerCase());
  };
  Element.prototype.hasChildNodes = function () {
    var r = row_of(this.__node);
    if (!r) return false;
    if (r.children.length > 0 || r.text.length > 0) return true;
    var m = made.get(this.__node);
    return !!(m && (m.text.length > 0 || m.kids.length > 0));
  };
  // The children a page walks a whole subtree with, text nodes included — `children` above is the
  // elements only, which is what a page counting boxes wants and what `childNodes` is not.
  Object.defineProperties(Element.prototype, {
    childNodes: { get: function () {
      var r = row_of(this.__node);
      if (!r) return [];
      var out = [];
      var m = made.get(this.__node);
      // A made element's own words are one node of the description's rather than a new node per
      // reading: a page that walked `firstChild` twice would otherwise be handed two nodes that were
      // never the same node, and `contains` between them would answer false about a node it had just
      // been given.
      if (m && m.text !== '') {
        if (!m.words) {
          m.words = globalThis.document.createTextNode(m.text);
          // Standing inside the element whose words they are, which is what makes
          // `el.contains(el.firstChild)` the answer a DOM gives rather than `false` about a node the
          // page was just handed.
          let standing = made.get(m.words.__node);
          if (standing) standing.parent = this.__node;
        }
        out.push(m.words);
      }
      for (var i = 0; i < r.children.length; i++) out.push(wrap(r.children[i]));
      return out;
    } },
    firstChild: { get: function () {
      var list = this.childNodes;
      return list.length ? list[0] : null;
    } },
    lastChild: { get: function () {
      var list = this.childNodes;
      return list.length ? list[list.length - 1] : null;
    } }
  });
  // Listening — the one thing an element here offers that is not read out of the table the engine sent.
  // A page hangs a function on an element and the engine brings the event to it when something happens.
  // `capture` and `once` are honoured and `passive` is accepted and means nothing; the third argument of
  // `removeEventListener` is taken and set down again, because a listener is found here by the function
  // it is and the type it was hung under, and by nothing else.
  Element.prototype.addEventListener = function (type, fn, options) {
    hear(this.__node, type, fn, options);
  };
  Element.prototype.removeEventListener = function (type, fn, options) {
    forget(this.__node, type, fn);
  };
  Element.prototype.dispatchEvent = function (event) {
    return dispatch(event, this.__node);
  };
  Element.prototype.toString = function () {
    var r = row_of(this.__node);
    return r ? '[element ' + r.tag + ']' : '[element]';
  };
  // --- Making ------------------------------------------------------------------------------------
  //
  // An element a page makes is a description until something puts it somewhere, and this is where
  // the description starts. The number comes from the realm rather than from the document, because
  // the document's own node ids are the engine's to hand out and this side cannot know the next
  // one; what the element becomes, and when, is settled by `put` the first time anything places it.
  var make = function (tag, kind) {
    read();
    var node = __fritsMake();
    made.set(node, {
      tag: tag,
      kind: kind,
      text: '',
      attrs: {},
      kids: [],
      parent: undefined,
      built: false
    });
    // Filed as the object this element already is, so that an element read back out of the document
    // is the same object the page was handed rather than a second one that happens to agree. Without
    // this, `el === document.querySelector(…)` would be false about an element the page is holding,
    // and `contains` would answer false about a node it had just been given.
    var object = new Element(node);
    given.set(node, object);
    return object;
  };
  // A tag, lowercased and trimmed the way HTML lowercases them, and refused if it is not one. An
  // empty tag would be an element with no name, which no page means and no engine can place.
  var tag_of = function (tag) {
    var named = String(tag).trim().toLowerCase();
    if (named === '') throw new TypeError('createElement wants a tag name');
    return named;
  };

  globalThis.document = {
    get cookie() { return __fritsCookie(); },
    set cookie(v) { __fritsSetCookie(text(v)); },
    get URL() { return __fritsUrl(); },
    get documentURI() { return __fritsUrl(); },
    // The address a relative one is read against. There is no `<base>` handling here — the engine
    // resolves a document's own addresses against the document's own address, and this is the same
    // answer rather than a second one a page could be misled by.
    get baseURI() { return __fritsUrl(); },
    get title() { return __fritsTitle(); },
    set title(v) { __fritsSetTitle(text(v)); },
    get forms() { return named_items(by_tag('form')); },
    get readyState() { return state; },
    get characterSet() { return 'UTF-8'; },
    get compatibility() { return 'CSS1Compat'; },
    // The three elements a page reaches for without looking, found by tag in the document the
    // engine sent rather than remembered anywhere — a fragment with no `<body>` in it answers
    // `null`, which is what the document is.
    get documentElement() { read(); return order.length ? wrap(order[0]) : null; },
    get body() { return by_first('body'); },
    get head() { return by_first('head'); },
    // An element, made and not yet anywhere. Nothing about it reaches the document until something
    // puts it there, which is what lets a page build a whole subtree and throw most of it away
    // without the document ever hearing of the parts it did not keep.
    createElement: function (tag) { return make(tag_of(tag), 1); },
    // A run of words. `nodeType` is 3 rather than 1, and it has no children of its own — which is
    // the whole of what a text node is, and the reason `appendChild(document.createTextNode(x))` is
    // how a page puts words into an element it is building.
    createTextNode: function (words) {
      var node = make('', 3);
      node.textContent = text(words);
      return node;
    },
    getElementById: function (id) { return by_id(text(id)); },
    getElementsByTagName: function (name) { return by_tag(text(name).toLowerCase()); },
    getElementsByClassName: function (names) { return by_class(text(names)); },
    querySelector: function (selector) { return looked_one(undefined, parse(selector)); },
    querySelectorAll: function (selector) { return looked(undefined, parse(selector)); },
    referrer: '',
    hidden: false,
    addEventListener: on,
    removeEventListener: off,
    dispatchEvent: function (event) { return dispatch(event, NO_NODE); },
    hasFocus: function () { return true; }
  };

  globalThis.navigator = {
    get userAgent() { return __fritsUserAgent(); },
    appCodeName: 'Mozilla', appName: 'Netscape', appVersion: '', platform: 'MacIntel',
    vendor: '', product: 'Gecko', cookieEnabled: true, onLine: true, doNotTrack: null,
    hardwareConcurrency: 4, maxTouchPoints: 0, language: 'en-US', languages: ['en-US'],
    sendBeacon: function () { return false; },
    javaEnabled: function () { return false; }
  };

  globalThis.addEventListener = on;
  globalThis.removeEventListener = off;
  // A page can send an event of its own to the window, document or an element. The same dispatcher
  // settles its listeners and answers whether anybody objected; script-created events are not
  // trusted, and a cancelable one can be refused just like an engine-generated one.
  globalThis.dispatchEvent = function (event) {
    return dispatch(event, NO_NODE);
  };
  // The engine runs these at the two moments they mean: the first when the document's own scripts
  // have all run, the second when everything the document named has come back. Split in two
  // because a page's images are not a reason to hold up its `DOMContentLoaded`. The state moves
  // first: a listener that asks what the document is doing while it is being told should get the
  // answer the specification gives it.
  globalThis.__fritsReady = function () {
    state = 'interactive';
    fire('DOMContentLoaded');
  };

  globalThis.__fritsLoad = function () {
    state = 'complete';
    fire('load');
  };

  // Dialogues this browser has no window for. The words still reach the console, which is where a
  // page's message belongs when nobody is there to answer it.
  globalThis.alert = function (m) { __fritsConsole(1, 'alert: ' + text(m)); };
  globalThis.confirm = function (m) { __fritsConsole(1, 'confirm: ' + text(m)); return false; };
  globalThis.prompt = function (m) { __fritsConsole(1, 'prompt: ' + text(m)); return null; };

  globalThis.window = globalThis;
  globalThis.self = globalThis;
  globalThis.top = globalThis;
  globalThis.parent = globalThis;
  globalThis.frames = globalThis;
  globalThis.frameElement = null;
  globalThis.length = 0;
  // Two kinds of address are worth telling apart at the window: `location`, which is the one this
  // document was reached by and can be left, and `URL`, which is an address a page is only holding.
  globalThis.URL = URL;
  globalThis.URLSearchParams = URLSearchParams;
})();

