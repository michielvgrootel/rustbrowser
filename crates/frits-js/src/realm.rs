//! The realm: Boa, a thread of its own, and the few globals a page can reach.
//!
//! The realm thread is the only place a Boa [`Context`] exists. Requests come in over a channel and
//! [`Outcome`]s go back, so the engine stays [`Send`] even though nothing in a Boa heap is; see the
//! crate docs for why that matters.
//!
//! The globals are installed in two moves: a handful of native functions named `__frits…`, which are
//! the only way a script can touch anything outside itself, and a JavaScript prelude that arranges
//! them into `console`, `location`, `document.cookie`, `setTimeout` and the rest. Doing the second
//! half in JavaScript keeps the Rust side free of property descriptors, and lets the objects behave
//! like the ordinary objects a script expects — `typeof location.href == "string"` holds because it
//! is a real getter over a real string, not a proxy that has to imitate one.
//!
//! One thing runs the other way. `__fritsDispatch` is the prelude's own function and the only piece of
//! JavaScript this file calls, because an event's listeners are functions and a function has no
//! address an engine could call it by. That call is the whole of what an event costs the boundary:
//! what happened comes in as one object, and whether the page objects to it comes back as an effect.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{Receiver, Sender};

use boa_engine::{
    js_string,
    object::{builtins::JsArray, ObjectInitializer},
    property::Attribute,
    Context, JsError, JsValue, NativeFunction, Script, Source,
};

use frits_core::engine::ConsoleLevel;

use crate::{Effect, Event, Outcome, Page, Request};

/// What the engine is asked for when the page has no realm to run in.
const NO_PAGE: &str = "there is no page open in the script engine";

/// The engine's answer for the page the realm is running, kept inside the realm so it cannot
/// outlive the document it describes.
#[derive(Debug, Default)]
struct Host {
    page: Page,
    /// What the script has asked for since the last answer was taken.
    effects: Vec<Effect>,
}

/// Take the realm's loop: one request, one answer, until asked to stop.
pub(super) fn serve(requests: Receiver<Request>, replies: Sender<Outcome>) {
    // No realm until a document arrives: a tab that has not gone anywhere has no script engine,
    // which is also what `about:blank` means here.
    let mut realm: Option<Context> = None;
    while let Ok(request) = requests.recv() {
        let reply = match request {
            Request::Quit => break,
            Request::Open { page } => {
                realm = Some(new_realm(&page));
                Outcome::default()
            }
            Request::Run { source, page } | Request::Evaluate { source, page } => {
                match &mut realm {
                    Some(context) => evaluate(context, &source, &page),
                    None => Outcome {
                        error: Some(NO_PAGE.to_string()),
                        ..Default::default()
                    },
                }
            }
            Request::Dispatch { event, page } => match &mut realm {
                Some(context) => dispatch(context, &event, &page),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
        };
        if replies.send(reply).is_err() {
            break;
        }
    }
}

/// Every way a script reaches out. The list is the honest answer to "what can a page do here?", so
/// anything added to it should be argued for rather than slid in.
const NATIVES: &[(&str, usize, Native)] = &[
    ("__fritsConsole", 2, console_native),
    ("__fritsSetCookie", 1, set_cookie_native),
    ("__fritsCookie", 0, cookie_native),
    ("__fritsUrl", 0, url_native),
    ("__fritsTitle", 0, title_native),
    ("__fritsSetTitle", 1, set_title_native),
    ("__fritsUserAgent", 0, user_agent_native),
    ("__fritsNavigate", 1, navigate_native),
    ("__fritsReload", 0, reload_native),
    ("__fritsArm", 3, arm_native),
    ("__fritsCancel", 1, cancel_native),
    ("__fritsDocument", 0, document_native),
];

/// What one of those looks like, before it is wrapped in a `NativeFunction`.
type Native = fn(&JsValue, &[JsValue], &mut Context) -> Result<JsValue, JsError>;

/// A realm for one document: the natives, then the objects built out of them.
fn new_realm(page: &Page) -> Context {
    let mut context = Context::default();
    context.insert_data(RefCell::new(Host {
        page: page.clone(),
        effects: Vec::new(),
    }));
    for &(name, length, body) in NATIVES {
        if context
            .register_global_callable(js_string!(name), length, NativeFunction::from_fn_ptr(body))
            .is_err()
        {
            // The global object of a fresh realm does not refuse properties, so a name that will
            // not install is a bug in this file rather than anything a page did.
            unreachable!("the global of a new realm refused `{name}`");
        }
    }
    // The prelude is this crate's own code, so a failure here is a bug worth pointing at.
    if let Err(err) = run(&mut context, PRELUDE) {
        unreachable!("the prelude does not parse: {err}");
    }
    let _ = context.run_jobs();
    context
}

/// What the realm says when its own thread is what went wrong.
const PANIC: &str = "the script engine panicked; the next page gets a new one";

/// One trip into the realm: the document it runs against, the work, and what came of it.
///
/// Everything that reaches the realm comes through here — a `<script>`, a timer's callback, a
/// dispatched event — so that none of them can behave differently from the others: the same throwing-away
/// of the copy of the document the last of them left behind (see [`forget`]), the same settling of
/// the microtasks a run starts, the same caught panic, and the effects taken whatever the run left
/// behind, so that half of a page's requests are not lost because the other half threw.
///
/// A panic inside Boa is caught rather than allowed to end the thread. It should not happen — a
/// script cannot panic an engine by specification — but a browser that dies with its page is worse
/// than a browser that reports itself broken.
fn attempt(
    context: &mut Context,
    page: &Page,
    work: impl FnOnce(&mut Context) -> Result<Outcome, JsError>,
) -> Outcome {
    set_page(context, page);
    take_effects(context);
    let ran = catch_unwind(AssertUnwindSafe(|| {
        match forget(context).and_then(|()| work(context)) {
            Ok(outcome) => {
                // A promise's `.then` body is where a lot of pages do their work, and it only runs
                // when the microtask queue is drained. What it throws comes back as an effect.
                if let Err(err) = context.run_jobs() {
                    push(
                        context,
                        Effect::Console {
                            level: ConsoleLevel::Error,
                            text: text_of(&err),
                        },
                    );
                }
                outcome
            }
            Err(err) => Outcome {
                value: String::new(),
                error: Some(text_of(&err)),
                ..Default::default()
            },
        }
    }));
    let effects = take_effects(context);
    match ran {
        // The work owns its value and its error; the effects are always the realm's, gathered here,
        // which is what lets a run that threw halfway still report the half it got through.
        Ok(mut outcome) => {
            outcome.effects = effects;
            outcome
        }
        Err(_) => Outcome {
            effects,
            value: String::new(),
            error: Some(PANIC.to_string()),
        },
    }
}

/// Tell the prelude that the document it keeps a copy of may have moved, and to look again the next time
/// a script asks for an element.
///
/// This happens on every request rather than only on a dispatched event because the engine writes into the
/// document between them, and not every writing is something a page is told about: a character the reader
/// typed arrives with an `input` event, while an arrow key that moves their place about inside a field
/// arrives with nothing. A realm that went on answering out of the rows it read at the first of those
/// would report where the reader had *been*.
fn forget(context: &mut Context) -> Result<(), JsError> {
    let forget = context
        .global_object()
        .get(js_string!("__fritsForget"), context)?;
    if !forget.is_callable() {
        // The prelude writes this, and a page cannot reach it to take it away — its being missing is a bug
        // in this crate rather than anything a document did.
        return Err(JsError::from_opaque(
            js_string!("the prelude's forgetter is missing").into(),
        ));
    }
    let function = forget.as_object().expect("a callable value is an object");
    function.call(&JsValue::undefined(), &[], context)?;
    Ok(())
}

/// Run one script: parse, evaluate, settle the promises it started, and report.
fn evaluate(context: &mut Context, source: &str, page: &Page) -> Outcome {
    attempt(context, page, |context| {
        let value = run(context, source)?;
        Ok(Outcome {
            value: render(context, &value),
            ..Default::default()
        })
    })
}

/// Parse and run `source` as a script in this realm's global scope.
fn run(context: &mut Context, source: &str) -> Result<JsValue, JsError> {
    let script = Script::parse(Source::from_bytes(source.as_bytes()), None, context)?;
    script.evaluate(context)
}

/// Hand an event to the page and report what it made of it.
///
/// What happened, and to which element, is the engine's to know — see [`Event`]. Who hears it is the
/// realm's: the prelude walks the element the event landed on and the elements written around it, calls
/// whatever is hung on each, and answers whether the page refused to let the engine do what the event
/// was heading for. That answer is filed as an [`Effect::PreventDefault`] among the run's other effects
/// rather than carried in a field of its own, which is what keeps one answer type on the channel — and
/// puts a page's objection in the same list as the console line it logged in the same breath.
fn dispatch(context: &mut Context, event: &Event, page: &Page) -> Outcome {
    attempt(context, page, |context| {
        let refused = send(context, event)?;
        if refused {
            // Filed last: every listener had its turn before the verdict was handed over, and the engine
            // reads it only once the whole run has come back. An event the engine sent after it had
            // already acted arrives not cancelable, so nothing a listener does can put one of these here.
            push(context, Effect::PreventDefault);
        }
        Ok(Outcome::default())
    })
}

/// Pass the event to the prelude's dispatcher, and report whether the page refused what it meant.
///
/// An event crosses as one plain object rather than as a list of arguments: what an event carries is a
/// shape the prelude reads field by field, and nine arguments would say nothing about which of them
/// belong to a click and which to a key. `__fritsDispatch` is the prelude's own function and nothing a
/// page writes can reach it, so its not being there is a bug in this crate rather than a document's.
fn send(context: &mut Context, event: &Event) -> Result<bool, JsError> {
    let dispatcher = context
        .global_object()
        .get(js_string!("__fritsDispatch"), context)?;
    if !dispatcher.is_callable() {
        return Err(JsError::from_opaque(
            js_string!("the prelude's dispatcher is missing").into(),
        ));
    }
    let function = dispatcher
        .as_object()
        .expect("a callable value is an object");
    let answer = function.call(&JsValue::undefined(), &[row_of(context, event)], context)?;
    Ok(answer.to_boolean())
}

/// The event as the prelude wants it: the fields of the one kind that arrived, and no others — so that
/// `event.key` on a click is the `undefined` it should be rather than a zero somebody invented for it.
fn row_of(context: &mut Context, event: &Event) -> JsValue {
    let mut row = ObjectInitializer::new(context);
    // What happened and to which element every event carries; only what a pointer can tell a keyboard
    // apart is settled below, so that a page reading `event.key` on a press reads `undefined` rather
    // than a zero, and one reading `clientX` on a key gets the same courtesy.
    //
    // `bubbles` and `cancelable` travel with every event the engine sends rather than being guessed at
    // from its name, because they are facts about the kind of happening and the kind is settled here: an
    // event the engine dispatches after it has already acted cannot be refused, and one that belongs to
    // the element it landed on and nobody above it does not travel.
    row.property(
        js_string!("type"),
        js_string!(event.kind()),
        Attribute::all(),
    )
    .property(js_string!("node"), event.target(), Attribute::all())
    .property(js_string!("bubbles"), event.bubbles(), Attribute::all())
    .property(
        js_string!("cancelable"),
        event.cancelable(),
        Attribute::all(),
    );
    match event {
        Event::Click { x, y, button, .. }
        | Event::MouseDown { x, y, button, .. }
        | Event::MouseUp { x, y, button, .. } => {
            row.property(js_string!("clientX"), *x, Attribute::all())
                .property(js_string!("clientY"), *y, Attribute::all())
                .property(js_string!("button"), *button as u32, Attribute::all());
        }
        Event::KeyDown {
            key, code, mods, ..
        }
        | Event::KeyUp {
            key, code, mods, ..
        } => {
            row.property(js_string!("key"), js_string!(key.clone()), Attribute::all())
                .property(
                    js_string!("code"),
                    js_string!(code.clone()),
                    Attribute::all(),
                )
                .property(js_string!("ctrlKey"), mods.ctrl, Attribute::all())
                .property(js_string!("shiftKey"), mods.shift, Attribute::all())
                .property(js_string!("altKey"), mods.alt, Attribute::all())
                .property(js_string!("metaKey"), mods.meta, Attribute::all());
        }
        // The keyboard's two tellings each name the element on the other side of the move, as a number
        // out of the same table `node` comes from — [`NO_NODE`] being the number for nobody, which the
        // prelude turns back into the `null` a page reads `relatedTarget` as.
        Event::Blur { related, .. } | Event::Focus { related, .. } => {
            row.property(js_string!("relatedTarget"), *related, Attribute::all());
        }
        // An `input` or `change` telling carries nothing beyond which control moved and that it did. The
        // words and the tick are not in the row: both were written into the document before this was
        // sent, and a page reads them off the element, which is the only place they can still be found
        // when the listener is one the page hung on the document.
        Event::Input { .. } | Event::Change { .. } | Event::Submit { .. } => {}
    }
    row.build().into()
}

/// The realm's own state.
///
/// A `RefCell` rather than a plain field because Boa hands a native function only a shared borrow of
/// the context. Each of these calls borrows for the length of one line and never across a call back
/// into JavaScript, which is what keeps the borrow from ever being contested.
type State = RefCell<Host>;

/// The realm's state, or nothing when the context is not one this file made.
fn host(context: &Context) -> Option<&State> {
    context.get_data::<State>()
}

/// Tell the realm which document the script it is about to run belongs to.
fn set_page(context: &Context, page: &Page) {
    if let Some(host) = host(context) {
        host.borrow_mut().page = page.clone();
    }
}

/// The effects gathered so far, leaving the realm ready for the next script.
fn take_effects(context: &Context) -> Vec<Effect> {
    match host(context) {
        Some(host) => std::mem::take(&mut host.borrow_mut().effects),
        None => Vec::new(),
    }
}

/// Record one thing the page asked for.
fn push(context: &Context, effect: Effect) {
    if let Some(host) = host(context) {
        host.borrow_mut().effects.push(effect);
    }
}

/// The page, or the empty one a realm with no host data implies.
fn page_of(context: &Context) -> Page {
    host(context)
        .map(|host| host.borrow().page.clone())
        .unwrap_or_default()
}

/// A value as a person reading a console would want it.
fn render(context: &mut Context, value: &JsValue) -> String {
    // `undefined` and `null` have no interesting string form, and every caller here is a human
    // reading a completion value, so the type name says more than the empty string would.
    if value.is_undefined() {
        "undefined".to_string()
    } else if value.is_null() {
        "null".to_string()
    } else {
        value
            .to_string(context)
            .map(|s| s.to_std_string_lossy())
            .unwrap_or_else(|_| "<a value that will not stringify>".to_string())
    }
}

/// An error's own words.
fn text_of(err: &JsError) -> String {
    err.to_string()
}

/// An argument as the script wrote it. `undefined` reads as the empty string rather than as the
/// word "undefined", because that is what `console.log(undefined)` and `location.href = undefined`
/// both mean.
fn arg(args: &[JsValue], index: usize, context: &mut Context) -> String {
    match args.get(index) {
        // The prelude hands these functions text. A page that calls a native directly gets the same
        // conversion `String(v)` would, rather than the empty string for anything not already one.
        Some(value) if !value.is_undefined() && !value.is_null() => value
            .to_string(context)
            .map(|s| s.to_std_string_lossy())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// A number of milliseconds as a page wrote it: anything that is not a positive number means now.
fn millis(args: &[JsValue], index: usize) -> u64 {
    args.get(index)
        .and_then(|v| v.as_number())
        .filter(|n| *n > 0.0 && n.is_finite())
        .map(|n| n as u64)
        .unwrap_or(0)
}

/// A timer id, which is a number by specification and a page's problem if it is not.
fn ordinal(args: &[JsValue], index: usize) -> u32 {
    args.get(index)
        .and_then(|v| v.as_number())
        .filter(|n| *n >= 0.0)
        .map(|n| n as u32)
        .unwrap_or(0)
}

/// `console.log`, `-warn`, `-error` and `-info` arrive here with the level already chosen by the
/// prelude, which also owns how arguments are joined — `console.log(1, "x")` is `"1 x"`.
fn console_native(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let level = match ordinal(args, 0) {
        1 => ConsoleLevel::Warn,
        2 => ConsoleLevel::Error,
        3 => ConsoleLevel::Info,
        _ => ConsoleLevel::Log,
    };
    let text = arg(args, 1, context);
    push(context, Effect::Console { level, text });
    Ok(JsValue::undefined())
}

/// `document.cookie = "…"`. Whether the page may have it is the jar's to decide, not this realm's.
fn set_cookie_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let raw = arg(args, 0, context);
    push(context, Effect::Cookie(raw.clone()));
    // The write is also folded into the page the realm is holding, because `document.cookie` is a
    // property a page writes on one line and reads on the next.
    if let Some(host) = host(context) {
        fold_cookie(&mut host.borrow_mut().page, &raw);
    }
    Ok(JsValue::undefined())
}

/// Fold one `document.cookie` write into the string the same document reads back.
///
/// The jar is where a cookie lands and whether it lands is the engine's to decide; this is the
/// document's own view of what it has asked for, kept so that a write and a read of it in one
/// script behave like one exchange rather than two. Only the pair in front of the first `;` is the
/// cookie — the attributes behind it say where it goes and when it stops, which is the jar's
/// business. `Max-Age=0` is the deletion this realm can see; a past `Expires` the jar notices and
/// the cookie is gone by the next script, which is the one difference between the two views worth
/// knowing about.
fn fold_cookie(page: &mut Page, raw: &str) {
    let mut attributes = raw.split(';').map(str::trim);
    let Some(pair) = attributes.next() else {
        return;
    };
    let Some((name, _)) = pair.split_once('=') else {
        return;
    };
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let deleted = attributes.any(|attr| match attr.split_once('=') {
        Some((key, value)) => {
            key.eq_ignore_ascii_case("max-age") && value.trim().parse::<i64>().is_ok_and(|s| s <= 0)
        }
        None => false,
    });
    let mut kept: Vec<&str> = page
        .cookie
        .split("; ")
        .filter(|entry| {
            !entry.is_empty() && !entry.split_once('=').is_some_and(|(seen, _)| seen == name)
        })
        .collect();
    if !deleted {
        kept.push(pair);
    }
    page.cookie = kept.join("; ");
}

/// What `document.cookie` reads. `HttpOnly` cookies are already missing from the string: the engine
/// left them where a script cannot see them.
fn cookie_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    Ok(js_string!(page_of(context).cookie).into())
}

/// `location.href`, and everything the prelude derives from it.
fn url_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    Ok(js_string!(page_of(context).url).into())
}

/// What the tab shows as the page's name.
fn title_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    Ok(js_string!(page_of(context).title).into())
}

/// `document.title = "…"` — the one thing outside the page a script may rewrite without asking for
/// anything else.
fn set_title_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let title = arg(args, 0, context);
    push(context, Effect::Title(title));
    Ok(JsValue::undefined())
}

/// `navigator.userAgent` — the string that was actually put on the wire for this page.
fn user_agent_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    Ok(js_string!(page_of(context).user_agent).into())
}

/// `location.href = …`, `location.assign`, `location.replace` and `location = …`.
fn navigate_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let target = arg(args, 0, context);
    push(context, Effect::Navigate(target));
    Ok(JsValue::undefined())
}

/// `location.reload()`.
fn reload_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    push(context, Effect::Reload);
    Ok(JsValue::undefined())
}

/// Arm a timer. The callback stays in the realm's own registry; the engine is told only the source
/// that fires it, which is what keeps a Boa object on the side that can hold one.
fn arm_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    push(
        context,
        Effect::Arm {
            id,
            delay_ms: millis(args, 1),
            every: args.get(2).map(|v| v.to_boolean()).unwrap_or(false),
            source: format!("__fritsFire({id})"),
        },
    );
    Ok(JsValue::undefined())
}

/// `clearTimeout` / `clearInterval`.
fn cancel_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    push(context, Effect::Cancel(ordinal(args, 0)));
    Ok(JsValue::undefined())
}

/// The document's elements, as the prelude wants them: one plain object per element, in document
/// order, holding nothing a script could use to change any of it.
///
/// Asked for once per document rather than handed over with every script, because the page that
/// never reaches for an element should not pay for a walk of a tree it will not look at. What the
/// realm is given stays right for as long as the realm is the one for this document — a script
/// cannot add, remove or rewrite an element, so there is nothing for the table to fall behind, and
/// a new document arrives with a new realm.
fn document_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let page = page_of(context);
    let rows = JsArray::new(context)?;
    for element in &page.elements {
        let children =
            JsArray::from_iter(element.children.iter().map(|n| JsValue::from(*n)), context);
        let classes = JsArray::from_iter(
            element.classes.iter().map(|c| js_string!(c.clone()).into()),
            context,
        );
        let attributes = {
            let mut attrs = ObjectInitializer::new(context);
            for (name, value) in &element.attrs {
                attrs.property(
                    js_string!(name.clone()),
                    js_string!(value.clone()),
                    Attribute::all(),
                );
            }
            attrs.build()
        };
        // The reader's place, where the engine keeps one for this element. Absent is `undefined`
        // rather than an empty pair, so that the realm can tell "there is no place here" from
        // "the reader stands at nought".
        let place: JsValue = match element.selection {
            Some([lo, hi]) => {
                JsArray::from_iter([JsValue::from(lo), JsValue::from(hi)], context).into()
            }
            None => JsValue::undefined(),
        };
        let row = {
            let mut row = ObjectInitializer::new(context);
            row.property(js_string!("node"), element.node, Attribute::all())
                .property(
                    js_string!("tag"),
                    js_string!(element.tag.clone()),
                    Attribute::all(),
                )
                .property(js_string!("parent"), element.parent, Attribute::all())
                .property(js_string!("children"), children, Attribute::all())
                .property(
                    js_string!("id"),
                    js_string!(element.id.clone()),
                    Attribute::all(),
                )
                .property(js_string!("class"), classes, Attribute::all())
                .property(js_string!("attrs"), attributes, Attribute::all())
                .property(
                    js_string!("text"),
                    js_string!(element.text.clone()),
                    Attribute::all(),
                )
                .property(js_string!("selection"), place, Attribute::all());
            row.build()
        };
        rows.push(row, context)?;
    }
    Ok(rows.into())
}

/// The window, as far as a page is concerned — kept in a file of its own so that it is written, and
/// read, as the JavaScript it is.
///
/// What is *not* in it matters as much as what is. There is no `document.createElement`, no
/// `innerHTML`, no attribute a page may set and nothing that writes to the tree: a page that reaches
/// for one of those gets `document.createElement is not a function`, which is the truth, rather than
/// a stub that answers `null` and leaves the page believing its elements are merely missing. The one
/// thing built to say so out loud is a selector this engine cannot read, which throws rather than
/// returning the empty list it cannot honestly mean.
///
/// Reading the document and listening for what happens to it are two different things, and only the
/// first of them is a snapshot: elements take listeners and the engine hands events to them. What a
/// page can hear is still limited by what the engine can say happened — a click and a key press — and
/// not by anything the prelude declined to write.
const PRELUDE: &str = include_str!("prelude.js");
