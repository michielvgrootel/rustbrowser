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

  // --- What the page hears when something happens ----------------------------------------------
  //
  // The engine is the only thing that knows a pointer was released or a key pressed, so it is the only
  // thing that dispatches: it says what happened and to which element, and everything after that is
  // settled in here, where a listener is still a function that can be called.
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
  var NO_NODE = 4294967295;     // `orb_js::NO_NODE`: no element at all, so the document is the target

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
  // Whose listeners are running — which is what `currentTarget` answers with — and which way past them
  // the event is travelling, which is what `eventPhase` answers with.
  var upon = NO_NODE, down = false;
  var upon_target = function (node) { return node === NO_NODE ? globalThis : wrap(node); };

  // The engine's way in. `row` is what happened as the engine could say it — a type, the node it
  // happened to, and the fields of that kind of happening — and what comes back is the one thing the
  // engine has to learn from a page: whether it refuses to let the engine do what the event was heading
  // for.
  globalThis.__orbDispatch = function (row) {
    stale();
    read();
    var type = text(row.type);
    var hit = typeof row.node === 'number' ? row.node : NO_NODE;
    var cancel = row.cancelable === undefined ? true : !!row.cancelable;
    // Whether this event travels past the element it landed on. The engine says so per event rather than
    // this being read off the name, because it is a fact about the kind of happening: `blur` and `focus`
    // belong to the element the keyboard left and the one it came to, and to nobody written around them.
    var travels = row.bubbles === undefined ? true : !!row.bubbles;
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

    var going = { carry: true, here: true, refused: false };
    // What every event says about itself, and then only what this kind of event can know. A click has
    // no `key` and a key press has no `clientX`: leaving the field out leaves the page reading
    // `undefined` for it, which is what a browser's event answers with too, while a zero would be a
    // pointer at the top-left corner of the window that nobody put there.
    var event = {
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
    // The branch is the kind of happening and not whether one field happens to be missing: an `input`
    // event, a `DOMContentLoaded` and a message the page sent itself have neither a pointer nor a key to
    // report, and reading `undefined` through `num` would have handed every one of them a pointer in the
    // window's top-left corner and a button in the reader's hand.
    if (type === 'keydown' || type === 'keyup') {
      event.key = text(row.key); event.code = say(row.code);
      event.ctrlKey = !!row.ctrlKey; event.shiftKey = !!row.shiftKey;
      event.altKey = !!row.altKey; event.metaKey = !!row.metaKey;
      event.repeat = false; event.isComposing = false;
      // `keyCode` and `charCode` are deliberately absent rather than answered with `0`: this engine is
      // told a key's *name* and never a code, and `0` is itself the code for a key — a page reading it
      // would act on a key that was not pressed. `undefined` at least sends the page looking.
    } else if (type === 'click' || type === 'mousedown' || type === 'mouseup') {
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
        } catch (e) { __orbConsole(2, 'Uncaught ' + text(e)); }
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
  var fire = function (type, cancelable) {
    return globalThis.__orbDispatch({ type: text(type), node: NO_NODE, cancelable: !!cancelable });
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
    rows = new Map(); order = [];
    if (!given) given = new Map();
    var list = __orbDocument();
    for (var i = 0; i < list.length; i++) {
      rows.set(list[i].node, list[i]);
      order.push(list[i].node);
    }
  };
  // The rows are the realm's copy of a document the engine owns, and the engine writes into it: a
  // character the reader typed is in the field before the page is told about it, and the reader's place
  // inside a field moves with an arrow key that tells the page nothing at all. So every request starts by
  // throwing the copy away — which is what `__orbForget` below is for — and whoever asks a question
  // afterwards gets the document as it is now rather than as it was when the page first looked. What is
  // *not* dropped is `given` — an element the page holds in a variable is one object for as long as the
  // document lives, and two lookups of the same element still have to be `===` to each other.
  var stale = function () { rows = null; };
  // The engine's way of saying *look again*. Everything comes in through here — a script, a timer's
  // callback, an event — because the engine may have written into the document since the last of them, and
  // a telling is not the only thing it does. A dispatch goes through it twice over, which costs nothing:
  // the rows are read again at the first element asked for, out of the same page either way.
  globalThis.__orbForget = function () { stale(); };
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
  // What one `<option>` answers with: the `value` the page wrote it, or its own words where the page wrote
  // none, the source's indentation dropped. These are the words the form sends, so a page reading them and
  // a form sending them cannot be told apart.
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
  // for — nothing written being the first of them, as it is in the engine. `orb-layout`'s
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
  // A page can send a message of its own to the document, which is the whole of what `dispatchEvent`
  // means here: the type arrives and is heard by whoever asked for that type, and the answer is whether
  // anybody objected to it. The rest of the object the page wrote stays with the page — there is no
  // `Event` to build a real one out of, and no element to send one to — except `cancelable`, which is
  // read, because it is the field that decides whether a listener's `preventDefault()` can earn back the
  // `false` a page checking this return value is looking for.
  globalThis.dispatchEvent = function (event) {
    if (event && event.type) return !fire(event.type, event.cancelable);
    return true;
  };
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

