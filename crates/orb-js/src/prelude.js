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

  // --- The document, as far as a script can read it -------------------------------------------
  //
  // The engine sends one row per element — tag, `id`, classes, attributes, text, and where the
  // element sits in the tree — in document order, and only when a script asks for an element. The
  // rows are not the document; they are what the engine has to say about it, which is a great deal
  // to read and nothing to change. There is no `createElement` here, no `innerHTML`, no attribute
  // to set, because the document cannot be changed from a script at all: the few properties a page
  // would normally write answer with the reason rather than quietly doing nothing, which is the
  // milder of the two ways to leave a page wrong.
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

  var read = function () {
    if (rows) return;
    rows = new Map(); given = new Map(); order = [];
    var list = __orbDocument();
    for (var i = 0; i < list.length; i++) {
      rows.set(list[i].node, list[i]);
      order.push(list[i].node);
    }
  };
  var row_of = function (node) { read(); return rows.get(node); };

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
  // What one element will tell a script. Every one of these is read out of the row the engine sent
  // rather than stored, so there is nowhere for the two to disagree; and the three a page would
  // normally write say what cannot be done instead of doing nothing.
  Object.defineProperties(Element.prototype, {
    nodeType: { get: function () { return 1; } },
    tagName: { get: function () { var r = row_of(this.__node); return r ? r.tag.toUpperCase() : ''; } },
    nodeName: { get: function () { var r = row_of(this.__node); return r ? r.tag.toUpperCase() : ''; } },
    localName: { get: function () { var r = row_of(this.__node); return r ? r.tag : ''; } },
    id: { get: function () { var r = row_of(this.__node); return r ? r.id : ''; }, set: cannot },
    className: {
      get: function () { var r = row_of(this.__node); return r ? r.class.join(' ') : ''; },
      set: cannot
    },
    textContent: {
      get: function () { var r = row_of(this.__node); return r ? r.text : ''; },
      set: cannot
    },
    classList: { get: function () {
      var r = row_of(this.__node), list = r ? r.class : [];
      // What the class list can answer and not what it can become: `add` and `remove` are missing
      // on purpose, and a page that calls one gets `not a function` for its trouble.
      return {
        length: list.length,
        item: function (i) { return list[i]; },
        contains: function (c) { return list.indexOf(String(c)) >= 0; },
        toString: function () { return list.join(' '); }
      };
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
  Element.prototype.toString = function () {
    var r = row_of(this.__node);
    return r ? '[element ' + r.tag + ']' : '[element]';
  };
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
    // The three elements a page reaches for without looking, found by tag in the document the
    // engine sent rather than remembered anywhere — a fragment with no `<body>` in it answers
    // `null`, which is what the document is.
    get documentElement() { read(); return order.length ? wrap(order[0]) : null; },
    get body() { return by_first('body'); },
    get head() { return by_first('head'); },
    getElementById: function (id) { return by_id(text(id)); },
    getElementsByTagName: function (name) { return by_tag(text(name).toLowerCase()); },
    getElementsByClassName: function (names) { return by_class(text(names)); },
    querySelector: function (selector) { return looked_one(undefined, parse(selector)); },
    querySelectorAll: function (selector) { return looked(undefined, parse(selector)); },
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

