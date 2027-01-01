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
  globalThis.queueMicrotask = function (fn) { __fritsQueueMicrotask(fn); };

  var t0 = Date.now();
  globalThis.performance = { now: function () { return Date.now() - t0; }, timeOrigin: t0 };

  var performance_entries = [];
  var performance_observers = [];
  var performance_schedule_observer = function (observer) {
    observer.__scheduled = true;
    queueMicrotask(function () {
      observer.__scheduled = false;
      if (!observer.__pending.length) return;
      var records = observer.__pending.splice(0, observer.__pending.length);
      records.getEntries = function () { return this.slice(); };
      try { observer.__callback.call(observer, records, observer); }
      catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
    });
  };
  var performance_notify = function (entry) {
    performance_entries.push(entry);
    for (var i = 0; i < performance_observers.length; i++) {
      var observer = performance_observers[i];
      if (observer.__types.indexOf(entry.entryType) < 0) continue;
      observer.__pending.push(entry);
      if (!observer.__scheduled) performance_schedule_observer(observer);
    }
  };
  function PerformanceObserver(callback) {
    if (typeof callback !== 'function') throw new TypeError('PerformanceObserver wants a callback');
    this.__callback = callback;
    this.__types = [];
    this.__pending = [];
    this.__scheduled = false;
  }
  PerformanceObserver.supportedEntryTypes = ['mark', 'measure'];
  PerformanceObserver.prototype.observe = function (options) {
    options = options || {};
    var types = options.entryTypes || (options.type ? [options.type] : []);
    for (var i = 0; i < types.length; i++) {
      if (PerformanceObserver.supportedEntryTypes.indexOf(types[i]) < 0) {
        throw new TypeError('Unsupported performance entry type: ' + types[i]);
      }
      if (this.__types.indexOf(types[i]) < 0) this.__types.push(types[i]);
    }
    if (performance_observers.indexOf(this) < 0) performance_observers.push(this);
  };
  PerformanceObserver.prototype.takeRecords = function () {
    return this.__pending.splice(0, this.__pending.length);
  };
  PerformanceObserver.prototype.disconnect = function () {
    var at = performance_observers.indexOf(this);
    if (at >= 0) performance_observers.splice(at, 1);
    this.__pending = [];
  };
  globalThis.PerformanceObserver = PerformanceObserver;
  globalThis.performance.getEntries = function () { return performance_entries.slice(); };
  globalThis.performance.getEntriesByType = function (type) {
    return performance_entries.filter(function (entry) { return entry.entryType === type; });
  };
  globalThis.performance.getEntriesByName = function (name, type) {
    return performance_entries.filter(function (entry) {
      return entry.name === String(name) && (type === undefined || entry.entryType === type);
    });
  };
  globalThis.performance.mark = function (name, options) {
    var entry = { name: String(name), entryType: 'mark', startTime: globalThis.performance.now(),
      duration: 0, detail: options && options.detail !== undefined ? options.detail : null,
      toJSON: function () { return { name: this.name, entryType: this.entryType,
        startTime: this.startTime, duration: this.duration }; } };
    performance_notify(entry);
    return entry;
  };
  globalThis.performance.measure = function (name, start, end) {
    var start_time = 0, end_time = globalThis.performance.now();
    if (typeof start === 'string') {
      var marks = globalThis.performance.getEntriesByName(start, 'mark');
      if (!marks.length) throw new DOMException('The start mark does not exist.', 'SyntaxError');
      start_time = marks[marks.length - 1].startTime;
    } else if (start && typeof start === 'object') {
      start_time = start.start !== undefined ? Number(start.start) : 0;
      end = start.end;
    } else if (start !== undefined) start_time = Number(start);
    if (end !== undefined) {
      if (typeof end === 'string') {
        var ends = globalThis.performance.getEntriesByName(end, 'mark');
        if (!ends.length) throw new DOMException('The end mark does not exist.', 'SyntaxError');
        end_time = ends[ends.length - 1].startTime;
      } else end_time = Number(end);
    }
    var entry = { name: String(name), entryType: 'measure', startTime: start_time,
      duration: Math.max(0, end_time - start_time), toJSON: function () {
        return { name: this.name, entryType: this.entryType, startTime: this.startTime,
          duration: this.duration };
      } };
    performance_notify(entry);
    return entry;
  };
  globalThis.performance.clearMarks = function (name) {
    performance_entries = performance_entries.filter(function (entry) {
      return entry.entryType !== 'mark' || (name !== undefined && entry.name !== String(name));
    });
  };
  globalThis.performance.clearMeasures = function (name) {
    performance_entries = performance_entries.filter(function (entry) {
      return entry.entryType !== 'measure' || (name !== undefined && entry.name !== String(name));
    });
  };
  globalThis.requestIdleCallback = function (callback, options) {
    if (typeof callback !== 'function') throw new TypeError('requestIdleCallback wants a function');
    var started = Date.now(), timeout = options && Number(options.timeout);
    var timed = isFinite(timeout) && timeout >= 0;
    return schedule(function () {
      callback({ didTimeout: timed && Date.now() - started >= timeout,
        timeRemaining: function () { return Math.max(0, 50 - (Date.now() - started)); } });
    }, timed ? timeout : 0, false);
  };
  globalThis.cancelIdleCallback = function (id) { dismiss(id); };

  // Boa's Date has the clock operations but not the locale options used by page bundles. Keep the
  // native answer for other zones and implement the unambiguous UTC/CET forms used by those bundles.
  var native_to_locale_time_string = Date.prototype.toLocaleTimeString;
  Date.prototype.toLocaleTimeString = function (locales, options) {
    options = options || {};
    var zone = options.timeZone;
    var utc = zone === 'UTC' || zone === 'Etc/UTC';
    var cet = zone === 'CET';
    if (zone && !utc && !cet) {
      return typeof native_to_locale_time_string === 'function'
        ? native_to_locale_time_string.call(this, locales, options) : this.toString();
    }
    if (options.hour === undefined && options.minute === undefined && options.second === undefined) {
      return typeof native_to_locale_time_string === 'function'
        ? native_to_locale_time_string.call(this, locales, options) : this.toString();
    }
    var date = cet ? new Date(this.getTime() + 3600000) : this;
    var hour = utc || cet ? date.getUTCHours() : date.getHours();
    var minute = utc || cet ? date.getUTCMinutes() : date.getMinutes();
    var second = utc || cet ? date.getUTCSeconds() : date.getSeconds();
    var pad = function (value) { return String(value).padStart(2, '0'); };
    var parts = [];
    if (options.hour !== undefined) parts.push(options.hour === '2-digit' ? pad(hour) : String(hour));
    if (options.minute !== undefined) parts.push(pad(minute));
    if (options.second !== undefined) parts.push(pad(second));
    var result = parts.join(':');
    if (options.hour12) {
      var suffix = hour >= 12 ? 'PM' : 'AM';
      hour = hour % 12 || 12;
      if (options.hour !== undefined) {
        result = (options.hour === '2-digit' ? pad(hour) : String(hour)) + result.slice(result.indexOf(':'));
      }
      result += ' ' + suffix;
    }
    return result;
  };

  // The window's dimensions and media queries belong to the page the engine is running, not to a
  // constant in this realm. Read them through the native on every access: a resize between two
  // scripts must be visible to both `innerWidth` and an existing MediaQueryList.
  var media_state = function () { return __fritsMedia(); };
  Object.defineProperties(globalThis, {
    innerWidth: { get: function () { return media_state().width; }, enumerable: true },
    innerHeight: { get: function () { return media_state().height; }, enumerable: true },
    devicePixelRatio: { get: function () { return media_state().dppx; }, enumerable: true },
    scrollX: { get: function () { return __fritsViewport().scrollX; }, enumerable: true },
    scrollY: { get: function () { return __fritsViewport().scrollY; }, enumerable: true },
    pageXOffset: { get: function () { return __fritsViewport().scrollX; }, enumerable: true },
    pageYOffset: { get: function () { return __fritsViewport().scrollY; }, enumerable: true }
  });
  var media_queries = [];
  var media_listen = function (list, type, fn, options) {
    if (text(type) !== 'change' ||
        (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function'))) return;
    for (var i = 0; i < list.__listeners.length; i++) {
      if (list.__listeners[i].fn === fn) return;
    }
    list.__listeners.push({ fn: fn, once: !!(options && options.once) });
    refresh_intersection_watch();
  };
  var media_forget = function (list, type, fn) {
    if (text(type) !== 'change') return;
    for (var i = 0; i < list.__listeners.length; i++) {
      if (list.__listeners[i].fn === fn) { list.__listeners.splice(i, 1); break; }
    }
    refresh_intersection_watch();
  };
  globalThis.matchMedia = function (query) {
    var mediaQuery = text(query);
    var list = {
      media: mediaQuery,
      __listeners: [],
      __matches: __fritsMatchMedia(mediaQuery),
      get matches() { return __fritsMatchMedia(mediaQuery); },
      addEventListener: function (type, fn, options) { media_listen(list, type, fn, options); },
      removeEventListener: function (type, fn) { media_forget(list, type, fn); },
      addListener: function (fn) { media_listen(list, 'change', fn, false); },
      removeListener: function (fn) { media_forget(list, 'change', fn); },
      onchange: null
    };
    media_queries.push(list);
    return list;
  };
  // The engine already ticks for geometry observers. A media query joins that tick only while it
  // has a listener; no timer or polling loop is needed, and a callback runs only on a real change.
  var update_media_queries = function () {
    for (var i = 0; i < media_queries.length; i++) {
      var list = media_queries[i];
      if (!list.__listeners.length) continue;
      var matches = __fritsMatchMedia(list.media);
      if (matches === list.__matches) continue;
      list.__matches = matches;
      var event = {
        type: 'change', media: list.media, matches: matches,
        target: list, currentTarget: list, bubbles: false, cancelable: false
      };
      var listeners = list.__listeners.slice();
      for (var j = 0; j < listeners.length; j++) {
        var held = listeners[j];
        if (held.once) media_forget(list, 'change', held.fn);
        try {
          if (typeof held.fn === 'function') held.fn.call(list, event);
          else held.fn.handleEvent(event);
        } catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
      }
      if (typeof list.onchange === 'function') {
        try { list.onchange.call(list, event); }
        catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
      }
    }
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

  // Binary strings are sequences of bytes, not UTF-8 text. The native codec keeps that distinction
  // explicit: atob returns one code point per decoded byte, and btoa accepts only code points 0–255.
  globalThis.atob = function (value) { return __fritsAtob(value); };
  globalThis.btoa = function (value) { return __fritsBtoa(value); };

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
  Event.prototype.initEvent = function (type, bubbles, cancelable) {
    this.type = String(type);
    this.bubbles = !!bubbles;
    this.cancelable = !!cancelable;
    this.composed = false;
    this._propagationStopped = false;
    this._immediatePropagationStopped = false;
  };
  var CustomEvent = function (type, init) {
    if (!(this instanceof CustomEvent)) return new CustomEvent(type, init);
    Event.call(this, type, init);
    this.detail = init && init.detail !== undefined ? init.detail : null;
  };
  CustomEvent.prototype = Object.create(Event.prototype);
  CustomEvent.prototype.constructor = CustomEvent;
  var MouseEvent = function (type, init) {
    if (!(this instanceof MouseEvent)) return new MouseEvent(type, init);
    init = init || {};
    Event.call(this, type, init);
    this.view = init.view === undefined ? null : init.view;
    this.detail = init.detail === undefined ? 0 : Number(init.detail);
    this.screenX = init.screenX === undefined ? 0 : Number(init.screenX);
    this.screenY = init.screenY === undefined ? 0 : Number(init.screenY);
    this.clientX = init.clientX === undefined ? 0 : Number(init.clientX);
    this.clientY = init.clientY === undefined ? 0 : Number(init.clientY);
    this.ctrlKey = !!init.ctrlKey;
    this.shiftKey = !!init.shiftKey;
    this.altKey = !!init.altKey;
    this.metaKey = !!init.metaKey;
    this.button = init.button === undefined ? 0 : Number(init.button);
    this.buttons = init.buttons === undefined ? 0 : Number(init.buttons);
    this.relatedTarget = init.relatedTarget === undefined ? null : init.relatedTarget;
  };
  MouseEvent.prototype = Object.create(Event.prototype);
  MouseEvent.prototype.constructor = MouseEvent;
  var PointerEvent = function (type, init) {
    if (!(this instanceof PointerEvent)) return new PointerEvent(type, init);
    init = init || {};
    MouseEvent.call(this, type, init);
    this.pointerId = init.pointerId === undefined ? 0 : Number(init.pointerId);
    this.width = init.width === undefined ? 1 : Number(init.width);
    this.height = init.height === undefined ? 1 : Number(init.height);
    this.pressure = init.pressure === undefined ? 0 : Number(init.pressure);
    this.tangentialPressure = init.tangentialPressure === undefined ? 0 : Number(init.tangentialPressure);
    this.tiltX = init.tiltX === undefined ? 0 : Number(init.tiltX);
    this.tiltY = init.tiltY === undefined ? 0 : Number(init.tiltY);
    this.twist = init.twist === undefined ? 0 : Number(init.twist);
    this.pointerType = init.pointerType === undefined ? '' : String(init.pointerType);
    this.isPrimary = !!init.isPrimary;
  };
  PointerEvent.prototype = Object.create(MouseEvent.prototype);
  PointerEvent.prototype.constructor = PointerEvent;
  globalThis.Event = Event;
  globalThis.MouseEvent = MouseEvent;
  globalThis.PointerEvent = PointerEvent;
  globalThis.CustomEvent = CustomEvent;
  var MessageEvent = function (type, init) {
    if (!(this instanceof MessageEvent)) return new MessageEvent(type, init);
    init = init || {};
    Event.call(this, type, init);
    this.data = init.data === undefined ? null : init.data;
    this.origin = init.origin === undefined ? '' : String(init.origin);
    this.lastEventId = init.lastEventId === undefined ? '' : String(init.lastEventId);
    this.source = init.source === undefined ? null : init.source;
    this.ports = init.ports || [];
  };
  MessageEvent.prototype = Object.create(Event.prototype);
  MessageEvent.prototype.constructor = MessageEvent;
  globalThis.MessageEvent = MessageEvent;

  function DataTransfer() {
    this.__data = {};
    this.types = [];
    this.files = [];
    this.items = [];
  }
  DataTransfer.prototype.setData = function (format, data) {
    format = String(format).toLowerCase();
    this.__data[format] = String(data);
    if (this.types.indexOf(format) < 0) this.types.push(format);
  };
  DataTransfer.prototype.getData = function (format) {
    format = String(format).toLowerCase();
    return Object.prototype.hasOwnProperty.call(this.__data, format) ? this.__data[format] : '';
  };
  DataTransfer.prototype.clearData = function (format) {
    if (format === undefined) {
      this.__data = {};
      this.types = [];
      return;
    }
    format = String(format).toLowerCase();
    delete this.__data[format];
    var at = this.types.indexOf(format);
    if (at >= 0) this.types.splice(at, 1);
  };
  function ClipboardEvent(type, init) {
    if (!(this instanceof ClipboardEvent)) return new ClipboardEvent(type, init);
    Event.call(this, type, init);
    this.clipboardData = init && init.clipboardData !== undefined ? init.clipboardData : null;
  }
  ClipboardEvent.prototype = Object.create(Event.prototype);
  ClipboardEvent.prototype.constructor = ClipboardEvent;
  globalThis.DataTransfer = DataTransfer;
  globalThis.ClipboardEvent = ClipboardEvent;

  // --- What the page hears when something happens ----------------------------------------------
  //
  // The engine is the only thing that knows a pointer was released or a key pressed, so it supplies
  // those events and their target. A page can dispatch its own Event through the same path; everything
  // after that is settled in here, where a listener is still a function that can be called.
  //
  // Listeners live by the node they were hung on. Document and window entries share `listeners` for
  // dispatch order, but each entry keeps its owner so `currentTarget` and `this` still name the object
  // it was registered on. The document is the last stop an event makes. An event goes down the tree
  // first, outermost element first, because that is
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

  var listeners = {};           // shared dispatch order; entries carry their document/window owner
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
  var hear = function (node, type, fn, options, owner) {
    if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
    var where;
    if (node === NO_NODE) where = listeners;
    else {
      where = on_element.get(node);
      if (!where) { where = {}; on_element.set(node, where); }
    }
    var list = where[text(type)] = where[text(type)] || [];
    list.push({ fn: fn, capture: wants(options, 'capture'), once: wants(options, 'once'),
      owner: owner || (node === NO_NODE ? 'document' : node) });
  };
  var forget = function (node, type, fn, owner) {
    var where = heard_by(node), list = where && where[text(type)];
    if (!list) return;
    for (var i = 0; i < list.length; i++) {
      if (list[i].fn === fn && (owner === undefined || list[i].owner === owner)) {
        list.splice(i, 1); return;
      }
    }
  };
  var on = function (type, fn, options, owner) { hear(NO_NODE, type, fn, options, owner); };
  var off = function (type, fn, owner) { forget(NO_NODE, type, fn, owner); };
  var document_on = function (type, fn, options) { on(type, fn, options, 'document'); };
  var document_off = function (type, fn) { off(type, fn, 'document'); };
  var window_on = function (type, fn, options) { on(type, fn, options, 'window'); };
  var window_off = function (type, fn) { off(type, fn, 'window'); };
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
  var upon = NO_NODE, upon_owner = 'document', down = false;
  var upon_target = function (node) { return node === NO_NODE ? globalThis : wrap(node); };
  var current_target = function (node, owner) {
    if (node !== NO_NODE) return wrap(node);
    return owner === 'window' ? globalThis : globalThis.document;
  };

  // The engine's way in. `row` is what happened as the engine could say it — a type, the node it
  // happened to, and the fields of that kind of happening — and what comes back is the one thing the
  // engine has to learn from a page: whether it refuses to let the engine do what the event was heading
  // for.
  // Avoid turning the whole document into Boa rows for an event nobody can
  // hear. The engine supplies the event path when it can; without one, fall
  // back to checking all element listeners conservatively. Document/window
  // listeners matter only in the phase the dispatcher will actually visit.
  var event_has_listeners = function (type, travels, hit, path) {
    var list = listeners[type];
    if (list && list.length) {
      if (travels || hit === NO_NODE) return true;
      for (var i = 0; i < list.length; i++) {
        if (list[i].capture) return true;
      }
    }
    var found = false;
    var contains_hit = hit === NO_NODE;
    if (path && path.length) {
      for (var i = 0; i < path.length; i++) {
        if (path[i] === hit) contains_hit = true;
        var where = on_element.get(path[i]), held = where && where[type];
        if (!held) continue;
        for (var j = 0; j < held.length; j++) {
          if (held[j].capture || travels || path[i] === hit) return true;
        }
      }
    }
    if (contains_hit) return false;
    // A detached target or a caller without a path cannot be matched against
    // the live tree here. Keep the old conservative answer in that case.
    on_element.forEach(function (where) {
      if (found) return;
      var held = where[type];
      if (held && held.length) found = true;
    });
    return found;
  };
  globalThis.__fritsHasListeners = function (type, node, bubbles, path) {
    return event_has_listeners(
      text(type),
      bubbles === undefined ? true : !!bubbles,
      typeof node === 'number' ? node : NO_NODE,
      path
    );
  };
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
      get currentTarget() { return current_target(upon, upon_owner); },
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
        currentTarget: { configurable: true, get: function () { return current_target(upon, upon_owner); } },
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
        if (held.once) forget(node, type, held.fn, held.owner);
        upon_owner = held.owner || (node === NO_NODE ? 'document' : 'element');
        try {
          if (typeof held.fn === 'function') held.fn.call(current_target(node, held.owner), event);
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
  // The document's own lifecycle events have no observable event object when nobody listens.
  // Avoid the dispatch's DOM refresh in that case; the caller still updates readyState first.
  var fire_document = function (type) {
    if (!event_has_listeners(type, true, NO_NODE, [])) return false;
    return fire(type, false);
  };
  var dispatch = function (event, node) {
    if (!event || !event.type) return true;
    return !fire(event.type, event.cancelable, event, node);
  };

  // A same-document History write is applied by the engine after the script returns. These three
  // overrides make the write visible immediately to code in that script; __fritsForget clears them
  // on the next request, when the engine's snapshot includes the applied entry.
  var history_url_override = null;
  var history_state_override = null;
  var history_length_override = null;
  var current_url = function () {
    return history_url_override === null ? __fritsUrl() : history_url_override;
  };

  // `location`, read out of the address the engine holds rather than stored anywhere, so it cannot
  // disagree with the document the next script belongs to.
  var split = function () {
    var m = /^([a-zA-Z][a-zA-Z0-9+\-.]*:)?\/\/([^/?#]*)([^?#]*)(\?[^#]*)?(#[\s\S]*)?$/.exec(current_url()) || [];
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
    get href() { return current_url(); },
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
    toString: function () { return current_url(); }
  };
  // A getter, so that `location = "…"` is a navigation rather than the replacing of an object no
  // page is allowed to replace.
  Object.defineProperty(globalThis, 'location', {
    get: function () { return location; },
    set: function (v) { __fritsNavigate(text(v)); },
    enumerable: true
  });

  // Session history for the one window in this realm. The engine owns the entries; this object
  // owns only the optimistic view needed by code that writes and reads in the same script. State
  // crosses the thread as JSON (the plain objects routers use), never as a Boa value.
  var history_parse = function (raw) {
    try { return JSON.parse(raw || 'null'); }
    catch (e) { return null; }
  };
  var history_length_value = function () {
    if (history_length_override !== null) return history_length_override;
    return Math.max(1, Number(__fritsHistoryLength()) || 0);
  };
  var history_write = function (state, url, replace) {
    var base = new URL(current_url());
    var target = new URL(url === undefined || url === null ? base.href : String(url), base.href);
    if (target.origin !== base.origin) {
      throw new DOMException('A history state cannot cross origins.', 'SecurityError');
    }
    var json;
    try { json = JSON.stringify(state); }
    catch (e) { throw new DOMException('The history state could not be cloned.', 'DataCloneError'); }
    if (json === undefined) json = 'null';
    history_state_override = json;
    history_url_override = target.href;
    if (!replace) history_length_override = history_length_value() + 1;
    __fritsHistoryNavigate(target.href, json, replace);
  };
  var history = {
    get state() {
      return history_parse(history_state_override === null ? __fritsHistoryState() : history_state_override);
    },
    get length() { return history_length_value(); },
    scrollRestoration: 'auto',
    pushState: function (state, title, url) { history_write(state, url, false); },
    replaceState: function (state, title, url) { history_write(state, url, true); },
    go: function (delta) { __fritsHistoryGo(Number(delta) || 0); },
    back: function () { this.go(-1); },
    forward: function () { this.go(1); }
  };
  Object.defineProperty(globalThis, 'history', { value: history, enumerable: true });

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

  // Form data is a small ordered collection of name/value pairs. The beacon API in this realm
  // currently declines to send it, but scripts still use FormData to assemble that payload and
  // other APIs may inspect it, so keep the collection real rather than hiding the constructor.
  function FormData(form) {
    if (!(this instanceof FormData)) throw new TypeError('FormData must be constructed with new');
    this.__pairs = [];
    if (form === undefined) return;
    if (!form || form.nodeName !== 'FORM') throw new TypeError('FormData wants a form');
    var controls = form.querySelectorAll('input,select,textarea');
    for (var i = 0; i < controls.length; i++) {
      var control = controls[i], name = control.getAttribute('name');
      if (!name || control.hasAttribute('disabled')) continue;
      var type = String(control.getAttribute('type') || '').toLowerCase();
      if ((type === 'checkbox' || type === 'radio') && !control.checked) continue;
      if (control.nodeName === 'SELECT') {
        var options = control.options;
        for (var j = 0; j < options.length; j++) {
          if (options[j].selected) this.append(name, options[j].value);
        }
      } else {
        this.append(name, control.value);
      }
    }
  }
  FormData.prototype.append = function (name, value) {
    this.__pairs.push([String(name), String(value)]);
  };
  FormData.prototype.set = function (name, value) {
    name = String(name);
    this.delete(name);
    this.append(name, value);
  };
  FormData.prototype.get = function (name) {
    name = String(name);
    for (var i = 0; i < this.__pairs.length; i++) {
      if (this.__pairs[i][0] === name) return this.__pairs[i][1];
    }
    return null;
  };
  FormData.prototype.getAll = function (name) {
    name = String(name);
    var out = [];
    for (var i = 0; i < this.__pairs.length; i++) {
      if (this.__pairs[i][0] === name) out.push(this.__pairs[i][1]);
    }
    return out;
  };
  FormData.prototype.has = function (name) { return this.get(name) !== null; };
  FormData.prototype.delete = function (name) {
    name = String(name);
    this.__pairs = this.__pairs.filter(function (pair) { return pair[0] !== name; });
  };
  FormData.prototype.entries = function () { return walked(this.__pairs.slice()); };
  FormData.prototype.keys = function () {
    return walked(this.__pairs.map(function (pair) { return pair[0]; }));
  };
  FormData.prototype.values = function () {
    return walked(this.__pairs.map(function (pair) { return pair[1]; }));
  };
  FormData.prototype.forEach = function (callback, thisArg) {
    for (var i = 0; i < this.__pairs.length; i++) {
      callback.call(thisArg, this.__pairs[i][1], this.__pairs[i][0], this);
    }
  };
  FormData.prototype[Symbol.iterator] = FormData.prototype.entries;
  globalThis.FormData = FormData;

  // --- The document, as far as a script can reach ---------------------------------------------
  //
  // The engine sends one row per element — tag, `id`, classes, attributes, text, and where the
  // element sits in the tree — in document order, and only when a script asks for an element. The
  // rows are not the document; they are what the engine has to say about it. A page changes the
  // document by naming what it wants changed, and the change goes back to the engine as an effect
  // rather than being written into these rows, which is what keeps one answer to any question about
  // what an element holds. `innerHTML` writes go to the engine, which owns the fragment parser;
  // unsupported APIs still fail explicitly rather than quietly doing nothing.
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
  var control_states = new WeakMap(); // script-owned state which has no content attribute
  var state_of = function (element) {
    var state = control_states.get(element);
    if (!state) { state = {}; control_states.set(element, state); }
    return state;
  };
  var html_constructors = {}; // standard tag -> its HTML*Element interface
  var html_known = {};        // standard tags whose interface is exactly HTMLElement
  var known = null;  // lazily fetched all-node rows, including text and detached nodes
  var row_list = null; // the native element array behind rows
  var refresh = false, adopted_rows = false, optimistic_text_dirty = false;
  var html_writes = new Map(); // the last fragment written through innerHTML

  // Move every realm-side association when the engine assigns a real node id to a made element.
  // This is separate from reading the document because a script may insert an element and never
  // read the DOM again before its load event arrives; the listener must still follow the node.
  var adopt = function () {
    if (!given) given = new Map();
    if (!made) made = new Map();
    var adopted = __fritsAdopted();
    if (adopted.length) adopted_rows = true;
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
      if (html_writes.has(was)) {
        html_writes.set(now, html_writes.get(was));
        html_writes.delete(was);
      }
    }
    // A fragment can outlive the adoption of its children. Rewrite every remaining temporary
    // parent/child link, not just the wrapper held by the page, so its childNodes stay readable.
    var renumber = new Map();
    for (var i = 0; i < adopted.length; i += 2) renumber.set(adopted[i], adopted[i + 1]);
    var remap = function (node) { return renumber.has(node) ? renumber.get(node) : node; };
    made.forEach(function (description) {
      if (description.parent !== undefined) description.parent = remap(description.parent);
      for (var i = 0; i < description.kids.length; i++) {
        description.kids[i] = remap(description.kids[i]);
      }
      if (description.words) description.words = remap(description.words);
      if (description.content !== undefined) description.content = remap(description.content);
    });
    if (observers) {
      for (var i = 0; i < observers.length; i++) {
        var observations = observers[i].__observations;
        for (var j = 0; j < observations.length; j++) {
          observations[j].target = remap(observations[j].target);
        }
      }
    }
  };
  var read = function () {
    if (rows && !refresh) return;
    adopt();
    var list = __fritsDocument();
    // If the native array is unchanged, neither element rows nor their order moved. Adoption is
    // different: node ids may have changed even when the rows themselves are identical.
    if (rows && list === row_list && !adopted_rows) {
      refresh = false;
      return;
    }
    var changed = list.__fritsChanged;
    var shape_changed = list.__fritsShapeChanged;
    if (rows && !adopted_rows && !shape_changed && changed) {
      // Only the rows rebuilt by the native cache need to replace their map entries.
      for (var j = 0; j < changed.length; j++) {
        var row = list[changed[j]];
        rows.set(row.node, row);
      }
    } else {
      // Missing metadata, membership changes, and reordering use the conservative full rebuild.
      rows = new Map(); order = [];
      for (var j = 0; j < list.length; j++) {
        rows.set(list[j].node, list[j]);
        order.push(list[j].node);
      }
    }
    row_list = list;
    // All-node rows are loaded on demand from here. A new element table can also describe a new
    // set of detached nodes, so old lazy rows must not survive it.
    known = new Map();
    refresh = false;
    adopted_rows = false;
  };
  var known_row = function (node) {
    if (!known) return null;
    var row = known.get(node);
    if (row) return row;
    row = __fritsNode(node);
    if (row) known.set(node, row);
    return row;
  };
  // The rows are the realm's copy of a document the engine owns, and the engine writes into it: a
  // character the reader typed is in the field before the page is told about it, and the reader's place
  // inside a field moves with an arrow key that tells the page nothing at all. Every request marks the
  // view for refresh — which is what `__fritsForget` below is for — and `read` reuses it only when the
  // native table proves that nothing moved. What is *not* dropped is `given` — an element the page holds
  // in a variable is one object for as long as the document lives, and two lookups of the same element
  // still have to be `===` to each other.
  var stale = function () { refresh = true; };
  // The engine's way of saying *look again*. Everything comes in through here — a script, a timer's
  // callback, an event — because the engine may have written into the document since the last of them, and
  // a telling is not the only thing it does. A dispatch goes through it twice over, which costs nothing:
  // the rows are read again at the first element asked for, out of the same page either way.
  globalThis.__fritsForget = function () {
    stale();
    optimistic_text_dirty = false;
    adopt();
    history_url_override = null;
    history_state_override = null;
    history_length_override = null;
  };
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
    var elements = m.kids.filter(function (child) {
      var child_made = made.get(child);
      if (child_made) return (child_made.kind || 1) === 1;
      var row = (rows && rows.get(child)) || known_row(child);
      return !row || (row.kind || 1) === 1;
    });
    return {
      node: node,
      tag: m.tag,
      namespace: m.namespace,
      parent: m.parent === undefined ? NO_NODE : m.parent,
      children: elements,
      childNodes: m.kids,
      kind: m.kind || 1,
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
    if (node === 0) {
      var root = order.length ? rows.get(order[0]) : null;
      return {
        node: 0, tag: '', kind: 9, parent: NO_NODE,
        children: root && (root.parent === 0 || root.parent === NO_NODE) ? [root.node] : [],
        childNodes: root && (root.parent === 0 || root.parent === NO_NODE) ? [root.node] : [],
        id: '', class: [], attrs: {}, text: root ? root.text : '', selection: null
      };
    }
    return rows.get(node) || known_row(node);
  };

  var direct_nodes = function (row) {
    if (row.__canonical_child_nodes && row.childNodes) return row.childNodes;
    return row.childNodes && row.childNodes.length ? row.childNodes : row.children;
  };
  // The engine caches subtree text in each row, but a same-script append, removal, or text write
  // changes the optimistic child links before that cache can be rebuilt. Walk those links only
  // after such a write. Made elements keep their own text separately from their element kids;
  // comments contribute to a comment node's own textContent, but not to an ancestor's text.
  var optimistic_text = function (root) {
    var output = '', stack = [{ node: root, nested: false }], seen = new Set();
    while (stack.length) {
      var frame = stack.pop(), node = frame.node;
      if (seen.has(node)) continue;
      seen.add(node);
      var description = made.get(node), row = row_of(node);
      var kind = row ? (row.kind || 1) : 1;
      if (kind === 3) {
        if (row) output += String(row.text || '');
        continue;
      }
      if (kind === 8 || kind === 10) {
        if (!frame.nested && row) output += String(row.text || '');
        continue;
      }
      var prefix = row ? row.__optimistic_text_prefix : undefined;
      if (prefix !== undefined) output += String(prefix);
      else if (description && kind === 1) output += String(description.text || '');
      var children = row ? direct_nodes(row) : [];
      if (!children.length && !description && row && prefix === undefined) {
        output += String(row.text || '');
      }
      for (var i = children.length - 1; i >= 0; i--) {
        stack.push({ node: children[i], nested: true });
      }
    }
    return output;
  };
  var viewport_of = function () { return __fritsViewport(); };
  var rect_object = function (x, y, width, height) {
    return {
      x: x, y: y, width: width, height: height,
      top: y, left: x, right: x + width, bottom: y + height
    };
  };
  var rect_of = function (node) {
    var raw = __fritsRect(node, geometry_rows());
    if (raw === null) return rect_object(0, 0, 0, 0);
    var viewport = viewport_of();
    return rect_object(raw.x - viewport.scrollX, raw.y - viewport.scrollY, raw.width, raw.height);
  };

  var content_rect_of = function (node) {
    var raw = __fritsRect(node, geometry_rows());
    if (raw === null || !raw.content) return rect_of(node);
    var viewport = viewport_of(), content = raw.content;
    return rect_object(content.x - viewport.scrollX, content.y - viewport.scrollY,
      content.width, content.height);
  };
  var scroll_size_of = function (node) {
    var raw = __fritsRect(node, geometry_rows());
    if (raw === null) return { width: 0, height: 0 };
    return { width: raw.scrollWidth, height: raw.scrollHeight };
  };

  // Image URL reflection and loading state come from different times in the engine's snapshot
  // model. The attribute in `row_of` may already have been written by this script, while the
  // native state still describes the previous request. Comparing the two prevents an old decoded
  // image from being reported as the new source's result.
  var absolute_url = function (raw) {
    var value = String(raw);
    if (value === '') return '';
    try { return new URL(value, current_url()).href; }
    catch (e) { return value; }
  };
  var image_source = function (node) {
    var r = row_of(node);
    return r && holds(r.attrs, 'src') ? absolute_url(r.attrs.src) : '';
  };
  var image_state = function (node) {
    var source = image_source(node), raw = __fritsImage(node);
    if (raw && raw.src === source) return raw;
    return { src: source, naturalWidth: 0, naturalHeight: 0, complete: source === '' };
  };
  var image_dimension = function (element, name) {
    var r = row_of(element.__node);
    if (r && holds(r.attrs, name)) {
      var written = Number(r.attrs[name]);
      return isFinite(written) && written >= 0 ? Math.floor(written) : 0;
    }
    var rect = rect_of(element.__node), rendered = name === 'width' ? rect.width : rect.height;
    if (rendered > 0) return rendered;
    return image_state(element.__node)[name === 'width' ? 'naturalWidth' : 'naturalHeight'];
  };

  // A short-lived journal makes records available to `takeRecords()` in the same script. Each tag
  // is acknowledged by the engine's applied record batch, which prevents a second delivery.
  var mutation_tag_seq = 1;
  var local_mutations = new Map();
  var local_routed = new Set();
  var acknowledged_mutation_through = 0;
  // A made node can be the target of a write in the same script after it has been put into a live
  // tree. Its engine id is not known until the next realm request, but the temporary id is enough
  // for a local record: `adopt` moves the same wrapper when the engine answers.
  var made_in_tree = function (node) {
    var m = made.get(node);
    if (!m || !m.built) return false;
    var at = m.parent, guard = 0;
    while (at !== undefined && at !== NO_NODE && guard++ < 1024) {
      var parent = made.get(at);
      if (!parent) return true;
      if (!parent.built) return false;
      at = parent.parent;
    }
    return false;
  };
  // Unlike made_in_tree, this also requires the non-made ancestors to lead to the document. It is
  // used by document-wide lookups; mutations in a detached live subtree still belong in
  // made_in_tree's observer journal.
  var made_in_document = function (node) {
    var at = node, guard = 0;
    while (typeof at === 'number' && at !== NO_NODE && guard++ < 1024) {
      if (at === 0) return true;
      var description = made.get(at);
      if (description && !description.built) return false;
      var row = row_of(at);
      if (!row) return false;
      if (row.parent === NO_NODE) return at === 0 || rows.has(at);
      at = row.parent;
    }
    return false;
  };
  var next_mutation_tag = function (node) {
    if (!made) read();
    if (!observers || !observers.length) return null;
    if (made.has(node) && !made_in_tree(node)) return null;
    return mutation_tag_seq++;
  };
  var mutation_ancestors_js = function (node) {
    var out = [], row = row_of(node), at = row ? row.parent : NO_NODE;
    while (at !== NO_NODE) {
      out.push(at);
      var parent = row_of(at);
      at = parent ? parent.parent : NO_NODE;
    }
    return out;
  };
  var local_row = function (type, target, added, removed, previous, next, ancestors,
                            attribute, old, tag) {
    return {
      type: type, target: target, addedNodes: added, removedNodes: removed,
      previousSibling: previous, nextSibling: next, ancestors: ancestors,
      attributeName: attribute, oldValue: old, tag: tag
    };
  };
  var queue_local_mutation = function (tag, rows) {
    if (tag === null) return;
    local_mutations.set(tag, rows);
    // Route now, while temporary ids still name the wrappers the page holds. The engine's later
    // tagged batch is only an acknowledgement; it must not route a second copy after adoption.
    local_routed.add(tag);
    for (var i = 0; i < rows.length; i++) route_mutation(rows[i]);
    __fritsMutationTag(tag);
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
    if (!m || m.built || m.kind === 11) return;
    m.built = true;
    __fritsBuild(node, m.kind === 3, m.tag, m.text, m.kind === 8);
    for (var name in m.attrs) __fritsMark(node, name, m.attrs[name]);
    if (m.html !== undefined && m.tag !== 'template') __fritsHtml(node, m.html);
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
    return rows.get(node) || known_row(node) || null;
  };
  var note_attr = function (node, name, value) {
    var m = made.get(node);
    if (m) {
      // A built made node still answers from its description until the engine's adoption arrives.
      m.attrs[name] = value;
      return;
    }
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
    var m = made.get(node);
    if (m) {
      delete m.attrs[name];
      return;
    }
    var r = row_for(node);
    if (!r) return;
    delete r.attrs[name];
    if (name === 'class') r.class = [];
    if (name === 'id') r.id = '';
  };
  var note_text = function (node, text) {
    optimistic_text_dirty = true;
    var m = made.get(node);
    if (m) {
      m.text = text;
      return;
    }
    var r = row_for(node);
    if (r) r.text = text;
  };

  var write_text = function (node, text) {
    var m = made ? made.get(node) : null;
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
    var r = row_of(node);
    m = made.get(node);
    var kind = r ? (r.kind || 1) : 1;
    if (!m && r && kind === 1) delete r.__optimistic_text_prefix;
    // A built made element still falls through to `Text`: its initial text run was created by the
    // engine without a realm id. Live elements and attached character-data nodes journal above;
    // that detached-description case keeps post-effect delivery rather than inventing an identity.
    if (r && observers && observers.length &&
        (!m || ((kind === 3 || kind === 8) && made_in_tree(node)))) {
      if (kind === 3 || kind === 8) {
        // CharacterData changes the existing node rather than replacing it. Give the engine the
        // same tag so its record acknowledges this local one instead of delivering it twice.
        var tag = next_mutation_tag(node);
        if (tag !== null) {
          queue_local_mutation(tag, [local_row('characterData', node, [], [], null, null,
            mutation_ancestors_js(node), null, r.text, tag)]);
        }
        note_text(node, text);
        __fritsWords(node, text);
        return;
      }
      if (kind === 1) {
        // The engine creates text nodes itself for `Text`, so there is no realm id to put in a
        // synchronous record. Use the ordinary create/remove/insert effects instead: the fresh
        // text node already has a temporary id, and each engine record can be acknowledged by tag.
        var old_children = direct_nodes(r).slice();
        if (old_children.length || text !== '') {
          // During this replacement, an empty childNodes list must not fall back to a stale
          // children list. Snapshot legacy rows into childNodes first, then keep both caches in
          // step when the replacement is complete.
          r.childNodes = old_children.slice();
          r.__canonical_child_nodes = true;
          var fresh = null;
          if (text !== '') {
            fresh = globalThis.document.createTextNode(text);
            build(fresh.__node);
          }
          note_text(node, text);
          for (var i = 0; i < old_children.length; i++) take(node, old_children[i]);
          if (fresh) put(node, fresh.__node, undefined);
          var elements = [];
          for (var j = 0; j < r.childNodes.length; j++) {
            var child = row_of(r.childNodes[j]);
            if (child && (child.kind || 1) === 1) elements.push(r.childNodes[j]);
          }
          r.children = elements;
          delete r.__canonical_child_nodes;
          return;
        }
      }
    }
    if (!m && r && kind === 1) {
      // `Text` replaces the engine's children later. Reflect that replacement in the optimistic
      // view now, retaining the new words as a prefix for any nodes appended before adoption.
      r.childNodes = [];
      r.children = [];
      delete r.__canonical_child_nodes;
      r.__optimistic_text_prefix = text;
    }
    note_text(node, text);
    __fritsWords(node, text);
  };

  var write_html = function (node, html) {
    html = String(html);
    html_writes.set(node, html);
    var m = made.get(node);
    if (m && (m.kind === 11 || (m.kind === 1 && m.tag !== 'template'))) {
      if (m.kind === 11) {
        parse_into_fragment(node, html, '');
        return;
      }
      // A made element can be readable long before the engine applies its effects. Parse into the
      // same detached descriptions as Range fragments and insert those nodes normally, so both
      // this script and the engine see one tree. In particular, do not also leave m.html for build:
      // that would parse the same fragment a second time when the element is adopted.
      var old_kids = m.kids.slice();
      if (m.built) __fritsWords(node, '');
      for (var old_i = 0; old_i < old_kids.length; old_i++) {
        var old_kid = made.get(old_kids[old_i]);
        if (old_kid) old_kid.parent = undefined;
      }
      m.kids = [];
      m.text = '';
      m.words = undefined;
      delete m.html;
      var parsed = make_fragment();
      parse_into_fragment(parsed.__node, html, m.tag, m.namespace);
      put(node, parsed.__node, undefined);
      return;
    }
    if (m && !m.built) {
      m.html = html;
      m.text = '';
      m.kids = [];
      if (m.tag === 'template') {
        var content = m.content;
        if (content === undefined) {
          var fragment = make_fragment();
          content = fragment.__node;
          m.content = content;
        }
        parse_into_fragment(content, html, 'template');
      }
      return;
    }
    if (m) m.html = html;
    __fritsHtml(node, html);
  };

  var write_attr = function (node, name, value) {
    var m = made.get(node);
    if (m && !m.built) {
      var old = holds(m.attrs, name) ? m.attrs[name] : null;
      m.attrs[name] = value;
      custom_attribute(node, name, old, value);
      // A detached image still loads. Build it when its source arrives, rather than waiting for
      // an append that may never happen; `build` sends the other attributes with the creation.
      if (m.tag === 'img' && name === 'src') build(node);
      return;
    }
    var r = row_of(node), tag = r ? next_mutation_tag(node) : null;
    if (tag !== null) {
      var old = holds(r.attrs, name) ? r.attrs[name] : null;
      queue_local_mutation(tag, [local_row('attributes', node, [], [], null, null,
        mutation_ancestors_js(node), name, old, tag)]);
    }
    var old = r && holds(r.attrs, name) ? r.attrs[name] : null;
    note_attr(node, name, value);
    custom_attribute(node, name, old, value);
    __fritsMark(node, name, value);
  };

  var write_unattr = function (node, name) {
    var m = made.get(node);
    if (m && !m.built) {
      var old = holds(m.attrs, name) ? m.attrs[name] : null;
      delete m.attrs[name];
      custom_attribute(node, name, old, null);
      return;
    }
    var r = row_of(node), old = r && holds(r.attrs, name) ? r.attrs[name] : null,
        tag = old !== null ? next_mutation_tag(node) : null;
    if (tag !== null) {
      queue_local_mutation(tag, [local_row('attributes', node, [], [], null, null,
        mutation_ancestors_js(node), name, old, tag)]);
    }
    forget_attr(node, name);
    custom_attribute(node, name, old, null);
    __fritsUnmark(node, name);
  };

  var attribute_of = function (element, name) {
    var description = made && made.get(element.__node);
    var attrs = description ? description.attrs : (row_of(element.__node) || {}).attrs;
    return attrs && holds(attrs, name) ? String(attrs[name]) : null;
  };
  var document_design_mode = 'off';
  var content_editable_value = function (element) {
    var value = attribute_of(element, 'contenteditable');
    return value === null ? 'inherit' : value.toLowerCase();
  };

  var initialize_html_interfaces = function () {
  // Standard HTML interfaces are part of the element's identity, not merely its tag name. Keep the
  // mapping here, alongside the wrappers that use it, so parsed and script-created elements agree.
  var html_interfaceNames = (
    'a:HTMLAnchorElement area:HTMLAreaElement audio:HTMLAudioElement base:HTMLBaseElement ' +
    'blockquote:HTMLQuoteElement body:HTMLBodyElement br:HTMLBRElement button:HTMLButtonElement ' +
    'canvas:HTMLCanvasElement caption:HTMLTableCaptionElement col:HTMLTableColElement ' +
    'colgroup:HTMLTableColElement data:HTMLDataElement datalist:HTMLDataListElement ' +
    'del:HTMLModElement details:HTMLDetailsElement dialog:HTMLDialogElement div:HTMLDivElement ' +
    'dl:HTMLDListElement embed:HTMLEmbedElement fieldset:HTMLFieldSetElement figcaption:HTMLElement ' +
    'figure:HTMLElement form:HTMLFormElement ' +
    'h1:HTMLHeadingElement h2:HTMLHeadingElement h3:HTMLHeadingElement h4:HTMLHeadingElement ' +
    'h5:HTMLHeadingElement h6:HTMLHeadingElement head:HTMLHeadElement hr:HTMLHRElement ' +
    'html:HTMLHtmlElement iframe:HTMLIFrameElement img:HTMLImageElement input:HTMLInputElement ' +
    'ins:HTMLModElement label:HTMLLabelElement li:HTMLLIElement link:HTMLLinkElement map:HTMLMapElement ' +
    'marquee:HTMLMarqueeElement menu:HTMLMenuElement meta:HTMLMetaElement meter:HTMLMeterElement ' +
    'object:HTMLObjectElement ol:HTMLOListElement optgroup:HTMOptGroupElement option:HTMLOptionElement ' +
    'output:HTMLOutputElement p:HTMLParagraphElement picture:HTMLPictureElement pre:HTMLPreElement ' +
    'progress:HTMLProgressElement q:HTMLQuoteElement script:HTMLScriptElement select:HTMLSelectElement ' +
    'slot:HTMLSlotElement source:HTMLSourceElement style:HTMLStyleElement table:HTMLTableElement ' +
    'tbody:HTMLTableSectionElement td:HTMLTableCellElement template:HTMLTemplateElement ' +
    'textarea:HTMLTextAreaElement tfoot:HTMLTableSectionElement th:HTMLTableCellElement ' +
    'thead:HTMLTableSectionElement time:HTMLTimeElement title:HTMLTitleElement track:HTMLTrackElement ' +
    'ul:HTMLUListElement video:HTMLVideoElement'
  ).split(' ');
  var html_plainNames = (
    'abbr address applet article aside b bdi bdo big cite code center dd dfn dir font footer frame ' +
    'frameset header hgroup i kbd main mark nav noembed noframes noscript rp rt ruby s samp section ' +
    'small span strike strong sub summary sup tt u var wbr acronym'
  ).split(' ');
  for (var html_i = 0; html_i < html_interfaceNames.length; html_i++) {
    var pair = html_interfaceNames[html_i].split(':');
    var tag = pair[0], interfaceName = pair[1];
    if (globalThis[interfaceName]) {
      html_constructors[tag] = globalThis[interfaceName];
      continue;
    }
    var Interface = function (node) { HTMLElement.call(this, node); };
    Interface.prototype = Object.create(HTMLElement.prototype);
    Interface.prototype.constructor = Interface;
    globalThis[interfaceName] = Interface;
    html_constructors[tag] = Interface;
  }
  for (var plain_i = 0; plain_i < html_plainNames.length; plain_i++) {
    html_known[html_plainNames[plain_i]] = true;
  }
  if (!globalThis.HTMLUnknownElement) {
    var UnknownElement = function (node) { HTMLElement.call(this, node); };
    UnknownElement.prototype = Object.create(HTMLElement.prototype);
    UnknownElement.prototype.constructor = UnknownElement;
    globalThis.HTMLUnknownElement = UnknownElement;
  }

  var reflect_string = function (prototype, property, attribute, fallback) {
    Object.defineProperty(prototype, property, {
      configurable: true,
      get: function () {
        var value = attribute_of(this, attribute);
        return value === null ? fallback : value;
      },
      set: function (value) { write_attr(this.__node, attribute, String(value)); }
    });
  };
  var reflect_boolean = function (prototype, property, attribute, fallback) {
    Object.defineProperty(prototype, property, {
      configurable: true,
      get: function () {
        var value = attribute_of(this, attribute);
        return value === null ? fallback : true;
      },
      set: function (value) {
        if (value) write_attr(this.__node, attribute, '');
        else write_unattr(this.__node, attribute);
      }
    });
  };
  var reflect_number = function (prototype, property, attribute, fallback) {
    Object.defineProperty(prototype, property, {
      configurable: true,
      get: function () {
        var value = attribute_of(this, attribute);
        if (value === null) return fallback;
        var number = Number(value);
        return isFinite(number) ? number : fallback;
      },
      set: function (value) {
        var number = Number(value);
        write_attr(this.__node, attribute, String(isFinite(number) ? number : 0));
      }
    });
  };

  Object.defineProperties(HTMLElement.prototype, {
    contentEditable: {
      configurable: true,
      get: function () {
        var value = content_editable_value(this);
        if (value === '' || value === 'true') return 'true';
        if (value === 'false' || value === 'plaintext-only') return value;
        return 'inherit';
      },
      set: function (value) {
        value = String(value).toLowerCase();
        if (value === 'true' || value === 'false' || value === 'plaintext-only') {
          write_attr(this.__node, 'contenteditable', value);
        } else {
          // Empty and unrecognized values remove the attribute, which restores inheritance. An
          // explicitly present empty attribute still means editable when set through setAttribute.
          write_unattr(this.__node, 'contenteditable');
        }
      }
    },
    isContentEditable: {
      configurable: true,
      get: function () {
        var element = this;
        while (element && element.nodeType === 1) {
          var value = content_editable_value(element);
          if (value === '' || value === 'true' || value === 'plaintext-only') return true;
          if (value === 'false') return false;
          element = element.parentNode;
        }
        return !!(globalThis.document && globalThis.document.designMode === 'on');
      }
    },
    spellcheck: {
      configurable: true,
      get: function () { return attribute_of(this, 'spellcheck') !== 'false'; },
      set: function (value) { write_attr(this.__node, 'spellcheck', value ? 'true' : 'false'); }
    },
    draggable: {
      configurable: true,
      get: function () { return attribute_of(this, 'draggable') === 'true'; },
      set: function (value) { write_attr(this.__node, 'draggable', value ? 'true' : 'false'); }
    }
  });

  // Global HTMLElement reflections. These are attributes in the engine's document, so reading and
  // writing a property and calling getAttribute/setAttribute cannot drift apart.
  reflect_string(HTMLElement.prototype, 'title', 'title', '');
  reflect_string(HTMLElement.prototype, 'lang', 'lang', '');
  reflect_string(HTMLElement.prototype, 'dir', 'dir', '');
  reflect_string(HTMLElement.prototype, 'accessKey', 'accesskey', '');
  Object.defineProperty(HTMLElement.prototype, 'accessKeyLabel', {
    configurable: true,
    get: function () {
      var keys = token_words(this, 'accesskey');
      if (!keys.length) return '';
      // The label includes the platform's modifier keys. The engine has no native access-key
      // dispatcher, so expose the standard label for the host platform without inventing a key.
      var mac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.platform || '');
      var prefix = mac ? 'Control+Option+' : 'Alt+Shift+';
      return keys.map(function (key) { return prefix + key.toUpperCase(); }).join(' ');
    }
  });
  reflect_boolean(HTMLElement.prototype, 'hidden', 'hidden', false);
  reflect_number(HTMLElement.prototype, 'tabIndex', 'tabindex', -1);
  Object.defineProperty(HTMLElement.prototype, 'translate', {
    configurable: true,
    get: function () { return attribute_of(this, 'translate') !== 'no'; },
    set: function (value) { write_attr(this.__node, 'translate', value ? 'yes' : 'no'); }
  });

  var token_words = function (element, attribute) {
    var value = attribute_of(element, attribute);
    return value === null ? [] : value.split(/\s+/).filter(function (word) { return word !== ''; });
  };
  var token_list_of = function (element, attribute, supported) {
    var words = function () { return token_words(element, attribute); };
    var keep = function (list) { write_attr(element.__node, attribute, list.join(' ')); };
    return {
      get length() { return words().length; },
      get value() { return words().join(' '); },
      set value(value) { write_attr(element.__node, attribute, String(value)); },
      item: function (index) { return words()[Number(index)] || null; },
      contains: function (word) { return words().indexOf(String(word)) >= 0; },
      add: function () {
        var list = words();
        for (var i = 0; i < arguments.length; i++) {
          var word = String(arguments[i]).toLowerCase();
          if (word && list.indexOf(word) < 0) list.push(word);
        }
        keep(list);
      },
      remove: function () {
        var list = words();
        for (var i = 0; i < arguments.length; i++) {
          var at = list.indexOf(String(arguments[i]).toLowerCase());
          if (at >= 0) list.splice(at, 1);
        }
        keep(list);
      },
      toggle: function (word, force) {
        word = String(word).toLowerCase();
        var list = words(), at = list.indexOf(word);
        var enabled = force === undefined ? at < 0 : !!force;
        if (enabled && at < 0) list.push(word);
        if (!enabled && at >= 0) list.splice(at, 1);
        keep(list);
        return enabled;
      },
      supports: function (word) {
        word = String(word).toLowerCase();
        return !!(supported && supported.indexOf(word) >= 0);
      },
      toString: function () { return words().join(' '); }
    };
  };
  Object.defineProperty(globalThis.HTMLAnchorElement.prototype, 'relList', {
    configurable: true, get: function () { return token_list_of(this, 'rel'); }
  });
  Object.defineProperty(globalThis.HTMLLinkElement.prototype, 'relList', {
    configurable: true, get: function () {
      // Only advertise hint types the engine actually performs. In particular, preconnect is
      // not reported merely because the attribute exists: TLS connection setup is not implemented.
      return token_list_of(this, 'rel', ['dns-prefetch', 'prefetch', 'preload']);
    }
  });
  reflect_string(globalThis.HTMLAnchorElement.prototype, 'download', 'download', '');
  reflect_string(globalThis.HTMLAnchorElement.prototype, 'ping', 'ping', '');
  reflect_string(globalThis.HTMLAreaElement.prototype, 'download', 'download', '');
  reflect_string(globalThis.HTMLAreaElement.prototype, 'ping', 'ping', '');
  reflect_string(globalThis.HTMLLinkElement.prototype, 'as', 'as', '');
  reflect_string(globalThis.HTMLLinkElement.prototype, 'crossOrigin', 'crossorigin', '');
  reflect_string(globalThis.HTMLMetaElement.prototype, 'name', 'name', '');
  reflect_string(globalThis.HTMLMetaElement.prototype, 'content', 'content', '');
  reflect_string(globalThis.HTMLMetaElement.prototype, 'httpEquiv', 'http-equiv', '');
  reflect_string(globalThis.HTMLMetaElement.prototype, 'charset', 'charset', '');
  reflect_string(globalThis.HTMLScriptElement.prototype, 'type', 'type', '');
  reflect_boolean(globalThis.HTMLScriptElement.prototype, 'async', 'async', false);
  reflect_boolean(globalThis.HTMLScriptElement.prototype, 'defer', 'defer', false);
  Object.defineProperty(globalThis.HTMLScriptElement.prototype, 'text', {
    configurable: true,
    get: function () { return this.textContent; },
    set: function (value) { this.textContent = String(value); }
  });
  reflect_string(globalThis.HTMLStyleElement.prototype, 'type', 'type', '');
  reflect_string(globalThis.HTMLStyleElement.prototype, 'media', 'media', '');
  reflect_string(globalThis.HTMLDataElement.prototype, 'value', 'value', '');
  reflect_string(globalThis.HTMLTimeElement.prototype, 'dateTime', 'datetime', '');
  reflect_boolean(globalThis.HTMLDetailsElement.prototype, 'open', 'open', false);
  reflect_string(HTMLElement.prototype, 'slot', 'slot', '');
  reflect_string(globalThis.HTMLSlotElement.prototype, 'name', 'name', '');
  reflect_boolean(globalThis.HTMLDialogElement.prototype, 'open', 'open', false);
  reflect_boolean(globalThis.HTMLOListElement.prototype, 'reversed', 'reversed', false);
  reflect_number(globalThis.HTMLOListElement.prototype, 'start', 'start', 1);
  reflect_number(globalThis.HTMLLIElement.prototype, 'value', 'value', 0);
  reflect_number(globalThis.HTMLTableCellElement.prototype, 'colSpan', 'colspan', 1);
  reflect_number(globalThis.HTMLTableCellElement.prototype, 'rowSpan', 'rowspan', 1);
  reflect_string(globalThis.HTMLTableCellElement.prototype, 'headers', 'headers', '');
  reflect_string(globalThis.HTMLImageElement.prototype, 'useMap', 'usemap', '');
  reflect_boolean(globalThis.HTMLImageElement.prototype, 'isMap', 'ismap', false);
  reflect_string(globalThis.HTMLImageElement.prototype, 'srcset', 'srcset', '');
  reflect_string(globalThis.HTMLImageElement.prototype, 'sizes', 'sizes', '');
  reflect_string(globalThis.HTMLSourceElement.prototype, 'srcset', 'srcset', '');
  reflect_string(globalThis.HTMLSourceElement.prototype, 'sizes', 'sizes', '');
  reflect_string(globalThis.HTMLSourceElement.prototype, 'type', 'type', '');

  var owner_form = function (element) {
    var row = row_of(element.__node);
    if (row && holds(row.attrs, 'form')) {
      var wanted = String(row.attrs.form);
      if (wanted === '') return null;
      var associated = by_id(wanted);
      if (associated) return associated.tagName === 'FORM' ? associated : null;
      // A form attribute also associates within a detached tree. Search that tree directly rather
      // than turning a document ID lookup into an accidental match elsewhere in the page.
      var root = element.__node, root_row = row;
      while (root_row && typeof root_row.parent === 'number' &&
             root_row.parent !== NO_NODE && root_row.parent !== 0) {
        root = root_row.parent;
        root_row = row_of(root);
      }
      if (root_row && root_row.tag === 'form' && holds(root_row.attrs, 'id') &&
          String(root_row.attrs.id) === wanted) return wrap(root);
      var candidates = below(root);
      for (var i = 0; i < candidates.length; i++) {
        var candidate = row_of(candidates[i]);
        if (candidate && candidate.tag === 'form' && holds(candidate.attrs, 'id') &&
            String(candidate.attrs.id) === wanted) return wrap(candidates[i]);
      }
      return null;
    }
    var at = row ? row.parent : NO_NODE;
    while (typeof at === 'number' && at !== NO_NODE && at !== 0) {
      var above = row_of(at);
      if (above && above.tag === 'form') return wrap(at);
      at = above ? above.parent : NO_NODE;
    }
    return null;
  };
  var labelable = function (element) {
    if (!element) return false;
    var row = row_of(element.__node);
    if (!row || (row.kind || 1) !== 1) return false;
    if (['button', 'select', 'textarea'].indexOf(row.tag) >= 0) return true;
    return row.tag === 'input' &&
      String((row.attrs && row.attrs.type) || 'text').toLowerCase() !== 'hidden';
  };
  var label_control = function (label) {
    var wanted = attribute_of(label, 'for');
    if (wanted !== null) {
      if (wanted === '') return null;
      var associated = by_id(wanted);
      return labelable(associated) ? associated : null;
    }
    var candidates = below(label.__node);
    for (var i = 0; i < candidates.length; i++) {
      var candidate = wrap(candidates[i]);
      if (labelable(candidate)) return candidate;
    }
    return null;
  };
  reflect_string(globalThis.HTMLLabelElement.prototype, 'htmlFor', 'for', '');
  Object.defineProperty(globalThis.HTMLLabelElement.prototype, 'control', {
    configurable: true, get: function () { return label_control(this); }
  });
  var labels_for = function (element) {
    var labels = by_tag('label'), out = [];
    for (var i = 0; i < labels.length; i++) {
      var control = label_control(labels[i]);
      if (control && control.__node === element.__node) out.push(labels[i]);
    }
    return out;
  };
  var labelable_controls = ['HTMLInputElement', 'HTMLTextAreaElement', 'HTMLSelectElement',
    'HTMLButtonElement'];
  for (var label_i = 0; label_i < labelable_controls.length; label_i++) {
    Object.defineProperty(globalThis[labelable_controls[label_i]].prototype, 'labels', {
      configurable: true, get: function () { return labels_for(this); }
    });
  }

  var form_controls = ['HTMLInputElement', 'HTMLTextAreaElement', 'HTMLSelectElement',
    'HTMLButtonElement', 'HTMLFieldSetElement', 'HTMLOutputElement'];
  for (var control_i = 0; control_i < form_controls.length; control_i++) {
    var control_prototype = globalThis[form_controls[control_i]].prototype;
    reflect_string(control_prototype, 'name', 'name', '');
    reflect_boolean(control_prototype, 'disabled', 'disabled', false);
    reflect_boolean(control_prototype, 'autofocus', 'autofocus', false);
    Object.defineProperty(control_prototype, 'form', {
      configurable: true, get: function () { return owner_form(this); }
    });
  }
  reflect_string(globalThis.HTMLInputElement.prototype, 'defaultValue', 'value', '');
  reflect_boolean(globalThis.HTMLInputElement.prototype, 'defaultChecked', 'checked', false);
  reflect_string(globalThis.HTMLInputElement.prototype, 'placeholder', 'placeholder', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'accept', 'accept', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'capture', 'capture', '');
  reflect_boolean(globalThis.HTMLInputElement.prototype, 'multiple', 'multiple', false);
  reflect_boolean(globalThis.HTMLInputElement.prototype, 'required', 'required', false);
  reflect_boolean(globalThis.HTMLInputElement.prototype, 'readOnly', 'readonly', false);
  reflect_string(globalThis.HTMLInputElement.prototype, 'min', 'min', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'max', 'max', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'step', 'step', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'pattern', 'pattern', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'inputMode', 'inputmode', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'autocomplete', 'autocomplete', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'dirName', 'dirname', '');
  reflect_number(globalThis.HTMLInputElement.prototype, 'width', 'width', 0);
  reflect_number(globalThis.HTMLInputElement.prototype, 'height', 'height', 0);
  Object.defineProperty(globalThis.HTMLInputElement.prototype, 'list', {
    configurable: true,
    get: function () {
      var wanted = attribute_of(this, 'list');
      if (wanted === null || wanted === '') return null;
      var list = by_id(wanted);
      return list && list.tagName === 'DATALIST' ? list : null;
    },
    set: function (value) { write_attr(this.__node, 'list', String(value)); }
  });
  reflect_string(globalThis.HTMLInputElement.prototype, 'formAction', 'formaction', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'formEnctype', 'formenctype', '');
  reflect_string(globalThis.HTMLInputElement.prototype, 'formMethod', 'formmethod', '');
  reflect_boolean(globalThis.HTMLInputElement.prototype, 'formNoValidate', 'formnovalidate', false);
  reflect_string(globalThis.HTMLInputElement.prototype, 'formTarget', 'formtarget', '');
  Object.defineProperty(globalThis.HTMLInputElement.prototype, 'type', {
    configurable: true,
    get: function () {
      var value = attribute_of(this, 'type');
      value = value === null ? 'text' : value.toLowerCase();
      var types = 'hidden text search tel url email password date month week time datetime datetime-local number range color checkbox radio file submit image reset button'.split(' ');
      return types.indexOf(value) >= 0 ? value : 'text';
    },
    set: function (value) { write_attr(this.__node, 'type', String(value)); }
  });
  Object.defineProperty(globalThis.HTMLInputElement.prototype, 'value', {
    configurable: true,
    get: function () {
      var value = attribute_of(this, 'value');
      if (value === null) {
        if (this.type === 'checkbox' || this.type === 'radio') return 'on';
        value = '';
      }
      return sanitize_input_value(this, value);
    },
    set: function (value) { write_attr(this.__node, 'value', sanitize_input_value(this, value)); }
  });
  Object.defineProperty(globalThis.HTMLInputElement.prototype, 'checked', {
    configurable: true,
    get: function () {
      var row = row_of(this.__node);
      return !!(row && settles(row) && holds(row.attrs, 'checked'));
    },
    set: function (value) {
      var row = row_of(this.__node);
      if (!row || !settles(row)) return;
      if (value) write_attr(this.__node, 'checked', '');
      else write_unattr(this.__node, 'checked');
    }
  });
  Object.defineProperty(globalThis.HTMLInputElement.prototype, 'indeterminate', {
    configurable: true,
    get: function () { return !!state_of(this).indeterminate; },
    set: function (value) { state_of(this).indeterminate = !!value; }
  });

  Object.defineProperty(globalThis.HTMLInputElement.prototype, 'files', {
    configurable: true, get: function () { return file_list_of(this); }
  });
  Object.defineProperties(globalThis.HTMLInputElement.prototype, {
    validity: { configurable: true, get: function () { return validity_state_of(this); } },
    willValidate: { configurable: true, get: function () { return !barred_from_validation(this); } },
    validationMessage: { configurable: true, get: function () {
      return state_of(this).customValidity || (this.validity.valid ? '' : 'Constraints are not satisfied.');
    } },
    valueAsNumber: { configurable: true, get: function () {
      return numeric_input(this.type) ? input_number(this, this.value) : NaN;
    }, set: function (value) {
      if (!numeric_input(this.type)) throw new DOMException('The input type does not support valueAsNumber.', 'InvalidStateError');
      value = Number(value);
      if (!isFinite(value)) { this.value = ''; return; }
      this.value = this.type === 'number' || this.type === 'range' ? String(value) : temporal_from_number(this.type, value);
    } },
    valueAsDate: { configurable: true, get: function () {
      if (['date', 'month', 'week', 'time'].indexOf(this.type) < 0) return null;
      var number = input_number(this, this.value);
      if (!isFinite(number)) return null;
      if (this.type === 'month') {
        var year = 1970 + Math.floor(number / 12), month = ((number % 12) + 12) % 12 + 1;
        number = days_from_civil(year, month, 1) * DAY_MS;
      }
      return new Date(number);
    }, set: function (value) {
      if (['date', 'month', 'week', 'time'].indexOf(this.type) < 0) return;
      if (value === null) { this.value = ''; return; }
      var date = value instanceof Date ? value : new Date(value), milliseconds = date.getTime();
      if (!isFinite(milliseconds)) { this.value = ''; return; }
      if (this.type === 'month') {
        this.value = pad_number(date.getUTCFullYear(), 4) + '-' + pad_number(date.getUTCMonth() + 1, 2);
      } else if (this.type === 'week') {
        this.value = format_week(Math.floor(milliseconds / DAY_MS));
      } else if (this.type === 'time') {
        this.value = format_time(((milliseconds % DAY_MS) + DAY_MS) % DAY_MS);
      } else {
        this.value = temporal_from_number('date', Math.floor(milliseconds / DAY_MS) * DAY_MS);
      }
    } }
  });
  globalThis.HTMLInputElement.prototype.setCustomValidity = function (message) {
    state_of(this).customValidity = String(message);
  };
  globalThis.HTMLInputElement.prototype.checkValidity = function () {
    if (barred_from_validation(this) || this.validity.valid) return true;
    this.dispatchEvent(new Event('invalid', { cancelable: true }));
    return false;
  };
  globalThis.HTMLInputElement.prototype.reportValidity = globalThis.HTMLInputElement.prototype.checkValidity;
  var step_input = function (element, direction, count) {
    if (!numeric_input(element.type)) throw new DOMException('The input type does not support stepping.', 'InvalidStateError');
    var step = input_step(element);
    if (!isFinite(step)) throw new DOMException('The input step is any.', 'InvalidStateError');
    count = Number(count === undefined ? 1 : count);
    if (!isFinite(count)) count = 1;
    count = direction * Math.trunc(count);
    var current = input_number(element, element.value);
    if (!isFinite(current)) current = step_base(element);
    var next = current + count * step, min = attribute_of(element, 'min'), max = attribute_of(element, 'max');
    var minimum = min === null ? NaN : input_number(element, min), maximum = max === null ? NaN : input_number(element, max);
    if (isFinite(minimum)) next = Math.max(minimum, next);
    if (isFinite(maximum)) next = Math.min(maximum, next);
    element.value = element.type === 'number' || element.type === 'range' ? String(next) : temporal_from_number(element.type, next);
  };
  globalThis.HTMLInputElement.prototype.stepUp = function (count) { step_input(this, 1, count); };
  globalThis.HTMLInputElement.prototype.stepDown = function (count) { step_input(this, -1, count); };

  reflect_boolean(globalThis.HTMLFormElement.prototype, 'noValidate', 'novalidate', false);
  var validate_form = function (form) {
    var valid = true, controls = form.querySelectorAll('input,select,textarea,button,fieldset,object,output');
    for (var i = 0; i < controls.length; i++) {
      if (typeof controls[i].checkValidity === 'function' && !controls[i].checkValidity()) valid = false;
    }
    return valid;
  };
  globalThis.HTMLFormElement.prototype.checkValidity = function () { return validate_form(this); };
  globalThis.HTMLFormElement.prototype.reportValidity = globalThis.HTMLFormElement.prototype.checkValidity;

  // HTML temporal values use proleptic Gregorian calendar arithmetic. Doing the epoch conversion
  // here avoids Date's special handling of years 0–99 and keeps month/week units distinct.
  var DAY_MS = 86400000;
  var pad_number = function (value, width) {
    var text = String(Math.abs(value));
    while (text.length < width) text = '0' + text;
    return (value < 0 ? '-' : '') + text;
  };
  var days_from_civil = function (year, month, day) {
    year -= month <= 2 ? 1 : 0;
    var era = Math.floor(year / 400), yoe = year - era * 400;
    var mp = month + (month > 2 ? -3 : 9);
    var doy = Math.floor((153 * mp + 2) / 5) + day - 1;
    var doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
    return era * 146097 + doe - 719468;
  };
  var civil_from_days = function (days) {
    var z = days + 719468, era = Math.floor(z / 146097);
    var doe = z - era * 146097;
    var yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) -
      Math.floor(doe / 146096)) / 365);
    var year = yoe + era * 400;
    var doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
    var mp = Math.floor((5 * doy + 2) / 153);
    var day = doy - Math.floor((153 * mp + 2) / 5) + 1;
    var month = mp + (mp < 10 ? 3 : -9);
    year += month <= 2 ? 1 : 0;
    return [year, month, day];
  };
  var leap_year = function (year) {
    return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  };
  var month_days = function (year, month) {
    return [31, leap_year(year) ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1];
  };
  var monday_index = function (days) { return ((days + 3) % 7 + 7) % 7; };
  var week_one_monday = function (year) {
    var jan4 = days_from_civil(year, 1, 4);
    return jan4 - monday_index(jan4);
  };
  var weeks_in_year = function (year) { return (week_one_monday(year + 1) - week_one_monday(year)) / 7; };
  var parse_date_parts = function (value) {
    var match = /^(\d{4,})-(\d{2})-(\d{2})$/.exec(value);
    if (!match) return null;
    var year = Number(match[1]), month = Number(match[2]), day = Number(match[3]);
    if (year < 1 || month < 1 || month > 12 || day < 1 || day > month_days(year, month)) return null;
    return [year, month, day];
  };
  var parse_time_parts = function (value) {
    var match = /^(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?$/.exec(value);
    if (!match) return null;
    var hour = Number(match[1]), minute = Number(match[2]);
    var second = match[3] === undefined ? 0 : Number(match[3]);
    var fraction = match[4] || '';
    var millisecond = fraction ? Number((fraction + '00').slice(0, 3)) : 0;
    if (hour > 23 || minute > 59 || second > 59) return null;
    return ((hour * 60 + minute) * 60 + second) * 1000 + millisecond;
  };
  var parse_week_parts = function (value) {
    var match = /^(\d{4,})-W(\d{2})$/.exec(value);
    if (!match) return null;
    var year = Number(match[1]), week = Number(match[2]);
    if (year < 1 || week < 1 || week > weeks_in_year(year)) return null;
    return [year, week];
  };

  var temporal_parts = function (type, value) {
    if (type === 'date') {
      var date = parse_date_parts(value);
      return date ? days_from_civil(date[0], date[1], date[2]) * DAY_MS : NaN;
    }
    if (type === 'month') {
      var month = /^(\d{4,})-(\d{2})$/.exec(value);
      if (!month || Number(month[1]) < 1 || Number(month[2]) < 1 || Number(month[2]) > 12) return NaN;
      return (Number(month[1]) - 1970) * 12 + Number(month[2]) - 1;
    }
    if (type === 'week') {
      var week = parse_week_parts(value);
      return week ? (week_one_monday(week[0]) + (week[1] - 1) * 7) * DAY_MS : NaN;
    }
    if (type === 'time') {
      var time = parse_time_parts(value);
      return time === null ? NaN : time;
    }
    var match = /^(\d{4,}-\d{2}-\d{2})[T ](\d{2}:\d{2}(?::\d{2}(?:\.\d{1,3})?)?)(Z?)$/.exec(value);
    if (!match || (type === 'datetime') !== (match[3] === 'Z')) return NaN;
    var day = parse_date_parts(match[1]), milliseconds = parse_time_parts(match[2]);
    if (!day || milliseconds === null) return NaN;
    return days_from_civil(day[0], day[1], day[2]) * DAY_MS + milliseconds;
  };
  var valid_temporal_value = function (type, value) {
    return isFinite(temporal_parts(type, String(value)));
  };
  var format_time = function (milliseconds) {
    milliseconds = ((milliseconds % DAY_MS) + DAY_MS) % DAY_MS;
    var second = Math.floor(milliseconds / 1000), fraction = milliseconds % 1000;
    var hour = Math.floor(second / 3600), minute = Math.floor(second / 60) % 60;
    second %= 60;
    var text = pad_number(hour, 2) + ':' + pad_number(minute, 2);
    if (second || fraction) text += ':' + pad_number(second, 2);
    if (fraction) text += '.' + pad_number(fraction, 3);
    return text;
  };
  var format_week = function (days) {
    var year = civil_from_days(days)[0];
    if (days < week_one_monday(year)) year--;
    else if (days >= week_one_monday(year + 1)) year++;
    var week = Math.floor((days - week_one_monday(year)) / 7) + 1;
    return pad_number(year, 4) + '-W' + pad_number(week, 2);
  };
  var temporal_from_number = function (type, number) {
    if (!isFinite(number)) return '';
    if (type === 'month') {
      if (Math.floor(number) !== number) return '';
      var monthYear = 1970 + Math.floor(number / 12);
      var month = ((number % 12) + 12) % 12 + 1;
      return monthYear < 1 ? '' : pad_number(monthYear, 4) + '-' + pad_number(month, 2);
    }
    if (type === 'time') {
      if (number < 0 || number >= DAY_MS) return '';
      return format_time(number);
    }
    var days = Math.floor(number / DAY_MS);
    if (type === 'week') return format_week(days);
    var date = civil_from_days(days);
    if (date[0] < 1) return '';
    var text = pad_number(date[0], 4) + '-' + pad_number(date[1], 2) + '-' + pad_number(date[2], 2);
    if (type === 'date') return text;
    var within = ((number % DAY_MS) + DAY_MS) % DAY_MS;
    text += 'T' + format_time(within);
    if (type === 'datetime') text += 'Z';
    return text;
  };

  // Input values are sanitized by type, just as they are by a browser before a script reads them.
  // Keep the attribute as the engine-facing value, but never expose an invalid number, color or
  // temporal string through the value getter.
  var valid_float = function (value) {
    return /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/.test(value) && isFinite(Number(value));
  };
  var float_value = function (value) {
    return valid_float(value) ? Number(value) : NaN;
  };
  var range_bounds = function (element) {
    var min = float_value(attribute_of(element, 'min') || '');
    var max = float_value(attribute_of(element, 'max') || '');
    if (!isFinite(min)) min = 0;
    if (!isFinite(max)) max = 100;
    if (min > max) max = min;
    return [min, max];
  };
  var sanitize_input_value = function (element, value) {
    value = String(value).replace(/[\r\n]/g, '');
    var type = element.type;
    if (type === 'number') return valid_float(value) ? value : '';
    if (type === 'range') {
      var bounds = range_bounds(element), number = float_value(value);
      if (!isFinite(number)) number = (bounds[0] + bounds[1]) / 2;
      return String(Math.max(bounds[0], Math.min(bounds[1], number)));
    }
    if (type === 'color') return /^#[0-9a-f]{6}$/i.test(value) ? value.toLowerCase() : '#000000';
    if (type === 'email') {
      value = value.replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, '');
      if (element.multiple) {
        return value.split(',').map(function (part) {
          return part.replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, '');
        }).join(',');
      }
      return value;
    }
    if (type === 'date' || type === 'month' || type === 'week' || type === 'time' ||
        type === 'datetime' || type === 'datetime-local') {
      return valid_temporal_value(type, value) ? value : '';
    }
    return value;
  };

  var numeric_input = function (type) {
    return type === 'number' || type === 'range' || type === 'date' || type === 'month' ||
      type === 'week' || type === 'time' || type === 'datetime' || type === 'datetime-local';
  };
  var input_number = function (element, value) {
    var type = element.type;
    if (type === 'number' || type === 'range') return float_value(value);
    return numeric_input(type) ? temporal_parts(type, value) : NaN;
  };
  var default_step = function (type) {
    if (type === 'date') return DAY_MS;
    if (type === 'month') return 1;
    if (type === 'week') return 7 * DAY_MS;
    if (type === 'time' || type === 'datetime' || type === 'datetime-local') return 60000;
    return 1;
  };
  var step_base = function (element) {
    var min = attribute_of(element, 'min');
    if (min !== null) {
      var minimum = input_number(element, min);
      if (isFinite(minimum)) return minimum;
    }
    var value = input_number(element, element.value);
    if (isFinite(value)) return value;
    return 0;
  };
  var input_step = function (element) {
    var raw = attribute_of(element, 'step');
    if (raw === 'any') return NaN;
    var scale = raw === null || !valid_float(raw) ? default_step(element.type) : Number(raw) * default_step(element.type);
    return scale > 0 && isFinite(scale) ? scale : default_step(element.type);
  };
  var step_mismatch = function (element) {
    if (!numeric_input(element.type)) return false;
    var value = input_number(element, element.value), step = input_step(element);
    if (!isFinite(value) || !isFinite(step) || step <= 0) return false;
    var base = step_base(element), quotient = (value - base) / step;
    return Math.abs(quotient - Math.round(quotient)) > 1e-7;
  };
  var email_matches = function (value) {
    var atom = "[a-zA-Z0-9.!#$%&'*+/=?^_`{|}~-]+";
    var label = '[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?';
    var expression = new RegExp('^' + atom + '@' + label + '(?:\\.' + label + ')*$');
    return expression.test(value);
  };
  var url_matches = function (value) {
    if (!value) return false;
    try { return !!new URL(value).href; } catch (error) { return false; }
  };

  var constraint_flags = function (element) {
    var flags = {
      badInput: false, customError: !!state_of(element).customValidity,
      patternMismatch: false, rangeOverflow: false, rangeUnderflow: false,
      stepMismatch: step_mismatch(element), tooLong: false, tooShort: false,
      typeMismatch: false, valueMissing: false
    };
    var type = element.type, value = element.value;
    if (element.required) {
      if (type === 'checkbox' || type === 'radio') flags.valueMissing = !element.checked;
      else flags.valueMissing = value === '';
    }
    if (type === 'email' && value) {
      var addresses = element.multiple ? value.split(',') : [value];
      flags.typeMismatch = addresses.some(function (address) { return !email_matches(address); });
    } else if (type === 'url' && value) flags.typeMismatch = !url_matches(value);
    if (numeric_input(type) && value) {
      var number = input_number(element, value), min = attribute_of(element, 'min'),
          max = attribute_of(element, 'max');
      if (min !== null) {
        var minimum = input_number(element, min);
        flags.rangeUnderflow = isFinite(minimum) && number < minimum;
      }
      if (max !== null) {
        var maximum = input_number(element, max);
        flags.rangeOverflow = isFinite(maximum) && number > maximum;
      }
    }
    var pattern = attribute_of(element, 'pattern');
    if (pattern !== null && value && type !== 'email' && type !== 'url') {
      try { flags.patternMismatch = !(new RegExp('^(?:' + pattern + ')$')).test(value); }
      catch (error) { flags.patternMismatch = false; }
    }
    flags.valid = !Object.keys(flags).some(function (key) { return key !== 'valid' && flags[key]; });
    return flags;
  };
  var validity_views = new WeakMap();
  var validity_state_of = function (element) {
    var view = validity_views.get(element);
    if (view) return view;
    if (!globalThis.ValidityState) {
      var ValidityState = function () {};
      globalThis.ValidityState = ValidityState;
    }
    view = Object.create(globalThis.ValidityState.prototype);
    ['badInput', 'customError', 'patternMismatch', 'rangeOverflow', 'rangeUnderflow',
      'stepMismatch', 'tooLong', 'tooShort', 'typeMismatch', 'valueMissing', 'valid'].forEach(function (name) {
      Object.defineProperty(view, name, {
        enumerable: true,
        get: function () { return !!constraint_flags(element)[name]; }
      });
    });
    validity_views.set(element, view);
    return view;
  };
  var barred_from_validation = function (element) {
    var type = element.type;
    return element.disabled || type === 'hidden' || type === 'reset' || type === 'button' ||
      type === 'submit' || type === 'image' ||
      (element.readOnly && (type === 'text' || type === 'search' || type === 'url' ||
        type === 'tel' || type === 'email' || type === 'password' || type === 'date' ||
        type === 'month' || type === 'week' || type === 'time' || type === 'datetime' ||
        type === 'datetime-local' || type === 'number'));
  };

  reflect_string(globalThis.HTMLTextAreaElement.prototype, 'placeholder', 'placeholder', '');
  reflect_boolean(globalThis.HTMLTextAreaElement.prototype, 'required', 'required', false);
  reflect_boolean(globalThis.HTMLTextAreaElement.prototype, 'readOnly', 'readonly', false);
  reflect_number(globalThis.HTMLTextAreaElement.prototype, 'minLength', 'minlength', -1);
  reflect_number(globalThis.HTMLTextAreaElement.prototype, 'maxLength', 'maxlength', -1);
  reflect_string(globalThis.HTMLTextAreaElement.prototype, 'wrap', 'wrap', 'soft');
  Object.defineProperty(globalThis.HTMLTextAreaElement.prototype, 'value', {
    configurable: true,
    get: function () { var row = row_of(this.__node); return row ? String(row.text) : ''; },
    set: function (value) { this.textContent = String(value); }
  });
  Object.defineProperty(globalThis.HTMLTextAreaElement.prototype, 'defaultValue', {
    configurable: true,
    get: function () { var row = row_of(this.__node); return row ? String(row.text) : ''; },
    set: function (value) { this.textContent = String(value); }
  });
  Object.defineProperty(globalThis.HTMLTextAreaElement.prototype, 'type', {
    configurable: true, get: function () { return 'textarea'; }
  });
  reflect_string(globalThis.HTMLButtonElement.prototype, 'value', 'value', '');
  reflect_string(globalThis.HTMLButtonElement.prototype, 'formAction', 'formaction', '');
  reflect_string(globalThis.HTMLButtonElement.prototype, 'formEnctype', 'formenctype', '');
  reflect_string(globalThis.HTMLButtonElement.prototype, 'formMethod', 'formmethod', '');
  reflect_boolean(globalThis.HTMLButtonElement.prototype, 'formNoValidate', 'formnovalidate', false);
  reflect_string(globalThis.HTMLButtonElement.prototype, 'formTarget', 'formtarget', '');
  Object.defineProperty(globalThis.HTMLButtonElement.prototype, 'type', {
    configurable: true,
    get: function () {
      var value = attribute_of(this, 'type');
      value = value === null ? 'submit' : value.toLowerCase();
      return value === 'reset' || value === 'button' ? value : 'submit';
    },
    set: function (value) { write_attr(this.__node, 'type', String(value)); }
  });

  var clear_no_selection = function (select) {
    var owner = given && given.get(select);
    if (!owner && select !== null) owner = wrap(select);
    if (owner) state_of(owner).noSelection = false;
  };
  var choose_option = function (option, selected) {
    var row = row_of(option.__node);
    if (!row || row.tag !== 'option') return;
    var select = select_over(option.__node);
    var select_row = select === null ? null : row_of(select);
    var multiple = !!(select_row && holds(select_row.attrs, 'multiple'));
    var was_standing = select === null ? holds(row.attrs, 'selected') : stands_here(option.__node, row);

    if (selected) {
      // A single select has one standing option. Clear stale marks on its siblings before marking
      // this one, including options below an optgroup, so the attribute and the getter agree.
      if (select !== null && !multiple) {
        var options = its_options(select);
        for (var i = 0; i < options.length; i++) {
          if (options[i] !== option.__node) {
            var other = row_of(options[i]);
            if (other && holds(other.attrs, 'selected')) write_unattr(options[i], 'selected');
          }
        }
      }
      write_attr(option.__node, 'selected', '');
      if (select !== null) clear_no_selection(select);
    } else {
      write_unattr(option.__node, 'selected');
      // Explicitly clearing the standing option leaves a single select with no selection. Do not
      // turn a no-op write to some other option into that state.
      if (select !== null && was_standing) {
        var remaining = its_options(select), any = false;
        for (var j = 0; j < remaining.length; j++) {
          var sibling = row_of(remaining[j]);
          if (sibling && holds(sibling.attrs, 'selected')) { any = true; break; }
        }
        if (!any) {
          var owner = given && given.get(select);
          if (!owner) owner = wrap(select);
          if (owner) state_of(owner).noSelection = true;
        } else clear_no_selection(select);
      }
    }
  };
  Object.defineProperty(globalThis.HTMLOptionElement.prototype, 'value', {
    configurable: true,
    get: function () {
      var value = attribute_of(this, 'value');
      return value === null ? this.textContent.trim() : value;
    },
    set: function (value) { write_attr(this.__node, 'value', String(value)); }
  });
  Object.defineProperty(globalThis.HTMLOptionElement.prototype, 'text', {
    configurable: true,
    get: function () { return this.textContent; },
    set: function (value) { this.textContent = String(value); }
  });
  reflect_boolean(globalThis.HTMLOptionElement.prototype, 'defaultSelected', 'selected', false);
  reflect_boolean(globalThis.HTMLOptionElement.prototype, 'disabled', 'disabled', false);
  Object.defineProperty(globalThis.HTMLOptionElement.prototype, 'selected', {
    configurable: true,
    get: function () {
      var row = row_of(this.__node);
      return row && row.tag === 'option' ? stands_here(this.__node, row) : false;
    },
    set: function (value) { choose_option(this, !!value); }
  });
  Object.defineProperty(globalThis.HTMLSelectElement.prototype, 'value', {
    configurable: true,
    get: function () {
      var options = its_options(this.__node), at = this.selectedIndex;
      return at >= 0 && options[at] !== undefined ? word_of(row_of(options[at])) : '';
    },
    set: function (value) {
      value = String(value);
      var options = its_options(this.__node), found = false;
      for (var i = 0; i < options.length; i++) {
        var option = wrap(options[i]), matches = !found && word_of(row_of(options[i])) === value;
        choose_option(option, matches);
        if (matches) found = true;
      }
      state_of(this).noSelection = !found;
    }
  });
  Object.defineProperty(globalThis.HTMLSelectElement.prototype, 'selectedIndex', {
    configurable: true,
    get: function () { return stood_at(its_options(this.__node)); },
    set: function (value) {
      var at = Math.floor(Number(value));
      if (!isFinite(at)) at = -1;
      var options = its_options(this.__node);
      for (var i = 0; i < options.length; i++) choose_option(wrap(options[i]), i === at);
      state_of(this).noSelection = at < 0 || at >= options.length;
    }
  });
  reflect_boolean(globalThis.HTMLSelectElement.prototype, 'multiple', 'multiple', false);
  reflect_boolean(globalThis.HTMLSelectElement.prototype, 'required', 'required', false);
  reflect_number(globalThis.HTMLSelectElement.prototype, 'size', 'size', 0);

  Object.defineProperty(globalThis.HTMLFieldSetElement.prototype, 'elements', {
    configurable: true,
    get: function () {
      var row = row_of(this.__node);
      return row && row.tag === 'fieldset' ? named_items(this.querySelectorAll('input,select,textarea,button,fieldset,object,output')) : undefined;
    }
  });
  Object.defineProperty(globalThis.HTMLDataListElement.prototype, 'options', {
    configurable: true,
    get: function () { return some(below(this.__node)).filter(function (item) { return item.tagName === 'OPTION'; }); }
  });
  Object.defineProperty(globalThis.HTMLOutputElement.prototype, 'value', {
    configurable: true,
    get: function () { return this.textContent; },
    set: function (value) { this.textContent = String(value); }
  });
  Object.defineProperty(globalThis.HTMLOutputElement.prototype, 'htmlFor', {
    configurable: true, get: function () { return token_list_of(this, 'for'); }
  });
  reflect_number(globalThis.HTMLProgressElement.prototype, 'value', 'value', 0);
  reflect_number(globalThis.HTMLProgressElement.prototype, 'max', 'max', 1);
  reflect_number(globalThis.HTMLMeterElement.prototype, 'value', 'value', 0);
  reflect_number(globalThis.HTMLMeterElement.prototype, 'min', 'min', 0);
  reflect_number(globalThis.HTMLMeterElement.prototype, 'max', 'max', 1);
  reflect_number(globalThis.HTMLMeterElement.prototype, 'low', 'low', 0);
  reflect_number(globalThis.HTMLMeterElement.prototype, 'high', 'high', 0);
  reflect_number(globalThis.HTMLMeterElement.prototype, 'optimum', 'optimum', 0);

  // Event handler IDL attributes are properties too. Keeping them on the same dispatcher as
  // addEventListener means assigning one and registering one cannot produce competing handlers.
  var handler_events = ('click input change invalid submit focus blur keydown keyup keypress ' +
    'mousedown mouseup mouseover mouseout mousemove drag dragstart dragend drop ' +
    'touchstart touchmove touchend play pause ended loadedmetadata canplay loadstart ' +
    'animationstart animationend transitionend').split(' ');
  for (var event_i = 0; event_i < handler_events.length; event_i++) {
    (function (name) {
      Object.defineProperty(HTMLElement.prototype, 'on' + name, {
        configurable: true,
        get: function () { return handler_get(this.__node, name); },
        set: function (value) { handler_set(this.__node, name, value); }
      });
    })(handler_events[event_i]);
  }

  // Microdata is a view over the same optimistic DOM as selectors and forms. Property collection
  // stops at every nested itemscope: that subtree belongs to its own item, not to its ancestor.
  var microdata_scope_row = function (row) {
    return !!row && holds(row.attrs || {}, 'itemscope');
  };
  var microdata_scope = function (element) {
    return microdata_scope_row(row_of(element.__node));
  };
  var microdata_url_value = function (element, attribute) {
    var value = attribute_of(element, attribute);
    return value === null ? '' : absolute_url(value);
  };
  var microdata_value = function (element) {
    var row = row_of(element.__node);
    if (!row) return '';
    var tag = row.tag;
    if (tag === 'meta') return attribute_of(element, 'content') || '';
    if (['audio', 'embed', 'iframe', 'img', 'source', 'track', 'video'].indexOf(tag) >= 0) {
      return microdata_url_value(element, 'src');
    }
    if (['a', 'area', 'link'].indexOf(tag) >= 0) {
      return microdata_url_value(element, 'href');
    }
    if (tag === 'object') return microdata_url_value(element, 'data');
    if (tag === 'data' || tag === 'meter') return attribute_of(element, 'value') || '';
    if (tag === 'time') {
      var date = attribute_of(element, 'datetime');
      return date === null ? element.textContent : date;
    }
    return element.textContent;
  };
  var microdata_properties = function (item) {
    var properties = Object.create(null), seen = new Set(), stack = [];
    var root = row_of(item.__node), children = root ? direct_nodes(root) : [];
    for (var i = children.length - 1; i >= 0; i--) {
      var child = row_of(children[i]);
      if (child && (child.kind || 1) === 1) stack.push(children[i]);
    }
    while (stack.length) {
      var node = stack.pop();
      if (seen.has(node)) continue;
      seen.add(node);
      var row = row_of(node);
      if (!row || (row.kind || 1) !== 1) continue;
      var names = holds(row.attrs || {}, 'itemprop')
        ? String(row.attrs.itemprop).split(/\s+/).filter(function (name) { return name !== ''; })
        : [];
      if (names.length) {
        var property = wrap(node);
        if (property) for (var j = 0; j < names.length; j++) {
          if (!properties[names[j]]) properties[names[j]] = [];
          properties[names[j]].push(property);
        }
      }
      // A nested item is itself a property when itemprop is present, but its descendants are not
      // properties of this item. The same boundary applies to a nested item without itemprop.
      if (microdata_scope_row(row)) continue;
      var kids = direct_nodes(row);
      for (var k = kids.length - 1; k >= 0; k--) {
        var kid = row_of(kids[k]);
        if (kid && (kid.kind || 1) === 1) stack.push(kids[k]);
      }
    }
    return properties;
  };
  var microdata_top_level = function (node) {
    var row = row_of(node), at = row ? row.parent : NO_NODE;
    while (typeof at === 'number' && at !== NO_NODE && at !== 0) {
      var above = row_of(at);
      if (microdata_scope_row(above)) return false;
      at = above ? above.parent : NO_NODE;
    }
    return true;
  };

  // itemprop is a case-sensitive token list, unlike the HTML rel/class lists whose helpers
  // intentionally normalize their tokens. Keep that distinction visible to page code.
  var microdata_token_list = function (element, attribute) {
    var words = function () { return token_words(element, attribute); };
    var keep = function (list) { write_attr(element.__node, attribute, list.join(' ')); };
    return {
      get length() { return words().length; },
      get value() { return words().join(' '); },
      set value(value) { write_attr(element.__node, attribute, String(value)); },
      item: function (index) { return words()[Number(index)] || null; },
      contains: function (word) { return words().indexOf(String(word)) >= 0; },
      add: function () {
        var list = words();
        for (var i = 0; i < arguments.length; i++) {
          var word = String(arguments[i]);
          if (word && list.indexOf(word) < 0) list.push(word);
        }
        keep(list);
      },
      remove: function () {
        var list = words();
        for (var i = 0; i < arguments.length; i++) {
          var at = list.indexOf(String(arguments[i]));
          if (at >= 0) list.splice(at, 1);
        }
        keep(list);
      },
      toggle: function (word, force) {
        word = String(word);
        var list = words(), at = list.indexOf(word);
        var enabled = force === undefined ? at < 0 : !!force;
        if (enabled && at < 0) list.push(word);
        if (!enabled && at >= 0) list.splice(at, 1);
        keep(list);
        return enabled;
      },
      toString: function () { return words().join(' '); }
    };
  };
  reflect_boolean(HTMLElement.prototype, 'itemScope', 'itemscope', false);
  reflect_string(HTMLElement.prototype, 'itemType', 'itemtype', '');
  reflect_string(HTMLElement.prototype, 'itemId', 'itemid', '');
  Object.defineProperties(HTMLElement.prototype, {
    itemProp: { configurable: true, get: function () {
      return microdata_token_list(this, 'itemprop');
    } },
    itemValue: { configurable: true, get: function () { return microdata_value(this); } },
    properties: { configurable: true, get: function () {
      return microdata_scope(this) ? microdata_properties(this) : undefined;
    } }
  });
  Object.defineProperty(Document.prototype, 'getItems', {
    configurable: true,
    value: function (type) {
      var wanted = type === undefined ? null : String(type), out = [];
      var list = document_order();
      for (var i = 0; i < list.length; i++) {
        var row = row_of(list[i]);
        if (!microdata_scope_row(row) || !microdata_top_level(list[i])) continue;
        if (wanted !== null) {
          var types = holds(row.attrs || {}, 'itemtype')
            ? String(row.attrs.itemtype).split(/\s+/).filter(function (name) { return name !== ''; })
            : [];
          if (types.indexOf(wanted) < 0) continue;
        }
        out.push(wrap(list[i]));
      }
      return out;
    }
  });

  };

  // Where a parent keeps its children: the description of one the page made, or the row of one the
  // document holds. One of the two and never both, which is the same bargain `row_for` makes, and
  // the reason a page can append to an element it has just made and one that has been there all
  // along with the same call.
  var kids_of = function (node) {
    var m = made.get(node);
    if (m) return m.kids;
    var r = row_for(node);
    if (!r) return null;
    return direct_nodes(r);
  };

  var journal_put = function (parent, child, before) {
    var tag = next_mutation_tag(parent);
    if (tag === null) return;
    var child_row = row_of(child), old_parent = child_row ? child_row.parent : NO_NODE,
        rows = [];
    if (old_parent !== NO_NODE) {
      var old_kids = kids_of(old_parent) || [], at = old_kids.indexOf(child);
      if (at >= 0) rows.push(local_row('childList', old_parent, [], [child],
        at > 0 ? old_kids[at - 1] : null,
        at + 1 < old_kids.length ? old_kids[at + 1] : null,
        mutation_ancestors_js(old_parent), null, null, tag));
    }
    var remaining = (kids_of(parent) || []).filter(function (id) { return id !== child; }),
        where = before === undefined || before === null ? -1 : remaining.indexOf(before),
        previous = null, next = null;
    if (where < 0) {
      if (remaining.length) previous = remaining[remaining.length - 1];
    } else {
      next = remaining[where];
      if (where > 0) previous = remaining[where - 1];
    }
    rows.push(local_row('childList', parent, [child], [], previous, next,
      mutation_ancestors_js(parent), null, null, tag));
    queue_local_mutation(tag, rows);
  };
  var journal_take = function (parent, child) {
    var kids = kids_of(parent) || [], at = kids.indexOf(child);
    if (at < 0) return;
    var tag = next_mutation_tag(parent);
    if (tag === null) return;
    queue_local_mutation(tag, [local_row('childList', parent, [], [child],
      at > 0 ? kids[at - 1] : null,
      at + 1 < kids.length ? kids[at + 1] : null,
      mutation_ancestors_js(parent), null, null, tag)]);
  };

  // Put a node into a parent. `before` names the sibling it goes in front of, and is undefined for
  // an append. Both are built first, because a node the engine has never heard of cannot be linked
  // to one it has.
  var unlink_local = function (parent, child) {
    var row = row_of(child), old_parent = row ? row.parent : NO_NODE;
    if (old_parent === NO_NODE || old_parent === parent) return;
    var old_kids = kids_of(old_parent);
    if (!old_kids) return;
    var at = old_kids.indexOf(child);
    if (at >= 0) old_kids.splice(at, 1);
  };
  var put = function (parent, child, before) {
    optimistic_text_dirty = true;
    var parent_made = made.get(parent), child_made = made.get(child);
    // A fragment is a container, not a node the engine can link. Inserting one moves its children
    // into the destination in order and leaves the fragment empty. Doing this before building the
    // destination also makes an empty fragment a genuine no-op.
    if (child_made && child_made.kind === 11) {
      var fragment_children = child_made.kids.slice();
      child_made.kids = [];
      for (var i = 0; i < fragment_children.length; i++) {
        put(parent, fragment_children[i], before);
      }
      return;
    }
    if (parent_made && parent_made.kind === 11) {
      // The children of a detached fragment become real nodes as they are added to it. There is
      // no engine parent for the fragment itself, so only the local links are changed here.
      // If the node came from a live parent, detach it there as well; otherwise it would reappear
      // in the next document snapshot while the fragment is still detached.
      var old_row = row_of(child), old_parent = old_row ? old_row.parent : NO_NODE;
      if (old_parent !== NO_NODE && old_parent !== parent &&
          (!child_made || child_made.built)) take(old_parent, child);
      else unlink_local(parent, child);
      build(child);
      var fragment_kids = kids_of(parent);
      if (fragment_kids) {
        var fragment_at = fragment_kids.indexOf(child);
        if (fragment_at >= 0) fragment_kids.splice(fragment_at, 1);
        var fragment_where =
          before === undefined || before === null ? -1 : fragment_kids.indexOf(before);
        if (fragment_where < 0) fragment_kids.push(child);
        else fragment_kids.splice(fragment_where, 0, child);
      }
      if (child_made) child_made.parent = parent;
      var fragment_row = row_for(child);
      if (fragment_row) fragment_row.parent = parent;
      return;
    }
    build(parent);
    build(child);
    journal_put(parent, child, before);
    unlink_local(parent, child);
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
    try { upgrade_custom(child, true); }
    catch (e) { console.error(e); }
  };

  // Take a node out. A node the engine was never told of has nothing to take, and saying so is the
  // whole of it — there is no effect to carry and no child to splice out of a description.
  var take = function (parent, child) {
    optimistic_text_dirty = true;
    var parent_made = made.get(parent);
    if (parent_made && parent_made.kind === 11) {
      var fragment_kids = kids_of(parent) || [], fragment_at = fragment_kids.indexOf(child);
      if (fragment_at >= 0) fragment_kids.splice(fragment_at, 1);
      var fragment_child = made.get(child);
      if (fragment_child) fragment_child.parent = undefined;
      return;
    }
    var m = made.get(child);
    if (m && !m.built) return;
    journal_take(parent, child);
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

  function Node(node) { this.__node = node; }
  Node.prototype.constructor = Node;
  Node.prototype.getRootNode = function () {
    var node = this.__node, row = row_of(node), guard = 0;
    while (row && typeof row.parent === 'number' && row.parent !== NO_NODE && guard++ < 4096) {
      node = row.parent;
      row = row_of(node);
    }
    // Hand-written snapshots use NO_NODE for the outermost live element instead of node zero.
    // It is still connected to the document; a made or detached root must remain its own root.
    if (row && row.parent === NO_NODE && !made.has(node) && rows.has(node)) {
      return globalThis.document;
    }
    return wrap(node) || globalThis.document;
  };
  Object.defineProperty(Node.prototype, 'ownerDocument', {
    get: function () { return this.nodeType === 9 ? null : globalThis.document; }
  });
  function Document(node) {
    // The page's document is the one object with the engine's node id zero. Returning it from the
    // constructor keeps `new Document()` useful without creating a second, disconnected document.
    if (node === undefined) return globalThis.document;
    Node.call(this, node);
    this.nodeType = 9;
    this.nodeName = '#document';
  }
  Document.prototype = Object.create(Node.prototype);
  Document.prototype.constructor = Document;
  Object.defineProperty(Document.prototype, 'designMode', {
    configurable: true,
    get: function () { return document_design_mode; },
    set: function (value) { document_design_mode = String(value).toLowerCase() === 'on' ? 'on' : 'off'; }
  });
  function Element(node) { Node.call(this, node); }
  Element.prototype = Object.create(Node.prototype);
  Element.prototype.constructor = Element;
  function DocumentFragment(node) { Element.call(this, node); }
  DocumentFragment.prototype = Object.create(Element.prototype);
  DocumentFragment.prototype.constructor = DocumentFragment;
  // Range boundaries are node ids plus an offset. Keeping the ids, rather than copying wrappers,
  // lets a selection follow the same optimistic and adopted nodes as the rest of the DOM.
  var range_node = function (value) {
    if (!value || typeof value.__node !== 'number' || value.__node === NO_NODE) {
      throw new TypeError('Range wants a node of this document');
    }
    return value.__node;
  };
  var range_children = function (node) {
    var object = node === 0 ? globalThis.document : wrap(node);
    if (object && object.childNodes) {
      var wrappers = object.childNodes, ids = [];
      for (var i = 0; i < wrappers.length; i++) ids.push(wrappers[i].__node);
      return ids;
    }
    var row = row_of(node);
    return row ? direct_nodes(row).slice() : [];
  };
  var range_parent = function (node) {
    var description = made.get(node);
    if (description) return description.parent === undefined ? NO_NODE : description.parent;
    var row = row_of(node);
    if (row && row.parent === NO_NODE && !made.has(node) && rows && rows.has(node)) return 0;
    return row && typeof row.parent === 'number' ? row.parent : NO_NODE;
  };
  // A plain, flat snapshot of the optimistic tree for the realm's synchronous geometry pass.
  // The engine's own snapshot remains authoritative until a script writes; after that this tree
  // includes the same made-node descriptions the DOM APIs already use.
  var geometry_rows = function () {
    var out = [], seen = new Set();
    var visit = function (node) {
      if (seen.has(node)) return;
      seen.add(node);
      var row = row_of(node);
      if (!row) return;
      var children = range_children(node), attrs = [], source = row.attrs || {};
      for (var name in source) attrs.push([name, source[name]]);
      var kind = row.kind || 1;
      out.push([node, row.tag || '', kind, range_parent(node), children, attrs,
        kind === 3 || kind === 8 || kind === 10 ? String(row.text || '') : '']);
      for (var i = 0; i < children.length; i++) visit(children[i]);
    };
    visit(0);
    return out;
  };
  var range_chain = function (node) {
    var chain = [], guard = 0;
    while (typeof node === 'number' && node !== NO_NODE && guard++ < 4096) {
      chain.push(node);
      if (node === 0) break;
      node = range_parent(node);
    }
    return chain;
  };
  var range_common = function (a, b) {
    var left = range_chain(a), right = range_chain(b);
    for (var i = 0; i < left.length; i++) {
      if (right.indexOf(left[i]) >= 0) return left[i];
    }
    return null;
  };
  // Compare two boundary points in tree order. An element offset names the position before the
  // child at that index, which is what makes selectNode and offsets within text agree.
  var range_compare = function (an, ao, bn, bo) {
    if (an === bn) return ao < bo ? -1 : ao > bo ? 1 : 0;
    var left = range_chain(an), right = range_chain(bn), common = range_common(an, bn);
    if (common === null) return null;
    if (common === an) {
      var branch = right[right.indexOf(an) - 1];
      var at = range_children(an).indexOf(branch);
      return at < 0 ? null : ao <= at ? -1 : 1;
    }
    if (common === bn) {
      var other = left[left.indexOf(bn) - 1];
      var there = range_children(bn).indexOf(other);
      return there < 0 ? null : bo <= there ? 1 : -1;
    }
    var ai = left.indexOf(common), bi = right.indexOf(common);
    var ac = range_children(common).indexOf(left[ai - 1]);
    var bc = range_children(common).indexOf(right[bi - 1]);
    if (ac < 0 || bc < 0) return null;
    return ac < bc ? -1 : ac > bc ? 1 : 0;
  };
  var range_offset = function (value, node) {
    var row = row_of(node), kind = row ? (row.kind || 1) : 1;
    var length = kind === 3 || kind === 8 ? String(row.text || '').length : range_children(node).length;
    // Range offsets are Web IDL unsigned longs. Conversion wraps finite integers into that
    // range; NaN and infinities become zero. The DOM then rejects an offset beyond the node's
    // length instead of silently moving the boundary back inside it.
    var offset = Number(value);
    if (!isFinite(offset) || offset === 0) {
      offset = 0;
    } else {
      offset = Math.trunc(offset);
      offset = ((offset % 4294967296) + 4294967296) % 4294967296;
    }
    if (offset > length) {
      throw new DOMException('The offset is greater than the node’s length.', 'IndexSizeError');
    }
    return offset;
  };
  function Range() {
    this.__node = 0;
    this.__start = 0;
    this.__startOffset = 0;
    this.__end = 0;
    this.__endOffset = 0;
  }
  var range_write_start = function (range, node, offset) {
    range.__start = node;
    range.__startOffset = range_offset(offset, node);
    range.__node = node;
    if (range_compare(range.__start, range.__startOffset, range.__end, range.__endOffset) === 1) {
      range.__end = node;
      range.__endOffset = range.__startOffset;
    }
  };
  var range_write_end = function (range, node, offset) {
    range.__end = node;
    range.__endOffset = range_offset(offset, node);
    if (range_compare(range.__start, range.__startOffset, range.__end, range.__endOffset) === 1) {
      range.__start = node;
      range.__startOffset = range.__endOffset;
      range.__node = node;
    }
  };
  var range_sibling_boundary = function (node, after) {
    var id = range_node(node), parent = range_parent(id);
    if (parent === NO_NODE) throw new DOMException('The node has no parent', 'InvalidNodeTypeError');
    var at = range_children(parent).indexOf(id);
    if (at < 0) throw new DOMException('The node is not a child', 'NotFoundError');
    return [parent, at + (after ? 1 : 0)];
  };
  Range.prototype.setStart = function (node, offset) {
    range_write_start(this, range_node(node), offset);
  };
  Range.prototype.setEnd = function (node, offset) {
    range_write_end(this, range_node(node), offset);
  };
  Range.prototype.setStartBefore = function (node) {
    var boundary = range_sibling_boundary(node, false);
    range_write_start(this, boundary[0], boundary[1]);
  };
  Range.prototype.setStartAfter = function (node) {
    var boundary = range_sibling_boundary(node, true);
    range_write_start(this, boundary[0], boundary[1]);
  };
  Range.prototype.setEndBefore = function (node) {
    var boundary = range_sibling_boundary(node, false);
    range_write_end(this, boundary[0], boundary[1]);
  };
  Range.prototype.setEndAfter = function (node) {
    var boundary = range_sibling_boundary(node, true);
    range_write_end(this, boundary[0], boundary[1]);
  };
  Range.prototype.selectNode = function (node) {
    var boundary = range_sibling_boundary(node, false);
    this.__start = this.__end = boundary[0];
    this.__startOffset = boundary[1];
    this.__endOffset = boundary[1] + 1;
    // Keep the selected node as the parsing context as well as the parent boundary containers.
    this.__node = range_node(node);
  };
  Range.prototype.selectNodeContents = function (node) {
    var id = range_node(node), children = range_children(id);
    this.__start = this.__end = this.__node = id;
    this.__startOffset = 0;
    this.__endOffset = children.length;
  };
  var range_collapse_at = function (range, id, offset) {
    range.__start = range.__end = range.__node = id;
    range.__startOffset = range.__endOffset = range_offset(offset, id);
  };
  Range.prototype.collapse = function (node, offset) {
    range_collapse_at(this, range_node(node), offset);
  };
  Range.prototype.cloneRange = function () {
    var copy = new Range();
    copy.__start = this.__start;
    copy.__startOffset = this.__startOffset;
    copy.__end = this.__end;
    copy.__endOffset = this.__endOffset;
    copy.__node = this.__node;
    return copy;
  };
  Range.prototype.createContextualFragment = function (html) {
    var context = this.__node, row = row_of(context);
    if (row && (row.kind || 1) !== 1) context = range_parent(context);
    row = row_of(context);
    var tag = row && row.tag ? row.tag : 'body';
    var namespace = row && row.namespace ? row.namespace
      : svg_row(row) ? SVG_NAMESPACE : null;
    return parse_html_fragment(text(html), tag, namespace);
  };
  Object.defineProperties(Range.prototype, {
    startContainer: { get: function () { return wrap(this.__start); } },
    startOffset: { get: function () { return this.__startOffset; } },
    endContainer: { get: function () { return wrap(this.__end); } },
    endOffset: { get: function () { return this.__endOffset; } },
    collapsed: { get: function () {
      return this.__start === this.__end && this.__startOffset === this.__endOffset;
    } },
    commonAncestorContainer: { get: function () {
      var common = range_common(this.__start, this.__end);
      return common === null ? null : wrap(common);
    } }
  });
  Range.prototype.toString = function () { return range_text(this); };
  globalThis.Range = Range;

  var range_text = function (range) {
    var common = range_common(range.__start, range.__end);
    if (range.collapsed || common === null) return '';
    var output = '', guard = 0;
    var visit = function (node) {
      if (guard++ > 10000) return;
      var row = row_of(node), kind = row ? (row.kind || 1) : 1;
      if (kind === 3) {
        var value = String(row.text || '');
        // A text node contributes only the part between the two range boundaries. The strict
        // comparisons also make a range ending at the start of a node contribute nothing.
        if (range_compare(range.__start, range.__startOffset, node, value.length) >= 0 ||
            range_compare(range.__end, range.__endOffset, node, 0) <= 0) return;
        var from = range.__start === node ? range.__startOffset : 0;
        var to = range.__end === node ? range.__endOffset : value.length;
        if (to > from) output += value.slice(from, to);
        return;
      }
      var children = range_children(node);
      for (var i = 0; i < children.length; i++) visit(children[i]);
    };
    visit(common);
    return output;
  };

  function Selection() {
    this.__ranges = [];
    this.__anchor = null;
    this.__focus = null;
  }
  var selection_point = function (node, offset) {
    var id = range_node(node);
    return { node: id, offset: range_offset(offset, id) };
  };
  var selection_use = function (selection, range, anchor, focus) {
    selection.__ranges = [range];
    selection.__anchor = anchor;
    selection.__focus = focus;
  };
  Selection.prototype.addRange = function (range) {
    if (!(range instanceof Range)) throw new TypeError('addRange wants a Range');
    var copy = range.cloneRange();
    this.__ranges.push(copy);
    if (this.__ranges.length === 1) {
      this.__anchor = { node: copy.__start, offset: copy.__startOffset };
    }
    this.__focus = { node: copy.__end, offset: copy.__endOffset };
  };
  Selection.prototype.getRangeAt = function (index) {
    index = Math.floor(Number(index));
    if (!isFinite(index) || index < 0 || index >= this.__ranges.length) {
      throw new DOMException('The selection has no range at that index', 'IndexSizeError');
    }
    return this.__ranges[index];
  };
  Selection.prototype.removeAllRanges = function () {
    this.__ranges = [];
    this.__anchor = this.__focus = null;
  };
  Selection.prototype.empty = Selection.prototype.removeAllRanges;
  Selection.prototype.collapse = function (node, offset) {
    var point = selection_point(node, offset), range = new Range();
    range_collapse_at(range, point.node, point.offset);
    selection_use(this, range, point, { node: point.node, offset: point.offset });
  };
  Selection.prototype.extend = function (node, offset) {
    var point = selection_point(node, offset), anchor = this.__anchor;
    if (!anchor) { this.collapse(wrap(point.node), point.offset); return; }
    var range = this.__ranges[this.__ranges.length - 1];
    var comparison = range_compare(point.node, point.offset, anchor.node, anchor.offset);
    if (comparison === null) throw new DOMException('The selection is in another tree', 'WrongDocumentError');
    if (comparison < 0) {
      range.__start = point.node;
      range.__startOffset = point.offset;
      range.__end = anchor.node;
      range.__endOffset = anchor.offset;
    } else {
      range.__start = anchor.node;
      range.__startOffset = anchor.offset;
      range.__end = point.node;
      range.__endOffset = point.offset;
    }
    range.__node = range.__start;
    this.__focus = point;
  };
  Selection.prototype.selectAllChildren = function (node) {
    var range = new Range();
    range.selectNodeContents(node);
    selection_use(this, range,
      { node: range.__start, offset: range.__startOffset },
      { node: range.__end, offset: range.__endOffset });
  };
  Selection.prototype.toString = function () {
    var output = '';
    for (var i = 0; i < this.__ranges.length; i++) output += this.__ranges[i].toString();
    return output;
  };
  Object.defineProperties(Selection.prototype, {
    rangeCount: { get: function () { return this.__ranges.length; } },
    anchorNode: { get: function () { return this.__anchor ? wrap(this.__anchor.node) : null; } },
    anchorOffset: { get: function () { return this.__anchor ? this.__anchor.offset : 0; } },
    focusNode: { get: function () { return this.__focus ? wrap(this.__focus.node) : null; } },
    focusOffset: { get: function () { return this.__focus ? this.__focus.offset : 0; } },
    isCollapsed: { get: function () {
      return !this.__anchor || !this.__focus ||
        (this.__anchor.node === this.__focus.node && this.__anchor.offset === this.__focus.offset);
    } },
    type: { get: function () {
      if (!this.__ranges.length) return 'None';
      return this.isCollapsed ? 'Caret' : 'Range';
    } }
  });
  globalThis.Selection = Selection;
  var document_selection = null;
  globalThis.getSelection = function () {
    if (!document_selection) document_selection = new Selection();
    return document_selection;
  };

  // Editing commands use the same optimistic node descriptions as Range and Selection. This is a
  // deliberately small, real subset: text can be inserted and a single text run can be formatted or
  // linked. Cross-node operations return false rather than pretending that a partial edit happened.
  var editing_command_info = function (command) {
    command = text(command).toLowerCase();
    if (command === 'inserttext') return { name: command };
    if (command === 'bold') return { name: command, tag: 'b', tags: ['b', 'strong'] };
    if (command === 'italic') return { name: command, tag: 'i', tags: ['i', 'em'] };
    if (command === 'underline') return { name: command, tag: 'u', tags: ['u'] };
    if (command === 'createlink') return { name: command, tag: 'a', tags: ['a'] };
    if (command === 'unlink') return { name: command, tag: 'a', tags: ['a'] };
    return null;
  };
  var editing_range = function () {
    var selection = globalThis.getSelection();
    return selection && selection.rangeCount ? selection.getRangeAt(0) : null;
  };
  var editing_editable = function (node) {
    if (node === 0) return globalThis.document.designMode === 'on';
    var object = wrap(node);
    if (!object) return false;
    var element = object.nodeType === 1 ? object : object.parentElement;
    while (element && element.nodeType === 1) {
      var value = element.contentEditable || 'inherit';
      if (value === 'true' || value === 'plaintext-only') return true;
      if (value === 'false') return false;
      element = element.parentElement;
    }
    return globalThis.document.designMode === 'on';
  };
  // Normalize the common case in which a Range selects exactly one text node, including the
  // element-boundary form produced by selectNode/selectNodeContents. Other ranges need a real
  // cross-node editing algorithm and are refused below.
  var editing_text_boundary = function (range) {
    if (!range || range.__start !== range.__end) return null;
    var object = wrap(range.__start);
    if (!object) return null;
    if (object.nodeType === 3) {
      return { node: range.__start, start: range.__startOffset, end: range.__endOffset };
    }
    if (object.nodeType !== 1 && object.nodeType !== 9 && object.nodeType !== 11) return null;
    if (range.__endOffset !== range.__startOffset + 1) return null;
    var child = range_children(range.__start)[range.__startOffset];
    var text_node = child === undefined ? null : wrap(child);
    if (!text_node || text_node.nodeType !== 3) return null;
    return { node: child, start: 0, end: String(text_node.data || '').length };
  };
  var editing_select_text = function (node, start, end) {
    var selection = globalThis.getSelection(), range = globalThis.document.createRange();
    range.setStart(node, start);
    range.setEnd(node, end);
    selection.removeAllRanges();
    selection.addRange(range);
  };
  var editing_ancestor = function (node, tags) {
    var object = wrap(node);
    if (!object) return null;
    var element = object.nodeType === 1 ? object : object.parentElement;
    while (element && element.nodeType === 1) {
      if (tags.indexOf(String(element.localName).toLowerCase()) >= 0) return element;
      element = element.parentElement;
    }
    return null;
  };

  var editing_replace_text = function (range, value) {
    var boundary = editing_text_boundary(range);
    if (boundary) {
      var object = wrap(boundary.node), original = String(object.data || '');
      if (boundary.end > original.length) return false;
      object.data = original.slice(0, boundary.start) + value + original.slice(boundary.end);
      globalThis.getSelection().collapse(object, boundary.start + value.length);
      return true;
    }
    if (!range.collapsed) return false;
    var container = wrap(range.__start);
    if (!container || (container.nodeType !== 1 && container.nodeType !== 11)) return false;
    var children = range_children(range.__start);
    if (range.__startOffset > children.length) return false;
    if (value === '') return true;
    var node = globalThis.document.createTextNode(value);
    var before = range.__startOffset < children.length
      ? wrap(children[range.__startOffset]) : undefined;
    container.insertBefore(node, before);
    globalThis.getSelection().collapse(node, value.length);
    return true;
  };
  var editing_format = function (range, command, value) {
    var info = editing_command_info(command), boundary = editing_text_boundary(range);
    if (!info || !info.tag || !boundary || boundary.start === boundary.end) return false;
    var object = wrap(boundary.node), original = String(object.data || '');
    if (boundary.end > original.length) return false;
    var selected = original.slice(boundary.start, boundary.end);
    var existing = editing_ancestor(boundary.node, info.tags);

    // Toggling and unlinking are safe here only when the selected run is the formatting
    // element's sole child. Splitting an existing format around a partial selection would need a
    // cross-node algorithm, so leave it untouched and report failure.
    if (command === 'unlink' || (existing && command !== 'createlink')) {
      if (!existing || existing !== object.parentElement || existing.childNodes.length !== 1 ||
          existing.firstChild !== object) return false;
      var old_parent = existing.parentNode;
      if (!old_parent) return false;
      old_parent.insertBefore(object, existing);
      existing.remove();
      editing_select_text(object, boundary.start, boundary.end);
      return true;
    }
    if (command === 'createlink' && existing) {
      if (existing !== object.parentElement || existing.childNodes.length !== 1 ||
          existing.firstChild !== object) return false;
      existing.setAttribute('href', value);
      editing_select_text(object, boundary.start, boundary.end);
      return true;
    }
    if (existing) return false;

    var wrapper = globalThis.document.createElement(info.tag);
    if (command === 'createlink') wrapper.setAttribute('href', value);
    var parent = object.parentNode;
    if (!parent) return false;
    // Keep the selected run in the original text node. The before/after runs are new siblings,
    // which lets the same node remain the selection anchor after the formatting element is added.
    if (boundary.start > 0) {
      parent.insertBefore(globalThis.document.createTextNode(original.slice(0, boundary.start)), object);
    }
    if (boundary.end < original.length) {
      parent.insertBefore(
        globalThis.document.createTextNode(original.slice(boundary.end)), object.nextSibling);
    }
    object.data = selected;
    parent.insertBefore(wrapper, object);
    wrapper.appendChild(object);
    editing_select_text(object, 0, selected.length);
    return true;
  };

  var editing_enabled = function (command) {
    var info = editing_command_info(command);
    if (!info) return false;
    var range = editing_range();
    if (!range) return globalThis.document.designMode === 'on';
    return editing_editable(range.__start) && editing_editable(range.__end);
  };
  Document.prototype.execCommand = function (command, _show_ui, value) {
    var info = editing_command_info(command);
    if (!info || !editing_enabled(info.name)) return false;
    var range = editing_range();
    if (!range) return false;
    if (info.name === 'inserttext') return editing_replace_text(range, text(value));
    return editing_format(range, info.name, text(value));
  };
  Document.prototype.queryCommandEnabled = function (command) {
    return editing_enabled(command);
  };
  Document.prototype.queryCommandIndeterm = function () { return false; };
  Document.prototype.queryCommandState = function (command) {
    var info = editing_command_info(command);
    if (!info || !info.tags) return false;
    var range = editing_range();
    if (!range || !editing_editable(range.__start) || !editing_editable(range.__end)) return false;
    return !!editing_ancestor(range.__start, info.tags);
  };
  Document.prototype.queryCommandSupported = function (command) {
    return !!editing_command_info(command);
  };
  Document.prototype.queryCommandValue = function (command) {
    var info = editing_command_info(command);
    if (!info || (info.name !== 'createlink' && info.name !== 'unlink')) return '';
    var range = editing_range();
    if (!range) return '';
    var anchor = editing_ancestor(range.__start, ['a']);
    return anchor ? anchor.href || '' : '';
  };

  // A shadow root is a real detached tree with a host, not a marker on the element. The root and
  // its children use the same made-node descriptions as other fragments, so queries and mutations
  // stay live while the engine has no shadow-tree rendering pass yet.
  var shadow_hosts = new WeakMap();
  var shadow_roots = new Map();
  function ShadowRoot(node) { DocumentFragment.call(this, node); }
  ShadowRoot.prototype = Object.create(DocumentFragment.prototype);
  ShadowRoot.prototype.constructor = ShadowRoot;
  Object.defineProperties(ShadowRoot.prototype, {
    host: { get: function () { return this.__host || null; } },
    mode: { get: function () { return this.__mode; } },
    delegatesFocus: { get: function () { return this.__delegatesFocus; } }
  });
  var make_shadow_root = function (host, mode, delegatesFocus) {
    var fragment = make_fragment(), root = new ShadowRoot(fragment.__node);
    root.__host = host;
    root.__mode = mode;
    root.__delegatesFocus = !!delegatesFocus;
    given.set(root.__node, root);
    shadow_roots.set(root.__node, root);
    shadow_hosts.set(host, root);
    return root;
  };
  var shadow_host_tags = ('article aside blockquote body div footer h1 h2 h3 h4 h5 h6 header main nav p section span').split(' ');
  Element.prototype.attachShadow = function (init) {
    var row = row_of(this.__node);
    if (!row || (row.kind || 1) !== 1) throw new TypeError('attachShadow wants an element');
    if (!init || (init.mode !== 'open' && init.mode !== 'closed')) {
      throw new TypeError('attachShadow wants an open or closed mode');
    }
    var custom = /^[a-z][a-z0-9]*(?:-[a-z0-9]+)+$/.test(row.tag);
    if (shadow_host_tags.indexOf(row.tag) < 0 && !custom) {
      throw new DOMException('This element cannot have a shadow root', 'NotSupportedError');
    }
    if (shadow_hosts.has(this)) {
      throw new DOMException('A shadow root is already attached', 'NotSupportedError');
    }
    return make_shadow_root(this, init.mode, init.delegatesFocus);
  };
  Element.prototype.createShadowRoot = function () { return this.attachShadow({ mode: 'open' }); };
  Element.prototype.webkitCreateShadowRoot = Element.prototype.createShadowRoot;
  Object.defineProperty(Element.prototype, 'shadowRoot', {
    configurable: true,
    get: function () {
      var root = shadow_hosts.get(this);
      return root && root.mode === 'open' ? root : null;
    }
  });
  globalThis.ShadowRoot = ShadowRoot;
  var shadow_root_for_node = function (node) {
    var at = node, guard = 0;
    while (typeof at === 'number' && at !== NO_NODE && guard++ < 4096) {
      if (shadow_roots.has(at)) return shadow_roots.get(at);
      at = range_parent(at);
    }
    return null;
  };
  var shadow_slot_name = function (slot) {
    var row = row_of(slot);
    return row && holds(row.attrs, 'name') ? String(row.attrs.name) : '';
  };
  // Slots participate in assignment in tree order. In particular, two slots with the same name
  // do not both receive the host's children: the first one wins. Do not descend into a nested
  // shadow root while looking for slots belonging to this root.
  var shadow_slots = function (root) {
    var out = [], seen = new Set();
    var visit = function (node) {
      if (seen.has(node)) return;
      seen.add(node);
      var row = row_of(node);
      if (row && row.tag === 'slot' && shadow_root_for_node(node) === root) out.push(node);
      var children = range_children(node);
      for (var i = 0; i < children.length; i++) visit(children[i]);
    };
    var root_row = row_of(root.__node);
    var children = root_row ? direct_nodes(root_row).slice() : [];
    for (var i = 0; i < children.length; i++) visit(children[i]);
    return out;
  };
  var slot_assigned = function (slot) {
    var root = shadow_root_for_node(slot);
    if (!root || !root.__host) return [];
    var wanted = shadow_slot_name(slot), slots = shadow_slots(root), first = -1;
    for (var i = 0; i < slots.length; i++) {
      if (shadow_slot_name(slots[i]) === wanted) {
        first = i;
        break;
      }
    }
    if (first < 0 || slots[first] !== slot) return [];
    var assigned = [];
    var children = range_children(root.__host.__node);
    for (var i = 0; i < children.length; i++) {
      var child = children[i], row = row_of(child), kind = row ? (row.kind || 1) : 1;
      // Comments and other non-slottable nodes stay in the light DOM but are not assigned.
      if (kind !== 1 && kind !== 3) continue;
      var name = kind === 1 && holds(row.attrs, 'slot') ? String(row.attrs.slot) : '';
      if (name === wanted) assigned.push(child);
    }
    return assigned;
  };

  var constructing_node = null;
  function HTMLElement(node) {
    Element.call(this, node === undefined ? constructing_node : node);
  }
  HTMLElement.prototype = Object.create(Element.prototype);
  HTMLElement.prototype.constructor = HTMLElement;
  function HTMLImageElement(node) { HTMLElement.call(this, node); }
  HTMLImageElement.prototype = Object.create(HTMLElement.prototype);
  HTMLImageElement.prototype.constructor = HTMLImageElement;
  function SVGElement(node) { Element.call(this, node === undefined ? constructing_node : node); }
  SVGElement.prototype = Object.create(Element.prototype);
  SVGElement.prototype.constructor = SVGElement;
  globalThis.Node = Node;
  globalThis.Document = Document;
  globalThis.Element = Element;
  globalThis.DocumentFragment = DocumentFragment;
  globalThis.HTMLElement = HTMLElement;
  globalThis.HTMLImageElement = HTMLImageElement;
  globalThis.SVGElement = SVGElement;

  // SVG interfaces are tag-specific even though they share SVGElement's behavior. Keep the mapping
  // in one place so both parser wrappers and createElementNS return the same identity.
  var svg_constructors = {};
  var svg_interface_names = (
    'svg:SVGSVGElement g:SVGGElement path:SVGPathElement circle:SVGCircleElement ' +
    'ellipse:SVGEllipseElement rect:SVGRectElement line:SVGLineElement polyline:SVGPolylineElement ' +
    'polygon:SVGPolygonElement text:SVGTextElement image:SVGImageElement filter:SVGFilterElement ' +
    'foreignObject:SVGForeignObjectElement feColorMatrix:SVGFEColorMatrixElement ' +
    'feGaussianBlur:SVGFEGaussianBlurElement feBlend:SVGFEBlendElement ' +
    'feComposite:SVGFECompositeElement feOffset:SVGFEOffsetElement feMerge:SVGFEMergeElement'
  ).split(' ');
  for (var svg_i = 0; svg_i < svg_interface_names.length; svg_i++) {
    var svg_pair = svg_interface_names[svg_i].split(':');
    var svg_tag = svg_pair[0], svg_name = svg_pair[1];
    var SVGInterface = function (node) { SVGElement.call(this, node); };
    SVGInterface.prototype = Object.create(SVGElement.prototype);
    SVGInterface.prototype.constructor = SVGInterface;
    globalThis[svg_name] = SVGInterface;
    svg_constructors[svg_tag.toLowerCase()] = SVGInterface;
  }
  var svg_constructor_for = function (tag) {
    return svg_constructors[String(tag).toLowerCase()] || SVGElement;
  };
  var make_svg = function (node, tag) {
    var Constructor = svg_constructor_for(tag);
    return new Constructor(node);
  };
  globalThis.SVGFEColorMatrixElement.SVG_FECOLORMATRIX_TYPE_MATRIX = 1;
  globalThis.SVGFEColorMatrixElement.SVG_FECOLORMATRIX_TYPE_SATURATE = 2;
  globalThis.SVGFEColorMatrixElement.SVG_FECOLORMATRIX_TYPE_HUEROTATE = 3;
  globalThis.SVGFEColorMatrixElement.SVG_FECOLORMATRIX_TYPE_LUMINANCETOALPHA = 4;

  // Feature-detecting bundles often name these constructors even when they never instantiate
  // them. Keep Blob and File as real objects with the usual inheritance and properties rather
  // than leaving a ReferenceError at the first mention of either one.
  var blob_part_bytes = function (part) {
    var bytes;
    if (part instanceof Blob) return new Uint8Array(part.__bytes);
    if (typeof part === 'string') bytes = new TextEncoder().encode(part);
    else if (part instanceof ArrayBuffer) bytes = new Uint8Array(part);
    else if (part && typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(part)) {
      bytes = new Uint8Array(part.buffer, part.byteOffset, part.byteLength);
    } else bytes = new TextEncoder().encode(String(part));
    // Blob parts are snapshots: later writes to an ArrayBuffer or view must not change a Blob.
    return new Uint8Array(bytes);
  };
  function Blob(parts, options) {
    var converted = parts === undefined || parts === null ? [] : Array.from(parts);
    var bytes = converted.map(blob_part_bytes), size = 0;
    for (var i = 0; i < bytes.length; i++) size += bytes[i].length;
    this.__bytes = new Uint8Array(size);
    var offset = 0;
    for (var j = 0; j < bytes.length; j++) {
      this.__bytes.set(bytes[j], offset);
      offset += bytes[j].length;
    }
    this.type = options && options.type !== undefined ? String(options.type).toLowerCase() : '';
    this.size = size;
  }
  Blob.prototype.constructor = Blob;
  function File(parts, name, options) {
    Blob.call(this, parts, options);
    this.name = String(name);
    this.lastModified = options && options.lastModified !== undefined
      ? Number(options.lastModified) : Date.now();
  }
  File.prototype = Object.create(Blob.prototype);
  File.prototype.constructor = File;
  globalThis.Blob = Blob;
  globalThis.File = File;

  // Object URLs keep the Blob alive until revocation. Fetch resolves this registry directly rather
  // than sending a blob: address to the network stack.
  var object_urls = new Map();
  var object_url_sequence = 0;
  var next_object_url = function () {
    object_url_sequence++;
    var id = globalThis.crypto && typeof globalThis.crypto.randomUUID === 'function'
      ? globalThis.crypto.randomUUID() : String(Date.now()) + '-' + String(object_url_sequence);
    return 'blob:' + location.origin + '/' + id;
  };

  // There is no file picker in the engine yet. A file input therefore has a real, empty FileList
  // rather than an invented file or an undefined property; future picker support can fill it.
  function FileList() { throw new TypeError('Illegal constructor'); }
  FileList.prototype.constructor = FileList;
  FileList.prototype.item = function () { return null; };
  Object.defineProperty(FileList.prototype, 'length', { get: function () { return 0; } });
  globalThis.FileList = FileList;
  var file_lists = new WeakMap();
  var file_list_of = function (element) {
    var cached = file_lists.get(element);
    if (cached) return cached;
    var list = Object.create(FileList.prototype);
    file_lists.set(element, list);
    return list;
  };

  // Custom elements are the part of the DOM that turns a tag into behavior.
  // The registry lives here, beside the element wrappers; the engine remains
  // responsible for the actual fragment and attribute writes.
  var custom_definitions = new Map();
  var custom_upgraded = new Set();
  var custom_connected = new Set();

  var custom_attribute = function (node, name, oldValue, value) {
    var object = given && given.get(node);
    if (!object) return;
    var C = object.constructor;
    var observed = C && C.observedAttributes;
    if (observed && observed.indexOf(name) !== -1 &&
        typeof object.attributeChangedCallback === 'function') {
      object.attributeChangedCallback(name, oldValue, value);
    }
  };

  var construct_custom = function (C, node) {
    var previous = constructing_node;
    constructing_node = node;
    try {
      var object = new C(node);
      // Base classes may call super() without arguments. The wrapper belongs
      // to this node even when that constructor did not forward it.
      object.__node = node;
      return object;
    } finally {
      constructing_node = previous;
    }
  };

  var upgrade_custom = function (node, connected) {
    var r = row_of(node);
    if (!r || (r.kind || 1) !== 1) return;
    var C = custom_definitions.get(r.tag);
    if (!C) return;
    var object = given.get(node);
    if (!custom_upgraded.has(node)) {
      object = construct_custom(C, node);
      given.set(node, object);
      custom_upgraded.add(node);
      var observed = C.observedAttributes || [];
      for (var i = 0; i < observed.length; i++) {
        var name = String(observed[i]).toLowerCase();
        if (holds(r.attrs, name) && typeof object.attributeChangedCallback === 'function') {
          object.attributeChangedCallback(name, null, r.attrs[name]);
        }
      }
    }
    if (connected && !custom_connected.has(node)) {
      custom_connected.add(node);
      if (typeof object.connectedCallback === 'function') object.connectedCallback();
    }
  };

  globalThis.customElements = {
    define: function (name, C) {
      var tag = String(name).toLowerCase();
      if (custom_definitions.has(tag)) throw new Error('custom element already defined: ' + tag);
      if (typeof C !== 'function') throw new TypeError('custom element constructor must be a function');
      custom_definitions.set(tag, C);
      read();
      for (var i = 0; i < order.length; i++) {
        var r = rows.get(order[i]);
        if (!r || r.tag !== tag) continue;
        try { upgrade_custom(order[i], true); }
        catch (e) { console.error(e); }
      }
    },
    get: function (name) { return custom_definitions.get(String(name).toLowerCase()); },
    whenDefined: function (name) { return Promise.resolve(this.get(name)); },
    upgrade: function (node) { upgrade_custom(node.__node, true); }
  };

  // The HTML parser puts an <svg> subtree in the SVG namespace. The engine's rows do not carry a
  // namespace field, so follow the row's ancestors to recover that fact for wrappers and Vue's
  // `instanceof SVGElement` checks. HTML outside the subtree stays an HTMLElement.
  var svg_row = function (row) {
    var at = row;
    while (at) {
      if (at.namespace) return at.namespace === 'http://www.w3.org/2000/svg';
      if (at.tag === 'svg') return true;
      at = typeof at.parent === 'number' && at.parent !== NO_NODE ? row_of(at.parent) : null;
    }
    return false;
  };
  var wrap = function (node) {
    if (node === 0) return globalThis.document || null;
    var row = row_of(node);
    if (!row) return null;
    var seen = given.get(node);
    if (seen) return seen;
    var C = custom_definitions.get(row.tag);
    if (C && !custom_upgraded.has(node)) {
      upgrade_custom(node, true);
      return given.get(node);
    }
    var Constructor = html_constructors[row.tag] ||
      (html_known[row.tag] || row.tag.indexOf('-') >= 0 ? HTMLElement : HTMLUnknownElement);
    var object = (row.kind || 1) === 11 ? new DocumentFragment(node)
      : (row.kind || 1) !== 1 ? new Element(node)
      : svg_row(row) ? make_svg(node, row.tag)
      : new Constructor(node);
    given.set(node, object);
    return object;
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
  var PIECE = /([#.])([\w-]+)|(\*)|([a-zA-Z][\w-]*)|\[\s*([\w-]+)\s*(?:=\s*(?:"([^"]*)"|'([^']*)'|([^\]\s"]+)))?\s*\]|:(valid|invalid|optional|required|in-range|out-of-range|read-only|read-write|-moz-read-only|-moz-read-write)\b/g;
  var unreadable = function (selector) {
    return new SyntaxError('this engine cannot read the selector "' + selector + '"');
  };
  var compound = function (bit, selector) {
    var c = { tag: '', any: false, id: '', class: [], attr: [], not: [], pseudo: [] };
    // Pull functional :not(...) compounds out at the top level before reading the ordinary pieces.
    // Brackets and quotes are skipped so an attribute value containing that text is not a pseudo-class.
    var rest = '', square = 0, quote = '';
    for (var i = 0; i < bit.length;) {
      var ch = bit.charAt(i);
      if (quote) {
        rest += ch;
        if (ch === quote && bit.charAt(i - 1) !== '\\') quote = '';
        i++;
        continue;
      }
      if (ch === '"' || ch === "'") { quote = ch; rest += ch; i++; continue; }
      if (ch === '[') square++;
      else if (ch === ']' && square > 0) square--;
      if (square === 0 && bit.substr(i, 5) === ':not(') {
        var start = i + 5, depth = 1, inner_quote = '', j = start;
        for (; j < bit.length && depth > 0; j++) {
          var inner = bit.charAt(j);
          if (inner_quote) {
            if (inner === inner_quote && bit.charAt(j - 1) !== '\\') inner_quote = '';
            continue;
          }
          if (inner === '"' || inner === "'") { inner_quote = inner; continue; }
          if (inner === '(') depth++;
          else if (inner === ')') depth--;
        }
        if (depth !== 0) { rest += bit.slice(i); break; }
        c.not.push(compound(bit.slice(start, j - 1), selector));
        i = j;
        continue;
      }
      rest += ch;
      i++;
    }
    bit = rest;
    PIECE.lastIndex = 0;
    var pos = 0, m;
    while ((m = PIECE.exec(bit))) {
      if (m.index !== pos) break;
      pos = m.index + m[0].length;
      if (m[1] === '#') { if (c.id) throw unreadable(selector); c.id = m[2]; }
      else if (m[1] === '.') { c.class.push(m[2]); }
      else if (m[3]) { c.any = true; }
      else if (m[4]) { if (c.tag) throw unreadable(selector); c.tag = m[4].toLowerCase(); }
      else if (m[9]) { c.pseudo.push(m[9].toLowerCase()); }
      else {
        c.attr.push([m[5].toLowerCase(), m[6] !== undefined ? m[6]
          : m[7] !== undefined ? m[7] : m[8] !== undefined ? m[8] : null]);
      }
    }
    if (pos !== bit.length) throw unreadable(selector);
    if (!c.any && !c.tag && !c.id && !c.class.length && !c.attr.length && !c.not.length && !c.pseudo.length) {
      throw unreadable(selector);
    }
    return c;
  };
  // Split alternatives without treating a comma in an attribute or a functional pseudo-class as
  // the end of one. The compound reader still rejects the functional pseudo-class itself.
  var alternatives = function (selector) {
    var source = String(selector), parts = [], start = 0, square = 0, round = 0, quote = '';
    for (var i = 0; i < source.length; i++) {
      var ch = source.charAt(i);
      if (quote) {
        if (ch === quote && source.charAt(i - 1) !== '\\') quote = '';
        continue;
      }
      if (ch === '"' || ch === "'") { quote = ch; continue; }
      if (ch === '[') square++;
      else if (ch === ']' && square > 0) square--;
      else if (ch === '(') round++;
      else if (ch === ')' && round > 0) round--;
      else if (ch === ',' && square === 0 && round === 0) {
        parts.push(source.slice(start, i));
        start = i + 1;
      }
    }
    parts.push(source.slice(start));
    return parts;
  };
  var is_combinator = function (ch) { return ch === '>' || ch === '+' || ch === '~'; };
  // Tokenize one alternative into compounds and the combinator between each neighbouring pair.
  // Whitespace inside `[]`, quotes or parentheses is not a combinator. Sibling combinators are
  // recognised here so they can be refused explicitly rather than becoming a different selector.
  var chain_parts = function (written, selector) {
    var tokens = [], relations = [], start = -1, pending = null;
    var square = 0, round = 0, quote = '';
    var flush = function (end) {
      if (start >= 0) { tokens.push(written.slice(start, end)); start = -1; }
    };
    for (var i = 0; i <= written.length; i++) {
      var ch = i < written.length ? written.charAt(i) : '';
      if (quote) {
        if (ch === quote && written.charAt(i - 1) !== '\\') quote = '';
        continue;
      }
      if (ch === '"' || ch === "'") { quote = ch; if (start < 0) start = i; continue; }
      if (ch === '[') { square++; if (start < 0) start = i; continue; }
      if (ch === ']') { if (square > 0) square--; if (start < 0) start = i; continue; }
      if (ch === '(') { round++; if (start < 0) start = i; continue; }
      if (ch === ')') { if (round > 0) round--; if (start < 0) start = i; continue; }
      if (square === 0 && round === 0 && i === written.length) { flush(i); break; }
      if (square === 0 && round === 0 && /\s/.test(ch)) {
        flush(i);
        var next = i;
        while (next < written.length && /\s/.test(written.charAt(next))) next++;
        if (tokens.length && pending === null && next < written.length &&
            !is_combinator(written.charAt(next))) pending = ' ';
        i = next - 1;
        continue;
      }
      if (square === 0 && round === 0 && is_combinator(ch)) {
        flush(i);
        if (!tokens.length || pending !== null || ch !== '>') throw unreadable(selector);
        pending = ch;
        var after = i + 1;
        while (after < written.length && /\s/.test(written.charAt(after))) after++;
        i = after - 1;
        continue;
      }
      if (start < 0) {
        if (tokens.length) {
          if (pending === null) throw unreadable(selector);
          relations.push(pending);
          pending = null;
        }
        start = i;
      }
    }
    if (quote || square !== 0 || round !== 0 || start >= 0 ||
        pending !== null || !tokens.length) throw unreadable(selector);
    var compounds = [];
    for (var b = 0; b < tokens.length; b++) compounds.push(compound(tokens[b], selector));
    return { compounds: compounds, combinators: relations };
  };
  // A selector is a list of chains. Alongside the ordinary compounds, a chain may be anchored at
  // `:scope`: `leading` describes the relation from that anchor to its first compound, and
  // `combinators` describes the relations between the remaining compounds.
  var parse_uncached = function (selector) {
    var parts = alternatives(selector), list = [];
    for (var p = 0; p < parts.length; p++) {
      var written = parts[p].trim();
      if (written === '') throw unreadable(selector);
      var scoped = false, leading = null, rest = written;
      if (written.indexOf(':scope') === 0) {
        var after_scope = written.charAt(6);
        if (after_scope !== '' && after_scope !== '>' && !/\s/.test(after_scope)) {
          throw unreadable(selector);
        }
        scoped = true;
        rest = written.slice(6);
        var whitespace = rest.match(/^\s*/)[0].length;
        if (whitespace) leading = ' ';
        rest = rest.slice(whitespace);
        if (rest.charAt(0) === '>') {
          leading = '>';
          rest = rest.slice(1).replace(/^\s+/, '');
        }
        if (rest === '') {
          if (leading !== null) throw unreadable(selector);
          var only_scope = [];
          only_scope.scoped = true;
          only_scope.leading = null;
          only_scope.combinators = [];
          list.push(only_scope);
          continue;
        }
      }
      var parsed = chain_parts(rest, selector), chain = parsed.compounds;
      chain.combinators = parsed.combinators;
      if (scoped) { chain.scoped = true; chain.leading = leading || ' '; }
      list.push(chain);
    }
    return list;
  };
  // Parsing is independent of the document. Mutation callbacks often ask `matches()` for the same
  // selector thousands of times, so retain the parsed chains instead of running the regular
  // expression parser on every node.
  var parsed_selectors = new Map();
  var parse = function (selector) {
    var key = String(selector), cached = parsed_selectors.get(key);
    if (cached) return cached;
    var parsed = parse_uncached(key);
    parsed_selectors.set(key, parsed);
    return parsed;
  };
  // A chain consisting of one unscoped tag needs no ancestor walk. Split these alternatives out
  // of a selector list so a page querying dozens of custom tags does not test every tag against
  // every element separately.
  var simple_tag = function (chain) {
    if (chain.scoped || chain.length !== 1 || chain.combinators.length) return null;
    var compound = chain[0];
    if (!compound.tag || compound.any || compound.id || compound.class.length ||
        compound.attr.length || compound.not.length || compound.pseudo.length) return null;
    return compound.tag;
  };
  var split_simple_tags = function (chains) {
    var tags = new Set(), complex = [];
    for (var i = 0; i < chains.length; i++) {
      var tag = simple_tag(chains[i]);
      if (tag === null) complex.push(chains[i]);
      else tags.add(tag);
    }
    return { tags: tags, complex: complex };
  };
  var form_field = function (row) {
    return !!row && ['input', 'textarea', 'select'].indexOf(row.tag) >= 0;
  };
  var pseudo_matches = function (row, name) {
    if (name.indexOf('-moz-') === 0) name = name.slice(5);
    var element = wrap(row.node);
    if (name === 'valid' || name === 'invalid') {
      if (!form_field(row) && row.tag !== 'form' && row.tag !== 'fieldset') return false;
      if (!element.validity) return false;
      return name === 'valid' ? element.validity.valid : !element.validity.valid;
    }
    if (name === 'required' || name === 'optional') {
      if (!form_field(row)) return false;
      var required = holds(row.attrs || {}, 'required');
      return name === 'required' ? required : !required;
    }
    if (name === 'in-range' || name === 'out-of-range') {
      if (!form_field(row) || row.tag === 'select' || row.tag === 'textarea') return false;
      var type = String((row.attrs && row.attrs.type) || 'text').toLowerCase();
      if (['number', 'range', 'date', 'month', 'week', 'time', 'datetime', 'datetime-local'].indexOf(type) < 0 ||
          element.value === '') return false;
      var flags = element.validity;
      if (name === 'out-of-range') return flags.rangeUnderflow || flags.rangeOverflow;
      return !flags.rangeUnderflow && !flags.rangeOverflow &&
        (holds(row.attrs || {}, 'min') || holds(row.attrs || {}, 'max'));
    }
    if (name === 'read-only' || name === 'read-write') {
      var editable;
      if (row.tag === 'input' || row.tag === 'textarea') {
        editable = !element.readOnly && !element.disabled && element.type !== 'hidden';
      } else {
        // Unlike form controls, other HTML elements become editable through contenteditable.
        // The getter also handles inheritance and document.designMode, so the selector and the
        // DOM property cannot disagree about whether this element accepts text.
        editable = !!element.isContentEditable;
      }
      return name === 'read-write' ? editable : !editable;
    }
    return false;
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
    for (var p = 0; p < c.pseudo.length; p++) {
      if (!pseudo_matches(row, c.pseudo[p])) return false;
    }
    for (var k = 0; k < c.not.length; k++) if (hits(row, c.not[k])) return false;
    return true;
  };
  // Right to left, which is how a selector is really matched: the last compound has to describe the
  // element itself. A space walks upwards until the previous compound matches; `>` requires its
  // parent to match. A scoped chain then checks the relation from the original scope to the first
  // compound, rather than allowing an ancestor outside that scope to satisfy it.
  var matches_chain = function (node, chains, scope) {
    if (chains.length === 1) {
      var tag = simple_tag(chains[0]);
      if (tag !== null) {
        var simple_row = row_of(node);
        return !!simple_row && simple_row.tag === tag;
      }
    }
    for (var k = 0; k < chains.length; k++) {
      var chain = chains[k];
      if (chain.scoped && chain.length === 0) {
        if (node === scope) return true;
        continue;
      }
      var i = chain.length - 1, current = node, row = row_of(current);
      if (!hits(row, chain[i])) continue;
      var matched = true;
      for (var relation = i - 1; relation >= 0; relation--) {
        var parent = row_of(current);
        if (!parent) { matched = false; break; }
        if (chain.combinators[relation] === '>') {
          current = parent.parent;
          row = row_of(current);
          if (!hits(row, chain[relation])) { matched = false; break; }
        } else {
          current = parent.parent;
          row = row_of(current);
          while (row && !hits(row, chain[relation])) {
            current = row.parent;
            row = row_of(current);
          }
          if (!row) { matched = false; break; }
        }
      }
      if (!matched) continue;
      if (chain.scoped) {
        var first = row_of(current);
        if (chain.leading === '>') {
          if (!first || first.parent !== scope) continue;
        } else {
          var at = first ? first.parent : NO_NODE, found = false;
          while (at !== NO_NODE) {
            if (at === scope) { found = true; break; }
            var above = row_of(at);
            if (!above) break;
            at = above.parent;
          }
          if (!found) continue;
        }
      }
      return true;
    }
    return false;
  };
  // Everything inside `node`, in document order, `node` itself not among it.
  var below = function (node) {
    read();
    var out = [], stack = [], row = row_of(node);
    if (!row) return out;
    for (var i = row.children.length - 1; i >= 0; i--) stack.push(row.children[i]);
    while (stack.length) {
      var at = stack.pop();
      out.push(at);
      var here = row_of(at);
      if (here) for (var j = here.children.length - 1; j >= 0; j--) stack.push(here.children[j]);
    }
    return out;
  };
  // Walk the optimistic tree, not just the last native snapshot. A script can append an element
  // and immediately query for it; those nodes have real parent/child links even though the engine
  // will not adopt them until the script returns. Text nodes are skipped because this is an element
  // order, but their presence must not hide the element children around them.
  var document_order = function () {
    read();
    var out = [], seen = new Set(), stack = order.length ? [order[0]] : [];
    while (stack.length) {
      var node = stack.pop();
      if (seen.has(node)) continue;
      seen.add(node);
      var row = row_of(node);
      if (!row || (row.kind || 1) !== 1) continue;
      out.push(node);
      var kids = direct_nodes(row);
      for (var i = kids.length - 1; i >= 0; i--) {
        var child = kids[i], child_row = row_of(child);
        if (child_row && (child_row.kind || 1) === 1) stack.push(child);
      }
    }
    return out;
  };
  var looked = function (root, chain) {
    var list = root === undefined ? document_order() : below(root), out = [];
    var scope = root === undefined ? 0 : root;
    var simple = split_simple_tags(chain);
    for (var i = 0; i < list.length; i++) {
      var row = row_of(list[i]);
      var matched = !!row && simple.tags.has(row.tag);
      if (!matched && simple.complex.length) {
        matched = matches_chain(list[i], simple.complex, scope);
      }
      if (matched) out.push(wrap(list[i]));
    }
    return out;
  };
  var looked_one = function (root, chain) {
    var list = root === undefined ? document_order() : below(root);
    var scope = root === undefined ? 0 : root;
    var simple = split_simple_tags(chain);
    for (var i = 0; i < list.length; i++) {
      var row = row_of(list[i]);
      var matched = !!row && simple.tags.has(row.tag);
      if (!matched && simple.complex.length) {
        matched = matches_chain(list[i], simple.complex, scope);
      }
      if (matched) return wrap(list[i]);
    }
    return null;
  };
  var by_id = function (wanted) {
    // An element with no `id` has an empty one, and no page is asking for that.
    if (wanted === '') return null;
    read();
    for (var i = 0; i < order.length; i++) {
      if (rows.get(order[i]).id === wanted) return wrap(order[i]);
    }
    // Appending a made element queues its effects but cannot synchronously add it to the native
    // snapshot. Include only made subtrees which lead to the document, never detached descriptions.
    var local = null;
    made.forEach(function (description, node) {
      if (local === null && description.kind === 1 && description.attrs['id'] === wanted &&
          made_in_document(node)) local = node;
    });
    return local === null ? null : wrap(local);
  };
  var by_tag = function (tag) {
    var list = document_order(), out = [];
    for (var i = 0; i < list.length; i++) {
      var row = row_of(list[i]);
      if (row && (tag === '*' || row.tag === tag)) out.push(wrap(list[i]));
    }
    return out;
  };
  // `document.images` is a live collection, not a one-time array. Each property read asks the
  // current document for its images, so a collection held by a script follows later DOM writes.
  var image_collection = function () {
    var items = function () { return by_tag('img'); };
    var numeric = function (key) {
      return typeof key === 'string' && /^(0|[1-9][0-9]*)$/.test(key) ? Number(key) : -1;
    };
    return new Proxy({}, {
      get: function (_, key) {
        if (key === 'length') return items().length;
        if (key === 'item') return function (index) {
          var at = Number(index), list = items();
          return at >= 0 && Math.floor(at) === at && at < list.length ? list[at] : null;
        };
        if (key === 'namedItem') return function (name) {
          var wanted = String(name), list = items();
          for (var i = 0; i < list.length; i++) {
            if (list[i].id === wanted || list[i].getAttribute('name') === wanted) return list[i];
          }
          return null;
        };
        if (key === Symbol.iterator) return function () { return items()[Symbol.iterator](); };
        var at = numeric(key), list = items();
        return at >= 0 && at < list.length ? list[at] : undefined;
      },
      has: function (_, key) {
        if (key === 'length' || key === 'item' || key === 'namedItem' || key === Symbol.iterator) return true;
        var at = numeric(key);
        return at >= 0 && at < items().length;
      }
    });
  };
  var by_class = function (names) {
    var wanted = String(names).trim().split(/\s+/).filter(function (c) { return c !== ''; });
    var list = document_order(), out = [];
    for (var i = 0; i < list.length; i++) {
      var row = row_of(list[i]), every = !!row && wanted.length > 0;
      for (var j = 0; row && j < wanted.length; j++) {
        if (row.class.indexOf(wanted[j]) < 0) { every = false; break; }
      }
      if (every) out.push(wrap(list[i]));
    }
    return out;
  };
  // The first element of a given tag in the document, which is how `document.body` and
  // `document.head` are answered without the engine being asked to name them.
  var by_first = function (tag) {
    var list = document_order();
    for (var i = 0; i < list.length; i++) {
      var row = row_of(list[i]);
      if (row && row.tag === tag) return wrap(list[i]);
    }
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
      var option = row_of(under[i]);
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
      var option = row_of(list[i]);
      if (option && holds(option.attrs, 'selected')) at = i;
    }
    if (at >= 0) return at;
    if (!list.length) return -1;
    // The first option may be below an optgroup. The selection state belongs to the select, not to
    // that immediate parent, so find the actual owner before consulting the script-owned state.
    var select = select_over(list[0]);
    var owner = select !== null ? given && given.get(select) : null;
    if (!owner && select !== null) owner = wrap(select);
    var state = owner && control_states.get(owner);
    if (state && state.noSelection) return -1;
    return 0;
  };
  // The row of the option a select stands at, and nothing where it has no options to stand at.
  var stood_upon = function (node) {
    var list = its_options(node), at = stood_at(list);
    return at < 0 ? null : row_of(list[at]);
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
  // Script can choose a selection as well as the engine reporting one. Keep that choice beside the
  // control, just like indeterminate and custom validity, and use it for all three selection getters.
  var selection_ends = function (element, row) {
    var state = state_of(element), place = state.selection || the_place(row);
    var length = Array.from(held_words(row)).length;
    return [Math.max(0, Math.min(length, place[0])), Math.max(0, Math.min(length, place[1]))];
  };
  var selection_error = function () {
    var error = new Error('The input type does not support selection.');
    error.name = 'InvalidStateError';
    throw error;
  };
  var set_selection = function (element, start, end, direction) {
    var row = row_of(element.__node);
    if (!row || !written_into(row)) selection_error();
    var length = Array.from(held_words(row)).length;
    var number = function (value) {
      value = Math.floor(Number(value) || 0);
      return Math.max(0, Math.min(length, value));
    };
    start = number(start); end = number(end);
    if (start > end) end = start;
    var state = state_of(element);
    direction = direction === undefined ? (state.selectionDirection || 'none') : String(direction);
    if (['forward', 'backward', 'none'].indexOf(direction) < 0) {
      throw new TypeError('The selection direction must be forward, backward, or none.');
    }
    state.selection = [start, end];
    state.selectionDirection = direction;
  };
  var dataset_views = new WeakMap();
  var data_key = function (name) {
    return name.slice(5).replace(/-([a-z])/g, function (_, letter) { return letter.toUpperCase(); });
  };
  var data_name = function (key) {
    return 'data-' + String(key).replace(/[A-Z]/g, function (letter) { return '-' + letter.toLowerCase(); });
  };
  var dataset_of = function (element) {
    var cached = dataset_views.get(element);
    if (cached) return cached;
    var self = element;
    var view = new Proxy({}, {
      get: function (_, key) {
        if (typeof key !== 'string') return undefined;
        var row = row_of(self.__node);
        if (!row) return undefined;
        var name = data_name(key), attrs = row.attrs || {};
        return Object.prototype.hasOwnProperty.call(attrs, name) ? attrs[name] : undefined;
      },
      set: function (_, key, value) {
        write_attr(self.__node, data_name(key), text(value));
        return true;
      },
      deleteProperty: function (_, key) {
        write_unattr(self.__node, data_name(key));
        return true;
      },
      has: function (_, key) {
        var row = row_of(self.__node);
        return !!row && Object.prototype.hasOwnProperty.call(row.attrs || {}, data_name(key));
      },
      ownKeys: function () {
        var row = row_of(self.__node), keys = [];
        if (!row) return keys;
        for (var name in (row.attrs || {})) {
          if (name.indexOf('data-') === 0) keys.push(data_key(name));
        }
        return keys;
      },
      getOwnPropertyDescriptor: function (_, key) {
        if (typeof key !== 'string') return undefined;
        var row = row_of(self.__node), name = data_name(key);
        if (!row || !Object.prototype.hasOwnProperty.call(row.attrs || {}, name)) return undefined;
        return { configurable: true, enumerable: true, value: row.attrs[name] };
      }
    });
    dataset_views.set(element, view);
    return view;
  };

  // A live NamedNodeMap for the same attribute rows used by getAttribute and setAttribute. Named
  // properties return stable Attr objects; their value and nodeValue remain linked to the element.
  var attribute_views = new WeakMap();
  var attribute_names = function (element) {
    var row = row_of(element.__node);
    return row ? Object.keys(row.attrs || {}) : [];
  };
  var attribute_object = function (element, name, cache) {
    if (cache[name]) return cache[name];
    var object = {
      get name() { return name; },
      get nodeName() { return name; },
      get value() {
        var row = row_of(element.__node);
        return row && holds(row.attrs, name) ? String(row.attrs[name]) : '';
      },
      set value(value) { write_attr(element.__node, name, text(value)); },
      get nodeValue() { return this.value; },
      set nodeValue(value) { this.value = value; },
      get ownerElement() { return element; },
      get specified() { return true; }
    };
    cache[name] = object;
    return object;
  };
  var attributes_of = function (element) {
    var cached = attribute_views.get(element);
    if (cached) return cached;
    var cache = Object.create(null);
    var target = {};
    Object.defineProperties(target, {
      length: { get: function () { return attribute_names(element).length; } },
      item: { value: function (index) {
        var name = attribute_names(element)[Number(index)];
        return name === undefined ? null : attribute_object(element, name, cache);
      } },
      namedItem: { value: function (name) {
        name = String(name).toLowerCase();
        return attribute_names(element).indexOf(name) < 0 ? null : attribute_object(element, name, cache);
      } },
      toString: { value: function () { return '[object NamedNodeMap]'; } }
    });
    var view = new Proxy(target, {
      get: function (_, key) {
        if (typeof key !== 'string' || key in target) return target[key];
        var names = attribute_names(element);
        if (/^(?:0|[1-9][0-9]*)$/.test(key)) {
          var indexed = names[Number(key)];
          return indexed === undefined ? undefined : attribute_object(element, indexed, cache);
        }
        var name = key.toLowerCase();
        return names.indexOf(name) < 0 ? undefined : attribute_object(element, name, cache);
      },
      has: function (_, key) {
        return key in target || (typeof key === 'string' &&
          attribute_names(element).indexOf(key.toLowerCase()) >= 0);
      }
    });
    attribute_views.set(element, view);
    return view;
  };

  // Inline styles are attributes in the engine's DOM, just like every other attribute. Keep a
  // CSSStyleDeclaration-shaped view over that attribute rather than a second copy: a style read after
  // setAttribute('style', …), or after the engine has applied another script's write, must see the new
  // value. The proxy also gives the usual camelCase properties (height, backgroundColor, …) without
  // maintaining a list of CSS names which would quickly become wrong.
  var style_views = new WeakMap();
  var style_name = function (name) {
    name = String(name).trim();
    if (name.indexOf('--') === 0) return name;
    // CSS property names are ASCII case-insensitive. Camel-case is a JavaScript convenience;
    // an all-caps or already hyphenated name is a CSS name, not a sequence of camel-case words.
    if (name.indexOf('-') !== -1 || name === name.toUpperCase()) return name.toLowerCase();
    return name.replace(/[A-Z]/g, function (letter) { return '-' + letter.toLowerCase(); }).toLowerCase();
  };
  var parse_style = function (source) {
    var text = String(source === undefined || source === null ? '' : source), out = [];
    var start = 0, quote = '', depth = 0;
    for (var i = 0; i <= text.length; i++) {
      var ch = text.charAt(i);
      if (quote) {
        if (ch === quote && text.charAt(i - 1) !== '\\') quote = '';
        continue;
      }
      if (ch === '"' || ch === "'") { quote = ch; continue; }
      if (ch === '(') depth++;
      else if (ch === ')' && depth > 0) depth--;
      if ((ch === ';' && depth === 0) || i === text.length) {
        var part = text.slice(start, i), colon = part.indexOf(':');
        start = i + 1;
        if (colon < 0) continue;
        var name = part.slice(0, colon).trim();
        if (!name) continue;
        var value = part.slice(colon + 1).trim(), priority = '';
        var important = /\s*!important\s*$/i.exec(value);
        if (important) {
          priority = 'important';
          value = value.slice(0, important.index).trim();
        }
        out.push({ name: style_name(name), value: value, priority: priority });
      }
    }
    return out;
  };
  var declarations_of = function (element) {
    var row = row_of(element.__node);
    return parse_style(row && holds(row.attrs, 'style') ? row.attrs.style : '');
  };
  var style_text = function (declarations) {
    var out = [];
    for (var i = 0; i < declarations.length; i++) {
      var d = declarations[i];
      if (d.value !== '') out.push(d.name + ': ' + d.value + (d.priority ? ' !important' : ''));
    }
    return out.join('; ');
  };
  var write_style = function (element, declarations) {
    var value = style_text(declarations), row = row_of(element.__node);
    var old = row && holds(row.attrs, 'style') ? String(row.attrs.style) : '';
    if (value !== old) write_attr(element.__node, 'style', value);
  };
  var style_value = function (element, name) {
    name = style_name(name);
    var declarations = declarations_of(element);
    for (var i = 0; i < declarations.length; i++) {
      if (declarations[i].name === name) return declarations[i].value;
    }
    return '';
  };
  var style_priority = function (element, name) {
    name = style_name(name);
    var declarations = declarations_of(element);
    for (var i = 0; i < declarations.length; i++) {
      if (declarations[i].name === name) return declarations[i].priority;
    }
    return '';
  };
  var set_style = function (element, name, value, priority) {
    name = style_name(name);
    value = text(value);
    var declarations = declarations_of(element), kept = [], found = false;
    for (var i = 0; i < declarations.length; i++) {
      var d = declarations[i];
      if (d.name !== name) { kept.push(d); continue; }
      if (!found && value !== '') {
        d.value = value;
        d.priority = String(priority).toLowerCase() === 'important' ? 'important' : '';
        kept.push(d);
        found = true;
      }
    }
    if (!found && value !== '') kept.push({ name: name, value: value,
      priority: String(priority).toLowerCase() === 'important' ? 'important' : '' });
    write_style(element, kept);
  };
  var remove_style = function (element, name) {
    name = style_name(name);
    var declarations = declarations_of(element), kept = [], old = '';
    for (var i = 0; i < declarations.length; i++) {
      var d = declarations[i];
      if (d.name === name) { if (!old) old = d.value; }
      else kept.push(d);
    }
    write_style(element, kept);
    return old;
  };

  var style_of = function (element) {
    var cached = style_views.get(element);
    if (cached) return cached;
    var target = {};
    Object.defineProperties(target, {
      cssText: {
        get: function () { return style_text(declarations_of(element)); },
        set: function (value) { write_style(element, parse_style(text(value))); }
      },
      length: { get: function () { return declarations_of(element).length; } },
      item: { value: function (index) {
        var d = declarations_of(element)[Number(index)];
        return d ? d.name : '';
      } },
      getPropertyValue: { value: function (name) { return style_value(element, name); } },
      getPropertyPriority: { value: function (name) { return style_priority(element, name); } },
      setProperty: { value: function (name, value, priority) {
        set_style(element, name, value, priority);
      } },
      removeProperty: { value: function (name) { return remove_style(element, name); } },
      toString: { value: function () { return this.cssText; } }
    });
    var view = new Proxy(target, {
      get: function (_, key) {
        if (typeof key !== 'string' || key in target) return target[key];
        return style_value(element, key);
      },
      set: function (_, key, value) {
        if (typeof key !== 'string') { target[key] = value; return true; }
        if (key in target) { target[key] = value; return true; }
        set_style(element, key, value, '');
        return true;
      },
      has: function (_, key) {
        return key in target || (typeof key === 'string' && style_value(element, key) !== '');
      }
    });
    style_views.set(element, view);
    return view;
  };

  // Computed styles are read from the cascade, not from the inline declaration above. The native
  // query receives the current optimistic attributes and parent as well as the page snapshot, so a
  // read immediately after setAttribute or appendChild sees the write. The object is read-only; the
  // mutable declaration returned by element.style remains the inline-style view.
  var computed_value = function (element, name) {
    if (!element || typeof element.__node !== 'number') {
      throw new TypeError('getComputedStyle wants an Element');
    }
    var row = row_of(element.__node), attrs = [];
    if (row && row.attrs) {
      for (var key in row.attrs) {
        if (holds(row.attrs, key)) attrs.push(key, row.attrs[key]);
      }
    }
    return String(__fritsComputedStyle(element.__node, style_name(name),
      row ? row.parent : NO_NODE, row && row.tag ? row.tag : 'div', attrs));
  };
  var computed_views = new WeakMap();
  function CSSStyleDeclaration() {
    throw new TypeError('Illegal constructor');
  }
  CSSStyleDeclaration.prototype.constructor = CSSStyleDeclaration;
  var computed_style = function (element) {
    var cached = computed_views.get(element);
    if (cached) return cached;
    var target = Object.create(CSSStyleDeclaration.prototype);
    Object.defineProperties(target, {
      cssText: { get: function () { return ''; }, set: function () {} },
      length: { get: function () { return 0; } },
      item: { value: function () { return ''; } },
      getPropertyValue: { value: function (name) { return computed_value(element, name); } },
      getPropertyPriority: { value: function () { return ''; } },
      toString: { value: function () { return '[object CSSStyleDeclaration]'; } }
    });
    var view = new Proxy(target, {
      get: function (_, key) {
        if (typeof key !== 'string' || key in target) return target[key];
        return computed_value(element, key);
      },
      set: function () { return true; },
      has: function (_, key) {
        return key in target || (typeof key === 'string' &&
          computed_value(element, key) !== '');
      }
    });
    computed_views.set(element, view);
    return view;
  };
  globalThis.CSSStyleDeclaration = CSSStyleDeclaration;
  globalThis.getComputedStyle = function (element) { return computed_style(element); };

  // What one element will tell a script. Every one of these is read out of the row the engine sent
  // rather than stored, so there is nowhere for the two to disagree; and the ones a page would normally
  // write say what cannot be done instead of doing nothing.
  Object.defineProperties(Element.prototype, {
    nodeType: { get: function () {
      var r = row_of(this.__node);
      if (r) return r.kind || 1;
      var m = made.get(this.__node);
      return m && m.kind ? m.kind : 1;
    } },
    tagName: { get: function () {
      var r = row_of(this.__node);
      return r && (r.kind || 1) === 1 ? r.tag.toUpperCase() : undefined;
    } },
    nodeName: { get: function () {
      var r = row_of(this.__node);
      if (!r) return '';
      if ((r.kind || 1) === 1) return r.tag.toUpperCase();
      return r.kind === 3 ? '#text' : r.kind === 8 ? '#comment' : r.kind === 9 ? '#document'
        : r.kind === 11 ? '#document-fragment' : '#doctype';
    } },
    localName: { get: function () {
      var r = row_of(this.__node);
      return r && (r.kind || 1) === 1 ? r.tag : undefined;
    } },
    namespaceURI: { get: function () {
      var r = row_of(this.__node);
      if (!r || (r.kind || 1) !== 1) return null;
      if (r.namespace) return r.namespace;
      return svg_row(r) ? 'http://www.w3.org/2000/svg' : 'http://www.w3.org/1999/xhtml';
    } },
    id: {
      get: function () { var r = row_of(this.__node); return r ? r.id : ''; },
      set: function (v) { write_attr(this.__node, 'id', text(v)); }
    },
    className: {
      get: function () { var r = row_of(this.__node); return r ? r.class.join(' ') : ''; },
      set: function (v) { write_attr(this.__node, 'class', text(v)); }
    },
    dataset: { get: function () { return dataset_of(this); } },
    attributes: { get: function () { return attributes_of(this); } },
    style: { get: function () { return style_of(this); } },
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
        try { return new URL(raw, current_url()).href; }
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
      get: function () {
        var r = row_of(this.__node);
        if (!r) return '';
        return optimistic_text_dirty ? optimistic_text(this.__node) : r.text;
      },
      set: function (v) { write_text(this.__node, text(v)); }
    },
    innerHTML: {
      get: function () {
        if (html_writes.has(this.__node)) return html_writes.get(this.__node);
        if (made.has(this.__node)) return '';
        return __fritsSerialize(this.__node, false);
      },
      set: function (v) { write_html(this.__node, text(v)); }
    },
    outerHTML: { get: function () {
      if (made.has(this.__node)) return '';
      return __fritsSerialize(this.__node, true);
    } },
    content: { get: function () {
      var m = made.get(this.__node);
      if (!m || m.tag !== 'template') return undefined;
      if (m.content === undefined) {
        var fragment = make_fragment();
        m.content = fragment.__node;
      }
      return wrap(m.content);
    } },
    nodeValue: {
      get: function () {
        var r = row_of(this.__node), kind = r ? (r.kind || 1) : 1;
        return kind === 3 || kind === 8 ? r.text : null;
      },
      set: function (v) {
        var r = row_of(this.__node), kind = r ? (r.kind || 1) : 1;
        if (kind === 3 || kind === 8) write_text(this.__node, text(v));
      }
    },
    data: {
      get: function () { return this.nodeValue; },
      set: function (v) { this.nodeValue = text(v); }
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
    // means. The two ends are counted in characters of the very words `value` answers. A checkbox, a
    // `<select>` and a paragraph have no words a reader is writing, so answer nothing, as they do for
    // `value`. Script-created selections use the same control state as the other mutable control APIs.
    selectionStart: { get: function () {
      var r = row_of(this.__node);
      return r && written_into(r) ? selection_ends(this, r)[0] : undefined;
    }, set: function (value) {
      var r = row_of(this.__node);
      if (!r || !written_into(r)) selection_error();
      var ends = selection_ends(this, r), length = Array.from(held_words(r)).length;
      value = Math.max(0, Math.min(length, Math.floor(Number(value) || 0)));
      set_selection(this, value, Math.max(value, ends[1]), state_of(this).selectionDirection);
    } },
    selectionEnd: { get: function () {
      var r = row_of(this.__node);
      return r && written_into(r) ? selection_ends(this, r)[1] : undefined;
    }, set: function (value) {
      var r = row_of(this.__node);
      if (!r || !written_into(r)) selection_error();
      var ends = selection_ends(this, r), length = Array.from(held_words(r)).length;
      value = Math.max(0, Math.min(length, Math.floor(Number(value) || 0)));
      set_selection(this, Math.min(ends[0], value), value, state_of(this).selectionDirection);
    } },
    selectionDirection: { get: function () {
      var r = row_of(this.__node);
      // The engine reports an unordered pair, so a reader-created selection has direction `none`.
      return r && written_into(r) ? (state_of(this).selectionDirection || 'none') : undefined;
    }, set: function (value) {
      var r = row_of(this.__node);
      if (!r || !written_into(r)) selection_error();
      value = String(value);
      if (['forward', 'backward', 'none'].indexOf(value) < 0) {
        throw new TypeError('The selection direction must be forward, backward, or none.');
      }
      var ends = selection_ends(this, r);
      set_selection(this, ends[0], ends[1], value);
    } },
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
    scrollWidth: { get: function () { return scroll_size_of(this.__node).width; } },
    scrollHeight: { get: function () { return scroll_size_of(this.__node).height; } },
    // offsetWidth/offsetHeight describe the border box in CSS pixels, not the viewport-relative
    // rectangle returned by getBoundingClientRect. The native rect already excludes scroll from
    // its dimensions, so rounding it gives the integer layout size expected by older widgets.
    offsetWidth: { get: function () { return Math.round(rect_of(this.__node).width); } },
    offsetHeight: { get: function () { return Math.round(rect_of(this.__node).height); } },
    firstElementChild: { get: function () {
      var r = row_of(this.__node);
      return r && r.children.length ? wrap(r.children[0]) : null;
    } },
    lastElementChild: { get: function () {
      var r = row_of(this.__node);
      return r && r.children.length ? wrap(r.children[r.children.length - 1]) : null;
    } },
    parentNode: { get: function () { var r = row_of(this.__node); return r ? wrap(r.parent) : null; } },
    parentElement: { get: function () {
      var r = row_of(this.__node);
      if (!r || typeof r.parent !== 'number' || r.parent === 0 || r.parent === NO_NODE) return null;
      return wrap(r.parent);
    } }
  });

  Object.defineProperties(HTMLImageElement.prototype, {
    src: {
      get: function () { return image_source(this.__node); },
      set: function (v) { write_attr(this.__node, 'src', text(v)); }
    },
    currentSrc: { get: function () { return image_state(this.__node).src; } },
    naturalWidth: { get: function () { return image_state(this.__node).naturalWidth; } },
    naturalHeight: { get: function () { return image_state(this.__node).naturalHeight; } },
    complete: { get: function () { return image_state(this.__node).complete; } },
    width: {
      get: function () { return image_dimension(this, 'width'); },
      set: function (v) { write_attr(this.__node, 'width', text(v)); }
    },
    height: {
      get: function () { return image_dimension(this, 'height'); },
      set: function (v) { write_attr(this.__node, 'height', text(v)); }
    }
  });

  initialize_html_interfaces();

  var slot_nodes = function (slot, flatten, elements, seen) {
    seen = seen || new Set();
    if (seen.has(slot.__node)) return [];
    seen.add(slot.__node);
    // Fallback content is used only by flattened traversal, and only when this slot has no
    // directly assigned nodes. Keep node ids until the final element filter so text nodes can
    // pass through nested slots without being mistaken for elements.
    var source = slot_assigned(slot.__node);
    if (flatten && source.length === 0) source = range_children(slot.__node);
    var out = [];
    for (var i = 0; i < source.length; i++) {
      var node = wrap(source[i]);
      if (!node) continue;
      if (flatten && node.nodeName === 'SLOT') {
        var nested = slot_nodes(node, true, elements, seen);
        for (var j = 0; j < nested.length; j++) out.push(nested[j]);
      } else if (!elements || node.nodeType === 1) {
        out.push(node);
      }
    }
    return out;
  };
  Object.defineProperties(globalThis.HTMLSlotElement.prototype, {
    assignedNodes: { configurable: true, value: function (options) {
      return slot_nodes(this, !!(options && options.flatten), false);
    } },
    assignedElements: { configurable: true, value: function (options) {
      return slot_nodes(this, !!(options && options.flatten), true);
    } }
  });

  var selection_range = function (start, end, direction) {
    set_selection(this, start, end, direction);
  };
  HTMLInputElement.prototype.setSelectionRange = selection_range;
  HTMLTextAreaElement.prototype.setSelectionRange = selection_range;
  HTMLInputElement.prototype.select = function () {
    var row = row_of(this.__node);
    if (!row || !written_into(row)) selection_error();
    set_selection(this, 0, Array.from(held_words(row)).length, 'none');
  };
  HTMLTextAreaElement.prototype.select = HTMLInputElement.prototype.select;

  // Attribute names are lowercased on both sides, which is what an HTML document does with them —
  // a page asking for `HREF` is not asking for a different attribute than one asking for `href`.
  Element.prototype.getAttribute = function (name) {
    var r = row_of(this.__node);
    if (!r) return null;
    var key = String(name).toLowerCase();
    return holds(r.attrs, key) ? r.attrs[key] : null;
  };
  Element.prototype.hasAttribute = function (name) { return this.getAttribute(name) !== null; };
  Element.prototype.matches = function (selector) {
    return matches_chain(this.__node, parse(selector), this.__node);
  };
  Element.prototype.closest = function (selector) {
    var chains = parse(selector), at = this.__node, scope = this.__node;
    for (;;) {
      var row = row_of(at);
      if (!row) return null;
      if (matches_chain(at, chains, scope)) return wrap(at);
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
  Element.prototype.getElementsByTagName = function (name) {
    var wanted = text(name).toLowerCase(), list = below(this.__node), out = [];
    for (var i = 0; i < list.length; i++) {
      var row = row_of(list[i]);
      if (row && (wanted === '*' || row.tag === wanted)) out.push(wrap(list[i]));
    }
    return out;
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
  Element.prototype.replaceChildren = function () {
    var old = this.childNodes.slice();
    for (var i = 0; i < old.length; i++) this.removeChild(old[i]);
    // A made element's synthetic text node can be unbuilt; textContent is the one path that
    // clears that description as well as the ordinary children removed above.
    if (this.childNodes.length) this.textContent = '';
    html_writes.delete(this.__node);
    for (var j = 0; j < arguments.length; j++) this.append(as_node(arguments[j]));
  };
  /// A node put in front of `before`, which is how a page puts something at the head of a list.
  Element.prototype.insertBefore = function (child, before) {
    var node = child ? child.__node : undefined;
    if (node === undefined) throw new TypeError('insertBefore wants a node of this document');
    var where = before && before.__node !== undefined ? before.__node : undefined;
    put(this.__node, node, where);
    return child;
  };
  /// Parse HTML in this element's context, then put the fragment at the requested position. Going
  /// through `insertBefore` is important: it builds and adopts made nodes exactly as appendChild
  /// does, and flattens the fragment instead of inserting the fragment node itself.
  Element.prototype.insertAdjacentHTML = function (position, html) {
    position = String(position);
    if (position !== 'beforebegin' && position !== 'afterbegin' &&
        position !== 'beforeend' && position !== 'afterend') {
      throw new DOMException('The position must be beforebegin, afterbegin, beforeend or afterend.',
        'SyntaxError');
    }
    var row = row_of(this.__node);
    if (!row) return;
    var parent = this, anchor, context = this;
    if (position === 'beforebegin' || position === 'afterend') {
      // The sibling positions need a parent. A detached element has nowhere to insert, but the two
      // child positions above still work on its made-node description.
      if (row.parent === undefined || row.parent === NO_NODE) return;
      parent = wrap(row.parent);
      if (!parent || typeof parent.insertBefore !== 'function') return;
      context = parent;
      anchor = position === 'beforebegin' ? this : this.nextSibling;
    } else {
      anchor = position === 'afterbegin' ? this.firstChild : undefined;
    }
    var fragment = parse_html_fragment(String(html),
      context.tagName ? context.tagName.toLowerCase() : '', context.namespaceURI);
    parent.insertBefore(fragment, anchor);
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
  var as_node = function (value) {
    return value && typeof value.__node === 'number'
      ? value
      : globalThis.document.createTextNode(text(value));
  };
  var sibling_of = function (node, elements, backward) {
    var row = row_of(node);
    if (!row) return null;
    var parent = row_of(row.parent);
    if (!parent) return null;
    var list = elements ? parent.children : direct_nodes(parent);
    var at = list.indexOf(node), other = backward ? at - 1 : at + 1;
    return other >= 0 && other < list.length ? wrap(list[other]) : null;
  };
  Object.defineProperties(Element.prototype, {
    previousSibling: { get: function () { return sibling_of(this.__node, false, true); } },
    nextSibling: { get: function () { return sibling_of(this.__node, false, false); } },
    previousElementSibling: { get: function () { return sibling_of(this.__node, true, true); } },
    nextElementSibling: { get: function () { return sibling_of(this.__node, true, false); } }
  });
  Element.prototype.cloneNode = function (deep) {
    var row = row_of(this.__node);
    if (!row) return null;
    var kind = row.kind || 1, copy;
    if (kind === 11) copy = make_fragment();
    else if (kind === 1) copy = globalThis.document.createElement(row.tag);
    else if (kind === 3) copy = globalThis.document.createTextNode(row.text);
    else if (kind === 8) copy = globalThis.document.createComment(row.text);
    else return null;
    for (var name in (row.attrs || {})) copy.setAttribute(name, row.attrs[name]);
    if (deep && (kind === 1 || kind === 11)) {
      if (kind === 1) {
        var own = made.get(this.__node);
        if (own && own.text !== '') copy.appendChild(globalThis.document.createTextNode(own.text));
      }
      var children = direct_nodes(row);
      for (var i = 0; i < children.length; i++) {
        var child = wrap(children[i]);
        if (child) {
          var cloned = child.cloneNode(true);
          if (cloned) copy.appendChild(cloned);
        }
      }
    }
    return copy;
  };
  Element.prototype.before = function () {
    var row = row_of(this.__node);
    if (!row || row.parent === NO_NODE) return;
    var parent = wrap(row.parent);
    if (!parent || typeof parent.insertBefore !== 'function') return;
    for (var i = 0; i < arguments.length; i++) parent.insertBefore(as_node(arguments[i]), this);
  };
  Element.prototype.after = function () {
    var row = row_of(this.__node);
    if (!row || row.parent === NO_NODE) return;
    var parent = wrap(row.parent), next = this.nextSibling;
    if (!parent || typeof parent.insertBefore !== 'function') return;
    for (var i = 0; i < arguments.length; i++) parent.insertBefore(as_node(arguments[i]), next);
  };
  Element.prototype.prepend = function () {
    var before = this.firstChild;
    for (var i = 0; i < arguments.length; i++) this.insertBefore(as_node(arguments[i]), before);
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
    var kind = r.kind || 1;
    if (kind !== 1 && kind !== 9 && kind !== 11) return false;
    var direct = direct_nodes(r);
    if (direct.length > 0) return true;
    var m = made.get(this.__node);
    return !!(m && (m.text.length > 0 || m.kids.length > 0)) || (!m && r.text.length > 0);
  };
  // The children a page walks a whole subtree with, text nodes included — `children` above is the
  // elements only, which is what a page counting boxes wants and what `childNodes` is not.
  Object.defineProperties(Element.prototype, {
    childNodes: { get: function () {
      var r = row_of(this.__node);
      if (!r) return [];
      var out = [];
      var direct = direct_nodes(r);
      var m = made.get(this.__node);
      // A made element's own words are one node of the description's rather than a new node per
      // reading: a page that walked `firstChild` twice would otherwise be handed two nodes that were
      // never the same node, and `contains` between them would answer false about a node it had just
      // been given.
      if (m && (m.kind || 1) === 1 && m.text !== '') {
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
      for (var i = 0; i < direct.length; i++) out.push(wrap(direct[i]));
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
  Element.prototype.getBoundingClientRect = function () { return rect_of(this.__node); };
  Element.prototype.scrollIntoView = function (arg) {
    var block = 'start', inline = 'nearest';
    if (typeof arg === 'string') block = arg;
    else if (arg === true) block = 'start';
    else if (arg === false) block = 'end';
    else if (arg && typeof arg === 'object') {
      if (arg.block !== undefined) block = String(arg.block);
      if (arg.inline !== undefined) inline = String(arg.inline);
    }
    if (block !== 'start' && block !== 'center' && block !== 'end' && block !== 'nearest' ||
        inline !== 'start' && inline !== 'center' && inline !== 'end' && inline !== 'nearest') {
      throw new TypeError('scrollIntoView wants start, center, end or nearest alignment');
    }
    __fritsScrollIntoView(this.__node, block, inline, geometry_rows());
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
  var make = function (tag, kind, namespace) {
    read();
    var node = __fritsMake();
    var ns = kind === 1
      ? namespace || (tag === 'svg' ? 'http://www.w3.org/2000/svg' : 'http://www.w3.org/1999/xhtml')
      : null;
    made.set(node, {
      tag: tag,
      kind: kind,
      namespace: ns,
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
    var C = custom_definitions.get(tag);
    var Constructor = html_constructors[tag]
      || ((html_known[tag] || tag.indexOf('-') !== -1) ? HTMLElement : HTMLUnknownElement);
    var object = kind === 11 ? new DocumentFragment(node)
      : kind !== 1 ? new Element(node)
      : C ? construct_custom(C, node) : ns === 'http://www.w3.org/2000/svg' ? make_svg(node, tag)
      : new Constructor(node);
    if (C) custom_upgraded.add(node);
    given.set(node, object);
    return object;
  };

  var make_fragment = function () { return make('', 11, null); };
  var HTML_NAMESPACE = 'http://www.w3.org/1999/xhtml';
  var SVG_NAMESPACE = 'http://www.w3.org/2000/svg';
  var MATH_NAMESPACE = 'http://www.w3.org/1998/Math/MathML';

  var mark_parsed_script = function (node) {
    if (node && node.tagName === 'SCRIPT') __fritsScriptSeen(node.__node);
  };

  // Turn one inert parser row into the same made-node description used by createElement. Children
  // are appended while the tree is still detached, so their native identities and local links are
  // built together. A template's children go into its separate content fragment instead.
  var materialize_parsed = function (row, namespace) {
    if (!row) return null;
    var kind = Number(row.kind) || 1;
    if (kind !== 1 && kind !== 3 && kind !== 8) return null;
    var tag = kind === 1 ? String(row.tag || '').toLowerCase() : '';
    var ns = kind === 1
      ? tag === 'svg' ? SVG_NAMESPACE : tag === 'math' ? MATH_NAMESPACE
      : namespace || HTML_NAMESPACE
      : null;
    var node = make(tag, kind, ns), description = made.get(node.__node);
    if (kind === 1) {
      var attrs = row.attrs || [];
      for (var i = 0; i < attrs.length; i++) {
        description.attrs[String(attrs[i][0]).toLowerCase()] = String(attrs[i][1]);
      }
      if (row.text && (!row.children || !row.children.length)) description.text = String(row.text);
    } else {
      description.text = String(row.text || '');
    }
    var content = node;
    if (kind === 1 && tag === 'template') {
      content = make_fragment();
      description.content = content.__node;
    }
    var children = row.children || [];
    for (var j = 0; j < children.length; j++) {
      var child = materialize_parsed(children[j], ns);
      if (child) {
        put(content.__node, child.__node, undefined);
        mark_parsed_script(child);
      }
    }
    return node;
  };

  var parse_into_fragment = function (fragment, html, context_tag, namespace) {
    var description = made.get(fragment);
    if (!description || description.kind !== 11) {
      throw new TypeError('a fragment description is required');
    }
    for (var i = 0; i < description.kids.length; i++) {
      var old = made.get(description.kids[i]);
      if (old) old.parent = undefined;
    }
    description.kids = [];
    html = String(html);
    html_writes.set(fragment, html);
    var rows = __fritsParseFragment(html, context_tag || '');
    namespace = namespace || (context_tag === 'svg' ? SVG_NAMESPACE
      : context_tag === 'math' ? MATH_NAMESPACE : HTML_NAMESPACE);
    for (var j = 0; j < rows.length; j++) {
      var child = materialize_parsed(rows[j], namespace);
      if (child) {
        put(fragment, child.__node, undefined);
        mark_parsed_script(child);
      }
    }
    return wrap(fragment);
  };
  var parse_html_fragment = function (html, context_tag, namespace) {
    var fragment = make_fragment();
    parse_into_fragment(fragment.__node, html, context_tag || '', namespace);
    return fragment;
  };

  // A tag, lowercased and trimmed the way HTML lowercases them, and refused if it is not one. An
  // empty tag would be an element with no name, which no page means and no engine can place.
  var tag_of = function (tag) {
    var named = String(tag).trim().toLowerCase();
    if (named === '') throw new TypeError('createElement wants a tag name');
    return named;
  };

  globalThis.document = {
    __node: 0,
    nodeType: 9,
    nodeName: '#document',
    get cookie() { return __fritsCookie(); },
    set cookie(v) { __fritsSetCookie(text(v)); },
    get URL() { return current_url(); },
    get documentURI() { return current_url(); },
    // The address a relative one is read against. There is no `<base>` handling here — the engine
    // resolves a document's own addresses against the document's own address, and this is the same
    // answer rather than a second one a page could be misled by.
    get baseURI() { return current_url(); },
    get title() { return __fritsTitle(); },
    set title(v) { __fritsSetTitle(text(v)); },
    get forms() { return named_items(by_tag('form')); },
    get images() { return image_collection(); },
    get readyState() { return state; },
    get characterSet() { return 'UTF-8'; },
    get compatMode() { return __fritsCompatMode(); },
    get compatibility() { return __fritsCompatMode(); },
    get defaultView() { return globalThis; },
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
    createDocumentFragment: function () { return make_fragment(); },
    createElementNS: function (namespace, tag) {
      var name = String(tag).trim();
      if (name === '') throw new TypeError('createElementNS wants a tag name');
      var ns = String(namespace);
      // SVG tag names are case-sensitive (notably foreignObject); HTML names retain the usual
      // lowercasing behavior of createElement.
      if (ns !== 'http://www.w3.org/2000/svg') name = name.toLowerCase();
      return make(name, 1, ns);
    },
    // A run of words. `nodeType` is 3 rather than 1, and it has no children of its own — which is
    // the whole of what a text node is, and the reason `appendChild(document.createTextNode(x))` is
    // how a page puts words into an element it is building.
    createTextNode: function (words) {
      var node = make('', 3);
      node.textContent = text(words);
      return node;
    },
    // Older bundles still create an Event and initialize it afterwards. Keep that path on the
    // same constructors and dispatcher used by the modern event API.
    createEvent: function (type) {
      var kind = String(type).toLowerCase();
      if (kind === 'event') return new Event('');
      if (kind === 'customevent') return new CustomEvent('');
      if (kind === 'messageevent') return new MessageEvent('');
      throw new DOMException('The event type ' + type + ' is not supported.', 'NotSupportedError');
    },
    createComment: function (words) {
      var node = make('', 8);
      node.textContent = text(words);
      return node;
    },
    createRange: function () { return new Range(); },
    getElementById: function (id) { return by_id(text(id)); },
    getElementsByTagName: function (name) { return by_tag(text(name).toLowerCase()); },
    getElementsByClassName: function (names) { return by_class(text(names)); },
    querySelector: function (selector) { return looked_one(undefined, parse(selector)); },
    querySelectorAll: function (selector) { return looked(undefined, parse(selector)); },
    referrer: '',
    hidden: false,
    visibilityState: 'visible',
    addEventListener: document_on,
    removeEventListener: document_off,
    dispatchEvent: function (event) { return dispatch(event, NO_NODE); },
    hasFocus: function () { return true; }
  };

  Object.setPrototypeOf(globalThis.document, Document.prototype);

  // The HTMLImageElement constructor is an img element with optional rendered dimensions. It is
  // deliberately the same object as document.createElement('img'), including its identity and
  // event listeners, rather than a separate JavaScript-only image record.
  globalThis.Image = function (width, height) {
    var image = globalThis.document.createElement('img');
    if (width !== undefined) image.width = width;
    if (height !== undefined) image.height = height;
    return image;
  };

  // Mutation observers keep their callbacks and registrations here. The engine sends records only
  // after applying them, so a callback reads the same document the mutation produced.
  var observers = [];
  function MutationObserver(callback) {
    if (!(this instanceof MutationObserver)) throw new TypeError('MutationObserver must be constructed with new');
    if (typeof callback !== 'function') throw new TypeError('MutationObserver wants a callback function');
    this.__callback = callback;
    this.__records = [];
    this.__observations = [];
    this.__scheduled = false;
    observers.push(this);
  }
  MutationObserver.prototype.observe = function (target, options) {
    if (!target || typeof target.__node !== 'number' || target.__node === NO_NODE) {
      throw new TypeError('observe wants a node of this document');
    }
    if (!options || typeof options !== 'object') throw new TypeError('observe wants an options object');
    var filter = null;
    if (options.attributeFilter !== undefined) {
      if (!options.attributeFilter || typeof options.attributeFilter.length !== 'number') {
        throw new TypeError('attributeFilter wants an array of attribute names');
      }
      filter = [];
      for (var i = 0; i < options.attributeFilter.length; i++) {
        filter.push(String(options.attributeFilter[i]).toLowerCase());
      }
    }
    var attributes = options.attributes;
    var character_data = options.characterData;
    if (attributes === undefined && (options.attributeOldValue !== undefined || filter)) attributes = true;
    if (character_data === undefined && options.characterDataOldValue !== undefined) character_data = true;
    attributes = !!attributes;
    character_data = !!character_data;
    var child_list = !!options.childList;
    if (!child_list && !attributes && !character_data) {
      throw new TypeError('observe wants childList, attributes or characterData');
    }
    if ((options.attributeOldValue && !attributes) ||
        (options.characterDataOldValue && !character_data) || (filter && !attributes)) {
      throw new TypeError('old values and attribute filters require their mutation type');
    }
    var observation = {
      target: target.__node,
      childList: child_list,
      attributes: attributes,
      characterData: character_data,
      subtree: !!options.subtree,
      attributeOldValue: !!options.attributeOldValue,
      characterDataOldValue: !!options.characterDataOldValue,
      attributeFilter: filter
    };
    for (var j = 0; j < this.__observations.length; j++) {
      if (this.__observations[j].target === observation.target) {
        this.__observations.splice(j, 1);
        break;
      }
    }
    this.__observations.push(observation);
  };
  MutationObserver.prototype.disconnect = function () {
    this.__observations = [];
    this.__records = [];
  };
  MutationObserver.prototype.takeRecords = function () {
    route_local_mutations();
    var records = this.__records.slice();
    this.__records = [];
    return records;
  };
  globalThis.MutationObserver = MutationObserver;
  // The engine asks this before deciding whether a mutation batch needs a snapshot and a realm
  // call. A disconnected observer can still have local journal entries waiting for acknowledgement,
  // so keep those entries in the answer even when no observer can receive a new record.
  globalThis.__fritsHasMutationObservers = function () {
    // A disconnected observer remains in this array, but has no registration that can receive a
    // record. Do not make the engine pay for a snapshot and a realm delivery for every mutation
    // merely because such an object still exists. Local records still need acknowledgement.
    for (var i = 0; i < observers.length; i++) {
      if (observers[i].__observations.length) return true;
    }
    return local_mutations.size > 0;
  };

  var mutation_matches = function (observation, row) {
    if (row.type === 'childList' && !observation.childList) return false;
    if (row.type === 'attributes' && !observation.attributes) return false;
    if (row.type === 'characterData' && !observation.characterData) return false;
    if (row.type === 'attributes' && observation.attributeFilter &&
        observation.attributeFilter.indexOf(row.attributeName) < 0) return false;
    if (row.target === observation.target) return true;
    if (!observation.subtree) return false;
    if (row.ancestors) return row.ancestors.indexOf(observation.target) >= 0;
    var at = row.target;
    while (at !== NO_NODE) {
      if (at === observation.target) return true;
      if (at === 0) return false;
      var current = row_of(at);
      if (!current) return false;
      at = current.parent;
    }
    return false;
  };
  var mutation_sibling = function (node) {
    return node === null || node === undefined ? null : wrap(node);
  };
  var mutation_record = function (observation, row) {
    var added = [], removed = [];
    for (var i = 0; i < row.addedNodes.length; i++) added.push(wrap(row.addedNodes[i]));
    for (var j = 0; j < row.removedNodes.length; j++) removed.push(wrap(row.removedNodes[j]));
    var old = null;
    if (row.type === 'attributes' && observation.attributeOldValue) old = row.oldValue;
    if (row.type === 'characterData' && observation.characterDataOldValue) old = row.oldValue;
    return {
      type: row.type,
      target: wrap(row.target),
      addedNodes: added,
      removedNodes: removed,
      previousSibling: mutation_sibling(row.previousSibling),
      nextSibling: mutation_sibling(row.nextSibling),
      attributeName: row.attributeName,
      attributeNamespace: null,
      oldValue: old
    };
  };
  var schedule_mutation = function (observer) {
    if (observer.__scheduled || !observer.__records.length) return;
    observer.__scheduled = true;
    queueMicrotask(function () {
      observer.__scheduled = false;
      if (!observer.__records.length || !observer.__observations.length) return;
      var records = observer.takeRecords();
      if (!records.length) return;
      try {
        observer.__callback.call(observer, records, observer);
      } catch (e) {
        __fritsConsole(2, 'Uncaught ' + text(e));
      }
    });
  };
  var route_mutation = function (row) {
    for (var j = 0; j < observers.length; j++) {
      var observer = observers[j];
      for (var k = 0; k < observer.__observations.length; k++) {
        var observation = observer.__observations[k];
        if (!mutation_matches(observation, row)) continue;
        observer.__records.push(mutation_record(observation, row));
        break;
      }
    }
  };
  var route_local_mutations = function () {
    read();
    local_mutations.forEach(function (rows, tag) {
      if (local_routed.has(tag)) return;
      for (var i = 0; i < rows.length; i++) route_mutation(rows[i]);
      local_routed.add(tag);
    });
  };
  globalThis.__fritsMutate = function (rows) {
    read();
    route_local_mutations();
    var acknowledged = new Map();
    for (var i = 0; i < rows.length; i++) {
      var row = rows[i], tagged = row.tag !== null && row.tag !== undefined;
      // Tags are allocated in effect order. The high-water mark is a one-way acknowledgement for
      // the rest of this realm, so a surplus or delayed engine row cannot be routed as a new one.
      if (tagged && row.tag <= acknowledged_mutation_through) continue;
      if (tagged && local_mutations.has(row.tag)) {
        var count = (acknowledged.get(row.tag) || 0) + 1;
        acknowledged.set(row.tag, count);
        if (count >= local_mutations.get(row.tag).length) {
          local_mutations.delete(row.tag);
          local_routed.delete(row.tag);
          if (row.tag > acknowledged_mutation_through) {
            acknowledged_mutation_through = row.tag;
          }
        }
        continue;
      }
      route_mutation(row);
    }
    for (var j = 0; j < observers.length; j++) schedule_mutation(observers[j]);
  };

  var intersection_observers = [];
  var resize_observers = [];
  var intersection_watched = false;
  var watch_intersections = function (active) {
    active = !!active;
    if (intersection_watched === active) return;
    intersection_watched = active;
    __fritsIntersectionWatch(active);
  };
  var refresh_intersection_watch = function () {
    var active = false;
    for (var i = 0; i < intersection_observers.length; i++) {
      if (intersection_observers[i].__targets.length) { active = true; break; }
    }
    // Both observer kinds share the engine's geometry tick. Keeping one watch flag avoids a realm
    // round trip on every pump for pages that observe neither kind.
    if (!active) {
      for (var j = 0; j < resize_observers.length; j++) {
        if (resize_observers[j].__targets.length) { active = true; break; }
      }
    }
    if (!active) {
      for (var k = 0; k < media_queries.length; k++) {
        if (media_queries[k].__listeners.length) { active = true; break; }
      }
    }
    watch_intersections(active);
  };
  var intersection_thresholds = function (input) {
    var list = Array.isArray(input) ? input.slice() : [input === undefined ? 0 : input];
    if (!list.length) list = [0];
    var out = [];
    for (var i = 0; i < list.length; i++) {
      var value = Number(list[i]);
      if (!isFinite(value) || value < 0 || value > 1) throw new RangeError('threshold must be between 0 and 1');
      out.push(value);
    }
    out.sort(function (a, b) { return a - b; });
    return out;
  };
  var intersection_margin = function (input) {
    var parts = String(input === undefined ? '0px' : input).trim().split(/\s+/),
        values = [];
    if (!parts.length || parts.length > 4 || parts[0] === '') throw new RangeError('invalid rootMargin');
    for (var i = 0; i < parts.length; i++) {
      var match = /^([+-]?(?:\d+\.?\d*|\.\d+))(px|%)?$/.exec(parts[i]),
          value = match ? Number(match[1]) : NaN,
          unit = match && match[2] ? match[2] : 'px';
      if (!isFinite(value) || (match && !match[2] && value !== 0)) throw new RangeError('invalid rootMargin');
      values.push({ value: value, unit: unit });
    }
    if (values.length === 1) return [values[0], values[0], values[0], values[0]];
    if (values.length === 2) return [values[0], values[1], values[0], values[1]];
    if (values.length === 3) return [values[0], values[1], values[2], values[1]];
    return values;
  };
  function IntersectionObserver(callback, options) {
    if (!(this instanceof IntersectionObserver)) throw new TypeError('IntersectionObserver must be constructed with new');
    if (typeof callback !== 'function') throw new TypeError('IntersectionObserver wants a callback function');
    options = options || {};
    this.__callback = callback;
    this.__root = options.root || null;
    if (this.__root && (typeof this.__root.__node !== 'number' || this.__root.nodeType !== 1)) {
      throw new TypeError('root must be an element or null');
    }
    this.__rootMargin = intersection_margin(options.rootMargin);
    this.__thresholds = intersection_thresholds(options.threshold);
    this.__targets = [];
    this.__previous = new Map();
    this.__updateScheduled = false;
    this.__callbackScheduled = false;
    intersection_observers.push(this);
  }
  IntersectionObserver.prototype.observe = function (target) {
    if (!target || typeof target.__node !== 'number' || target.nodeType !== 1) {
      throw new TypeError('observe wants an element');
    }
    for (var i = 0; i < this.__targets.length; i++) {
      if (this.__targets[i].__node === target.__node) return;
    }
    this.__targets.push(target);
    refresh_intersection_watch();
    schedule_intersection(this);
  };
  IntersectionObserver.prototype.unobserve = function (target) {
    if (!target || typeof target.__node !== 'number') return;
    for (var i = 0; i < this.__targets.length; i++) {
      if (this.__targets[i].__node === target.__node) {
        this.__targets.splice(i, 1);
        this.__previous.delete(target.__node);
        break;
      }
    }
    refresh_intersection_watch();
  };
  IntersectionObserver.prototype.disconnect = function () {
    this.__targets = [];
    this.__previous = new Map();
    this.__pendingEntries = [];
    refresh_intersection_watch();
  };
  globalThis.IntersectionObserver = IntersectionObserver;

  var intersection_expand = function (rect, margin) {
    var top = margin[0].value * (margin[0].unit === '%' ? rect.height / 100 : 1),
        right = margin[1].value * (margin[1].unit === '%' ? rect.width / 100 : 1),
        bottom = margin[2].value * (margin[2].unit === '%' ? rect.height / 100 : 1),
        left = margin[3].value * (margin[3].unit === '%' ? rect.width / 100 : 1);
    return rect_object(rect.left - left, rect.top - top,
      rect.width + left + right, rect.height + top + bottom);
  };
  var intersection_between = function (a, b) {
    var left = Math.max(a.left, b.left), top = Math.max(a.top, b.top),
        right = Math.min(a.right, b.right), bottom = Math.min(a.bottom, b.bottom);
    if (right <= left || bottom <= top) return rect_object(0, 0, 0, 0);
    return rect_object(left, top, right - left, bottom - top);
  };
  var intersection_index = function (thresholds, ratio) {
    var index = 0;
    while (index + 1 < thresholds.length && ratio >= thresholds[index + 1]) index++;
    return index;
  };
  var deliver_intersection = function (observer, entries) {
    if (!observer.__pendingEntries) observer.__pendingEntries = [];
    observer.__pendingEntries = observer.__pendingEntries.concat(entries);
    if (observer.__callbackScheduled) return;
    observer.__callbackScheduled = true;
    queueMicrotask(function () {
      observer.__callbackScheduled = false;
      var pending = observer.__pendingEntries || [];
      observer.__pendingEntries = [];
      if (!pending.length) return;
      try {
        observer.__callback.call(observer, pending, observer);
      } catch (e) {
        __fritsConsole(2, 'Uncaught ' + text(e));
      }
    });
  };
  var update_intersection = function (observer) {
    var viewport = viewport_of(),
        root = observer.__root ? rect_of(observer.__root.__node)
          : rect_object(0, 0, viewport.width, viewport.height),
        rootBounds = intersection_expand(root, observer.__rootMargin), entries = [];
    for (var i = 0; i < observer.__targets.length; i++) {
      var target = observer.__targets[i], targetRect = rect_of(target.__node),
          intersection = intersection_between(targetRect, rootBounds),
          area = targetRect.width * targetRect.height,
          ratio = area > 0 ? intersection.width * intersection.height / area : 0,
          intersecting = intersection.width > 0 && intersection.height > 0,
          index = intersection_index(observer.__thresholds, ratio), previous;
      ratio = Math.max(0, Math.min(1, ratio));
      previous = observer.__previous.get(target.__node);
      if (previous && previous.intersecting === intersecting && previous.index === index) continue;
      observer.__previous.set(target.__node, { intersecting: intersecting, index: index });
      entries.push({
        time: performance.now(), target: target, rootBounds: rootBounds,
        boundingClientRect: targetRect, intersectionRect: intersection,
        isIntersecting: intersecting, intersectionRatio: ratio
      });
    }
    if (entries.length) deliver_intersection(observer, entries);
  };
  var schedule_intersection = function (observer) {
    if (observer.__updateScheduled || !observer.__targets.length) return;
    observer.__updateScheduled = true;
    setTimeout(function () {
      observer.__updateScheduled = false;
      if (observer.__targets.length) update_intersection(observer);
    }, 0);
  };
  // ResizeObserver entries are delivered after layout, just like intersection entries. The previous
  // content size and pixel ratio are kept per target so repeated pumps do not repeat an unchanged
  // notification, while a zoom-only change still updates devicePixelContentBoxSize.
  var deliver_resize = function (observer, entries) {
    if (!observer.__pendingEntries) observer.__pendingEntries = [];
    observer.__pendingEntries = observer.__pendingEntries.concat(entries);
    if (observer.__callbackScheduled) return;
    observer.__callbackScheduled = true;
    queueMicrotask(function () {
      observer.__callbackScheduled = false;
      var pending = observer.__pendingEntries || [];
      observer.__pendingEntries = [];
      if (!pending.length) return;
      try {
        observer.__callback.call(observer, pending, observer);
      } catch (e) {
        __fritsConsole(2, 'Uncaught ' + text(e));
      }
    });
  };
  var resize_sizes = function (rect, scale) {
    scale = scale === undefined ? 1 : scale;
    return [{ inlineSize: rect.width * scale, blockSize: rect.height * scale }];
  };
  var update_resize = function (observer) {
    var entries = [], dppx = media_state().dppx;
    for (var i = 0; i < observer.__targets.length; i++) {
      var target = observer.__targets[i], border = rect_of(target.__node),
          content = content_rect_of(target.__node),
          previous = observer.__previous.get(target.__node);
      if (previous && previous.width === content.width &&
          previous.height === content.height && previous.dppx === dppx) continue;
      observer.__previous.set(target.__node,
        { width: content.width, height: content.height, dppx: dppx });
      entries.push({
        target: target,
        contentRect: rect_object(0, 0, content.width, content.height),
        borderBoxSize: resize_sizes(border),
        contentBoxSize: resize_sizes(content),
        devicePixelContentBoxSize: resize_sizes(content, dppx)
      });
    }
    if (entries.length) deliver_resize(observer, entries);
  };
  function ResizeObserver(callback) {
    if (!(this instanceof ResizeObserver)) throw new TypeError('ResizeObserver must be constructed with new');
    if (typeof callback !== 'function') throw new TypeError('ResizeObserver wants a callback function');
    this.__callback = callback;
    this.__targets = [];
    this.__previous = new Map();
    this.__pendingEntries = [];
    this.__callbackScheduled = false;
    this.__updateScheduled = false;
    resize_observers.push(this);
  }
  ResizeObserver.prototype.observe = function (target) {
    if (!target || typeof target.__node !== 'number' || target.nodeType !== 1) {
      throw new TypeError('observe wants an element');
    }
    for (var i = 0; i < this.__targets.length; i++) {
      if (this.__targets[i].__node === target.__node) return;
    }
    this.__targets.push(target);
    refresh_intersection_watch();
    schedule_resize(this);
  };
  ResizeObserver.prototype.unobserve = function (target) {
    if (!target || typeof target.__node !== 'number') return;
    for (var i = 0; i < this.__targets.length; i++) {
      if (this.__targets[i].__node === target.__node) {
        this.__targets.splice(i, 1);
        this.__previous.delete(target.__node);
        break;
      }
    }
    refresh_intersection_watch();
  };
  ResizeObserver.prototype.disconnect = function () {
    this.__targets = [];
    this.__previous = new Map();
    this.__pendingEntries = [];
    refresh_intersection_watch();
  };
  var schedule_resize = function (observer) {
    if (observer.__updateScheduled || !observer.__targets.length) return;
    observer.__updateScheduled = true;
    setTimeout(function () {
      observer.__updateScheduled = false;
      if (observer.__targets.length) update_resize(observer);
    }, 0);
  };
  globalThis.ResizeObserver = ResizeObserver;

  globalThis.__fritsTick = function () {
    update_media_queries();
    for (var i = 0; i < intersection_observers.length; i++) {
      if (intersection_observers[i].__targets.length) update_intersection(intersection_observers[i]);
    }
    for (var j = 0; j < resize_observers.length; j++) {
      if (resize_observers[j].__targets.length) update_resize(resize_observers[j]);
    }
  };

  // Boa has the typed-array primitives but not the Web text encoder. Implement the UTF-8 encoder
  // here so pages can hash strings without a native dependency or a lossy Latin-1 conversion.
  if (typeof globalThis.TextEncoder === 'undefined') {
    globalThis.TextEncoder = function TextEncoder() {
      if (!(this instanceof TextEncoder)) throw new TypeError('TextEncoder must be constructed with new');
      this.encoding = 'utf-8';
    };
    globalThis.TextEncoder.prototype.encode = function (input) {
      var value = input === undefined ? '' : String(input);
      var bytes = [];
      for (var i = 0; i < value.length; i++) {
        var code = value.charCodeAt(i);
        if (code >= 0xd800 && code <= 0xdbff && i + 1 < value.length) {
          var low = value.charCodeAt(i + 1);
          if (low >= 0xdc00 && low <= 0xdfff) {
            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
            i++;
          } else {
            code = 0xfffd;
          }
        } else if (code >= 0xd800 && code <= 0xdfff) {
          code = 0xfffd;
        }
        if (code <= 0x7f) {
          bytes.push(code);
        } else if (code <= 0x7ff) {
          bytes.push(0xc0 | (code >> 6), 0x80 | (code & 63));
        } else if (code <= 0xffff) {
          bytes.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 63), 0x80 | (code & 63));
        } else {
          bytes.push(0xf0 | (code >> 18), 0x80 | ((code >> 12) & 63),
            0x80 | ((code >> 6) & 63), 0x80 | (code & 63));
        }
      }
      return new Uint8Array(bytes);
    };
  }

  if (typeof globalThis.TextDecoder === 'undefined') {
    globalThis.TextDecoder = function TextDecoder(encoding, options) {
      if (!(this instanceof TextDecoder)) throw new TypeError('TextDecoder must be constructed with new');
      encoding = String(encoding === undefined ? 'utf-8' : encoding).toLowerCase();
      if (encoding !== 'utf-8' && encoding !== 'utf8') {
        throw new RangeError('only UTF-8 is supported by this engine');
      }
      this.encoding = 'utf-8';
      this.fatal = !!(options && options.fatal);
      this.ignoreBOM = !!(options && options.ignoreBOM);
    };
    globalThis.TextDecoder.prototype.decode = function (input, options) {
      var bytes;
      if (input === undefined) bytes = new Uint8Array(0);
      else if (input instanceof ArrayBuffer) bytes = new Uint8Array(input);
      else if (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(input)) {
        bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
      } else if (input && typeof input.length === 'number') bytes = new Uint8Array(input);
      else throw new TypeError('decode wants an ArrayBuffer or an array view');
      var fatal = options && options.fatal !== undefined ? !!options.fatal : this.fatal;
      var ignore_bom = options && options.ignoreBOM !== undefined
        ? !!options.ignoreBOM : this.ignoreBOM;
      var out = '', i = 0;
      while (i < bytes.length) {
        var start = i, first = bytes[i++], code = 0, needed = 0, minimum = 0;
        if (first < 0x80) code = first;
        else if (first >= 0xc2 && first <= 0xdf) { needed = 1; minimum = 0x80; code = first & 0x1f; }
        else if (first >= 0xe0 && first <= 0xef) { needed = 2; minimum = 0x800; code = first & 0x0f; }
        else if (first >= 0xf0 && first <= 0xf4) { needed = 3; minimum = 0x10000; code = first & 0x07; }
        else {
          if (fatal) throw new TypeError('invalid UTF-8 byte');
          out += '\ufffd';
          continue;
        }
        var valid = true;
        for (var j = 0; j < needed; j++) {
          if (i >= bytes.length || (bytes[i] & 0xc0) !== 0x80) { valid = false; break; }
          code = (code << 6) | (bytes[i++] & 0x3f);
        }
        if (!valid || code < minimum || (code >= 0xd800 && code <= 0xdfff) || code > 0x10ffff) {
          if (fatal) throw new TypeError('invalid UTF-8 sequence');
          out += '\ufffd';
          i = start + 1;
          continue;
        }
        if (code <= 0xffff) out += String.fromCharCode(code);
        else {
          code -= 0x10000;
          out += String.fromCharCode(0xd800 + (code >> 10), 0xdc00 + (code & 1023));
        }
      }
      if (!ignore_bom && out.charCodeAt(0) === 0xfeff) out = out.slice(1);
      return out;
    };
  }

  // The consent and advertising bundles use Web Crypto for element ids. The bytes come from the
  // operating system through __fritsRandom, never from Math.random. Keep the Web Crypto byte limit
  // here as well as in the native so a page cannot ask for an unbounded allocation.
  var random_bytes = function (length) { return new Uint8Array(__fritsRandom(length)); };
  var get_random_values = function (array) {
    if (array === null || array === undefined || typeof array.length !== 'number') {
      throw new TypeError('getRandomValues wants an array view');
    }
    var length = Number(array.length);
    if (!isFinite(length) || length < 0 || Math.floor(length) !== length) {
      throw new TypeError('getRandomValues wants a valid array length');
    }
    var width = Number(array.BYTES_PER_ELEMENT || 1);
    if (width !== 1 && width !== 2 && width !== 4) {
      throw new TypeError('getRandomValues wants an integer array view');
    }
    if ((typeof Float32Array !== 'undefined' && array instanceof Float32Array) ||
        (typeof Float64Array !== 'undefined' && array instanceof Float64Array)) {
      throw new TypeError('getRandomValues does not accept floating-point arrays');
    }
    if (length > 65536 / width) throw new TypeError('getRandomValues wants at most 65536 bytes');
    var bytes = random_bytes(length * width);
    for (var i = 0; i < length; i++) {
      var value = 0, place = 1;
      for (var j = 0; j < width; j++) {
        value += bytes[i * width + j] * place;
        place *= 256;
      }
      array[i] = value;
    }
    return array;
  };
  var subtle_digest = function (algorithm, data) {
    if (String(algorithm).toUpperCase() !== 'SHA-256') {
      return Promise.reject(new Error('only SHA-256 is supported by this engine'));
    }
    try {
      var bytes;
      if (data instanceof ArrayBuffer) {
        bytes = new Uint8Array(data);
      } else if (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(data)) {
        bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
      } else if (data && typeof data.length === 'number') {
        bytes = new Uint8Array(data);
      } else {
        throw new TypeError('digest wants an ArrayBuffer or an array view');
      }
      var values = [];
      for (var i = 0; i < bytes.length; i++) values.push(bytes[i]);
      var digest = __fritsSha256(values);
      return Promise.resolve(new Uint8Array(digest).buffer);
    } catch (error) {
      return Promise.reject(error);
    }
  };

  globalThis.crypto = {
    getRandomValues: get_random_values,
    randomUUID: function () {
      var bytes = random_bytes(16);
      bytes[6] = (bytes[6] & 15) | 64;
      bytes[8] = (bytes[8] & 63) | 128;
      var hex = [];
      for (var i = 0; i < bytes.length; i++) {
        var digit = bytes[i].toString(16);
        hex.push(digit.length === 1 ? '0' + digit : digit);
      }
      var value = hex.join('');
      return value.slice(0, 8) + '-' + value.slice(8, 12) + '-' + value.slice(12, 16) + '-' +
        value.slice(16, 20) + '-' + value.slice(20, 32);
    },
    subtle: { digest: subtle_digest }
  };

  // Asynchronous XMLHttpRequest. The native side only receives an effect; the engine performs the
  // exchange on its fetch worker and calls __fritsXhrComplete when the reply is already available.
  // Synchronous XHR would require blocking the engine pump and is deliberately rejected.
  var xhr_requests = new Map();
  var xhr_next_id = 1;
  function XMLHttpRequestUpload() {
    this.__listeners = {};
    this.onloadstart = null; this.onprogress = null; this.onload = null;
    this.onabort = null; this.onerror = null; this.onloadend = null;
  }
  XMLHttpRequestUpload.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  XMLHttpRequestUpload.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  function XMLHttpRequest() {
    if (!(this instanceof XMLHttpRequest)) throw new TypeError('XMLHttpRequest must be constructed with new');
    this.readyState = 0;
    this.status = 0;
    this.statusText = '';
    this.response = '';
    this.responseText = '';
    this.responseURL = '';
    this.responseType = '';
    this.timeout = 0;
    this.withCredentials = false;
    this.__credentials = 'same-origin';
    this.onreadystatechange = null;
    this.onload = null;
    this.onerror = null;
    this.onabort = null;
    this.onloadend = null;
    this.__listeners = {};
    this.upload = new XMLHttpRequestUpload();
    this.__method = 'GET';
    this.__url = '';
    this.__headers = {};
    this.__responseHeaders = '';
    this.__id = 0;
    this.__sent = false;
    this.__aborted = false;
  }
  XMLHttpRequest.UNSENT = XMLHttpRequest.prototype.UNSENT = 0;
  XMLHttpRequest.OPENED = XMLHttpRequest.prototype.OPENED = 1;
  XMLHttpRequest.HEADERS_RECEIVED = XMLHttpRequest.prototype.HEADERS_RECEIVED = 2;
  XMLHttpRequest.LOADING = XMLHttpRequest.prototype.LOADING = 3;
  XMLHttpRequest.DONE = XMLHttpRequest.prototype.DONE = 4;

  // XHR uses the same listener shape as the DOM, but its target is the request itself. Keep the
  // registry on the instance: a request can be opened again without losing the listeners a page
  // registered before calling open().
  var xhr_capture = function (options) {
    return options === true || !!(options && options.capture);
  };
  var xhr_listen = function (xhr, type, fn, options) {
    if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
    type = text(type);
    var capture = xhr_capture(options);
    var list = xhr.__listeners[type] = xhr.__listeners[type] || [];
    for (var i = 0; i < list.length; i++) {
      if (list[i].fn === fn && list[i].capture === capture) return;
    }
    list.push({ fn: fn, once: !!(options && options.once), capture: capture });
  };
  var xhr_forget = function (xhr, type, fn, capture) {
    var list = xhr.__listeners[text(type)];
    if (!list) return;
    for (var i = 0; i < list.length; i++) {
      if (list[i].fn === fn && list[i].capture === capture) {
        list.splice(i, 1);
        return;
      }
    }
  };
  var xhr_emit = function (xhr, type, event) {
    event = event || new Event(type);
    event.target = xhr;
    event.currentTarget = xhr;
    event.eventPhase = 2;
    event.timeStamp = performance.now();
    var list = (xhr.__listeners[type] || []).slice();
    for (var i = 0; i < list.length; i++) {
      var held = list[i];
      if (held.once) xhr_forget(xhr, type, held.fn, held.capture);
      try {
        if (typeof held.fn === 'function') held.fn.call(xhr, event);
        else held.fn.handleEvent(event);
      } catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
    }
    var handler = xhr['on' + type];
    if (typeof handler === 'function') handler.call(xhr, event);
  };
  XMLHttpRequest.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  XMLHttpRequest.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };

  XMLHttpRequest.prototype.open = function (method, url, async) {
    if (async === false) throw new Error('synchronous XHR is not supported by this engine');
    // Reopening an instance cancels its previous fetch. The transport cannot be
    // cancelled here, but removing its id makes a late reply unobservable.
    if (this.__id) xhr_requests.delete(this.__id);
    this.__id = 0;
    this.__method = String(method).toUpperCase();
    this.__url = new URL(url, current_url()).href;
    this.__headers = {};
    this.__sent = false;
    this.__aborted = false;
    this.readyState = 1;
    this.status = 0;
    this.statusText = '';
    this.response = '';
    this.responseText = '';
    this.responseURL = '';
    this.__responseHeaders = '';
    xhr_emit(this, 'readystatechange');
  };
  XMLHttpRequest.prototype.setRequestHeader = function (name, value) {
    if (this.readyState !== 1 || this.__sent) throw new Error('XHR headers must be set after open and before send');
    name = String(name);
    value = String(value);
    var previous = this.__headers[name];
    this.__headers[name] = previous === undefined ? value : previous + ', ' + value;
  };
  XMLHttpRequest.prototype.send = function (body) {
    if (this.readyState !== 1 || this.__sent) throw new Error('XHR send requires an opened request');
    this.__sent = true;
    this.__id = xhr_next_id++;
    xhr_requests.set(this.__id, this);
    var pairs = [];
    for (var name in this.__headers) {
      if (Object.prototype.hasOwnProperty.call(this.__headers, name)) {
        pairs.push(name, this.__headers[name]);
      }
    }
    // Fetch already records its explicit mode here. For XHR itself,
    // withCredentials is the opt-in for cross-origin credentials.
    var credentials = this.withCredentials ? 'include' : this.__credentials;
    if (body !== undefined && body !== null) {
      var request = this, upload_size = String(body).length;
      var upload_event = function (type, loaded) {
        xhr_emit(request.upload, type, new ProgressEvent(type, {
          lengthComputable: true, loaded: loaded, total: upload_size
        }));
      };
      upload_event('loadstart', 0); upload_event('progress', upload_size);
      upload_event('load', upload_size); upload_event('loadend', upload_size);
    }
    __fritsXhrSend(this.__id, this.__method, this.__url,
      body === undefined || body === null ? '' : String(body), pairs, credentials);
  };
  XMLHttpRequest.prototype.abort = function () {
    if (!this.__sent || this.readyState === 4) return;
    this.__aborted = true;
    xhr_requests.delete(this.__id);
    this.__id = 0;
    this.readyState = 0;
    this.status = 0;
    this.statusText = '';
    this.response = '';
    this.responseText = '';
    this.responseURL = '';
    this.__responseHeaders = '';
    xhr_emit(this, 'abort');
    xhr_emit(this, 'loadend');
  };
  XMLHttpRequest.prototype.getAllResponseHeaders = function () { return this.__responseHeaders; };
  XMLHttpRequest.prototype.getResponseHeader = function (name) {
    name = String(name).toLowerCase();
    var lines = this.__responseHeaders.split(/\r?\n/);
    for (var i = 0; i < lines.length; i++) {
      var at = lines[i].indexOf(':');
      if (at > 0 && lines[i].slice(0, at).trim().toLowerCase() === name) {
        return lines[i].slice(at + 1).trim();
      }
    }
    return null;
  };
  var xhr_document = function (body) {
    var fragment = parse_html_fragment(body, 'html'), response = Object.create(globalThis.document);
    response.__node = fragment.__node; response.nodeType = 9; response.nodeName = '#document';
    response.__responseFragment = fragment;
    Object.defineProperties(response, {
      title: { configurable: true, get: function () {
        var title = fragment.querySelector('title'); return title ? title.textContent : '';
      } },
      documentElement: { configurable: true, get: function () {
        var children = fragment.childNodes;
        for (var i = 0; i < children.length; i++) if (children[i].nodeType === 1) return children[i];
        return null;
      } },
      body: { configurable: true, get: function () { return fragment.querySelector('body'); } },
      head: { configurable: true, get: function () { return fragment.querySelector('head'); } }
    });
    response.querySelector = function (selector) { return fragment.querySelector(selector); };
    response.querySelectorAll = function (selector) { return fragment.querySelectorAll(selector); };
    response.getElementById = function (id) {
      var elements = fragment.querySelectorAll('[id]');
      for (var i = 0; i < elements.length; i++) if (elements[i].id === String(id)) return elements[i];
      return null;
    };
    return response;
  };
  var xhr_response_value = function (xhr, body) {
    if (xhr.responseType === 'document') return xhr_document(body);
    if (xhr.responseType === 'arraybuffer') return new TextEncoder().encode(body).buffer;
    if (xhr.responseType === 'blob') {
      return new Blob([new TextEncoder().encode(body)], {
        type: xhr.getResponseHeader('content-type') || ''
      });
    }
    if (xhr.responseType === 'json') {
      try { return JSON.parse(body); } catch (error) { return null; }
    }
    return body;
  };
  globalThis.XMLHttpRequest = XMLHttpRequest;
  globalThis.XMLHttpRequestUpload = XMLHttpRequestUpload;
  globalThis.__fritsXhrComplete = function (id, status, body, headers, error) {
    var xhr = xhr_requests.get(id);
    if (!xhr || xhr.__aborted) return;
    xhr_requests.delete(id);
    xhr.status = status;
    xhr.statusText = '';
    xhr.__responseHeaders = headers;
    xhr.responseText = body;
    xhr.response = xhr_response_value(xhr, body);
    xhr.responseXML = xhr.responseType === 'document' ? xhr.response : null;
    xhr.responseURL = xhr.__url;
    xhr.readyState = 4;
    xhr_emit(xhr, 'readystatechange');
    // A readystatechange handler may reopen or abort this instance. In that
    // case this reply has been superseded and must not emit another event.
    if (xhr.__id !== id || xhr.__aborted) return;
    if (error !== null && error !== undefined) {
      xhr_emit(xhr, 'error');
    } else {
      xhr_emit(xhr, 'load');
    }
    if (xhr.__id !== id || xhr.__aborted) return;
    xhr_emit(xhr, 'loadend');
  };

  // EventSource consumes server-sent events through the same asynchronous HTTP transport as XHR.
  // The native transport currently delivers a complete body, so parsing happens at load; close()
  // still cancels the request and no reconnect or incremental-stream claim is made.
  function EventSource(url, options) {
    if (!(this instanceof EventSource)) throw new TypeError('EventSource must be constructed with new');
    this.url = new URL(url, current_url()).href;
    this.withCredentials = !!(options && options.withCredentials);
    this.readyState = EventSource.CONNECTING;
    this.onopen = null; this.onmessage = null; this.onerror = null;
    this.__listeners = {}; this.__lastEventId = ''; this.__closed = false;
    var source = this, request = new XMLHttpRequest();
    this.__request = request;
    request.open('GET', this.url, true);
    request.withCredentials = this.withCredentials;
    request.onload = function () {
      if (source.__closed) return;
      source.readyState = EventSource.OPEN;
      xhr_emit(source, 'open', new Event('open'));
      event_source_parse(source, request.responseText);
    };
    request.onerror = function () {
      if (source.__closed) return;
      source.readyState = EventSource.CLOSED;
      xhr_emit(source, 'error', new Event('error'));
    };
    request.onabort = function () {
      if (!source.__closed) {
        source.readyState = EventSource.CLOSED;
        xhr_emit(source, 'error', new Event('error'));
      }
    };
    request.send();
  }
  EventSource.CONNECTING = EventSource.prototype.CONNECTING = 0;
  EventSource.OPEN = EventSource.prototype.OPEN = 1;
  EventSource.CLOSED = EventSource.prototype.CLOSED = 2;
  EventSource.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  EventSource.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  EventSource.prototype.close = function () {
    this.__closed = true; this.readyState = EventSource.CLOSED;
    if (this.__request) this.__request.abort();
  };
  var event_source_parse = function (source, body) {
    var lines = String(body).split(/\r?\n/), data = [], type = 'message', id = '';
    var dispatch = function () {
      if (!data.length) { type = 'message'; return; }
      var payload = data.join('\n');
      if (payload.charAt(payload.length - 1) === '\n') payload = payload.slice(0, -1);
      source.__lastEventId = id;
      xhr_emit(source, type, new MessageEvent(type, {
        data: payload, lastEventId: id, origin: new URL(source.url).origin
      }));
      data = []; type = 'message';
    };
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i];
      if (line === '') { dispatch(); continue; }
      if (line.charAt(0) === ':') continue;
      var colon = line.indexOf(':'), field = colon < 0 ? line : line.slice(0, colon);
      var value = colon < 0 ? '' : line.slice(colon + 1);
      if (value.charAt(0) === ' ') value = value.slice(1);
      if (field === 'data') data.push(value);
      else if (field === 'event' && value) type = value;
      else if (field === 'id' && value.indexOf('\0') < 0) id = value;
    }
    dispatch();
  };
  globalThis.EventSource = EventSource;

  // Dedicated Workers are classic scripts on their own realm thread. Messages cross as encoded
  // structured-clone data; the engine owns the script fetch and the worker's lifetime.
  var worker_next_id = 1;
  function Worker(url, options) {
    if (!(this instanceof Worker)) throw new TypeError('Worker must be constructed with new');
    options = options || {};
    if (options.type !== undefined && options.type !== 'classic') {
      throw new DOMException('Only classic Workers are supported by this engine.', 'NotSupportedError');
    }
    if (options.name !== undefined || options.credentials !== undefined) {
      throw new DOMException('This Worker option is not supported by this engine.', 'NotSupportedError');
    }
    var worker_url = new URL(url, current_url());
    this.url = worker_url.href;
    var same_origin = worker_url.origin === location.origin ||
      (worker_url.protocol === 'file:' && location.protocol === 'file:');
    if (!same_origin && location.origin !== 'null') {
      throw new DOMException('Worker scripts must have the same origin.', 'SecurityError');
    }
    this.onmessage = null; this.onerror = null; this.onmessageerror = null;
    this.__listeners = {}; this.__id = worker_next_id++; this.__terminated = false;
    worker_registry[this.__id] = this;
    __fritsWorkerStart(this.__id, this.url);
  }
  Worker.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  Worker.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  Worker.prototype.postMessage = function (data, transfer) {
    if (this.__terminated) return;
    if (transfer && transfer.length) {
      throw new DOMException('Transfer lists are not supported by this engine.', 'NotSupportedError');
    }
    __fritsWorkerPost(this.__id, __fritsMessageEncode(data));
  };
  Worker.prototype.terminate = function () {
    if (this.__terminated) return;
    this.__terminated = true;
    __fritsWorkerTerminate(this.__id);
  };
  globalThis.__fritsWorkerMessage = function (id, raw) {
    var worker = worker_by_id(id);
    if (!worker || worker.__terminated) return;
    var data = __fritsMessageDecode(raw);
    var event = new MessageEvent('message', {
      origin: new URL(worker.url).origin, source: worker
    });
    event.data = data;
    xhr_emit(worker, 'message', event);
  };
  globalThis.__fritsWorkerError = function (id, message) {
    var worker = worker_by_id(id);
    if (!worker || worker.__terminated) return;
    worker.__terminated = true;
    var event = new Event('error');
    event.message = String(message); event.filename = worker.url; event.lineno = 0;
    xhr_emit(worker, 'error', event);
  };
  var worker_by_id = function (id) {
    // The engine keeps the authoritative lifetime. This small registry only finds the creator's
    // object when a reply arrives; ids are never reused during the realm's lifetime.
    return worker_registry[id] || null;
  };
  var worker_registry = {};
  globalThis.Worker = Worker;

  // WebSocket uses a real transport thread in the engine. Binary payloads cross that boundary as
  // base64 only so no JavaScript value or UTF-8 conversion is lost between the two realms.
  var socket_next_id = 1, socket_registry = {};
  var socket_base64 = function (bytes) {
    var binary = '';
    for (var i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
    return btoa(binary);
  };
  var socket_bytes = function (encoded) {
    var binary = atob(encoded), bytes = new Uint8Array(binary.length);
    for (var i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  };
  function WebSocket(url, protocols) {
    if (!(this instanceof WebSocket)) throw new TypeError('WebSocket must be constructed with new');
    var parsed = new URL(url, current_url());
    if (parsed.protocol !== 'ws:' && parsed.protocol !== 'wss:') {
      throw new DOMException('WebSocket URL must use ws: or wss:.', 'SyntaxError');
    }
    var requested = [];
    if (protocols !== undefined && protocols !== null) {
      requested = typeof protocols === 'string' ? [protocols] : Array.prototype.slice.call(protocols);
      for (var i = 0; i < requested.length; i++) {
        requested[i] = String(requested[i]);
        if (!requested[i] || /[\s,]/.test(requested[i])) {
          throw new DOMException('Invalid WebSocket subprotocol.', 'SyntaxError');
        }
      }
    }
    this.url = parsed.href; this.readyState = WebSocket.CONNECTING;
    this.bufferedAmount = 0; this.extensions = ''; this.protocol = '';
    this.__binaryType = 'blob'; this.__id = socket_next_id++; this.__listeners = {};
    this.onopen = null; this.onmessage = null; this.onerror = null; this.onclose = null;
    socket_registry[this.__id] = this;
    __fritsWebSocketStart(this.__id, this.url, requested.join(','));
  }
  WebSocket.CONNECTING = WebSocket.prototype.CONNECTING = 0;
  WebSocket.OPEN = WebSocket.prototype.OPEN = 1;
  WebSocket.CLOSING = WebSocket.prototype.CLOSING = 2;
  WebSocket.CLOSED = WebSocket.prototype.CLOSED = 3;
  Object.defineProperty(WebSocket.prototype, 'binaryType', {
    get: function () { return this.__binaryType; },
    set: function (value) { if (value === 'blob' || value === 'arraybuffer') this.__binaryType = value; }
  });
  WebSocket.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  WebSocket.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  WebSocket.prototype.send = function (data) {
    if (this.readyState !== WebSocket.OPEN) {
      throw new DOMException('WebSocket is not open.', 'InvalidStateError');
    }
    var binary = false, bytes = null, text = null;
    if (typeof data === 'string') text = data;
    else if (data instanceof Blob) { binary = true; bytes = data.__bytes; }
    else if (data instanceof ArrayBuffer) { binary = true; bytes = new Uint8Array(data); }
    else if (ArrayBuffer.isView && ArrayBuffer.isView(data)) {
      binary = true; bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    } else throw new TypeError('WebSocket send wants a string, Blob, ArrayBuffer or view');
    if (binary) {
      this.bufferedAmount += bytes.length;
      __fritsWebSocketSend(this.__id, socket_base64(bytes), true);
    } else {
      this.bufferedAmount += new TextEncoder().encode(text).length;
      __fritsWebSocketSend(this.__id, text, false);
    }
  };
  WebSocket.prototype.close = function (code, reason) {
    if (this.readyState === WebSocket.CLOSING || this.readyState === WebSocket.CLOSED) return;
    code = code === undefined ? 1000 : Number(code);
    reason = reason === undefined ? '' : String(reason);
    if (code !== 1000 && (code < 3000 || code > 4999)) {
      throw new DOMException('Invalid WebSocket close code.', 'SyntaxError');
    }
    if (new TextEncoder().encode(reason).length > 123) {
      throw new DOMException('WebSocket close reason is too long.', 'SyntaxError');
    }
    this.readyState = WebSocket.CLOSING;
    __fritsWebSocketClose(this.__id, code, reason);
  };
  var socket_by_id = function (id) { return socket_registry[id] || null; };
  globalThis.__fritsWebSocketEvent = function (id, row) {
    var socket = socket_by_id(id); if (!socket) return;
    if (row.kind === 'open') {
      socket.readyState = WebSocket.OPEN; socket.protocol = row.protocol || '';
      xhr_emit(socket, 'open', new Event('open'));
    } else if (row.kind === 'message') {
      var data = row.data;
      if (row.binary) {
        var bytes = socket_bytes(row.data);
        data = socket.binaryType === 'arraybuffer' ? bytes.buffer : new Blob([bytes]);
      }
      var message = new MessageEvent('message'); message.data = data;
      xhr_emit(socket, 'message', message);
    } else if (row.kind === 'sent') {
      socket.bufferedAmount = Math.max(0, socket.bufferedAmount - row.bytes);
    } else if (row.kind === 'error') {
      socket.__error = row.message;
      xhr_emit(socket, 'error', new Event('error'));
    } else if (row.kind === 'close') {
      socket.readyState = WebSocket.CLOSED; socket.bufferedAmount = 0;
      var event = new Event('close'); event.code = row.code; event.reason = row.reason;
      event.wasClean = row.code === 1000;
      xhr_emit(socket, 'close', event);
    }
  };
  globalThis.WebSocket = WebSocket;

  // Blobs own their bytes, so reads and slices remain stable even when a caller later changes an
  // ArrayBuffer that was used to construct one. These Promise methods use that same representation.
  var blob_slice_bound = function (value, length, fallback) {
    if (value === undefined) return fallback;
    value = Number(value);
    if (isNaN(value)) return 0;
    if (!isFinite(value)) return value < 0 ? 0 : length;
    value = value < 0 ? Math.ceil(value) : Math.floor(value);
    return value < 0 ? Math.max(length + value, 0) : Math.min(value, length);
  };
  Blob.prototype.slice = function (start, end, contentType) {
    start = blob_slice_bound(start, this.size, 0);
    end = blob_slice_bound(end, this.size, this.size);
    if (end < start) end = start;
    var bytes = new Uint8Array(end - start);
    bytes.set(this.__bytes.subarray(start, end));
    return new Blob([bytes], { type: contentType === undefined ? '' : String(contentType) });
  };
  Blob.prototype.arrayBuffer = function () {
    return Promise.resolve(new Uint8Array(this.__bytes).buffer);
  };
  Blob.prototype.text = function () {
    return Promise.resolve(new TextDecoder().decode(this.__bytes));
  };

  var ProgressEvent = function (type, init) {
    if (!(this instanceof ProgressEvent)) return new ProgressEvent(type, init);
    init = init || {};
    Event.call(this, type, init);
    this.lengthComputable = !!init.lengthComputable;
    this.loaded = init.loaded === undefined ? 0 : Number(init.loaded);
    this.total = init.total === undefined ? 0 : Number(init.total);
  };
  ProgressEvent.prototype = Object.create(Event.prototype);
  ProgressEvent.prototype.constructor = ProgressEvent;
  globalThis.ProgressEvent = ProgressEvent;

  function FileReader() {
    if (!(this instanceof FileReader)) throw new TypeError('FileReader must be constructed with new');
    this.readyState = 0;
    this.result = null;
    this.error = null;
    this.onloadstart = null;
    this.onprogress = null;
    this.onload = null;
    this.onabort = null;
    this.onerror = null;
    this.onloadend = null;
    this.__listeners = {};
    this.__operation = 0;
    this.__timer = 0;
    this.__blob = null;
    this.__mode = '';
    this.__encoding = 'utf-8';
  }
  FileReader.EMPTY = FileReader.prototype.EMPTY = 0;
  FileReader.LOADING = FileReader.prototype.LOADING = 1;
  FileReader.DONE = FileReader.prototype.DONE = 2;

  var file_reader_emit = function (reader, type, loaded, total) {
    xhr_emit(reader, type, new ProgressEvent(type, {
      lengthComputable: true,
      loaded: loaded,
      total: total
    }));
  };

  var file_reader_data_url = function (blob) {
    var binary = '';
    for (var i = 0; i < blob.__bytes.length; i++) {
      binary += String.fromCharCode(blob.__bytes[i]);
    }
    return 'data:' + blob.type + ';base64,' + btoa(binary);
  };
  var file_reader_start = function (reader, blob, mode, encoding) {
    if (reader.readyState === FileReader.LOADING) {
      throw new DOMException('The FileReader is already reading a Blob.', 'InvalidStateError');
    }
    if (!(blob instanceof Blob)) throw new TypeError('FileReader wants a Blob');
    var operation = ++reader.__operation;
    reader.__blob = blob;
    reader.__mode = mode;
    reader.__encoding = encoding === undefined ? 'utf-8' : String(encoding);
    reader.readyState = FileReader.LOADING;
    reader.result = null;
    reader.error = null;
    file_reader_emit(reader, 'loadstart', 0, blob.size);
    // A loadstart handler is allowed to abort the operation before its timer is armed.
    if (reader.__operation !== operation || reader.readyState !== FileReader.LOADING) return;
    reader.__timer = setTimeout(function () { file_reader_finish(reader, operation); }, 0);
  };
  var file_reader_finish = function (reader, operation) {
    reader.__timer = 0;
    if (reader.__operation !== operation || reader.readyState !== FileReader.LOADING) return;
    var blob = reader.__blob, result = null, failure = null;
    try {
      if (reader.__mode === 'arraybuffer') {
        result = new Uint8Array(blob.__bytes).buffer;
      } else if (reader.__mode === 'dataurl') {
        result = file_reader_data_url(blob);
      } else if (reader.__mode === 'text') {
        result = new TextDecoder(reader.__encoding).decode(blob.__bytes);
      } else {
        var binary = '';
        for (var i = 0; i < blob.__bytes.length; i++) {
          binary += String.fromCharCode(blob.__bytes[i]);
        }
        result = binary;
      }
    } catch (error) {
      failure = error;
    }
    if (reader.__operation !== operation) return;
    reader.readyState = FileReader.DONE;
    if (failure) {
      reader.result = null;
      reader.error = failure instanceof DOMException ? failure : new DOMException(
        String(failure), failure instanceof RangeError ? 'NotSupportedError' : 'NotReadableError'
      );
      file_reader_emit(reader, 'error', 0, blob.size);
      if (reader.__operation === operation) file_reader_emit(reader, 'loadend', 0, blob.size);
      return;
    }
    reader.result = result;
    reader.error = null;
    file_reader_emit(reader, 'progress', blob.size, blob.size);
    if (reader.__operation !== operation) return;
    file_reader_emit(reader, 'load', blob.size, blob.size);
    if (reader.__operation === operation) file_reader_emit(reader, 'loadend', blob.size, blob.size);
  };

  FileReader.prototype.abort = function () {
    if (this.readyState !== FileReader.LOADING) return;
    var operation = ++this.__operation, blob = this.__blob;
    if (this.__timer) {
      clearTimeout(this.__timer);
      this.__timer = 0;
    }
    this.readyState = FileReader.DONE;
    this.result = null;
    this.error = new DOMException('The Blob read was aborted.', 'AbortError');
    file_reader_emit(this, 'abort', 0, blob.size);
    if (this.__operation === operation) file_reader_emit(this, 'loadend', 0, blob.size);
  };
  FileReader.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  FileReader.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  FileReader.prototype.readAsArrayBuffer = function (blob) {
    file_reader_start(this, blob, 'arraybuffer');
  };
  FileReader.prototype.readAsDataURL = function (blob) {
    file_reader_start(this, blob, 'dataurl');
  };
  FileReader.prototype.readAsText = function (blob, encoding) {
    file_reader_start(this, blob, 'text', encoding);
  };
  FileReader.prototype.readAsBinaryString = function (blob) {
    file_reader_start(this, blob, 'binary');
  };
  globalThis.FileReader = FileReader;

  // IndexedDB. Databases are origin-scoped by the existing Web Storage backend; tagged JSON keeps
  // binary and structured values intact when a database crosses a realm boundary. Requests and
  // transactions are asynchronous, and values are encoded on the way in and decoded on the way out
  // so a caller can never mutate stored data without another transaction.
  var idb_databases = {};
  var idb_prefix = '__frits.indexedDB.';
  var idb_error = function (message, name) { return new DOMException(message, name); };
  var idb_key = function (key) {
    var type = typeof key;
    if (type !== 'string' && type !== 'number' && type !== 'boolean' && type !== 'undefined') {
      throw idb_error('Invalid IndexedDB key.', 'DataError');
    }
    if (type === 'number' && !isFinite(key)) throw idb_error('Invalid IndexedDB key.', 'DataError');
    return type + ':' + String(key);
  };
  var idb_list = function (items) {
    var list = items.slice();
    list.contains = function (item) { return this.indexOf(item) !== -1; };
    return list;
  };
  var idb_event = function (target, type) {
    return { type: type, target: target, currentTarget: target, bubbles: false,
      cancelable: false, defaultPrevented: false,
      preventDefault: function () { this.defaultPrevented = true; },
      stopPropagation: function () {} };
  };
  var idb_emit = function (target, type, event) {
    event = event || idb_event(target, type);
    var handlers = (target.__listeners[type] || []).slice();
    for (var i = 0; i < handlers.length; i++) {
      var held = handlers[i];
      if (held.once) xhr_forget(target, type, held.fn, false);
      try {
        if (typeof held.fn === 'function') held.fn.call(target, event);
        else held.fn.handleEvent(event);
      } catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
    }
    var handler = target['on' + type];
    if (typeof handler === 'function') {
      try { handler.call(target, event); }
      catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
    }
    return event;
  };

  function IDBRequest() {
    this.readyState = IDBRequest.PENDING;
    this.result = undefined;
    this.error = null;
    this.source = null;
    this.transaction = null;
    this.__listeners = {};
    this.onsuccess = null;
    this.onerror = null;
  }
  IDBRequest.PENDING = 0;
  IDBRequest.DONE = 2;
  IDBRequest.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  IDBRequest.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  IDBRequest.prototype.__succeed = function (result) {
    this.readyState = IDBRequest.DONE;
    this.result = result;
    this.error = null;
    idb_emit(this, 'success');
  };
  IDBRequest.prototype.__fail = function (error) {
    this.readyState = IDBRequest.DONE;
    this.error = error;
    idb_emit(this, 'error');
  };

  // Every value has an explicit tag, including strings that look like tag objects. The encoder is
  // also the structured-clone boundary: stored values are decoded afresh for every read.
  var idb_encode = function (value, seen) {
    if (value === null) return ['null'];
    var type = typeof value;
    if (type === 'undefined') return ['undefined'];
    if (type === 'string' || type === 'boolean') return [type, value];
    if (type === 'number') {
      if (isNaN(value)) return ['number', 'NaN'];
      if (value === Infinity) return ['number', 'Infinity'];
      if (value === -Infinity) return ['number', '-Infinity'];
      if (value === 0 && 1 / value < 0) return ['number', '-0'];
      return ['number', value];
    }
    if (type === 'bigint') return ['bigint', String(value)];
    if (type === 'function' || type === 'symbol') {
      throw idb_error('This value could not be cloned.', 'DataCloneError');
    }
    seen = seen || [];
    for (var s = 0; s < seen.length; s++) {
      if (seen[s] === value) throw idb_error('Cyclic values are not supported.', 'DataCloneError');
    }
    seen.push(value);
    var encoded;
    if (value instanceof Blob) {
      var blobBytes = [];
      for (var b = 0; b < value.__bytes.length; b++) blobBytes.push(value.__bytes[b]);
      encoded = ['blob', blobBytes, value.type];
    } else if (value instanceof ArrayBuffer) {
      var bufferBytes = [];
      var buffer = new Uint8Array(value);
      for (var v = 0; v < buffer.length; v++) bufferBytes.push(buffer[v]);
      encoded = ['arraybuffer', bufferBytes];
    } else if (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(value)) {
      var viewBytes = [];
      var view = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
      for (var w = 0; w < view.length; w++) viewBytes.push(view[w]);
      encoded = ['view', value.constructor.name, viewBytes];
    } else if (value instanceof Date) {
      encoded = ['date', value.getTime()];
    } else if (Array.isArray(value)) {
      var array = [];
      for (var a = 0; a < value.length; a++) {
        array.push(value[a] === undefined && !(a in value) ? ['hole'] : idb_encode(value[a], seen));
      }
      encoded = ['array', array];
    } else {
      var properties = [];
      for (var key in value) {
        if (Object.prototype.hasOwnProperty.call(value, key)) {
          properties.push([key, idb_encode(value[key], seen)]);
        }
      }
      encoded = ['object', properties];
    }
    seen.pop();
    return encoded;
  };
  var idb_decode = function (encoded, copies) {
    if (!encoded || !encoded.length) return undefined;
    copies = copies || [];
    var tag = encoded[0];
    var value;
    if (tag === 'null') value = null;
    else if (tag === 'undefined' || tag === 'hole') value = undefined;
    else if (tag === 'string' || tag === 'boolean') value = encoded[1];
    else if (tag === 'number') {
      value = encoded[1] === 'NaN' ? NaN : encoded[1] === 'Infinity' ? Infinity :
        encoded[1] === '-Infinity' ? -Infinity : encoded[1] === '-0' ? -0 : encoded[1];
    } else if (tag === 'bigint') value = BigInt(encoded[1]);
    else if (tag === 'blob') value = new Blob([new Uint8Array(encoded[1])], { type: encoded[2] });
    else if (tag === 'arraybuffer') value = new Uint8Array(encoded[1]).buffer;
    else if (tag === 'view') {
      var bytes = new Uint8Array(encoded[2]).buffer;
      var constructor = globalThis[encoded[1]];
      value = constructor === 'DataView' ? new DataView(bytes) : new constructor(bytes);
    } else if (tag === 'date') value = new Date(encoded[1]);
    else if (tag === 'array') {
      value = [];
      copies.push(value);
      for (var a = 0; a < encoded[1].length; a++) value[a] = idb_decode(encoded[1][a], copies);
      return value;
    } else if (tag === 'object') {
      value = {};
      copies.push(value);
      for (var p = 0; p < encoded[1].length; p++) {
        value[encoded[1][p][0]] = idb_decode(encoded[1][p][1], copies);
      }
      return value;
    } else throw idb_error('Invalid stored IndexedDB value.', 'DataError');
    copies.push(value);
    return value;
  };

  var idb_entry = function (name, create) {
    if (idb_databases[name]) return idb_databases[name];
    var state = null;
    var raw = localStorage.getItem(idb_prefix + name);
    if (raw !== null) {
      try {
        state = JSON.parse(raw);
        if (!state || typeof state.version !== 'number' || !state.stores) throw new Error('bad database');
      } catch (e) {
        throw idb_error('The stored IndexedDB database is corrupt.', 'DataError');
      }
    } else if (!create) return null;
    var entry = { name: name, state: state, connections: [], deleting: [] };
    idb_databases[name] = entry;
    return entry;
  };
  var idb_save = function (entry) {
    localStorage.setItem(idb_prefix + entry.name, JSON.stringify({
      version: entry.state.version, stores: entry.state.stores
    }));
  };
  var idb_delete_perform = function (request) {
    var entry = idb_databases[request.__name];
    if (entry) {
      delete idb_databases[request.__name];
      localStorage.removeItem(idb_prefix + request.__name);
    }
    request.__succeed(undefined);
  };
  var idb_maybe_delete = function (entry) {
    for (var i = 0; i < entry.deleting.length; i++) {
      var request = entry.deleting[i];
      var busy = false;
      for (var c = 0; c < entry.connections.length; c++) {
        var connection = entry.connections[c];
        if (!connection.__closed || connection.__transactions) busy = true;
      }
      if (!busy) {
        entry.deleting.splice(i, 1);
        i--;
        idb_delete_perform(request);
      }
    }
  };

  function IDBDatabase(entry) {
    this.name = entry.name;
    this.version = entry.state.version;
    this.__entry = entry;
    this.__closed = false;
    this.__upgrade = false;
    this.__transactions = 0;
    this.onversionchange = null;
    this.__listeners = {};
  }
  Object.defineProperty(IDBDatabase.prototype, 'objectStoreNames', {
    get: function () {
      var names = [];
      for (var name in this.__entry.state.stores) names.push(name);
      return idb_list(names.sort());
    }
  });
  IDBDatabase.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  IDBDatabase.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  IDBDatabase.prototype.createObjectStore = function (name, options) {
    if (this.__closed || !this.__upgrade) {
      throw idb_error('Object stores can only be created during a version upgrade.', 'InvalidStateError');
    }
    name = text(name);
    if (this.__entry.state.stores[name]) {
      throw idb_error('An object store with that name already exists.', 'ConstraintError');
    }
    options = options || {};
    this.__entry.state.stores[name] = {
      keyPath: options.keyPath === undefined ? null : text(options.keyPath),
      autoIncrement: !!options.autoIncrement,
      nextKey: 1,
      records: {}
    };
    idb_save(this.__entry);
    return new IDBObjectStore(this, null, name);
  };
  IDBDatabase.prototype.deleteObjectStore = function (name) {
    if (this.__closed || !this.__upgrade) {
      throw idb_error('Object stores can only be deleted during a version upgrade.', 'InvalidStateError');
    }
    name = text(name);
    if (!this.__entry.state.stores[name]) {
      throw idb_error('The object store does not exist.', 'NotFoundError');
    }
    delete this.__entry.state.stores[name];
    idb_save(this.__entry);
  };
  IDBDatabase.prototype.transaction = function (names, mode) {
    if (this.__closed) throw idb_error('The database connection is closed.', 'InvalidStateError');
    if (typeof names === 'string') names = [names];
    names = names || [];
    var stores = [];
    for (var i = 0; i < names.length; i++) {
      var name = text(names[i]);
      if (!this.__entry.state.stores[name]) {
        throw idb_error('The object store does not exist.', 'NotFoundError');
      }
      stores.push(name);
    }
    return new IDBTransaction(this, stores, mode === undefined ? 'readonly' : text(mode));
  };
  IDBDatabase.prototype.close = function () {
    if (this.__closed) return;
    this.__closed = true;
    idb_maybe_delete(this.__entry);
  };

  var idb_open = function (name, version) {
    name = text(name);
    var requested = version === undefined ? 0 : Number(version);
    if (requested && (requested < 1 || requested > 9007199254740991 || Math.floor(requested) !== requested)) {
      throw new TypeError('IndexedDB version must be a positive integer.');
    }
    var request = new IDBRequest();
    request.onupgradeneeded = null;
    request.onblocked = null;
    setTimeout(function () {
      try {
        var entry = idb_entry(name, true);
        var oldVersion = entry.state ? entry.state.version : 0;
        if (requested && requested < oldVersion) {
          throw idb_error('The requested version is older than the existing database.', 'VersionError');
        }
        var newVersion = requested || oldVersion || 1;
        if (!entry.state) entry.state = { version: newVersion, stores: {} };
        entry.state.version = newVersion;
        var connection = new IDBDatabase(entry);
        entry.connections.push(connection);
        request.result = connection;
        if (newVersion > oldVersion) {
          connection.__upgrade = true;
          var event = idb_event(request, 'upgradeneeded');
          event.oldVersion = oldVersion;
          event.newVersion = newVersion;
          idb_emit(request, 'upgradeneeded', event);
          connection.__upgrade = false;
          idb_save(entry);
        }
        connection.version = newVersion;
        request.__succeed(connection);
      } catch (e) {
        request.__fail(e instanceof DOMException ? e : idb_error(String(e), 'UnknownError'));
      }
    }, 0);
    return request;
  };
  var idb_delete = function (name) {
    name = text(name);
    var request = new IDBRequest();
    request.__name = name;
    request.onblocked = null;
    var entry = idb_entry(name, true);
    entry.deleting.push(request);
    var blocked = false;
    for (var i = 0; i < entry.connections.length; i++) {
      if (!entry.connections[i].__closed) blocked = true;
    }
    if (blocked) idb_emit(request, 'blocked');
    setTimeout(function () { idb_maybe_delete(entry); }, 0);
    return request;
  };
  globalThis.IDBRequest = IDBRequest;
  globalThis.IDBDatabase = IDBDatabase;
  globalThis.indexedDB = { open: idb_open, deleteDatabase: idb_delete };

  function IDBTransaction(database, names, mode) {
    mode = text(mode);
    if (mode !== 'readonly' && mode !== 'readwrite' && mode !== 'versionchange') {
      throw new TypeError('Invalid IndexedDB transaction mode.');
    }
    this.db = database;
    this.mode = mode;
    this.objectStoreNames = idb_list(names.slice());
    this.error = null;
    this.__listeners = {};
    this.__queue = [];
    this.__scheduled = false;
    this.__done = false;
    this.__aborted = false;
    this.oncomplete = null;
    this.onerror = null;
    this.onabort = null;
    this.__snapshot = {};
    for (var i = 0; i < names.length; i++) {
      this.__snapshot[names[i]] = JSON.stringify(database.__entry.state.stores[names[i]]);
    }
    database.__transactions++;
  }
  IDBTransaction.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  IDBTransaction.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  IDBTransaction.prototype.objectStore = function (name) {
    name = text(name);
    if (this.__done) throw idb_error('The transaction is no longer active.', 'InvalidStateError');
    if (this.objectStoreNames.indexOf(name) === -1) {
      throw idb_error('The object store is not in this transaction.', 'NotFoundError');
    }
    return new IDBObjectStore(this.db, this, name);
  };
  IDBTransaction.prototype._enqueue = function (store, operation, value, key, write) {
    if (this.__done || this.__aborted) throw idb_error('The transaction is no longer active.', 'InvalidStateError');
    if (write && this.mode === 'readonly') {
      throw idb_error('The transaction is readonly.', 'ReadOnlyError');
    }
    var request = new IDBRequest();
    request.source = store;
    request.transaction = this;
    this.__queue.push({ store: store, operation: operation, value: value,
      key: key, write: write, request: request });
    if (!this.__scheduled) {
      this.__scheduled = true;
      var transaction = this;
      setTimeout(function () { transaction._drain(); }, 0);
    }
    return request;
  };
  IDBTransaction.prototype._drain = function () {
    this.__scheduled = false;
    if (this.__done || this.__aborted) return;
    var operation = this.__queue.shift();
    if (!operation) {
      this.__finish();
      return;
    }
    try {
      var result = operation.store.__perform(operation);
      if (operation.write) idb_save(this.db.__entry);
      operation.request.__succeed(result);
    } catch (e) {
      var error = e instanceof DOMException ? e : idb_error(String(e), 'UnknownError');
      operation.request.__fail(error);
      this.error = error;
      idb_emit(this, 'error');
      this.abort();
      return;
    }
    if (this.__queue.length) {
      this.__scheduled = true;
      var transaction = this;
      setTimeout(function () { transaction._drain(); }, 0);
    } else this.__finish();
  };
  IDBTransaction.prototype.__finish = function () {
    if (this.__done) return;
    this.__done = true;
    this.db.__transactions--;
    idb_emit(this, 'complete');
    idb_maybe_delete(this.db.__entry);
  };
  IDBTransaction.prototype.abort = function () {
    if (this.__done) return;
    this.__aborted = true;
    this.__queue = [];
    for (var name in this.__snapshot) {
      this.db.__entry.state.stores[name] = JSON.parse(this.__snapshot[name]);
    }
    this.__done = true;
    this.db.__transactions--;
    idb_emit(this, 'abort');
    idb_maybe_delete(this.db.__entry);
  };

  function IDBObjectStore(database, transaction, name) {
    this.__db = database;
    this.transaction = transaction;
    this.name = name;
    var state = database.__entry.state.stores[name];
    this.keyPath = state ? state.keyPath : null;
    this.autoIncrement = state ? state.autoIncrement : false;
  }
  IDBObjectStore.prototype.__state = function () {
    if (!this.transaction) throw idb_error('No active transaction.', 'InvalidStateError');
    var state = this.__db.__entry.state.stores[this.name];
    if (!state) throw idb_error('The object store does not exist.', 'NotFoundError');
    return state;
  };
  IDBObjectStore.prototype.__key = function (value, key, state) {
    if (key === undefined && state.keyPath) key = value == null ? undefined : value[state.keyPath];
    if (key === undefined && state.autoIncrement) {
      key = state.nextKey++;
      if (state.keyPath && value && typeof value === 'object') value[state.keyPath] = key;
    }
    idb_key(key);
    return key;
  };
  IDBObjectStore.prototype.__perform = function (operation) {
    var state = this.__state();
    var records = state.records;
    var key = operation.key;
    var encodedKey = idb_key(key);
    if (operation.operation === 'put' || operation.operation === 'add') {
      if (operation.operation === 'add' && records[encodedKey]) {
        throw idb_error('A record with that key already exists.', 'ConstraintError');
      }
      if (typeof key === 'number' && key >= state.nextKey) state.nextKey = key + 1;
      records[encodedKey] = operation.value;
      return key;
    }
    if (operation.operation === 'get') return records[encodedKey] ? idb_decode(records[encodedKey]) : undefined;
    if (operation.operation === 'delete') {
      delete records[encodedKey];
      return undefined;
    }
    if (operation.operation === 'clear') {
      state.records = {};
      return undefined;
    }
    if (operation.operation === 'count') return Object.keys(records).length;
    if (operation.operation === 'getAll' || operation.operation === 'getAllKeys') {
      var keys = Object.keys(records);
      var values = [];
      for (var i = 0; i < keys.length; i++) {
        values.push(operation.operation === 'getAll' ? idb_decode(records[keys[i]]) : keys[i].slice(keys[i].indexOf(':') + 1));
      }
      return values;
    }
    throw idb_error('Unknown IndexedDB operation.', 'InvalidStateError');
  };
  IDBObjectStore.prototype.put = function (value, key) {
    var state = this.__state();
    var encoded = idb_encode(value);
    key = this.__key(value, key, state);
    return this.transaction._enqueue(this, 'put', encoded, key, true);
  };
  IDBObjectStore.prototype.add = function (value, key) {
    var state = this.__state();
    var encoded = idb_encode(value);
    key = this.__key(value, key, state);
    return this.transaction._enqueue(this, 'add', encoded, key, true);
  };
  IDBObjectStore.prototype.get = function (key) {
    idb_key(key);
    return this.transaction._enqueue(this, 'get', null, key, false);
  };
  IDBObjectStore.prototype.delete = function (key) {
    idb_key(key);
    return this.transaction._enqueue(this, 'delete', null, key, true);
  };
  IDBObjectStore.prototype.clear = function () {
    return this.transaction._enqueue(this, 'clear', null, 'string:', true);
  };
  IDBObjectStore.prototype.count = function () {
    return this.transaction._enqueue(this, 'count', null, 'string:', false);
  };
  IDBObjectStore.prototype.getAll = function () {
    return this.transaction._enqueue(this, 'getAll', null, 'string:', false);
  };
  IDBObjectStore.prototype.getAllKeys = function () {
    return this.transaction._enqueue(this, 'getAllKeys', null, 'string:', false);
  };
  globalThis.IDBTransaction = IDBTransaction;
  globalThis.IDBObjectStore = IDBObjectStore;

  // Readable and writable streams. Chunks stay in the realm; promises provide the asynchronous
  // boundary just as they do for fetch and IndexedDB. A reader owns a stream lock, and writes are
  // serialized through the sink instead of being fired concurrently.
  function ReadableStreamDefaultController(stream) { this.__stream = stream; }
  ReadableStreamDefaultController.prototype.enqueue = function (chunk) {
    var stream = this.__stream;
    if (stream.__state !== 'readable') throw new TypeError('The stream is not readable.');
    if (stream.__reads.length) stream.__reads.shift().resolve({ value: chunk, done: false });
    else stream.__queue.push(chunk);
  };
  ReadableStreamDefaultController.prototype.close = function () {
    var stream = this.__stream;
    if (stream.__state !== 'readable') throw new TypeError('The stream is not readable.');
    stream.__state = 'closed';
    while (stream.__reads.length) stream.__reads.shift().resolve({ value: undefined, done: true });
  };
  ReadableStreamDefaultController.prototype.error = function (error) {
    var stream = this.__stream;
    if (stream.__state === 'errored') return;
    stream.__state = 'errored';
    stream.__error = error;
    while (stream.__reads.length) stream.__reads.shift().reject(error);
  };
  Object.defineProperty(ReadableStreamDefaultController.prototype, 'desiredSize', {
    get: function () {
      var stream = this.__stream;
      if (stream.__state !== 'readable') return null;
      var high = stream.__source.highWaterMark === undefined ? 1 : Number(stream.__source.highWaterMark);
      return Math.max(0, high - stream.__queue.length);
    }
  });

  function ReadableStream(source) {
    this.__source = source || {};
    this.__state = 'readable';
    this.__error = null;
    this.__queue = [];
    this.__reads = [];
    this.__reader = null;
    this.__started = false;
    this.__pullScheduled = false;
    this.__controller = new ReadableStreamDefaultController(this);
    var stream = this, started;
    try { started = this.__source.start ? this.__source.start(this.__controller) : undefined; }
    catch (e) { this.__controller.error(e); started = undefined; }
    Promise.resolve(started).then(function () {
      stream.__started = true;
      stream.__pull();
    }, function (error) { stream.__controller.error(error); });
  }
  ReadableStream.prototype.__pull = function () {
    if (!this.__started || this.__state !== 'readable' || this.__pullScheduled ||
        !this.__source.pull || this.__controller.desiredSize <= 0) return;
    this.__pullScheduled = true;
    var stream = this;
    Promise.resolve().then(function () { return stream.__source.pull(stream.__controller); }).then(
      function () { stream.__pullScheduled = false; },
      function (error) { stream.__pullScheduled = false; stream.__controller.error(error); }
    );
  };
  ReadableStream.prototype.__read = function () {
    if (this.__queue.length) return Promise.resolve({ value: this.__queue.shift(), done: false });
    if (this.__state === 'closed') return Promise.resolve({ value: undefined, done: true });
    if (this.__state === 'errored') return Promise.reject(this.__error);
    var stream = this;
    return new Promise(function (resolve, reject) {
      stream.__reads.push({ resolve: resolve, reject: reject });
      stream.__pull();
    });
  };
  ReadableStream.prototype.__cancel = function (reason) {
    if (this.__state === 'closed') return Promise.resolve();
    this.__state = 'closed';
    this.__queue = [];
    while (this.__reads.length) this.__reads.shift().resolve({ value: undefined, done: true });
    try { return Promise.resolve(this.__source.cancel ? this.__source.cancel(reason) : undefined); }
    catch (e) { return Promise.reject(e); }
  };
  ReadableStream.prototype.getReader = function () {
    if (this.__reader) throw new TypeError('The stream is already locked.');
    this.__reader = new ReadableStreamDefaultReader(this);
    return this.__reader;
  };
  ReadableStream.prototype.cancel = function (reason) { return this.__cancel(reason); };
  ReadableStream.prototype.pipeTo = function (destination) {
    var reader = this.getReader(), writer = destination.getWriter();
    var pump = function () {
      return reader.read().then(function (result) {
        if (result.done) return writer.close();
        return writer.write(result.value).then(pump);
      });
    };
    return pump();
  };
  function ReadableStreamDefaultReader(stream) { this.__stream = stream; }
  ReadableStreamDefaultReader.prototype.read = function () { return this.__stream.__read(); };
  ReadableStreamDefaultReader.prototype.cancel = function (reason) {
    return this.__stream.__cancel(reason);
  };
  ReadableStreamDefaultReader.prototype.releaseLock = function () { this.__stream.__reader = null; };
  Object.defineProperty(ReadableStreamDefaultReader.prototype, 'closed', {
    get: function () { return Promise.resolve(); }
  });
  globalThis.ReadableStream = ReadableStream;
  globalThis.ReadableStreamDefaultController = ReadableStreamDefaultController;
  globalThis.ReadableStreamDefaultReader = ReadableStreamDefaultReader;

  function WritableStream(sink) {
    this.__sink = sink || {};
    this.__queue = [];
    this.__writing = false;
    this.__started = false;
    this.__closeRequested = false;
    this.__closed = false;
    this.__error = null;
    this.__writer = null;
    this.__closePromise = null;
    this.__closeResolve = null;
    this.__closeReject = null;
    var stream = this, started;
    try { started = this.__sink.start ? this.__sink.start() : undefined; }
    catch (e) { this.__error = e; started = undefined; }
    Promise.resolve(started).then(function () {
      stream.__started = true;
      stream.__drain();
    }, function (error) { stream.__error = error; stream.__rejectQueued(error); });
  }
  WritableStream.prototype.__rejectQueued = function (error) {
    while (this.__queue.length) this.__queue.shift().reject(error);
    if (this.__closeReject) this.__closeReject(error);
  };
  WritableStream.prototype.__drain = function () {
    if (this.__writing || !this.__started || this.__error) return;
    if (!this.__queue.length) {
      if (this.__closeRequested && !this.__closed) this.__finishClose();
      return;
    }
    var stream = this, item = this.__queue.shift();
    this.__writing = true;
    Promise.resolve().then(function () {
      return stream.__sink.write ? stream.__sink.write(item.chunk) : undefined;
    }).then(function () {
      stream.__writing = false;
      item.resolve();
      stream.__drain();
    }, function (error) {
      stream.__writing = false;
      stream.__error = error;
      item.reject(error);
      stream.__rejectQueued(error);
      if (stream.__sink.abort) {
        try { stream.__sink.abort(error); } catch (ignored) {}
      }
    });
  };
  WritableStream.prototype.__finishClose = function () {
    if (this.__closed || this.__writing || this.__queue.length) return;
    this.__closed = true;
    var stream = this;
    Promise.resolve().then(function () {
      return stream.__sink.close ? stream.__sink.close() : undefined;
    }).then(function () { if (stream.__closeResolve) stream.__closeResolve(); },
      function (error) { stream.__error = error; if (stream.__closeReject) stream.__closeReject(error); });
  };
  WritableStream.prototype.__write = function (chunk) {
    if (this.__error) return Promise.reject(this.__error);
    if (this.__closeRequested || this.__closed) {
      return Promise.reject(new TypeError('The writable stream is closing.'));
    }
    var stream = this;
    return new Promise(function (resolve, reject) {
      stream.__queue.push({ chunk: chunk, resolve: resolve, reject: reject });
      stream.__drain();
    });
  };
  WritableStream.prototype.__close = function () {
    if (this.__closePromise) return this.__closePromise;
    if (this.__error) return Promise.reject(this.__error);
    this.__closeRequested = true;
    var stream = this;
    this.__closePromise = new Promise(function (resolve, reject) {
      stream.__closeResolve = resolve;
      stream.__closeReject = reject;
    });
    this.__drain();
    return this.__closePromise;
  };
  WritableStream.prototype.__abort = function (reason) {
    this.__error = reason || new DOMException('The stream was aborted.', 'AbortError');
    this.__rejectQueued(this.__error);
    try { return Promise.resolve(this.__sink.abort ? this.__sink.abort(reason) : undefined); }
    catch (e) { return Promise.reject(e); }
  };
  WritableStream.prototype.getWriter = function () {
    if (this.__writer) throw new TypeError('The stream is already locked.');
    this.__writer = new WritableStreamDefaultWriter(this);
    return this.__writer;
  };
  function WritableStreamDefaultWriter(stream) { this.__stream = stream; }
  WritableStreamDefaultWriter.prototype.write = function (chunk) { return this.__stream.__write(chunk); };
  WritableStreamDefaultWriter.prototype.close = function () { return this.__stream.__close(); };
  WritableStreamDefaultWriter.prototype.abort = function (reason) { return this.__stream.__abort(reason); };
  WritableStreamDefaultWriter.prototype.releaseLock = function () { this.__stream.__writer = null; };
  Object.defineProperty(WritableStreamDefaultWriter.prototype, 'ready', {
    get: function () { return this.__stream.__error ? Promise.reject(this.__stream.__error) : Promise.resolve(); }
  });
  Object.defineProperty(WritableStreamDefaultWriter.prototype, 'closed', {
    get: function () {
      return this.__stream.__closePromise ||
        (this.__stream.__error ? Promise.reject(this.__stream.__error) : Promise.resolve());
    }
  });
  globalThis.WritableStream = WritableStream;
  globalThis.WritableStreamDefaultWriter = WritableStreamDefaultWriter;

  function TransformStream(transform) {
    transform = transform || {};
    var controller;
    var readable = new ReadableStream({
      start: function (current) { controller = current; }
    });
    var writable = new WritableStream({
      write: function (chunk) {
        if (!transform.transform) { controller.enqueue(chunk); return; }
        return Promise.resolve(transform.transform(chunk, controller)).catch(function (error) {
          controller.error(error);
          throw error;
        });
      },
      close: function () { controller.close(); },
      abort: function (reason) { controller.error(reason); }
    });
    this.readable = readable;
    this.writable = writable;
  }
  globalThis.TransformStream = TransformStream;

  function Notification(title, options) {
    throw new TypeError('Notifications are not available in this engine');
  }
  Notification.permission = 'denied';
  Notification.requestPermission = function (callback) {
    var result = Promise.resolve('denied');
    if (typeof callback === 'function') result.then(callback);
    return result;
  };
  globalThis.Notification = Notification;
  Element.prototype.requestFullscreen = function () {
    return Promise.reject(new DOMException('No fullscreen backend is available', 'NotSupportedError'));
  };
  Document.prototype.exitFullscreen = function () {
    return Promise.reject(new DOMException('No fullscreen backend is available', 'NotSupportedError'));
  };
  Object.defineProperties(Document.prototype, {
    fullscreenElement: { configurable: true, get: function () { return null; } },
    fullscreenEnabled: { configurable: true, get: function () { return false; } }
  });

  // A finite Web Animations implementation. Keyframes interpolate ordinary CSS values and the
  // engine's timer supplies the animation clock; no visual success is reported without that clock.
  var animation_list = [];
  var animation_frames = function (keyframes) {
    if (!Array.isArray(keyframes)) {
      var object = keyframes || {}, indexed = [];
      for (var key in object) {
        if (!/^\d+(?:\.\d+)?$/.test(key) || !object[key] || typeof object[key] !== 'object') continue;
        var indexed_frame = {}, frame_key;
        for (frame_key in object[key]) indexed_frame[frame_key] = object[key][frame_key];
        indexed_frame.offset = Number(key); indexed.push(indexed_frame);
      }
      keyframes = indexed;
    }
    var frames = [], source = keyframes.slice();
    for (var i = 0; i < source.length; i++) {
      var frame = {}, name;
      for (name in (source[i] || {})) frame[name] = source[i][name];
      frame.offset = frame.offset === undefined ? i / Math.max(1, source.length - 1) : Number(frame.offset);
      frames.push(frame);
    }
    if (!frames.length) frames = [{ offset: 0 }, { offset: 1 }];
    return frames;
  };
  function KeyframeEffect(target, keyframes, options) {
    if (typeof options === 'number') options = { duration: options };
    options = options || {};
    this.target = target; this.__frames = animation_frames(keyframes);
    this.__duration = Math.max(0, Number(options.duration) || 0);
    this.__iterations = Math.max(0, Number(options.iterations) || 1);
    this.__fill = options.fill || 'none'; this.__easing = options.easing || 'linear';
    this.__original = {}; this.__properties = [];
    var properties = {};
    for (var i = 0; i < this.__frames.length; i++) {
      for (var name in this.__frames[i]) {
        if (name !== 'offset' && name !== 'easing' && name !== 'composite') properties[name] = true;
      }
    }
    for (var property in properties) {
      this.__properties.push(property); this.__original[property] = target.style.getPropertyValue(property);
    }
  }
  KeyframeEffect.prototype.getKeyframes = function () {
    return this.__frames.map(function (frame) {
      var copy = {}; for (var name in frame) copy[name] = frame[name]; return copy;
    });
  };
  KeyframeEffect.prototype.getTiming = function () {
    return { duration: this.__duration, iterations: this.__iterations,
      fill: this.__fill, easing: this.__easing };
  };
  KeyframeEffect.prototype.updateTiming = function (options) {
    options = options || {};
    if (options.duration !== undefined) this.__duration = Math.max(0, Number(options.duration) || 0);
    if (options.iterations !== undefined) this.__iterations = Math.max(0, Number(options.iterations) || 1);
    if (options.fill !== undefined) this.__fill = String(options.fill);
    if (options.easing !== undefined) this.__easing = String(options.easing);
  };

  var animation_number = function (value) {
    var match = /^(-?(?:\d+\.?\d*|\.\d+))([a-z%]*)$/i.exec(String(value).trim());
    return match ? { number: Number(match[1]), unit: match[2] } : null;
  };
  var animation_apply = function (animation, progress) {
    var effect = animation.effect, frames = effect.__frames, left = frames[0], right = frames[frames.length - 1];
    for (var i = 0; i < frames.length - 1; i++) {
      if (progress >= frames[i].offset && progress <= frames[i + 1].offset) {
        left = frames[i]; right = frames[i + 1]; break;
      }
    }
    var span = right.offset - left.offset || 1, local = Math.max(0, Math.min(1, (progress - left.offset) / span));
    for (var p = 0; p < effect.__properties.length; p++) {
      var property = effect.__properties[p], from = left[property], to = right[property];
      if (from === undefined) from = to; if (to === undefined) to = from;
      if (from === undefined) continue;
      var a = animation_number(from), b = animation_number(to), value;
      if (a && b && a.unit === b.unit) value = String(a.number + (b.number - a.number) * local) + a.unit;
      else value = local < 1 ? from : to;
      effect.target.style.setProperty(property, String(value));
    }
  };
  var animation_restore = function (animation) {
    var effect = animation.effect;
    for (var i = 0; i < effect.__properties.length; i++) {
      var property = effect.__properties[i]; effect.target.style.setProperty(property, effect.__original[property] || '');
    }
  };
  var animation_emit = function (animation, type) { xhr_emit(animation, type, new Event(type)); };
  function Animation(effect) {
    this.effect = effect; this.playState = 'idle'; this.currentTime = 0; this.pending = false;
    this.__timer = 0; this.__listeners = {}; this.onfinish = null; this.oncancel = null;
    var animation = this;
    this.finished = new Promise(function (resolve, reject) {
      animation.__resolveFinished = resolve; animation.__rejectFinished = reject;
    });
    this.finished.catch(function () {});
  }
  Animation.prototype.addEventListener = function (type, fn, options) { xhr_listen(this, type, fn, options); };
  Animation.prototype.removeEventListener = function (type, fn, options) { xhr_forget(this, type, fn, xhr_capture(options)); };
  Animation.prototype.__clear = function () {
    if (this.__timer) { clearTimeout(this.__timer); this.__timer = 0; }
  };
  Animation.prototype.__total = function () { return this.effect.__duration * this.effect.__iterations; };
  Animation.prototype.__schedule = function () {
    if (this.playState !== 'running') return;
    var total = this.__total(), animation = this;
    if (!isFinite(total) || total <= this.currentTime) { this.finish(); return; }
    var delay = Math.min(16, total - this.currentTime);
    this.__timer = setTimeout(function () {
      animation.__timer = 0;
      if (animation.playState !== 'running') return;
      animation.currentTime = Math.min(total, animation.currentTime + delay);
      animation_apply(animation, total ? animation.currentTime / total : 1);
      if (animation.currentTime >= total) animation.finish(); else animation.__schedule();
    }, delay);
  };
  Animation.prototype.play = function () {
    this.__clear(); if (this.playState === 'finished' || this.playState === 'idle') this.currentTime = 0;
    this.playState = 'running'; animation_apply(this, this.__total() ? this.currentTime / this.__total() : 0);
    this.__schedule();
  };
  Animation.prototype.pause = function () { this.__clear(); this.playState = 'paused'; };
  Animation.prototype.finish = function () {
    this.__clear(); this.currentTime = this.__total(); animation_apply(this, 1);
    this.playState = 'finished';
    if (this.__resolveFinished) { this.__resolveFinished(this); this.__resolveFinished = null; }
    animation_emit(this, 'finish');
  };
  Animation.prototype.cancel = function () {
    this.__clear(); animation_restore(this); this.playState = 'idle'; this.currentTime = 0;
    if (this.__rejectFinished) {
      this.__rejectFinished(new DOMException('The animation was cancelled.', 'AbortError'));
      this.__rejectFinished = null;
    }
    animation_emit(this, 'cancel');
  };
  Element.prototype.animate = function (keyframes, options) {
    var animation = new Animation(new KeyframeEffect(this, keyframes, options));
    animation_list.push(animation); animation.play(); return animation;
  };
  Element.prototype.getAnimations = function () {
    return animation_list.filter(function (animation) {
      return animation.effect.target === this && (animation.playState === 'running' || animation.playState === 'paused');
    }, this);
  };
  Document.prototype.getAnimations = function () {
    return animation_list.filter(function (animation) {
      return animation.playState === 'running' || animation.playState === 'paused';
    });
  };
  globalThis.Animation = Animation;
  globalThis.KeyframeEffect = KeyframeEffect;

  // Media elements describe DOM state even when this engine has no media decoder. In particular,
  // canPlayType never turns an unsupported format into a successful playback claim.
  function MediaTimeRanges() { this.__ranges = []; }
  Object.defineProperty(MediaTimeRanges.prototype, 'length', {
    get: function () { return this.__ranges.length; }
  });
  MediaTimeRanges.prototype.start = function (index) {
    if (!this.__ranges[index]) throw new DOMException('No such time range', 'InvalidStateError');
    return this.__ranges[index][0];
  };
  MediaTimeRanges.prototype.end = function (index) {
    if (!this.__ranges[index]) throw new DOMException('No such time range', 'InvalidStateError');
    return this.__ranges[index][1];
  };
  function MediaTrackList() { this.__tracks = []; }
  Object.defineProperty(MediaTrackList.prototype, 'length', {
    get: function () { return this.__tracks.length; }
  });
  MediaTrackList.prototype.getTrackById = function (id) {
    for (var i = 0; i < this.__tracks.length; i++) if (this.__tracks[i].id === String(id)) return this.__tracks[i];
    return null;
  };
  function AudioTrackList() { MediaTrackList.call(this); }
  AudioTrackList.prototype = Object.create(MediaTrackList.prototype);
  AudioTrackList.prototype.constructor = AudioTrackList;
  function VideoTrackList() { MediaTrackList.call(this); }
  VideoTrackList.prototype = Object.create(MediaTrackList.prototype);
  VideoTrackList.prototype.constructor = VideoTrackList;
  function TextTrack(kind, label, language) {
    this.kind = kind || 'subtitles'; this.label = label || ''; this.language = language || '';
    this.mode = 'disabled'; this.cues = null; this.activeCues = null;
  }
  function TextTrackList() { MediaTrackList.call(this); }
  TextTrackList.prototype = Object.create(MediaTrackList.prototype);
  TextTrackList.prototype.constructor = TextTrackList;

  function HTMLMediaElement(node) {
    HTMLElement.call(this, node);
    this.__media = { paused: true, currentTime: 0, volume: 1, playbackRate: 1,
      audioTracks: new AudioTrackList(), videoTracks: new VideoTrackList(), textTracks: new TextTrackList() };
  }
  HTMLMediaElement.prototype = Object.create(HTMLElement.prototype);
  HTMLMediaElement.prototype.constructor = HTMLMediaElement;
  var media_string = function (prototype, property, attribute, fallback) {
    Object.defineProperty(prototype, property, {
      configurable: true,
      get: function () { var value = this.getAttribute(attribute); return value === null ? fallback : value; },
      set: function (value) { this.setAttribute(attribute, String(value)); }
    });
  };
  var media_boolean = function (prototype, property, attribute) {
    Object.defineProperty(prototype, property, {
      configurable: true,
      get: function () { return this.hasAttribute(attribute); },
      set: function (value) { if (value) this.setAttribute(attribute, ''); else this.removeAttribute(attribute); }
    });
  };
  media_string(HTMLMediaElement.prototype, 'src', 'src', '');
  media_string(HTMLMediaElement.prototype, 'preload', 'preload', 'auto');
  media_boolean(HTMLMediaElement.prototype, 'loop', 'loop');
  media_boolean(HTMLMediaElement.prototype, 'autoplay', 'autoplay');
  media_boolean(HTMLMediaElement.prototype, 'controls', 'controls');
  media_boolean(HTMLMediaElement.prototype, 'muted', 'muted');
  Object.defineProperties(HTMLMediaElement.prototype, {
    currentSrc: { get: function () { return this.src; } },
    paused: { get: function () { return this.__media.paused; } },
    currentTime: { get: function () { return this.__media.currentTime; },
      set: function (value) { this.__media.currentTime = Math.max(0, Number(value) || 0); } },
    duration: { get: function () { return NaN; } },
    readyState: { get: function () { return 0; } },
    networkState: { get: function () { return 0; } },
    ended: { get: function () { return false; } },
    error: { get: function () { return null; } },
    volume: { get: function () { return this.__media.volume; },
      set: function (value) { this.__media.volume = Math.max(0, Math.min(1, Number(value) || 0)); } },
    playbackRate: { get: function () { return this.__media.playbackRate; },
      set: function (value) { this.__media.playbackRate = Number(value) || 1; } },
    buffered: { get: function () { return new MediaTimeRanges(); } },
    seekable: { get: function () { return new MediaTimeRanges(); } },
    audioTracks: { get: function () { return this.__media.audioTracks; } },
    videoTracks: { get: function () { return this.__media.videoTracks; } },
    textTracks: { get: function () { return this.__media.textTracks; } }
  });
  HTMLMediaElement.prototype.canPlayType = function () { return ''; };
  HTMLMediaElement.prototype.play = function () {
    return Promise.reject(new DOMException('This engine has no media decoder', 'NotSupportedError'));
  };
  HTMLMediaElement.prototype.pause = function () { this.__media.paused = true; };
  HTMLMediaElement.prototype.load = function () {
    this.__media.paused = true; this.__media.currentTime = 0;
  };
  HTMLMediaElement.prototype.addTextTrack = function (kind, label, language) {
    var track = new TextTrack(kind, label, language); this.__media.textTracks.__tracks.push(track);
    return track;
  };
  var media_constants = { NETWORK_EMPTY: 0, NETWORK_IDLE: 1, NETWORK_LOADING: 2, NETWORK_NO_SOURCE: 3,
    HAVE_NOTHING: 0, HAVE_METADATA: 1, HAVE_CURRENT_DATA: 2, HAVE_FUTURE_DATA: 3, HAVE_ENOUGH_DATA: 4 };
  for (var media_constant in media_constants) {
    HTMLMediaElement.prototype[media_constant] = media_constants[media_constant];
    HTMLMediaElement[media_constant] = media_constants[media_constant];
  }

  function HTMLAudioElement(node) { HTMLMediaElement.call(this, node); }
  HTMLAudioElement.prototype = Object.create(HTMLMediaElement.prototype);
  HTMLAudioElement.prototype.constructor = HTMLAudioElement;
  function HTMLVideoElement(node) { HTMLMediaElement.call(this, node); }
  HTMLVideoElement.prototype = Object.create(HTMLMediaElement.prototype);
  HTMLVideoElement.prototype.constructor = HTMLVideoElement;
  media_string(HTMLVideoElement.prototype, 'poster', 'poster', '');
  function HTMLTrackElement(node) {
    HTMLElement.call(this, node); this.__textTrack = null;
  }
  HTMLTrackElement.prototype = Object.create(HTMLElement.prototype);
  HTMLTrackElement.prototype.constructor = HTMLTrackElement;
  media_string(HTMLTrackElement.prototype, 'kind', 'kind', 'subtitles');
  media_string(HTMLTrackElement.prototype, 'src', 'src', '');
  media_string(HTMLTrackElement.prototype, 'srclang', 'srclang', '');
  media_string(HTMLTrackElement.prototype, 'label', 'label', '');
  media_boolean(HTMLTrackElement.prototype, 'default', 'default');
  Object.defineProperties(HTMLTrackElement.prototype, {
    readyState: { get: function () { return 0; } },
    track: { get: function () {
      if (!this.__textTrack) this.__textTrack = new TextTrack(this.kind, this.label, this.srclang);
      return this.__textTrack;
    } }
  });
  function Audio(src) {
    var element = document.createElement('audio');
    if (src !== undefined) element.src = src;
    return element;
  }
  globalThis.HTMLMediaElement = HTMLMediaElement;
  globalThis.HTMLAudioElement = HTMLAudioElement;
  globalThis.HTMLVideoElement = HTMLVideoElement;
  globalThis.HTMLTrackElement = HTMLTrackElement;
  globalThis.Audio = Audio;
  globalThis.AudioTrackList = AudioTrackList;
  globalThis.VideoTrackList = VideoTrackList;
  globalThis.TextTrack = TextTrack;
  globalThis.TextTrackList = TextTrackList;
  html_constructors.audio = HTMLAudioElement;
  html_constructors.video = HTMLVideoElement;
  html_constructors.track = HTMLTrackElement;

  // Canvas 2D is a small software rasterizer. The canvas owns RGBA pixels; contexts never invent
  // a successful drawing operation without changing those pixels. WebGL is deliberately not
  // included: a context constructor is not a graphics driver.
  var canvas_clamped = globalThis.Uint8ClampedArray || Uint8Array;
  var canvas_colors = {
    transparent: [0, 0, 0, 0], black: [0, 0, 0, 255], white: [255, 255, 255, 255],
    red: [255, 0, 0, 255], green: [0, 128, 0, 255], blue: [0, 0, 255, 255],
    yellow: [255, 255, 0, 255], gray: [128, 128, 128, 255], grey: [128, 128, 128, 255]
  };
  var canvas_color = function (value) {
    if (value && value.__canvasColor) return value.__canvasColor.slice();
    value = String(value === undefined ? '#000' : value).toLowerCase().replace(/\s+/g, '');
    if (canvas_colors[value]) return canvas_colors[value].slice();
    var match = /^#([0-9a-f]{3,8})$/.exec(value), hex;
    if (match) {
      hex = match[1];
      if (hex.length === 3 || hex.length === 4) {
        hex = hex.charAt(0) + hex.charAt(0) + hex.charAt(1) + hex.charAt(1) +
          hex.charAt(2) + hex.charAt(2) + (hex.length === 4 ? hex.charAt(3) + hex.charAt(3) : 'ff');
      } else if (hex.length === 6) hex += 'ff';
      if (hex.length === 8) return [parseInt(hex.slice(0, 2), 16), parseInt(hex.slice(2, 4), 16),
        parseInt(hex.slice(4, 6), 16), parseInt(hex.slice(6, 8), 16)];
    }
    match = /^rgba?\(([^)]+)\)$/.exec(value);
    if (match) {
      var parts = match[1].split(',');
      if (parts.length >= 3) return [Math.max(0, Math.min(255, Number(parts[0]) || 0)),
        Math.max(0, Math.min(255, Number(parts[1]) || 0)),
        Math.max(0, Math.min(255, Number(parts[2]) || 0)),
        parts.length > 3 ? Math.max(0, Math.min(1, Number(parts[3]))) * 255 : 255];
    }
    return [0, 0, 0, 255];
  };
  var canvas_reset = function (state) {
    state.pixels = new Uint8Array(state.width * state.height * 4);
    state.context2d = null;
    state.bitmapContext = null;
  };
  var canvas_state = function (element) {
    var state = element.__canvasState;
    if (!state) {
      state = element.__canvasState = { width: 300, height: 150, pixels: null,
        context2d: null, bitmapContext: null };
    }
    var width = element.getAttribute('width'), height = element.getAttribute('height');
    var next_width = width === null ? state.width : Math.max(0, Math.floor(Number(width) || 0));
    var next_height = height === null ? state.height : Math.max(0, Math.floor(Number(height) || 0));
    if (next_width !== state.width || next_height !== state.height || !state.pixels) {
      state.width = next_width; state.height = next_height; canvas_reset(state);
    }
    return state;
  };
  function ImageData(data, width, height) {
    if (typeof data === 'number') {
      height = width; width = data; data = new canvas_clamped(width * height * 4);
    }
    this.data = data instanceof canvas_clamped ? data : new canvas_clamped(data || []);
    this.width = Number(width) || 0;
    this.height = Number(height) || 0;
  }
  globalThis.ImageData = ImageData;

  function HTMLCanvasElement(node) {
    HTMLElement.call(this, node);
    this.__canvasState = { width: 300, height: 150, pixels: null, context2d: null, bitmapContext: null };
    canvas_reset(this.__canvasState);
  }
  HTMLCanvasElement.prototype = Object.create(HTMLElement.prototype);
  HTMLCanvasElement.prototype.constructor = HTMLCanvasElement;
  Object.defineProperties(HTMLCanvasElement.prototype, {
    width: { configurable: true, get: function () { return canvas_state(this).width; },
      set: function (value) { var n = Math.max(0, Math.floor(Number(value) || 0));
        write_attr(this.__node, 'width', String(n)); canvas_state(this).width = n; canvas_reset(canvas_state(this)); } },
    height: { configurable: true, get: function () { return canvas_state(this).height; },
      set: function (value) { var n = Math.max(0, Math.floor(Number(value) || 0));
        write_attr(this.__node, 'height', String(n)); canvas_state(this).height = n; canvas_reset(canvas_state(this)); } }
  });
  HTMLCanvasElement.prototype.getContext = function (type) {
    return canvas_context(this, canvas_state(this), type);
  };
  HTMLCanvasElement.prototype.toDataURL = function (type) {
    return canvas_data_url(canvas_state(this), type);
  };
  HTMLCanvasElement.prototype.toBlob = function (callback, type, quality) {
    var state = canvas_state(this), bytes = canvas_png_bytes(state);
    // This encoder emits PNG only. An unsupported requested type uses the specified PNG fallback;
    // never label those bytes with a format they do not have.
    setTimeout(function () { callback(new Blob([bytes], { type: 'image/png' })); }, 0);
  };
  globalThis.HTMLCanvasElement = HTMLCanvasElement;
  html_constructors.canvas = HTMLCanvasElement;

  function OffscreenCanvas(width, height) {
    this.__canvasState = { width: Math.max(0, Math.floor(Number(width) || 0)),
      height: Math.max(0, Math.floor(Number(height) || 0)), pixels: null,
      context2d: null, bitmapContext: null };
    canvas_reset(this.__canvasState);
  }
  Object.defineProperties(OffscreenCanvas.prototype, {
    width: { get: function () { return this.__canvasState.width; },
      set: function (value) { this.__canvasState.width = Math.max(0, Math.floor(Number(value) || 0)); canvas_reset(this.__canvasState); } },
    height: { get: function () { return this.__canvasState.height; },
      set: function (value) { this.__canvasState.height = Math.max(0, Math.floor(Number(value) || 0)); canvas_reset(this.__canvasState); } }
  });
  OffscreenCanvas.prototype.getContext = function (type) {
    return canvas_context(this, this.__canvasState, type);
  };
  OffscreenCanvas.prototype.transferToImageBitmap = function () {
    return new ImageBitmap(this);
  };
  globalThis.OffscreenCanvas = OffscreenCanvas;

  function ImageBitmap(source, width, height) {
    if (typeof source === 'number') {
      this.width = Math.max(0, source | 0); this.height = Math.max(0, (width || 0) | 0);
      this.__pixels = new Uint8Array(this.width * this.height * 4);
      return;
    }
    var state = source && source.__canvasState;
    if (!state && source && source.__pixels) {
      this.width = source.width; this.height = source.height; this.__pixels = new Uint8Array(source.__pixels);
      return;
    }
    if (!state) throw new TypeError('ImageBitmap wants a canvas or image bitmap');
    this.width = state.width; this.height = state.height; this.__pixels = new Uint8Array(state.pixels);
  }
  ImageBitmap.prototype.close = function () { this.__pixels = new Uint8Array(0); this.width = 0; this.height = 0; };
  globalThis.ImageBitmap = ImageBitmap;
  globalThis.createImageBitmap = function (source) {
    try { return Promise.resolve(new ImageBitmap(source)); }
    catch (e) { return Promise.reject(e); }
  };

  function CanvasRenderingContext2D(state, canvas) {
    this.__state = state;
    this.canvas = canvas;
    this.fillStyle = '#000'; this.strokeStyle = '#000'; this.lineWidth = 1;
    this.globalAlpha = 1; this.globalCompositeOperation = 'source-over';
    this.font = '10px sans-serif'; this.textAlign = 'start'; this.textBaseline = 'alphabetic';
    this.lineCap = 'butt'; this.lineJoin = 'miter'; this.__dash = [];
    this.__path = new Path2D(); this.__hitRegions = [];
  }
  function ImageBitmapRenderingContext(state, canvas) {
    this.__state = state; this.canvas = canvas;
  }
  ImageBitmapRenderingContext.prototype.transferFromImageBitmap = function (bitmap) {
    if (!bitmap || !bitmap.__pixels) throw new TypeError('An ImageBitmap is required');
    var count = Math.min(this.__state.pixels.length, bitmap.__pixels.length);
    this.__state.pixels.set(bitmap.__pixels.subarray(0, count));
  };
  ImageBitmapRenderingContext.prototype.transferToImageBitmap = function () {
    var bitmap = new ImageBitmap(this.canvas); this.__state.pixels = new Uint8Array(this.__state.width * this.__state.height * 4);
    return bitmap;
  };
  var canvas_context = function (canvas, state, type) {
    type = String(type).toLowerCase();
    if (type === '2d') {
      if (!state.context2d) state.context2d = new CanvasRenderingContext2D(state, canvas);
      return state.context2d;
    }
    if (type === 'bitmaprenderer') {
      if (!state.bitmapContext) state.bitmapContext = new ImageBitmapRenderingContext(state, canvas);
      return state.bitmapContext;
    }
    return null;
  };
  globalThis.CanvasRenderingContext2D = CanvasRenderingContext2D;
  globalThis.ImageBitmapRenderingContext = ImageBitmapRenderingContext;

  function Path2D(path) {
    this.__commands = [];
    if (path instanceof Path2D) this.__commands = path.__commands.slice();
    else if (typeof path === 'string') this.__commands = path__parse(path);
  }
  Path2D.prototype.moveTo = function (x, y) {
    this.__x = Number(x); this.__y = Number(y); this.__commands.push(['M', this.__x, this.__y]);
  };
  Path2D.prototype.lineTo = function (x, y) {
    this.__x = Number(x); this.__y = Number(y); this.__commands.push(['L', this.__x, this.__y]);
  };
  Path2D.prototype.closePath = function () { this.__commands.push(['Z']); };
  Path2D.prototype.rect = function (x, y, width, height) {
    this.moveTo(x, y); this.lineTo(Number(x) + Number(width), y);
    this.lineTo(Number(x) + Number(width), Number(y) + Number(height));
    this.lineTo(x, Number(y) + Number(height)); this.closePath();
  };
  Path2D.prototype.ellipse = function (x, y, radiusX, radiusY, rotation, start, end, counterclockwise) {
    canvas_ellipse_commands(this, x, y, radiusX, radiusY, rotation, start, end, counterclockwise);
  };
  Path2D.prototype.arc = function (x, y, radius, start, end, counterclockwise) {
    this.ellipse(x, y, radius, radius, 0, start, end, counterclockwise);
  };
  Path2D.prototype.addPath = function (path) {
    if (!(path instanceof Path2D)) throw new TypeError('Path2D.addPath wants a Path2D');
    this.__commands = this.__commands.concat(path.__commands);
  };
  globalThis.Path2D = Path2D;

  var canvas_blend = function (context, x, y, color) {
    var state = context.__state;
    x = Math.floor(x); y = Math.floor(y);
    if (x < 0 || y < 0 || x >= state.width || y >= state.height) return;
    var alpha = color[3] / 255 * context.globalAlpha;
    if (alpha <= 0) return;
    var at = (y * state.width + x) * 4, pixels = state.pixels;
    var da = pixels[at + 3] / 255, operation = context.globalCompositeOperation;
    if (operation === 'copy') {
      pixels[at] = color[0]; pixels[at + 1] = color[1]; pixels[at + 2] = color[2];
      pixels[at + 3] = Math.round(alpha * 255); return;
    }
    var out_alpha = alpha + da * (1 - alpha);
    if (out_alpha <= 0) return;
    for (var channel = 0; channel < 3; channel++) {
      var source = color[channel], destination = pixels[at + channel], blended = source;
      if (operation === 'screen') blended = 255 - (255 - source) * (255 - destination) / 255;
      else if (operation === 'multiply') blended = source * destination / 255;
      else if (operation === 'darken') blended = Math.min(source, destination);
      else if (operation === 'lighten') blended = Math.max(source, destination);
      pixels[at + channel] = Math.round((blended * alpha + destination * da * (1 - alpha)) / out_alpha);
    }
    pixels[at + 3] = Math.round(out_alpha * 255);
  };
  CanvasRenderingContext2D.prototype.fillRect = function (x, y, width, height) {
    x = Number(x); y = Number(y); width = Number(width); height = Number(height);
    if (width < 0) { x += width; width = -width; }
    if (height < 0) { y += height; height = -height; }
    var color = canvas_color(this.fillStyle);
    for (var row = Math.floor(y); row < Math.ceil(y + height); row++) {
      for (var column = Math.floor(x); column < Math.ceil(x + width); column++) {
        canvas_blend(this, column, row, color);
      }
    }
  };
  CanvasRenderingContext2D.prototype.clearRect = function (x, y, width, height) {
    var state = this.__state;
    for (var row = Math.max(0, Math.floor(y)); row < Math.min(state.height, Math.ceil(y + height)); row++) {
      for (var column = Math.max(0, Math.floor(x)); column < Math.min(state.width, Math.ceil(x + width)); column++) {
        var at = (row * state.width + column) * 4;
        state.pixels[at] = state.pixels[at + 1] = state.pixels[at + 2] = state.pixels[at + 3] = 0;
      }
    }
  };
  CanvasRenderingContext2D.prototype.getImageData = function (x, y, width, height) {
    width = Math.max(0, Math.floor(Number(width) || 0)); height = Math.max(0, Math.floor(Number(height) || 0));
    var result = new ImageData(new canvas_clamped(width * height * 4), width, height), state = this.__state;
    for (var row = 0; row < height; row++) for (var column = 0; column < width; column++) {
      var source_x = Math.floor(x) + column, source_y = Math.floor(y) + row;
      if (source_x < 0 || source_y < 0 || source_x >= state.width || source_y >= state.height) continue;
      var from = (source_y * state.width + source_x) * 4, to = (row * width + column) * 4;
      for (var c = 0; c < 4; c++) result.data[to + c] = state.pixels[from + c];
    }
    return result;
  };
  CanvasRenderingContext2D.prototype.putImageData = function (image, x, y) {
    var state = this.__state;
    for (var row = 0; row < image.height; row++) for (var column = 0; column < image.width; column++) {
      var target_x = Math.floor(x) + column, target_y = Math.floor(y) + row;
      if (target_x < 0 || target_y < 0 || target_x >= state.width || target_y >= state.height) continue;
      var from = (row * image.width + column) * 4, to = (target_y * state.width + target_x) * 4;
      for (var c = 0; c < 4; c++) state.pixels[to + c] = image.data[from + c];
    }
  };
  CanvasRenderingContext2D.prototype.createImageData = function (width, height) {
    if (width && typeof width === 'object') return new ImageData(width.width, width.height);
    return new ImageData(Number(width) || 0, Number(height) || 0);
  };

  CanvasRenderingContext2D.prototype.beginPath = function () { this.__path = new Path2D(); };
  CanvasRenderingContext2D.prototype.moveTo = function (x, y) { this.__path.moveTo(x, y); };
  CanvasRenderingContext2D.prototype.lineTo = function (x, y) { this.__path.lineTo(x, y); };
  CanvasRenderingContext2D.prototype.closePath = function () { this.__path.closePath(); };
  CanvasRenderingContext2D.prototype.rect = function (x, y, width, height) { this.__path.rect(x, y, width, height); };
  CanvasRenderingContext2D.prototype.ellipse = function () { this.__path.ellipse.apply(this.__path, arguments); };
  CanvasRenderingContext2D.prototype.arc = function () { this.__path.arc.apply(this.__path, arguments); };
  CanvasRenderingContext2D.prototype.bezierCurveTo = function () { this.__path.bezierCurveTo.apply(this.__path, arguments); };
  CanvasRenderingContext2D.prototype.quadraticCurveTo = function () { this.__path.quadraticCurveTo.apply(this.__path, arguments); };
  CanvasRenderingContext2D.prototype.fill = function (path) { canvas_fill_path(this, path || this.__path); };
  CanvasRenderingContext2D.prototype.stroke = function (path) { canvas_stroke_path(this, path || this.__path); };
  CanvasRenderingContext2D.prototype.strokeRect = function (x, y, width, height) {
    var path = new Path2D(); path.rect(x, y, width, height); canvas_stroke_path(this, path);
  };
  CanvasRenderingContext2D.prototype.setLineDash = function (segments) {
    this.__dash = Array.prototype.map.call(segments || [], function (value) { return Math.max(0, Number(value) || 0); });
  };
  CanvasRenderingContext2D.prototype.getLineDash = function () { return this.__dash.slice(); };
  CanvasRenderingContext2D.prototype.addHitRegion = function (region) {
    if (!region || (!region.path && !region.rect)) throw new TypeError('A hit region needs a path or rectangle');
    this.__hitRegions.push(region);
  };
  CanvasRenderingContext2D.prototype.removeHitRegion = function (region) {
    var at = this.__hitRegions.indexOf(region); if (at >= 0) this.__hitRegions.splice(at, 1);
  };
  CanvasRenderingContext2D.prototype.hitTest = function (x, y) {
    for (var i = this.__hitRegions.length - 1; i >= 0; i--) {
      var region = this.__hitRegions[i], rect = region.rect;
      if (rect && x >= rect.x && y >= rect.y && x <= rect.x + rect.width && y <= rect.y + rect.height) return region;
    }
    return null;
  };
  CanvasRenderingContext2D.prototype.drawFocusIfNeeded = function (element) {
    if (element !== this.canvas) return;
    var old = this.strokeStyle, dash = this.__dash;
    this.strokeStyle = '#000'; this.setLineDash([4, 4]);
    this.strokeRect(0.5, 0.5, this.__state.width - 1, this.__state.height - 1);
    this.strokeStyle = old; this.__dash = dash;
  };
  var canvas_ellipse_commands = function (path, x, y, radiusX, radiusY, rotation, start, end, counterclockwise) {
    radiusX = Math.abs(Number(radiusX)); radiusY = Math.abs(Number(radiusY));
    rotation = Number(rotation) || 0; start = start === undefined ? 0 : Number(start);
    end = end === undefined ? Math.PI * 2 : Number(end);
    if (counterclockwise && end - start >= Math.PI * 2) end = start - Math.PI * 2;
    else if (!counterclockwise && end - start <= -Math.PI * 2) end = start + Math.PI * 2;
    var steps = Math.max(4, Math.ceil(Math.abs(end - start) / (Math.PI / 16))), cosine = Math.cos(rotation), sine = Math.sin(rotation);
    for (var i = 0; i <= steps; i++) {
      var angle = start + (end - start) * i / steps;
      var px = Math.cos(angle) * radiusX, py = Math.sin(angle) * radiusY;
      var point_x = Number(x) + px * cosine - py * sine, point_y = Number(y) + px * sine + py * cosine;
      if (i === 0) path.moveTo(point_x, point_y); else path.lineTo(point_x, point_y);
    }
  };

  var path__parse = function (data) {
    var result = new Path2D(), tokens = String(data).match(/[a-zA-Z]|[-+]?(?:\d*\.\d+|\d+\.?)(?:e[-+]?\d+)?/gi) || [];
    var i = 0, command = '', x = 0, y = 0, start_x = 0, start_y = 0;
    var number = function () { return Number(tokens[i++]); };
    while (i < tokens.length) {
      if (/^[a-zA-Z]$/.test(tokens[i])) command = tokens[i++];
      if (!command) break;
      var relative = command === command.toLowerCase(), operation = command.toUpperCase();
      if (operation === 'Z') { result.closePath(); x = start_x; y = start_y; command = ''; continue; }
      if (i >= tokens.length) break;
      if (operation === 'M' || operation === 'L') {
        var next_x = number(), next_y = number();
        if (relative) { next_x += x; next_y += y; }
        if (operation === 'M') { result.moveTo(next_x, next_y); start_x = next_x; start_y = next_y; }
        else result.lineTo(next_x, next_y);
        x = next_x; y = next_y;
        if (operation === 'M') command = relative ? 'l' : 'L';
      } else if (operation === 'H' || operation === 'V') {
        var value = number();
        if (operation === 'H') x = relative ? x + value : value; else y = relative ? y + value : value;
        result.lineTo(x, y);
      } else if (operation === 'C' || operation === 'S' || operation === 'Q' || operation === 'T') {
        var count = operation === 'C' ? 6 : (operation === 'S' || operation === 'Q' ? 4 : 2), values = [];
        for (var n = 0; n < count && i < tokens.length; n++) values.push(number());
        if (values.length < count) break;
        var end_x = values[count - 2], end_y = values[count - 1];
        if (relative) { end_x += x; end_y += y; }
        result.lineTo(end_x, end_y); x = end_x; y = end_y;
      } else if (operation === 'A') {
        var arc_values = [];
        for (var a = 0; a < 7 && i < tokens.length; a++) arc_values.push(number());
        if (arc_values.length < 7) break;
        var arc_x = arc_values[5], arc_y = arc_values[6];
        if (relative) { arc_x += x; arc_y += y; }
        result.lineTo(arc_x, arc_y); x = arc_x; y = arc_y;
      } else { command = ''; }
    }
    return result.__commands;
  };
  Path2D.prototype.bezierCurveTo = function (c1x, c1y, c2x, c2y, x, y) {
    var from_x = this.__x || 0, from_y = this.__y || 0;
    for (var i = 1; i <= 16; i++) {
      var t = i / 16, u = 1 - t;
      this.lineTo(u * u * u * from_x + 3 * u * u * t * c1x + 3 * u * t * t * c2x + t * t * t * x,
        u * u * u * from_y + 3 * u * u * t * c1y + 3 * u * t * t * c2y + t * t * t * y);
    }
  };
  Path2D.prototype.quadraticCurveTo = function (cx, cy, x, y) {
    var from_x = this.__x || 0, from_y = this.__y || 0;
    for (var i = 1; i <= 16; i++) {
      var t = i / 16, u = 1 - t;
      this.lineTo(u * u * from_x + 2 * u * t * cx + t * t * x, u * u * from_y + 2 * u * t * cy + t * t * y);
    }
  };

  var canvas_path_polygons = function (path) {
    var polygons = [], current = [], x = 0, y = 0, start_x = 0, start_y = 0;
    var finish = function () { if (current.length > 1) polygons.push(current); current = []; };
    for (var i = 0; i < path.__commands.length; i++) {
      var command = path.__commands[i], operation = command[0];
      if (operation === 'M') {
        finish(); x = command[1]; y = command[2]; start_x = x; start_y = y;
        current = [[x, y]];
      } else if (operation === 'L') {
        x = command[1]; y = command[2]; if (current.length) current.push([x, y]);
      } else if (operation === 'Z') {
        if (current.length) current.push([start_x, start_y]);
        x = start_x; y = start_y; finish();
      }
    }
    finish(); return polygons;
  };
  var canvas_point_in_polygon = function (points, x, y) {
    var inside = false;
    for (var i = 0, j = points.length - 1; i < points.length; j = i++) {
      var xi = points[i][0], yi = points[i][1], xj = points[j][0], yj = points[j][1];
      if (((yi > y) !== (yj > y)) && x < (xj - xi) * (y - yi) / (yj - yi) + xi) inside = !inside;
    }
    return inside;
  };
  var canvas_fill_path = function (context, path) {
    var polygons = canvas_path_polygons(path), color = canvas_color(context.fillStyle);
    for (var p = 0; p < polygons.length; p++) {
      var points = polygons[p], min_x = Infinity, min_y = Infinity, max_x = -Infinity, max_y = -Infinity;
      for (var i = 0; i < points.length; i++) {
        min_x = Math.min(min_x, points[i][0]); max_x = Math.max(max_x, points[i][0]);
        min_y = Math.min(min_y, points[i][1]); max_y = Math.max(max_y, points[i][1]);
      }
      for (var y = Math.floor(min_y); y <= Math.ceil(max_y); y++) {
        for (var x = Math.floor(min_x); x <= Math.ceil(max_x); x++) {
          if (canvas_point_in_polygon(points, x + 0.5, y + 0.5)) canvas_blend(context, x, y, color);
        }
      }
    }
  };

  var canvas_path_segments = function (path) {
    var segments = [], x = 0, y = 0, start_x = 0, start_y = 0, active = false;
    for (var i = 0; i < path.__commands.length; i++) {
      var command = path.__commands[i], operation = command[0];
      if (operation === 'M') {
        x = command[1]; y = command[2]; start_x = x; start_y = y; active = true;
      } else if (operation === 'L' && active) {
        var next_x = command[1], next_y = command[2];
        segments.push([x, y, next_x, next_y]); x = next_x; y = next_y;
      } else if (operation === 'Z' && active) {
        segments.push([x, y, start_x, start_y]); x = start_x; y = start_y;
      }
    }
    return segments;
  };
  var canvas_dash_on = function (context, distance) {
    var dash = context.__dash;
    if (!dash.length) return true;
    var period = 0;
    for (var i = 0; i < dash.length; i++) period += dash[i];
    if (period <= 0) return true;
    var at = distance % period, on = true;
    for (var j = 0; j < dash.length; j++) {
      if (at < dash[j]) return on;
      at -= dash[j]; on = !on;
    }
    return true;
  };
  var canvas_draw_line = function (context, x1, y1, x2, y2, color) {
    var dx = x2 - x1, dy = y2 - y1, length = Math.sqrt(dx * dx + dy * dy);
    var steps = Math.max(1, Math.ceil(length * 2)), radius = Math.max(0.25, Number(context.lineWidth) / 2 || 0.5);
    for (var i = 0; i <= steps; i++) {
      var distance = length * i / steps;
      if (!canvas_dash_on(context, distance)) continue;
      var x = x1 + dx * i / steps, y = y1 + dy * i / steps;
      for (var py = Math.floor(y - radius); py <= Math.ceil(y + radius); py++) {
        for (var px = Math.floor(x - radius); px <= Math.ceil(x + radius); px++) {
          if (Math.abs(px + 0.5 - x) <= radius && Math.abs(py + 0.5 - y) <= radius) canvas_blend(context, px, py, color);
        }
      }
    }
  };
  var canvas_stroke_path = function (context, path) {
    var segments = canvas_path_segments(path), color = canvas_color(context.strokeStyle);
    for (var i = 0; i < segments.length; i++) {
      canvas_draw_line(context, segments[i][0], segments[i][1], segments[i][2], segments[i][3], color);
    }
  };

  var canvas_font = {
    A: '01110/10001/10001/11111/10001/10001/10001', B: '11110/10001/10001/11110/10001/10001/11110',
    C: '01111/10000/10000/10000/10000/10000/01111', D: '11110/10001/10001/10001/10001/10001/11110',
    E: '11111/10000/10000/11110/10000/10000/11111', F: '11111/10000/10000/11110/10000/10000/10000',
    G: '01111/10000/10000/10111/10001/10001/01111', H: '10001/10001/10001/11111/10001/10001/10001',
    I: '11111/00100/00100/00100/00100/00100/11111', J: '00111/00010/00010/00010/10010/10010/01100',
    K: '10001/10010/10100/11000/10100/10010/10001', L: '10000/10000/10000/10000/10000/10000/11111',
    M: '10001/11011/10101/10101/10001/10001/10001', N: '10001/11001/10101/10011/10001/10001/10001',
    O: '01110/10001/10001/10001/10001/10001/01110', P: '11110/10001/10001/11110/10000/10000/10000',
    Q: '01110/10001/10001/10001/10101/10010/01101', R: '11110/10001/10001/11110/10100/10010/10001',
    S: '01111/10000/10000/01110/00001/00001/11110', T: '11111/00100/00100/00100/00100/00100/00100',
    U: '10001/10001/10001/10001/10001/10001/01110', V: '10001/10001/10001/10001/10001/01010/00100',
    W: '10001/10001/10001/10101/10101/10101/01010', X: '10001/10001/01010/00100/01010/10001/10001',
    Y: '10001/10001/01010/00100/00100/00100/00100', Z: '11111/00001/00010/00100/01000/10000/11111',
    '0': '01110/10001/10011/10101/11001/10001/01110', '1': '00100/01100/00100/00100/00100/00100/01110',
    '2': '01110/10001/00001/00010/00100/01000/11111', '3': '11110/00001/00001/01110/00001/00001/11110',
    '4': '00010/00110/01010/10010/11111/00010/00010', '5': '11111/10000/10000/11110/00001/00001/11110',
    '6': '01110/10000/10000/11110/10001/10001/01110', '7': '11111/00001/00010/00100/01000/01000/01000',
    '8': '01110/10001/10001/01110/10001/10001/01110', '9': '01110/10001/10001/01111/00001/00001/01110',
    ' ': '00000/00000/00000/00000/00000/00000/00000', '.': '00000/00000/00000/00000/00000/00110/00110',
    ':': '00000/00110/00110/00000/00110/00110/00000', '-': '00000/00000/00000/11111/00000/00000/00000',
    '/': '00001/00010/00010/00100/01000/01000/10000', '?': '01110/10001/00001/00010/00100/00000/00100'
  };
  var canvas_font_size = function (context) {
    var match = /([0-9]+(?:\.[0-9]+)?)px/.exec(context.font);
    return match ? Math.max(1, Number(match[1])) : 10;
  };
  var canvas_text_width = function (context, value) {
    var scale = Math.max(1, Math.round(canvas_font_size(context) / 7));
    return Math.max(0, String(value).length * 6 * scale - scale);
  };
  CanvasRenderingContext2D.prototype.measureText = function (value) {
    var width = canvas_text_width(this, value);
    return { width: width, actualBoundingBoxLeft: 0, actualBoundingBoxRight: width,
      actualBoundingBoxAscent: 7 * Math.max(1, Math.round(canvas_font_size(this) / 7)),
      actualBoundingBoxDescent: 0 };
  };
  CanvasRenderingContext2D.prototype.fillText = function (value, x, y, maxWidth) {
    value = String(value); var scale = Math.max(1, Math.round(canvas_font_size(this) / 7));
    var width = canvas_text_width(this, value), cursor = Number(x) || 0, top = Number(y) || 0;
    if (this.textAlign === 'center') cursor -= width / 2;
    else if (this.textAlign === 'right' || this.textAlign === 'end') cursor -= width;
    if (this.textBaseline === 'top' || this.textBaseline === 'hanging') top = top;
    else if (this.textBaseline === 'middle') top -= 3.5 * scale;
    else top -= 7 * scale;
    if (maxWidth !== undefined && width > Number(maxWidth) && width > 0) scale = Math.max(1, Math.floor(scale * Number(maxWidth) / width));
    for (var i = 0; i < value.length; i++) {
      var glyph = (canvas_font[value.charAt(i)] || canvas_font[value.charAt(i).toUpperCase()] || canvas_font['?']).split('/');
      for (var row = 0; row < 7; row++) for (var column = 0; column < 5; column++) {
        if (glyph[row].charAt(column) === '1') this.fillRect(cursor + (i * 6 + column) * scale, top + row * scale, scale, scale);
      }
    }
  };

  var canvas_u32 = function (value) {
    return [(value >>> 24) & 255, (value >>> 16) & 255, (value >>> 8) & 255, value & 255];
  };
  var canvas_crc32 = function (bytes) {
    var crc = 0xffffffff;
    for (var i = 0; i < bytes.length; i++) {
      crc ^= bytes[i];
      for (var bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
    }
    return (crc ^ 0xffffffff) >>> 0;
  };
  var canvas_chunk = function (type, data) {
    var type_bytes = [], output = canvas_u32(data.length);
    for (var i = 0; i < type.length; i++) type_bytes.push(type.charCodeAt(i));
    output = output.concat(type_bytes, data);
    return output.concat(canvas_u32(canvas_crc32(type_bytes.concat(data))));
  };
  var canvas_zlib = function (data) {
    var output = [0x78, 0x01], offset = 0;
    do {
      var length = Math.min(65535, data.length - offset), final = offset + length >= data.length;
      output.push(final ? 1 : 0, length & 255, (length >>> 8) & 255,
        (~length) & 255, ((~length) >>> 8) & 255);
      for (var i = 0; i < length; i++) output.push(data[offset + i]);
      offset += length;
    } while (offset < data.length);
    var a = 1, b = 0;
    for (var j = 0; j < data.length; j++) { a = (a + data[j]) % 65521; b = (b + a) % 65521; }
    return output.concat(canvas_u32(((b << 16) | a) >>> 0));
  };
  var canvas_png_bytes = function (state) {
    var raw = [];
    for (var y = 0; y < state.height; y++) {
      raw.push(0);
      for (var x = 0; x < state.width * 4; x++) raw.push(state.pixels[y * state.width * 4 + x]);
    }
    var ihdr = canvas_u32(state.width).concat(canvas_u32(state.height), [8, 6, 0, 0, 0]);
    var png = [137, 80, 78, 71, 13, 10, 26, 10];
    png = png.concat(canvas_chunk('IHDR', ihdr), canvas_chunk('IDAT', canvas_zlib(raw)), canvas_chunk('IEND', []));
    return new Uint8Array(png);
  };
  var canvas_data_url = function (state) {
    if (!state.width || !state.height) return 'data:,';
    var bytes = canvas_png_bytes(state), binary = '';
    for (var i = 0; i < bytes.length; i += 8192) {
      var chunk = Array.prototype.slice.call(bytes.subarray(i, Math.min(i + 8192, bytes.length)));
      binary += String.fromCharCode.apply(null, chunk);
    }
    return 'data:image/png;base64,' + btoa(binary);
  };

  // Fetch is a JavaScript façade over the same asynchronous transport as XHR. Keep the web API
  // objects here, rather than adding another engine effect: the realm still owns promises and
  // response callbacks, while the engine still owns the actual exchange. This is the text/JSON
  // subset used by first-party bundles; streaming, binary bodies, Request objects and final
  // redirect metadata are not implemented yet.
  function Headers(init) {
    if (!(this instanceof Headers)) return new Headers(init);
    this.__items = [];
    if (init === undefined || init === null) return;
    if (init instanceof Headers) {
      for (var i = 0; i < init.__items.length; i++) this.append(init.__items[i][0], init.__items[i][1]);
    } else if (Array.isArray(init)) {
      for (var j = 0; j < init.length; j++) {
        if (!init[j] || init[j].length < 2) throw new TypeError('Headers must contain name/value pairs');
        this.append(init[j][0], init[j][1]);
      }
    } else {
      for (var name in init) {
        if (Object.prototype.hasOwnProperty.call(init, name)) this.append(name, init[name]);
      }
    }
  }
  Headers.prototype.append = function (name, value) {
    name = text(name).toLowerCase();
    value = text(value);
    for (var i = 0; i < this.__items.length; i++) {
      if (this.__items[i][0] === name) {
        this.__items[i][1] += ', ' + value;
        return;
      }
    }
    this.__items.push([name, value]);
  };
  Headers.prototype.delete = function (name) {
    name = text(name).toLowerCase();
    for (var i = 0; i < this.__items.length; i++) {
      if (this.__items[i][0] === name) { this.__items.splice(i, 1); return; }
    }
  };
  Headers.prototype.get = function (name) {
    name = text(name).toLowerCase();
    for (var i = 0; i < this.__items.length; i++) {
      if (this.__items[i][0] === name) return this.__items[i][1];
    }
    return null;
  };
  Headers.prototype.has = function (name) { return this.get(name) !== null; };
  Headers.prototype.set = function (name, value) {
    this.delete(name);
    this.append(name, value);
  };
  Headers.prototype.forEach = function (callback, thisArg) {
    var items = this.__items.slice();
    for (var i = 0; i < items.length; i++) callback.call(thisArg, items[i][1], items[i][0], this);
  };
  Headers.prototype.entries = function () { return walked(this.__items.slice()); };
  Headers.prototype.keys = function () {
    var keys = [];
    for (var i = 0; i < this.__items.length; i++) keys.push(this.__items[i][0]);
    return walked(keys);
  };
  Headers.prototype.values = function () {
    var values = [];
    for (var i = 0; i < this.__items.length; i++) values.push(this.__items[i][1]);
    return walked(values);
  };
  Headers.prototype[Symbol.iterator] = Headers.prototype.entries;

  function Response(body, init) {
    if (!(this instanceof Response)) return new Response(body, init);
    init = init || {};
    this.__body = body === undefined || body === null ? '' :
      body instanceof Blob || body instanceof ArrayBuffer ||
      (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(body)) ? body : String(body);
    this.__used = false;
    this.status = init.status === undefined ? 200 : Number(init.status);
    this.statusText = init.statusText === undefined ? '' : String(init.statusText);
    this.url = init.url === undefined ? '' : String(init.url);
    this.type = init.type || 'default';
    this.headers = init.headers instanceof Headers ? init.headers : new Headers(init.headers);
    this.ok = this.status >= 200 && this.status <= 299;
  }
  Object.defineProperty(Response.prototype, 'bodyUsed', { get: function () { return this.__used; } });
  Response.prototype.text = function () {
    if (this.__used) return Promise.reject(new TypeError('Response body has already been used'));
    this.__used = true;
    if (this.__body instanceof Blob) return this.__body.text();
    if (this.__body instanceof ArrayBuffer ||
        (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(this.__body))) {
      var bytes = this.__body instanceof ArrayBuffer ? new Uint8Array(this.__body) :
        new Uint8Array(this.__body.buffer, this.__body.byteOffset, this.__body.byteLength);
      return Promise.resolve(new TextDecoder().decode(bytes));
    }
    return Promise.resolve(this.__body);
  };
  Response.prototype.json = function () {
    return this.text().then(function (body) { return JSON.parse(body); });
  };
  Response.prototype.arrayBuffer = function () {
    if (this.__used) return Promise.reject(new TypeError('Response body has already been used'));
    this.__used = true;
    if (this.__body instanceof Blob) return this.__body.arrayBuffer();
    if (this.__body instanceof ArrayBuffer) return Promise.resolve(this.__body.slice(0));
    if (typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(this.__body)) {
      return Promise.resolve(this.__body.buffer.slice(this.__body.byteOffset,
        this.__body.byteOffset + this.__body.byteLength));
    }
    return Promise.resolve(new TextEncoder().encode(this.__body).buffer);
  };
  Response.prototype.blob = function () {
    if (this.__used) return Promise.reject(new TypeError('Response body has already been used'));
    this.__used = true;
    if (this.__body instanceof Blob) return Promise.resolve(this.__body);
    var type = this.headers.get('content-type') || '';
    return Promise.resolve(new Blob([this.__body], { type: type }));
  };
  Response.prototype.clone = function () {
    if (this.__used) throw new TypeError('Response body has already been used');
    return new Response(this.__body, { status: this.status, statusText: this.statusText,
      url: this.url, type: this.type, headers: this.headers });
  };

  function abort_error() { return new DOMException('The operation was aborted.', 'AbortError'); }
  function AbortSignal() {
    this.aborted = false;
    this.reason = undefined;
    this.onabort = null;
    this.__listeners = [];
  }
  AbortSignal.prototype.addEventListener = function (type, fn) {
    if (text(type) === 'abort' && typeof fn === 'function') this.__listeners.push(fn);
  };
  AbortSignal.prototype.removeEventListener = function (type, fn) {
    if (text(type) !== 'abort') return;
    for (var i = 0; i < this.__listeners.length; i++) {
      if (this.__listeners[i] === fn) { this.__listeners.splice(i, 1); return; }
    }
  };
  AbortSignal.prototype.throwIfAborted = function () { if (this.aborted) throw this.reason || abort_error(); };
  function AbortController() { this.signal = new AbortSignal(); }
  AbortController.prototype.abort = function (reason) {
    if (this.signal.aborted) return;
    this.signal.aborted = true;
    this.signal.reason = reason === undefined ? abort_error() : reason;
    var listeners = this.signal.__listeners.slice();
    for (var i = 0; i < listeners.length; i++) {
      try { listeners[i].call(this.signal, { type: 'abort', target: this.signal }); }
      catch (e) { __fritsConsole(2, 'Uncaught ' + text(e)); }
    }
    if (typeof this.signal.onabort === 'function') this.signal.onabort({ type: 'abort', target: this.signal });
  };
  globalThis.Headers = Headers;
  globalThis.Response = Response;
  globalThis.AbortSignal = AbortSignal;
  globalThis.AbortController = AbortController;

  function fetch_response_headers(raw) {
    var headers = new Headers(), lines = String(raw || '').split(/\r?\n/);
    for (var i = 0; i < lines.length; i++) {
      var at = lines[i].indexOf(':');
      if (at > 0) headers.append(lines[i].slice(0, at).trim(), lines[i].slice(at + 1).trim());
    }
    return headers;
  }

  globalThis.fetch = function (input, init) {
    init = init || {};
    return new Promise(function (resolve, reject) {
      var xhr = new XMLHttpRequest();
      var signal = init.signal !== undefined ? init.signal : (input && input.signal);
      var method = init.method || (input && input.method) || 'GET';
      var url = input && input.url !== undefined ? input.url : input;
      var body = init.body !== undefined ? init.body : (input && input.body);
      var headers = new Headers(init.headers !== undefined ? init.headers : (input && input.headers));
      var credentials = init.credentials !== undefined ? init.credentials :
        (input && input.credentials !== undefined ? input.credentials : 'same-origin');
      if (credentials !== 'include' && credentials !== 'same-origin' && credentials !== 'omit') {
        throw new TypeError('Unsupported credentials mode: ' + credentials);
      }
      var settled = false, abort_listener = null;
      var cleanup = function () {
        if (signal && abort_listener) signal.removeEventListener('abort', abort_listener);
      };
      var fail = function (error) {
        if (settled) return;
        settled = true;
        cleanup();
        reject(error);
      };
      if (signal && signal.aborted) { fail(signal.reason || abort_error()); return; }
      var raw_url = String(url);
      if (object_urls.has(raw_url)) {
        settled = true;
        var response_headers = new Headers();
        response_headers.set('content-type', object_urls.get(raw_url).type || 'application/octet-stream');
        resolve(new Response(object_urls.get(raw_url), {
          status: 200, url: raw_url, type: 'basic', headers: response_headers
        }));
        return;
      }
      if (/^blob:/i.test(raw_url)) { fail(new TypeError('Failed to fetch')); return; }
      xhr.open(String(method).toUpperCase(), new URL(raw_url, current_url()).href, true);
      xhr.__credentials = credentials;
      xhr.withCredentials = credentials === 'include';
      headers.forEach(function (value, name) { xhr.setRequestHeader(name, value); });
      xhr.onload = function () {
        if (settled) return;
        settled = true;
        cleanup();
        resolve(new Response(xhr.responseText, {
          status: xhr.status, statusText: xhr.statusText, url: xhr.responseURL,
          type: 'basic', headers: fetch_response_headers(xhr.getAllResponseHeaders())
        }));
      };
      xhr.onerror = function () { fail(new TypeError('Failed to fetch')); };
      xhr.onabort = function () { fail((signal && signal.reason) || abort_error()); };
      if (signal) {
        abort_listener = function () { xhr.abort(); fail(signal.reason || abort_error()); };
        signal.addEventListener('abort', abort_listener);
        if (signal.aborted) { abort_listener(); return; }
      }
      xhr.send(body === undefined || body === null ? '' : String(body));
    });
  };

  // The engine has a viewport rather than a separate physical display. Expose its dimensions as
  // the screen values scripts commonly read for feature detection and layout measurements.
  globalThis.screen = {
    get width() { return __fritsViewport().width; },
    get height() { return __fritsViewport().height; },
    get availWidth() { return __fritsViewport().width; },
    get availHeight() { return __fritsViewport().height; },
    colorDepth: 24,
    pixelDepth: 24
  };

  function GeolocationPositionError(code, message) {
    this.code = Number(code) || 2; this.message = message || 'The position is unavailable';
  }
  GeolocationPositionError.PERMISSION_DENIED = GeolocationPositionError.prototype.PERMISSION_DENIED = 1;
  GeolocationPositionError.POSITION_UNAVAILABLE = GeolocationPositionError.prototype.POSITION_UNAVAILABLE = 2;
  GeolocationPositionError.TIMEOUT = GeolocationPositionError.prototype.TIMEOUT = 3;
  function Geolocation() { this.__watches = {}; this.__nextWatch = 1; }
  Geolocation.prototype.getCurrentPosition = function (success, error) {
    if (typeof error === 'function') {
      setTimeout(function () { error(new GeolocationPositionError(2, 'No location provider is available')); }, 0);
    }
  };
  Geolocation.prototype.watchPosition = function (success, error) {
    var id = this.__nextWatch++;
    if (typeof error === 'function') {
      var timer = setTimeout(function () {
        delete this.__watches[id]; error(new GeolocationPositionError(2, 'No location provider is available'));
      }.bind(this), 0);
      this.__watches[id] = timer;
    } else this.__watches[id] = 0;
    return id;
  };
  Geolocation.prototype.clearWatch = function (id) {
    var timer = this.__watches[id];
    if (timer) clearTimeout(timer); delete this.__watches[id];
  };
  var DeviceOrientationEvent = function (type, init) {
    if (!(this instanceof DeviceOrientationEvent)) return new DeviceOrientationEvent(type, init);
    init = init || {}; Event.call(this, type, init);
    this.alpha = init.alpha === undefined ? null : Number(init.alpha);
    this.beta = init.beta === undefined ? null : Number(init.beta);
    this.gamma = init.gamma === undefined ? null : Number(init.gamma);
    this.absolute = !!init.absolute;
  };
  DeviceOrientationEvent.prototype = Object.create(Event.prototype);
  DeviceOrientationEvent.prototype.constructor = DeviceOrientationEvent;
  var DeviceMotionEvent = function (type, init) {
    if (!(this instanceof DeviceMotionEvent)) return new DeviceMotionEvent(type, init);
    init = init || {}; Event.call(this, type, init);
    this.acceleration = init.acceleration || null; this.accelerationIncludingGravity = init.accelerationIncludingGravity || null;
    this.rotationRate = init.rotationRate || null; this.interval = init.interval === undefined ? 0 : Number(init.interval);
  };
  DeviceMotionEvent.prototype = Object.create(Event.prototype);
  DeviceMotionEvent.prototype.constructor = DeviceMotionEvent;
  globalThis.GeolocationPositionError = GeolocationPositionError;
  globalThis.Geolocation = Geolocation;
  globalThis.DeviceOrientationEvent = DeviceOrientationEvent;
  globalThis.DeviceMotionEvent = DeviceMotionEvent;

  function PasswordCredential(init) {
    init = init || {}; this.id = String(init.id || ''); this.password = String(init.password || '');
    this.name = init.name === undefined ? '' : String(init.name); this.iconURL = init.iconURL || '';
    this.type = 'password';
  }
  function FederatedCredential(init) {
    init = init || {}; this.id = String(init.id || ''); this.provider = String(init.provider || '');
    this.name = init.name === undefined ? '' : String(init.name); this.iconURL = init.iconURL || '';
    this.type = 'federated';
  }
  function CredentialsContainer() { this.__credentials = []; }
  CredentialsContainer.prototype.get = function (options) {
    options = options || {}; var wanted = options.password ? 'password' : options.federation ? 'federated' : null;
    for (var i = 0; i < this.__credentials.length; i++) {
      if (!wanted || this.__credentials[i].type === wanted) return Promise.resolve(this.__credentials[i]);
    }
    return Promise.resolve(null);
  };
  CredentialsContainer.prototype.store = function (credential) {
    if (!(credential instanceof PasswordCredential) && !(credential instanceof FederatedCredential)) {
      return Promise.reject(new TypeError('A password or federated credential is required'));
    }
    for (var i = 0; i < this.__credentials.length; i++) {
      if (this.__credentials[i].type === credential.type && this.__credentials[i].id === credential.id) {
        this.__credentials[i] = credential; return Promise.resolve();
      }
    }
    this.__credentials.push(credential); return Promise.resolve();
  };
  CredentialsContainer.prototype.create = function (options) {
    options = options || {};
    if (options.password) return Promise.resolve(new PasswordCredential(options.password));
    if (options.federation) return Promise.resolve(new FederatedCredential(options.federation));
    return Promise.reject(new DOMException('No authenticator is available', 'NotAllowedError'));
  };
  CredentialsContainer.prototype.preventSilentAccess = function () { return Promise.resolve(); };
  globalThis.PasswordCredential = PasswordCredential;
  globalThis.FederatedCredential = FederatedCredential;
  globalThis.CredentialsContainer = CredentialsContainer;

  function MediaDevices() {
    this.__listeners = {}; this.ondevicechange = null;
  }
  MediaDevices.prototype.addEventListener = function (type, fn, options) {
    xhr_listen(this, type, fn, options);
  };
  MediaDevices.prototype.removeEventListener = function (type, fn, options) {
    xhr_forget(this, type, fn, xhr_capture(options));
  };
  MediaDevices.prototype.enumerateDevices = function () { return Promise.resolve([]); };
  MediaDevices.prototype.getUserMedia = function () {
    return Promise.reject(new DOMException('No capture devices are available', 'NotFoundError'));
  };
  MediaDevices.prototype.getDisplayMedia = function () {
    return Promise.reject(new DOMException('No display capture sources are available', 'NotFoundError'));
  };
  globalThis.MediaDevices = MediaDevices;
  globalThis.navigator = {
    get userAgent() { return __fritsUserAgent(); },
    appCodeName: 'Mozilla', appName: 'Netscape', appVersion: '', platform: 'MacIntel',
    vendor: '', product: 'Gecko', cookieEnabled: true, onLine: true, doNotTrack: null,
    hardwareConcurrency: 4, maxTouchPoints: 0, language: 'en-US', languages: ['en-US'],
    sendBeacon: function (url, data) {
      var body = '', content_type = '';
      if (data === undefined || data === null) {
        // An omitted body is an empty POST.
      } else if (typeof data === 'string') {
        body = data;
        content_type = 'text/plain;charset=UTF-8';
      } else if (data instanceof URLSearchParams) {
        body = data.toString();
        content_type = 'application/x-www-form-urlencoded;charset=UTF-8';
      } else {
        // The HTTP effect currently carries a UTF-8 text body. Refuse binary and multipart
        // payloads rather than corrupting their bytes or claiming that they were queued.
        return false;
      }
      try {
        var address = new URL(String(url), current_url());
        if (address.protocol !== 'http:' && address.protocol !== 'https:') return false;
        var request = new XMLHttpRequest();
        request.open('POST', address.href, true);
        request.__credentials = 'include';
        request.withCredentials = true;
        if (content_type) request.setRequestHeader('Content-Type', content_type);
        request.send(body);
        return true;
      } catch (error) {
        return false;
      }
    },
    javaEnabled: function () { return false; }
  };
  globalThis.navigator.mediaDevices = new MediaDevices();
  globalThis.navigator.credentials = new CredentialsContainer();
  globalThis.navigator.geolocation = new Geolocation();
  globalThis.navigator.getGamepads = function () { return [null, null, null, null]; };

  globalThis.addEventListener = window_on;
  globalThis.removeEventListener = window_off;
  // A page can send an event of its own to the window, document or an element. The same dispatcher
  // settles its listeners and answers whether anybody objected; script-created events are not
  // trusted, and a cancelable one can be refused just like an engine-generated one.
  globalThis.dispatchEvent = function (event) {
    return dispatch(event, NO_NODE);
  };
  // This realm has one window, and parent/self/top all alias it. Keep the message on a later task,
  // as a browser does, rather than running a posted handler in the middle of the sending script.
  globalThis.postMessage = function (data, targetOrigin) {
    if (targetOrigin && targetOrigin !== '*' && String(targetOrigin) !== location.origin) return;
    var event = new MessageEvent('message', {
      data: data, origin: location.origin, source: globalThis,
      bubbles: false, cancelable: false
    });
    setTimeout(function () { dispatch(event, NO_NODE); }, 0);
  };
  // The engine runs these at the two moments they mean: the first when the document's own scripts
  // have all run, the second when everything the document named has come back. Split in two
  // because a page's images are not a reason to hold up its `DOMContentLoaded`. The state moves
  // first: a listener that asks what the document is doing while it is being told should get the
  // answer the specification gives it.
  globalThis.__fritsReady = function () {
    state = 'interactive';
    fire_document('DOMContentLoaded');
  };

  globalThis.__fritsLoad = function () {
    state = 'complete';
    fire_document('load');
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
  URL.createObjectURL = function (blob) {
    if (!(blob instanceof Blob)) throw new TypeError('createObjectURL wants a Blob');
    var url = next_object_url();
    object_urls.set(url, blob);
    return url;
  };
  URL.revokeObjectURL = function (url) { object_urls.delete(String(url)); };
  globalThis.URL = URL;
  globalThis.URLSearchParams = URLSearchParams;
})();

