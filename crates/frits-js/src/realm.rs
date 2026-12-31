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
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

use base64::{
    alphabet,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD},
    Engine as _,
};
use boa_engine::{
    builtins::promise::PromiseState,
    job::PromiseJob,
    js_string,
    object::{builtins::JsArray, ObjectInitializer},
    property::Attribute,
    Context, JsError, JsNativeError, JsValue, NativeFunction, Script, Source,
};

use frits_core::{
    dom::{Document as CoreDocument, NodeData, NodeId, NodeKind, Quirks, NULL},
    engine::ConsoleLevel,
};

use crate::module::FritsModuleLoader;
use crate::{
    Effect, Event, HttpCredentials, ModuleRequest, ModuleSource, Mutation, MutationKind, Outcome,
    Page, Request, SocketData, SocketEvent, StorageArea, XhrResponse, MADE_FROM, NO_NODE,
};

/// What the engine is asked for when the page has no realm to run in.
const NO_PAGE: &str = "there is no page open in the script engine";

/// The first number the realm will invent for an element a page has made. Counting is downward from
/// here, and [`crate::MADE_FROM`] is where it stops.
const MADE_NEXT: u32 = NO_NODE - 1;

/// Converted JavaScript rows and the engine snapshot they came from.
#[derive(Debug)]
struct RowCache {
    snapshot: Arc<Page>,
    rows: JsValue,
    /// Converted rows by node id, together with the source row they were built from. A changed
    /// document only needs to rebuild the rows whose source actually changed.
    values: BTreeMap<u32, (crate::Element, JsValue)>,
    /// Rows optimistically changed in JavaScript but not yet confirmed by the engine. They must be
    /// rebuilt even when the engine declined the corresponding effect.
    dirty_nodes: BTreeSet<u32>,
}

/// A newly converted table and the small amount of metadata the prelude needs to update its maps.
struct ConvertedRows {
    rows: JsArray,
    values: BTreeMap<u32, (crate::Element, JsValue)>,
    /// Indices of rows whose JavaScript object was rebuilt, not node ids.
    changed: Vec<u32>,
    /// Whether node membership or document order changed and a full map rebuild is required.
    shape_changed: bool,
}

/// The realm's own state.
///
/// A `RefCell` rather than a plain field because Boa hands a native function only a shared borrow of
/// the context. Each of these calls borrows for the length of one line and never across a call back
/// into JavaScript, which is what keeps the borrow from ever being contested.
#[derive(Debug)]
struct Host {
    // Native calls only borrow this snapshot. Sharing the handle avoids cloning the
    // document's element and node tables for every property a script reads.
    page: Arc<Page>,
    document_rows: Option<RowCache>,
    node_rows: Option<RowCache>,
    /// What the script has asked for since the last answer was taken.
    effects: Vec<Effect>,
    /// Whether the current script has made an optimistic DOM write that geometry must include.
    geometry_dirty: bool,
    /// A scroll offset requested by this script but not yet applied to the engine snapshot.
    optimistic_scroll: Option<[f64; 2]>,
    /// The number the next element the page makes will be invented as.
    ///
    /// Counted down from [`MADE_NEXT`], and never into the document's own ids: those are indices into
    /// a vector the document owns and start at zero, so a number handed out here cannot collide with
    /// one handed out there. A million of them is more than one script makes, and the count stops
    /// rather than wrapping into [`NO_NODE`], which would be a parent no element has.
    made: u32,
}

/// Take the realm's loop: one request, one answer, until asked to stop.
pub(super) fn serve(requests: Receiver<Request>, replies: Sender<Outcome>) {
    // No realm until a document arrives: a tab that has not gone anywhere has no script engine,
    // which is also what `about:blank` means here.
    let mut realm: Option<Context> = None;
    let mut modules: Option<Rc<FritsModuleLoader>> = None;
    while let Ok(request) = requests.recv() {
        let reply = match request {
            Request::Quit => break,
            Request::Open { page } => {
                let (context, loader) = new_realm(page);
                realm = Some(context);
                modules = Some(loader);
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
            Request::RunModule {
                root,
                sources,
                page,
            } => match (&mut realm, &modules) {
                (Some(context), Some(loader)) => {
                    evaluate_module(context, &page, loader, root, sources)
                }
                _ => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::Dispatch { event, page } => match &mut realm {
                Some(context) => dispatch(context, &event, &page),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::HasListeners {
                kind,
                target,
                bubbles,
                path,
            } => match &mut realm {
                Some(context) => has_listeners(context, &kind, target, bubbles, &path),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::HasMutationObservers => match &mut realm {
                Some(context) => has_mutation_observers(context),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::Mutate { mutations, page } => match &mut realm {
                Some(context) => mutate(context, &mutations, &page),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::XhrComplete { id, response, page } => match &mut realm {
                Some(context) => xhr_complete(context, id, response, &page),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::WorkerOpen { source, page } => {
                realm = Some(new_worker_realm(Arc::clone(&page)));
                modules = None;
                match &mut realm {
                    Some(context) => attempt_worker(context, &page, |context| {
                        run(context, &source)?;
                        Ok(Outcome::default())
                    }),
                    None => Outcome {
                        error: Some(NO_PAGE.to_string()),
                        ..Default::default()
                    },
                }
            }
            Request::WorkerReceive { data, page } => match &mut realm {
                Some(context) => worker_receive(context, &data, &page),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::WorkerEvent {
                id,
                data,
                error,
                page,
            } => match &mut realm {
                Some(context) => worker_event(context, id, data, error, &page),
                None => Outcome {
                    error: Some(NO_PAGE.to_string()),
                    ..Default::default()
                },
            },
            Request::WebSocketEvent { id, event, page } => match &mut realm {
                Some(context) => web_socket_event(context, id, event, &page),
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
    ("__fritsXhrSend", 5, xhr_send_native),
    ("__fritsWorkerStart", 2, worker_start_native),
    ("__fritsWorkerPost", 2, worker_post_native),
    ("__fritsWorkerTerminate", 1, worker_terminate_native),
    ("__fritsWebSocketStart", 3, web_socket_start_native),
    ("__fritsWebSocketSend", 3, web_socket_send_native),
    ("__fritsWebSocketClose", 3, web_socket_close_native),
    ("__fritsSetCookie", 1, set_cookie_native),
    ("__fritsCookie", 0, cookie_native),
    ("__fritsStorageAvailable", 0, storage_available_native),
    ("__fritsStorageRead", 3, storage_read_native),
    ("__fritsStorageWrite", 4, storage_write_native),
    ("__fritsUrl", 0, url_native),
    ("__fritsTitle", 0, title_native),
    ("__fritsCompatMode", 0, compat_mode_native),
    ("__fritsComputedStyle", 5, computed_style_native),
    ("__fritsSetTitle", 1, set_title_native),
    ("__fritsUserAgent", 0, user_agent_native),
    ("__fritsMedia", 0, media_native),
    ("__fritsMatchMedia", 1, match_media_native),
    ("__fritsViewport", 0, viewport_native),
    ("__fritsRect", 1, rect_native),
    ("__fritsScrollIntoView", 4, scroll_into_view_native),
    ("__fritsImage", 1, image_native),
    ("__fritsIntersectionWatch", 1, intersection_watch_native),
    ("__fritsMutationTag", 1, mutation_tag_native),
    ("__fritsNavigate", 1, navigate_native),
    ("__fritsHistoryState", 0, history_state_native),
    ("__fritsHistoryLength", 0, history_length_native),
    ("__fritsHistoryNavigate", 3, history_navigate_native),
    ("__fritsHistoryGo", 1, history_go_native),
    ("__fritsReload", 0, reload_native),
    ("__fritsArm", 3, arm_native),
    ("__fritsCancel", 1, cancel_native),
    ("__fritsQueueMicrotask", 1, queue_microtask_native),
    ("__fritsDocument", 0, document_native),
    ("__fritsNodes", 0, nodes_native),
    ("__fritsNode", 1, node_native),
    ("__fritsParseFragment", 2, parse_fragment_native),
    ("__fritsSerialize", 2, serialize_native),
    ("__fritsMake", 0, make_native),
    ("__fritsRandom", 1, random_native),
    ("__fritsSha256", 1, sha256_native),
    ("__fritsAtob", 1, atob_native),
    ("__fritsBtoa", 1, btoa_native),
    ("__fritsBuild", 5, build_native),
    ("__fritsScriptSeen", 1, script_seen_native),
    ("__fritsPut", 3, put_native),
    ("__fritsTake", 2, take_native),
    ("__fritsWords", 2, words_native),
    ("__fritsHtml", 2, html_native),
    ("__fritsMark", 3, mark_native),
    ("__fritsUnmark", 2, unmark_native),
    ("__fritsAdopted", 0, adopted_native),
];

/// A worker receives only its own global scope and messaging host functions. It does not inherit
/// the window's DOM, storage, navigation, timer or network natives.
const WORKER_NATIVES: &[(&str, usize, Native)] = &[
    ("__fritsConsole", 2, console_native),
    ("__fritsUrl", 0, url_native),
    ("__fritsWorkerPost", 2, worker_post_native),
];

/// What one of those looks like, before it is wrapped in a `NativeFunction`.
type Native = fn(&JsValue, &[JsValue], &mut Context) -> Result<JsValue, JsError>;

/// Build an isolated realm and install only the host functions its global scope is allowed to use.
fn build_context(
    page: Arc<Page>,
    loader: Option<Rc<FritsModuleLoader>>,
    prelude: &str,
    natives: &[(&str, usize, Native)],
) -> Context {
    let mut builder = Context::builder();
    if let Some(loader) = loader {
        builder = builder.module_loader(loader);
    }
    let mut context = builder.build().expect("a fresh script realm can be built");
    context.insert_data(RefCell::new(Host {
        page,
        document_rows: None,
        node_rows: None,
        effects: Vec::new(),
        geometry_dirty: false,
        optimistic_scroll: None,
        made: MADE_NEXT,
    }));
    for &(name, length, body) in natives {
        if context
            .register_global_callable(js_string!(name), length, NativeFunction::from_fn_ptr(body))
            .is_err()
        {
            unreachable!("the global of a new realm refused `{name}`");
        }
    }
    // These are this crate's own JavaScript files, so a failure here is a bug rather than a page
    // error. The codec is shared by window Workers and dedicated worker realms.
    for source in [MESSAGE_CODEC, prelude] {
        if let Err(err) = run(&mut context, source) {
            unreachable!("the JavaScript prelude does not parse: {err}");
        }
    }
    let _ = context.run_jobs();
    context
}

/// A realm for one document: the natives, then the objects built out of them.
fn new_realm(page: Arc<Page>) -> (Context, Rc<FritsModuleLoader>) {
    let loader = Rc::new(FritsModuleLoader::new());
    loader.set_document_url(page.url.clone());
    let context = build_context(page, Some(loader.clone()), PRELUDE, NATIVES);
    (context, loader)
}

/// A dedicated worker gets a fresh global scope and no window or document prelude.
fn new_worker_realm(page: Arc<Page>) -> Context {
    build_context(page, None, WORKER_PRELUDE, WORKER_NATIVES)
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
    page: &Arc<Page>,
    work: impl FnOnce(&mut Context) -> Result<Outcome, JsError>,
) -> Outcome {
    attempt_inner(context, page, true, work)
}

/// Worker globals have no document snapshot to forget between messages.
fn attempt_worker(
    context: &mut Context,
    page: &Arc<Page>,
    work: impl FnOnce(&mut Context) -> Result<Outcome, JsError>,
) -> Outcome {
    attempt_inner(context, page, false, work)
}

fn attempt_inner(
    context: &mut Context,
    page: &Arc<Page>,
    reset_page: bool,
    work: impl FnOnce(&mut Context) -> Result<Outcome, JsError>,
) -> Outcome {
    set_page(context, page);
    take_effects(context);
    let ran = catch_unwind(AssertUnwindSafe(|| {
        match (if reset_page { forget(context) } else { Ok(()) }).and_then(|()| work(context)) {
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
            ..Default::default()
        },
    }
}

/// Call the prelude's XHR completion function with plain JavaScript values. No Boa value or
/// callback crosses the engine/realm boundary; only the response data and the request id do.
fn xhr_complete(
    context: &mut Context,
    id: u32,
    response: XhrResponse,
    page: &Arc<Page>,
) -> Outcome {
    attempt(context, page, |context| {
        let function = context
            .global_object()
            .get(js_string!("__fritsXhrComplete"), context)?;
        let function = function.as_object().ok_or_else(|| {
            JsError::from_opaque(js_string!("the prelude's XHR completer is missing").into())
        })?;
        let error = match response.error {
            Some(error) => js_string!(error).into(),
            None => JsValue::null(),
        };
        let args = [
            JsValue::from(id),
            JsValue::from(response.status as u32),
            js_string!(response.body).into(),
            js_string!(response.headers).into(),
            error,
        ];
        function.call(&JsValue::undefined(), &args, context)?;
        Ok(Outcome::default())
    })
}

/// Deliver one encoded message to a dedicated worker's global `message` event.
fn worker_receive(context: &mut Context, data: &str, page: &Arc<Page>) -> Outcome {
    attempt_worker(context, page, |context| {
        let function = context
            .global_object()
            .get(js_string!("__fritsWorkerReceive"), context)?;
        let function = function.as_object().ok_or_else(|| {
            JsError::from_opaque(js_string!("the worker message receiver is not callable").into())
        })?;
        function.call(&JsValue::undefined(), &[js_string!(data).into()], context)?;
        Ok(Outcome::default())
    })
}

/// Deliver a worker reply or failure to the creator's `Worker` object.
fn worker_event(
    context: &mut Context,
    id: u32,
    data: Option<String>,
    error: Option<String>,
    page: &Arc<Page>,
) -> Outcome {
    attempt(context, page, |context| {
        let (name, args) = match (data, error) {
            (Some(data), _) => (
                "__fritsWorkerMessage",
                vec![JsValue::from(id), js_string!(data).into()],
            ),
            (None, Some(error)) => (
                "__fritsWorkerError",
                vec![JsValue::from(id), js_string!(error).into()],
            ),
            (None, None) => {
                return Err(JsError::from_opaque(
                    js_string!("a worker event needs a message or an error").into(),
                ));
            }
        };
        let function = context.global_object().get(js_string!(name), context)?;
        let function = function.as_object().ok_or_else(|| {
            JsError::from_opaque(js_string!("the worker event receiver is not callable").into())
        })?;
        function.call(&JsValue::undefined(), &args, context)?;
        Ok(Outcome::default())
    })
}

/// Convert a transport event into plain JavaScript data for the WebSocket façade.
fn web_socket_event(
    context: &mut Context,
    id: u32,
    event: SocketEvent,
    page: &Arc<Page>,
) -> Outcome {
    attempt(context, page, |context| {
        let mut row = ObjectInitializer::new(context);
        match event {
            SocketEvent::Open { protocol } => {
                row.property(js_string!("kind"), js_string!("open"), Attribute::all())
                    .property(
                        js_string!("protocol"),
                        js_string!(protocol),
                        Attribute::all(),
                    );
            }
            SocketEvent::Message { data } => match data {
                SocketData::Text(text) => {
                    row.property(js_string!("kind"), js_string!("message"), Attribute::all())
                        .property(js_string!("binary"), false, Attribute::all())
                        .property(js_string!("data"), js_string!(text), Attribute::all());
                }
                SocketData::Binary(bytes) => {
                    row.property(js_string!("kind"), js_string!("message"), Attribute::all())
                        .property(js_string!("binary"), true, Attribute::all())
                        .property(
                            js_string!("data"),
                            js_string!(STANDARD.encode(bytes)),
                            Attribute::all(),
                        );
                }
            },
            SocketEvent::Sent(bytes) => {
                row.property(js_string!("kind"), js_string!("sent"), Attribute::all())
                    .property(js_string!("bytes"), bytes as u32, Attribute::all());
            }
            SocketEvent::Error(message) => {
                row.property(js_string!("kind"), js_string!("error"), Attribute::all())
                    .property(js_string!("message"), js_string!(message), Attribute::all());
            }
            SocketEvent::Close { code, reason } => {
                row.property(js_string!("kind"), js_string!("close"), Attribute::all())
                    .property(js_string!("code"), u32::from(code), Attribute::all())
                    .property(js_string!("reason"), js_string!(reason), Attribute::all());
            }
        }
        let row: JsValue = row.build().into();
        let function = context
            .global_object()
            .get(js_string!("__fritsWebSocketEvent"), context)?;
        let function = function.as_object().ok_or_else(|| {
            JsError::from_opaque(
                js_string!("the window prelude's WebSocket receiver is missing").into(),
            )
        })?;
        function.call(&JsValue::undefined(), &[JsValue::from(id), row], context)?;
        Ok(Outcome::default())
    })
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
fn evaluate(context: &mut Context, source: &str, page: &Arc<Page>) -> Outcome {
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

/// Load, link, and evaluate one module root. Only the loading phase is retryable: once evaluation
/// has started, a rejected or still-pending evaluation is reported rather than run a second time.
fn evaluate_module(
    context: &mut Context,
    page: &Arc<Page>,
    loader: &Rc<FritsModuleLoader>,
    root: ModuleSource,
    sources: Vec<ModuleSource>,
) -> Outcome {
    attempt(context, page, |context| {
        loader.set_document_url(page.url.clone());
        loader.apply_sources(std::iter::once(root.clone()).chain(sources));
        let module = loader.load_root(&root, context)?;
        let loading = module.load(context);
        let jobs = context.run_jobs();
        let missing = loader.take_missing();
        match loading.state() {
            PromiseState::Pending | PromiseState::Rejected(_) if !missing.is_empty() => {
                return Ok(pending_module(missing));
            }
            PromiseState::Pending => {
                jobs?;
                return Err(JsNativeError::typ()
                    .with_message("module loading did not finish")
                    .into());
            }
            PromiseState::Rejected(reason) => {
                jobs?;
                return Err(JsError::from_opaque(reason));
            }
            PromiseState::Fulfilled(_) => {
                jobs?;
            }
        }
        module.link(context)?;
        // Loading alone is retryable; once evaluation starts, retain this graph even if its
        // answer changes later, rather than evaluating the same module a second time.
        loader.mark_evaluated(&module);
        let evaluation = module.evaluate(context)?;
        let jobs = context.run_jobs();
        let dynamic_missing = loader.take_missing();
        match evaluation.state() {
            PromiseState::Fulfilled(_) => {
                jobs?;
                if let Some(request) = dynamic_missing.first() {
                    return Err(JsNativeError::typ()
                        .with_message(format!(
                            "dynamic import `{}` is not available; dynamic module loading is not supported",
                            request.specifier
                        ))
                        .into());
                }
                Ok(Outcome::default())
            }
            PromiseState::Rejected(reason) => {
                drop(jobs);
                Err(JsError::from_opaque(reason))
            }
            PromiseState::Pending => {
                jobs?;
                Err(JsNativeError::typ()
                    .with_message("top-level await is not supported by this engine")
                    .into())
            }
        }
    })
}

fn pending_module(requests: Vec<ModuleRequest>) -> Outcome {
    Outcome {
        value: "module-pending".to_string(),
        module_requests: requests,
        module_pending: true,
        ..Default::default()
    }
}

/// Hand an event to the page and report what it made of it.
///
/// What happened, and to which element, is the engine's to know — see [`Event`]. Who hears it is the
/// realm's: the prelude walks the element the event landed on and the elements written around it, calls
/// whatever is hung on each, and answers whether the page refused to let the engine do what the event
/// was heading for. That answer is filed as an [`Effect::PreventDefault`] among the run's other effects
/// rather than carried in a field of its own, which is what keeps one answer type on the channel — and
/// puts a page's objection in the same list as the console line it logged in the same breath.
fn dispatch(context: &mut Context, event: &Event, page: &Arc<Page>) -> Outcome {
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

/// Deliver an already-applied batch of DOM changes to the prelude's observer dispatcher.
fn mutate(context: &mut Context, mutations: &[Mutation], page: &Arc<Page>) -> Outcome {
    attempt(context, page, |context| {
        let rows = mutation_rows(context, mutations)?;
        let deliver = context
            .global_object()
            .get(js_string!("__fritsMutate"), context)?;
        if !deliver.is_callable() {
            return Err(JsError::from_opaque(
                js_string!("the prelude's mutation dispatcher is missing").into(),
            ));
        }
        let function = deliver.as_object().expect("a callable value is an object");
        function.call(&JsValue::undefined(), &[rows], context)?;
        Ok(Outcome::default())
    })
}

/// Turn the engine's data records into plain objects for the prelude. Node wrappers and observer
/// matching stay in JavaScript, where the page's objects and callbacks live.
fn mutation_rows(context: &mut Context, mutations: &[Mutation]) -> Result<JsValue, JsError> {
    let rows = JsArray::new(context)?;
    for mutation in mutations {
        let kind = match mutation.kind {
            MutationKind::ChildList => "childList",
            MutationKind::Attributes => "attributes",
            MutationKind::CharacterData => "characterData",
        };
        let added = JsArray::from_iter(
            mutation.added_nodes.iter().map(|node| JsValue::from(*node)),
            context,
        );
        let removed = JsArray::from_iter(
            mutation
                .removed_nodes
                .iter()
                .map(|node| JsValue::from(*node)),
            context,
        );
        let ancestors = JsArray::from_iter(
            mutation.ancestors.iter().map(|node| JsValue::from(*node)),
            context,
        );
        let tag = mutation
            .tag
            .map(JsValue::from)
            .unwrap_or_else(JsValue::null);
        let previous = mutation
            .previous_sibling
            .map(JsValue::from)
            .unwrap_or_else(JsValue::null);
        let next = mutation
            .next_sibling
            .map(JsValue::from)
            .unwrap_or_else(JsValue::null);
        let attribute = mutation
            .attribute_name
            .as_ref()
            .map(|name| js_string!(name.clone()).into())
            .unwrap_or_else(JsValue::null);
        let old = mutation
            .old_value
            .as_ref()
            .map(|value| js_string!(value.clone()).into())
            .unwrap_or_else(JsValue::null);
        let mut row = ObjectInitializer::new(context);
        row.property(js_string!("type"), js_string!(kind), Attribute::all())
            .property(js_string!("target"), mutation.target, Attribute::all())
            .property(js_string!("addedNodes"), added, Attribute::all())
            .property(js_string!("removedNodes"), removed, Attribute::all())
            .property(js_string!("previousSibling"), previous, Attribute::all())
            .property(js_string!("nextSibling"), next, Attribute::all())
            .property(js_string!("ancestors"), ancestors, Attribute::all())
            .property(js_string!("tag"), tag, Attribute::all())
            .property(js_string!("attributeName"), attribute, Attribute::all())
            .property(js_string!("oldValue"), old, Attribute::all());
        rows.push(row.build(), context)?;
    }
    Ok(rows.into())
}

/// Answer listener registration without invalidating or reading the DOM.
fn has_listeners(
    context: &mut Context,
    kind: &str,
    target: u32,
    bubbles: bool,
    path: &[u32],
) -> Outcome {
    let answer = (|| {
        let function = context
            .global_object()
            .get(js_string!("__fritsHasListeners"), context)?;
        if !function.is_callable() {
            return Err(JsError::from_opaque(
                js_string!("the prelude's listener query is missing").into(),
            ));
        }
        let function = function.as_object().expect("a callable value is an object");
        let path_rows = JsArray::from_iter(path.iter().map(|node| JsValue::from(*node)), context);
        function
            .call(
                &JsValue::undefined(),
                &[
                    js_string!(kind).into(),
                    JsValue::from(target),
                    JsValue::from(bubbles),
                    path_rows.into(),
                ],
                context,
            )
            .map(|value| value.to_boolean())
    })();
    match answer {
        Ok(true) => Outcome {
            value: "1".to_string(),
            ..Default::default()
        },
        Ok(false) => Outcome::default(),
        Err(error) => Outcome {
            error: Some(error.to_string()),
            ..Default::default()
        },
    }
}

/// Answer mutation-delivery registration without reading or invalidating the DOM.
fn has_mutation_observers(context: &mut Context) -> Outcome {
    let answer = (|| {
        let function = context
            .global_object()
            .get(js_string!("__fritsHasMutationObservers"), context)?;
        if !function.is_callable() {
            return Err(JsError::from_opaque(
                js_string!("the prelude's mutation observer query is missing").into(),
            ));
        }
        let function = function.as_object().expect("a callable value is an object");
        function.call(&JsValue::undefined(), &[], context)
    })();
    match answer {
        Ok(value) if value.to_boolean() => Outcome {
            value: "1".to_string(),
            ..Default::default()
        },
        Ok(_) => Outcome::default(),
        Err(error) => Outcome {
            error: Some(error.to_string()),
            ..Default::default()
        },
    }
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
        Event::Input { .. }
        | Event::Change { .. }
        | Event::Submit { .. }
        | Event::ScriptLoad { .. }
        | Event::ScriptError { .. }
        | Event::ImageLoad { .. }
        | Event::ImageError { .. } => {}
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
fn set_page(context: &Context, page: &Arc<Page>) {
    if let Some(host) = host(context) {
        let mut host = host.borrow_mut();
        // A new request starts with the engine's authoritative viewport. Within the request,
        // scroll_into_view_native can replace this with its optimistic offset.
        host.optimistic_scroll = None;
        if !Arc::ptr_eq(&host.page, page) {
            host.page = Arc::clone(page);
            host.geometry_dirty = false;
        }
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
fn page_of(context: &Context) -> Arc<Page> {
    host(context)
        .map(|host| Arc::clone(&host.borrow().page))
        .unwrap_or_default()
}

/// The whole converted table is reusable while its source snapshot is unchanged. If the snapshot
/// changed, the caller takes this cache and `element_rows` reuses each unchanged row individually;
/// keeping the source beside the JavaScript value makes that distinction explicit.
fn cached_rows(context: &Context, page: &Arc<Page>, nodes: bool) -> Option<JsValue> {
    let host = host(context)?;
    let host = host.borrow();
    let cache = if nodes {
        &host.node_rows
    } else {
        &host.document_rows
    };
    cache
        .as_ref()
        .filter(|cache| {
            if !cache.dirty_nodes.is_empty() {
                return false;
            }
            if Arc::ptr_eq(&cache.snapshot, page) {
                true
            } else if nodes {
                cache.snapshot.node_rows.as_slice() == page.node_rows.as_slice()
            } else {
                cache.snapshot.elements.as_slice() == page.elements.as_slice()
            }
        })
        .map(|cache| cache.rows.clone())
}

fn cache_rows(
    context: &Context,
    page: &Arc<Page>,
    rows: JsValue,
    values: BTreeMap<u32, (crate::Element, JsValue)>,
    nodes: bool,
) {
    let Some(host) = host(context) else {
        return;
    };
    let mut host = host.borrow_mut();
    let cache = RowCache {
        snapshot: Arc::clone(page),
        rows,
        values,
        dirty_nodes: BTreeSet::new(),
    };
    if nodes {
        host.node_rows = Some(cache);
    } else {
        host.document_rows = Some(cache);
    }
}

/// Take the old converted table so its unchanged rows can be reused while the new table is built.
fn take_rows(context: &Context, nodes: bool) -> Option<RowCache> {
    let host = host(context)?;
    let mut host = host.borrow_mut();
    if nodes {
        host.node_rows.take()
    } else {
        host.document_rows.take()
    }
}

/// A write can change a row in the current script before the engine applies its
/// effect. Drop the converted values now; the next request will rebuild them from
/// the applied document rather than reusing a row edited only on the JavaScript side.
fn invalidate_rows(context: &Context) {
    if let Some(host) = host(context) {
        let mut host = host.borrow_mut();
        host.document_rows = None;
        host.node_rows = None;
        host.geometry_dirty = true;
    }
}

/// An attribute write updates its JavaScript row optimistically. Keep the other converted rows,
/// but force this node to be rebuilt from the next engine snapshot, whether or not the engine
/// applies the effect.
fn invalidate_row(context: &Context, node: u32) {
    if let Some(host) = host(context) {
        let mut host = host.borrow_mut();
        host.geometry_dirty = true;
        if let Some(cache) = host.document_rows.as_mut() {
            cache.dirty_nodes.insert(node);
        }
        if let Some(cache) = host.node_rows.as_mut() {
            cache.dirty_nodes.insert(node);
        }
    }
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

/// Start an asynchronous XHR. The prelude supplies a flat `[name, value, …]` header array;
/// converting it here keeps the JavaScript façade small and the engine's effect serializable.
fn xhr_send_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    let method = arg(args, 1, context).to_ascii_uppercase();
    let url = arg(args, 2, context);
    let body = arg(args, 3, context);
    let mut headers = Vec::new();
    if let Some(value) = args
        .get(4)
        .filter(|value| !value.is_undefined() && !value.is_null())
    {
        let object = value.as_object().ok_or_else(|| {
            JsError::from_opaque(js_string!("XHR headers must be an array").into())
        })?;
        let array = JsArray::from_object(object.clone())?;
        let length = array.length(context)?;
        if length > 2048 || length % 2 != 0 {
            return Err(JsError::from_opaque(
                js_string!("XHR headers must be name/value pairs").into(),
            ));
        }
        for index in (0..length).step_by(2) {
            let name = array.at(index as i64, context)?;
            let value = array.at((index + 1) as i64, context)?;
            headers.push((
                arg(std::slice::from_ref(&name), 0, context),
                arg(std::slice::from_ref(&value), 0, context),
            ));
        }
    }
    let credentials = match arg(args, 5, context).as_str() {
        "" | "include" => HttpCredentials::Include,
        "same-origin" => HttpCredentials::SameOrigin,
        "omit" => HttpCredentials::Omit,
        _ => {
            return Err(JsNativeError::typ()
                .with_message("unsupported credentials mode")
                .into());
        }
    };
    push(
        context,
        Effect::HttpRequest {
            id,
            method,
            url,
            body,
            headers,
            credentials,
        },
    );
    Ok(JsValue::undefined())
}

/// Construct a dedicated Worker. The engine resolves and fetches the script before opening its realm.
fn worker_start_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    let url = arg(args, 1, context);
    push(context, Effect::WorkerStart { id, url });
    Ok(JsValue::undefined())
}

/// Queue an encoded message in either direction of a dedicated Worker connection. Worker-to-creator
/// messages use id zero; the engine routes those to the creator rather than to a window Worker id.
fn worker_post_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    let data = arg(args, 1, context);
    push(context, Effect::WorkerPost { id, data });
    Ok(JsValue::undefined())
}

fn worker_terminate_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    push(context, Effect::WorkerTerminate(ordinal(args, 0)));
    Ok(JsValue::undefined())
}

fn web_socket_start_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    let url = arg(args, 1, context);
    let protocols = arg(args, 2, context);
    let protocols = if protocols.is_empty() {
        Vec::new()
    } else {
        protocols.split(',').map(str::to_string).collect()
    };
    push(context, Effect::WebSocketStart { id, url, protocols });
    Ok(JsValue::undefined())
}

fn web_socket_send_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    let data = arg(args, 1, context);
    let binary = args.get(2).is_some_and(JsValue::to_boolean);
    let data = if binary {
        let bytes = decode_base64(&data)
            .ok_or_else(|| JsNativeError::typ().with_message("invalid WebSocket binary payload"))?;
        SocketData::Binary(bytes)
    } else {
        SocketData::Text(data)
    };
    push(context, Effect::WebSocketSend { id, data });
    Ok(JsValue::undefined())
}

fn web_socket_close_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let id = ordinal(args, 0);
    let code = ordinal(args, 1) as u16;
    let reason = arg(args, 2, context);
    push(context, Effect::WebSocketClose { id, code, reason });
    Ok(JsValue::undefined())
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
        let mut host = host.borrow_mut();
        fold_cookie(Arc::make_mut(&mut host.page), &raw);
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
    Ok(js_string!(page_of(context).cookie.clone()).into())
}

/// The prelude numbers the two areas 0 and 1. Anything else is treated as the local area; the
/// public `Storage` constructor cannot mint another area.
fn storage_area(index: u32) -> StorageArea {
    if index == 1 {
        StorageArea::Session
    } else {
        StorageArea::Local
    }
}

fn storage_entries(page: &Page, area: StorageArea) -> &BTreeMap<String, String> {
    match area {
        StorageArea::Local => &page.local_storage,
        StorageArea::Session => &page.session_storage,
    }
}

fn storage_entries_mut(page: &mut Page, area: StorageArea) -> &mut BTreeMap<String, String> {
    match area {
        StorageArea::Local => &mut page.local_storage,
        StorageArea::Session => &mut page.session_storage,
    }
}

/// Whether the document's origin may use Web Storage at all.
fn storage_available_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    Ok(page_of(context).storage_available.into())
}

/// Read one Storage value. Operations are 0 = `length`, 1 = `key(index)`, and 2 = `getItem(key)`.
/// Missing keys and out-of-range indexes are `null`, not `undefined`.
fn storage_read_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let page = page_of(context);
    let entries = storage_entries(&page, storage_area(ordinal(args, 0)));
    match ordinal(args, 1) {
        0 => Ok(JsValue::from(entries.len() as u32)),
        1 => {
            let index = ordinal(args, 2) as usize;
            Ok(entries
                .keys()
                .nth(index)
                .map(|key| js_string!(key.clone()).into())
                .unwrap_or_else(JsValue::null))
        }
        _ => {
            let key = arg(args, 2, context);
            Ok(entries
                .get(&key)
                .map(|value| js_string!(value.clone()).into())
                .unwrap_or_else(JsValue::null))
        }
    }
}

/// Mutate one Storage area. Operations are 0 = `setItem`, 1 = `removeItem`, and 2 = `clear`.
/// The snapshot is changed as well as the effect list so the next line in this same script sees the
/// write. The engine applies the effect to the profile or tab map when the run returns.
fn storage_write_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let area = storage_area(ordinal(args, 0));
    let operation = ordinal(args, 1);
    let key = arg(args, 2, context);
    let value = arg(args, 3, context);
    let effect = host(context).and_then(|host| {
        let mut host = host.borrow_mut();
        if !host.page.storage_available {
            return None;
        }
        let page = Arc::make_mut(&mut host.page);
        let entries = storage_entries_mut(page, area);
        match operation {
            0 => {
                if entries.get(&key) == Some(&value) {
                    None
                } else {
                    entries.insert(key.clone(), value.clone());
                    Some(Effect::StorageSet { area, key, value })
                }
            }
            1 => entries
                .remove(&key)
                .map(|_| Effect::StorageRemove { area, key }),
            _ => {
                if entries.is_empty() {
                    None
                } else {
                    entries.clear();
                    Some(Effect::StorageClear { area })
                }
            }
        }
    });
    if let Some(effect) = effect {
        push(context, effect);
    }
    Ok(JsValue::undefined())
}

/// `location.href`, and everything the prelude derives from it.
fn url_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    Ok(js_string!(page_of(context).url.clone()).into())
}

/// What the tab shows as the page's name.
fn title_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    Ok(js_string!(page_of(context).title.clone()).into())
}

/// The rendering mode selected by the parser from the document's doctype.
fn compat_mode_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let mode = match page_of(context).quirks {
        Quirks::NoQuirks | Quirks::LimitedQuirks => "CSS1Compat",
        Quirks::QuirksMode => "BackCompat",
    };
    Ok(js_string!(mode).into())
}

/// Resolve a property with the cascade. The final argument is a flat `[name, value, …]` array so
/// the current DOM attributes cross the native boundary without another object conversion.
fn computed_style_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let property = arg(args, 1, context).to_ascii_lowercase();
    let parent = ordinal(args, 2);
    let tag = arg(args, 3, context);
    let mut attrs = Vec::new();
    if let Some(value) = args
        .get(4)
        .filter(|value| !value.is_undefined() && !value.is_null())
    {
        let object = value.as_object().ok_or_else(|| {
            JsError::from_opaque(js_string!("style attributes must be an array").into())
        })?;
        let array = JsArray::from_object(object.clone())?;
        let length = array.length(context)?;
        if length > 4096 || length % 2 != 0 {
            return Err(JsError::from_opaque(
                js_string!("style attributes must be name/value pairs").into(),
            ));
        }
        for index in (0..length).step_by(2) {
            let index = index as i64;
            let name = array.at(index, context)?;
            let value = array.at(index + 1, context)?;
            attrs.push((
                arg(std::slice::from_ref(&name), 0, context),
                arg(std::slice::from_ref(&value), 0, context),
            ));
        }
    }
    let page = page_of(context);
    let value = crate::computed::property(&page, node, parent, &tag, &property, &attrs);
    Ok(js_string!(value).into())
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
    Ok(js_string!(page_of(context).user_agent.clone()).into())
}

/// The viewport and preferences a media query is evaluated against. The engine refreshes this
/// `Page` on every request, so a script that asks again after a resize sees the new state.
fn media_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let media = page_of(context).media;
    let mut row = ObjectInitializer::new(context);
    row.property(
        js_string!("width"),
        f64::from(media.width),
        Attribute::all(),
    )
    .property(
        js_string!("height"),
        f64::from(media.height),
        Attribute::all(),
    )
    .property(js_string!("dppx"), f64::from(media.dppx), Attribute::all())
    .property(js_string!("dark"), media.dark, Attribute::all())
    .property(
        js_string!("reducedMotion"),
        media.reduced_motion,
        Attribute::all(),
    )
    .property(
        js_string!("finePointer"),
        media.fine_pointer,
        Attribute::all(),
    )
    .property(
        js_string!("hoverPossible"),
        media.hover_possible,
        Attribute::all(),
    );
    Ok(row.build().into())
}

/// `window.matchMedia(query).matches`. This is the same evaluator the cascade uses for `@media`;
/// in particular, an unknown or malformed feature does not silently become a hard-coded match.
fn match_media_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let query = arg(args, 0, context);
    let media = page_of(context).media;
    Ok(frits_css::media_matches(&query, &media).into())
}

/// The viewport and current scroll offset, including an offset requested earlier in this script.
fn current_viewport(context: &Context, page: &Page) -> [f64; 4] {
    let mut viewport = page.viewport;
    if let Some(host) = host(context) {
        if let Some(scroll) = host.borrow().optimistic_scroll {
            viewport[2] = scroll[0];
            viewport[3] = scroll[1];
        }
    }
    viewport
}

/// The viewport and current scroll offset, in CSS pixels.
fn viewport_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let page = page_of(context);
    let viewport = current_viewport(context, &page);
    let mut row = ObjectInitializer::new(context);
    row.property(js_string!("width"), viewport[0], Attribute::all())
        .property(js_string!("height"), viewport[1], Attribute::all())
        .property(js_string!("scrollX"), viewport[2], Attribute::all())
        .property(js_string!("scrollY"), viewport[3], Attribute::all());
    Ok(row.build().into())
}

thread_local! {
    /// Font measurement is expensive to initialize, but the realm thread is the right owner for a
    /// private geometry pass. It is shared by documents on this thread, not by engine tabs.
    static GEOMETRY_TEXT: RefCell<Option<frits_layout::TextMeasurer>> = const { RefCell::new(None) };
}

fn geometry_array(value: JsValue) -> Result<JsArray, JsError> {
    let object = value
        .as_object()
        .ok_or_else(|| JsError::from_opaque(js_string!("geometry rows must be arrays").into()))?;
    JsArray::from_object(object)
}

fn geometry_at(array: &JsArray, index: u64, context: &mut Context) -> Result<JsValue, JsError> {
    array.at(index as i64, context)
}

fn geometry_number(array: &JsArray, index: u64, context: &mut Context) -> Result<f64, JsError> {
    geometry_at(array, index, context)?
        .as_number()
        .ok_or_else(|| JsError::from_opaque(js_string!("geometry ids must be numbers").into()))
}

fn geometry_string(array: &JsArray, index: u64, context: &mut Context) -> Result<String, JsError> {
    Ok(geometry_at(array, index, context)?
        .to_string(context)?
        .to_std_string_lossy())
}

/// Decode the flat arrays produced by the prelude's `geometry_rows`. Keeping this conversion at
/// the native boundary means no JSON parser or Boa value crosses into the geometry module.
fn geometry_rows_from_js(
    value: &JsValue,
    context: &mut Context,
) -> Result<Vec<crate::geometry::Row>, JsError> {
    let array = geometry_array(value.clone())?;
    let length = array.length(context)?;
    let mut rows = Vec::with_capacity(length as usize);
    for index in 0..length {
        let row = geometry_array(geometry_at(&array, index, context)?)?;
        let node = geometry_number(&row, 0, context)? as u32;
        let tag = geometry_string(&row, 1, context)?;
        let kind = geometry_number(&row, 2, context)? as u8;
        let parent = geometry_number(&row, 3, context)? as u32;
        let child_array = geometry_array(geometry_at(&row, 4, context)?)?;
        let child_count = child_array.length(context)?;
        let mut children = Vec::with_capacity(child_count as usize);
        for child in 0..child_count {
            children.push(geometry_number(&child_array, child, context)? as u32);
        }
        let attr_array = geometry_array(geometry_at(&row, 5, context)?)?;
        let attr_count = attr_array.length(context)?;
        let mut attrs = Vec::with_capacity(attr_count as usize);
        for attr in 0..attr_count {
            let pair = geometry_array(geometry_at(&attr_array, attr, context)?)?;
            attrs.push((
                geometry_string(&pair, 0, context)?,
                geometry_string(&pair, 1, context)?,
            ));
        }
        let text = geometry_string(&row, 6, context)?;
        rows.push(crate::geometry::Row {
            node,
            tag,
            kind,
            parent,
            children,
            attrs,
            text,
        });
    }
    Ok(rows)
}

fn measurement_row(
    context: &mut Context,
    measured: &crate::geometry::Measurement,
) -> Result<JsValue, JsError> {
    let rect = measured.rect;
    let content = measured.content;
    let mut content_row = ObjectInitializer::new(context);
    content_row
        .property(js_string!("x"), content[0], Attribute::all())
        .property(js_string!("y"), content[1], Attribute::all())
        .property(js_string!("width"), content[2], Attribute::all())
        .property(js_string!("height"), content[3], Attribute::all());
    let content_value = content_row.build();
    let mut row = ObjectInitializer::new(context);
    row.property(js_string!("x"), rect[0], Attribute::all())
        .property(js_string!("y"), rect[1], Attribute::all())
        .property(js_string!("width"), rect[2], Attribute::all())
        .property(js_string!("height"), rect[3], Attribute::all())
        .property(js_string!("content"), content_value, Attribute::all())
        .property(
            js_string!("scrollWidth"),
            measured.scroll[0],
            Attribute::all(),
        )
        .property(
            js_string!("scrollHeight"),
            measured.scroll[1],
            Attribute::all(),
        );
    Ok(row.build().into())
}

/// One element's border box in layer coordinates, with its content box and scroll extents alongside
/// it for the prelude's resize and scroll getters. Elements without a box answer a zero rectangle,
/// as `getBoundingClientRect` does for a non-rendered element.
fn rect_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let page = page_of(context);
    let node = ordinal(args, 0);
    let geometry_dirty = host(context)
        .map(|host| host.borrow().geometry_dirty)
        .unwrap_or(false);
    if geometry_dirty {
        if let Some(value) = args.get(1) {
            let rows = geometry_rows_from_js(value, context)?;
            let measured = GEOMETRY_TEXT.with(|slot| {
                let mut slot = slot.borrow_mut();
                let text = slot.get_or_insert_with(frits_layout::TextMeasurer::new);
                crate::geometry::measure(&page, node, &rows, text)
            });
            if let Some(measured) = measured {
                return measurement_row(context, &measured);
            }
        }
    }
    let Some((_, rect)) = page.rects.iter().find(|(id, _)| *id == node) else {
        return Ok(JsValue::null());
    };
    let rect = *rect;
    let content = page
        .content_rects
        .iter()
        .find(|(id, _)| *id == node)
        .map(|(_, rect)| {
            let mut content = ObjectInitializer::new(context);
            content
                .property(js_string!("x"), rect[0], Attribute::all())
                .property(js_string!("y"), rect[1], Attribute::all())
                .property(js_string!("width"), rect[2], Attribute::all())
                .property(js_string!("height"), rect[3], Attribute::all());
            content.build().into()
        })
        .unwrap_or_else(JsValue::null);
    let scroll_width = page
        .scroll_sizes
        .iter()
        .find(|(id, _)| *id == node)
        .map(|(_, size)| size[0])
        .unwrap_or(rect[2]);
    let scroll_height = page
        .scroll_sizes
        .iter()
        .find(|(id, _)| *id == node)
        .map(|(_, size)| size[1])
        .unwrap_or(rect[3]);
    let mut row = ObjectInitializer::new(context);
    row.property(js_string!("x"), rect[0], Attribute::all())
        .property(js_string!("y"), rect[1], Attribute::all())
        .property(js_string!("width"), rect[2], Attribute::all())
        .property(js_string!("height"), rect[3], Attribute::all())
        .property(js_string!("content"), content, Attribute::all())
        .property(js_string!("scrollWidth"), scroll_width, Attribute::all())
        .property(js_string!("scrollHeight"), scroll_height, Attribute::all());
    Ok(row.build().into())
}

/// The root scroller's extent in an authoritative snapshot. Both html and body carry the same
/// extent in the engine, but taking the larger value also covers hand-written snapshots.
fn snapshot_document_scroll(page: &Page) -> Option<[f64; 2]> {
    let mut extent = [0.0_f64, 0.0];
    let mut found = false;
    for element in page.elements.iter().chain(page.node_rows.iter()) {
        if element.tag != "html" && element.tag != "body" {
            continue;
        }
        if let Some((_, size)) = page.scroll_sizes.iter().find(|(id, _)| *id == element.node) {
            extent[0] = extent[0].max(size[0]);
            extent[1] = extent[1].max(size[1]);
            found = true;
        }
    }
    found.then_some(extent)
}

fn aligned_scroll(current: f64, start: f64, size: f64, viewport: f64, mode: &str) -> f64 {
    match mode {
        "start" => start,
        "center" => start + size / 2.0 - viewport / 2.0,
        "end" => start + size - viewport,
        _ if start < current => start,
        _ if start + size > current + viewport => start + size - viewport,
        _ => current,
    }
}

fn clamp_scroll_offset(value: f64, viewport: f64, extent: f64) -> f64 {
    let value = if value.is_finite() { value } else { 0.0 };
    value.clamp(0.0, (extent - viewport).max(0.0))
}

/// Ask the engine to align an element in its document scroller. The realm supplies normalized
/// alignment keywords and the optimistic tree; the engine still owns the final layout and scroll
/// event. The private offset makes reads later in the same script agree with the requested scroll.
fn scroll_into_view_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let block = arg(args, 1, context);
    let inline = arg(args, 2, context);
    let page = page_of(context);
    let viewport = current_viewport(context, &page);
    let geometry_dirty = host(context)
        .map(|host| host.borrow().geometry_dirty)
        .unwrap_or(false);
    let mut target = None;
    if geometry_dirty {
        // A detached or newly written node must not fall back to its old snapshot rectangle.
        if let Some(value) = args.get(3) {
            let rows = geometry_rows_from_js(value, context)?;
            let measured = GEOMETRY_TEXT.with(|slot| {
                let mut slot = slot.borrow_mut();
                let text = slot.get_or_insert_with(frits_layout::TextMeasurer::new);
                crate::geometry::measure(&page, node, &rows, text)
            });
            if let Some(measured) = measured {
                target = Some((measured.rect, measured.document_scroll));
            }
        }
    } else if let Some((_, rect)) = page.rects.iter().find(|(id, _)| *id == node) {
        if let Some(document) = snapshot_document_scroll(&page) {
            target = Some((*rect, document));
        }
    }
    if let Some(([x, y, width, height], [document_width, document_height])) = target {
        let next_x = aligned_scroll(viewport[2], x, width, viewport[0], &inline);
        let next_y = aligned_scroll(viewport[3], y, height, viewport[1], &block);
        let next = [
            clamp_scroll_offset(next_x, viewport[0], document_width),
            clamp_scroll_offset(next_y, viewport[1], document_height),
        ];
        if let Some(host) = host(context) {
            host.borrow_mut().optimistic_scroll = Some(next);
        }
    }
    push(
        context,
        Effect::ScrollIntoView {
            node,
            block,
            inline,
        },
    );
    Ok(JsValue::undefined())
}

/// The decoded state of one image element. `null` means the realm has a temporary node that the
/// engine has not adopted yet; the prelude answers from that node's local attribute description.
fn image_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let page = page_of(context);
    let node = ordinal(args, 0);
    let Some((_, state)) = page.image_states.iter().find(|(id, _)| *id == node) else {
        return Ok(JsValue::null());
    };
    let mut row = ObjectInitializer::new(context);
    row.property(
        js_string!("src"),
        js_string!(state.src.clone()),
        Attribute::all(),
    )
    .property(
        js_string!("naturalWidth"),
        state.natural_width,
        Attribute::all(),
    )
    .property(
        js_string!("naturalHeight"),
        state.natural_height,
        Attribute::all(),
    )
    .property(js_string!("complete"), state.complete, Attribute::all());
    Ok(row.build().into())
}

fn mutation_tag_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    push(context, Effect::MutationTag(ordinal(args, 0)));
    Ok(JsValue::undefined())
}

fn intersection_watch_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    push(
        context,
        Effect::IntersectionWatch(args.first().map(|v| v.to_boolean()).unwrap_or(false)),
    );
    Ok(JsValue::undefined())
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

/// The current history entry's JSON state. An empty snapshot means an entry without script state.
fn history_state_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let page = page_of(context);
    let state = if page.history_state.is_empty() {
        "null"
    } else {
        page.history_state.as_str()
    };
    Ok(js_string!(state).into())
}

/// The number of entries in this tab's history, not a count invented by the realm.
fn history_length_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    Ok((page_of(context).history_length as f64).into())
}

/// A same-document history write. The URL and JSON state are plain data; the engine applies the
/// entry change after the script, while the prelude keeps an optimistic answer for this script.
fn history_navigate_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let url = arg(args, 0, context);
    let state = arg(args, 1, context);
    let replace = args.get(2).map(|v| v.to_boolean()).unwrap_or(false);
    push(
        context,
        Effect::HistoryNavigate {
            url,
            state,
            replace,
        },
    );
    Ok(JsValue::undefined())
}

/// Ask the engine to move within its existing history list.
fn history_go_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let delta = args
        .first()
        .and_then(|value| value.as_number())
        .filter(|number| number.is_finite())
        .map(|number| number as isize)
        .unwrap_or(0);
    push(context, Effect::HistoryGo(delta));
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

/// Queue a callback directly on Boa's microtask queue. `PromiseJob` keeps it in the same FIFO queue
/// as ordinary Promise reactions. Do not implement this with the global `Promise`: a polyfill is
/// allowed to replace that constructor and its prototype while it initializes, and looking either
/// one up again can make its own resolution schedule itself.
fn queue_microtask_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let callback = args
        .first()
        .and_then(JsValue::as_object)
        .filter(|object| object.is_callable())
        .ok_or_else(|| {
            JsError::from_opaque(js_string!("queueMicrotask wants a function").into())
        })?;
    let realm = context.realm().clone();
    context.enqueue_job(
        PromiseJob::with_realm(
            move |context| {
                if let Err(error) = callback.call(&JsValue::undefined(), &[], context) {
                    push(
                        context,
                        Effect::Console {
                            level: ConsoleLevel::Error,
                            text: text_of(&error),
                        },
                    );
                }
                Ok(JsValue::undefined())
            },
            realm,
        )
        .into(),
    );
    Ok(JsValue::undefined())
}

/// Convert one source row to the plain object the prelude uses. Keeping this separate from the
/// table walk lets an unchanged row retain its JavaScript object when another row changes.
fn element_row(context: &mut Context, element: &crate::Element) -> Result<JsValue, JsError> {
    let children = JsArray::from_iter(element.children.iter().map(|n| JsValue::from(*n)), context);
    let child_nodes = JsArray::from_iter(
        element.child_nodes.iter().map(|n| JsValue::from(*n)),
        context,
    );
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
    // Absent is `undefined` rather than an empty pair, so the realm can distinguish no selection
    // from a selection that starts at nought.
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
            .property(js_string!("childNodes"), child_nodes, Attribute::all())
            .property(
                js_string!("kind"),
                if element.kind == 0 { 1 } else { element.kind },
                Attribute::all(),
            )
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
    Ok(row.into())
}

/// Build a table of converted rows, reusing objects whose source row is unchanged. The previous
/// cache is consumed because the new table also becomes the next request's source of reusable rows.
fn element_rows(
    context: &mut Context,
    elements: &[crate::Element],
    previous: Option<RowCache>,
    nodes: bool,
) -> Result<ConvertedRows, JsError> {
    let previous_order = previous.as_ref().map(|cache| {
        let source = if nodes {
            &cache.snapshot.node_rows
        } else {
            &cache.snapshot.elements
        };
        source
            .iter()
            .map(|element| element.node)
            .collect::<Vec<_>>()
    });
    let shape_changed = previous_order.as_ref().is_none_or(|order| {
        order.len() != elements.len()
            || order
                .iter()
                .zip(elements)
                .any(|(node, element)| *node != element.node)
    });
    let (mut cached, dirty) = previous.map_or_else(
        || (BTreeMap::new(), BTreeSet::new()),
        |cache| (cache.values, cache.dirty_nodes),
    );
    let rows = JsArray::new(context)?;
    let mut values = BTreeMap::new();
    let mut changed = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        let row = match cached.remove(&element.node) {
            Some((source, row)) if !dirty.contains(&element.node) && source == *element => {
                // Keep the old source row too: cloning every unchanged element (including its
                // subtree text and attributes) would make each write as expensive as a rebuild.
                values.insert(element.node, (source, row.clone()));
                row
            }
            _ => {
                changed.push(index as u32);
                let row = element_row(context, element)?;
                values.insert(element.node, (element.clone(), row.clone()));
                row
            }
        };
        rows.push(row, context)?;
    }
    Ok(ConvertedRows {
        rows,
        values,
        changed,
        shape_changed,
    })
}

fn document_native(
    _t: &JsValue,
    _a: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let page = page_of(context);
    if let Some(rows) = cached_rows(context, &page, false) {
        return Ok(rows);
    }
    let previous = take_rows(context, false);
    let ConvertedRows {
        rows,
        values,
        changed,
        shape_changed,
    } = element_rows(context, &page.elements, previous, false)?;
    rows.set(
        js_string!("__fritsChanged"),
        JsArray::from_iter(changed.into_iter().map(JsValue::from), context),
        true,
        context,
    )?;
    rows.set(
        js_string!("__fritsShapeChanged"),
        shape_changed,
        true,
        context,
    )?;
    let rows: JsValue = rows.into();
    cache_rows(context, &page, rows.clone(), values, false);
    Ok(rows)
}

fn nodes_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let page = page_of(context);
    if let Some(rows) = cached_rows(context, &page, true) {
        return Ok(rows);
    }
    let previous = take_rows(context, true);
    let ConvertedRows {
        rows,
        values,
        changed,
        shape_changed,
    } = element_rows(context, &page.node_rows, previous, true)?;
    rows.set(
        js_string!("__fritsChanged"),
        JsArray::from_iter(changed.into_iter().map(JsValue::from), context),
        true,
        context,
    )?;
    rows.set(
        js_string!("__fritsShapeChanged"),
        shape_changed,
        true,
        context,
    )?;
    let rows: JsValue = rows.into();
    cache_rows(context, &page, rows.clone(), values, true);
    Ok(rows)
}

/// Convert just one all-node row. The prelude uses this for text and detached nodes instead of
/// paying to convert the entire arena whenever a mutation is delivered.
fn node_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let page = page_of(context);
    // The engine builds this arena in node-id order. Hand-written snapshots need not be sorted,
    // so retain the linear fallback rather than assuming that invariant at the API boundary.
    let element = page
        .node_rows
        .binary_search_by_key(&node, |element| element.node)
        .ok()
        .map(|index| &page.node_rows[index])
        .or_else(|| page.node_rows.iter().find(|element| element.node == node));
    let Some(element) = element else {
        return Ok(JsValue::null());
    };
    element_row(context, element)
}

/// Rebuild the small part of a DOM arena needed by the HTML serializer from a page snapshot.
/// Node ids are retained, including holes in hand-written snapshots; placeholder nodes are never
/// linked into the requested subtree and are only there to keep those ids addressable.
fn snapshot_document(page: &Page) -> CoreDocument {
    let mut doc = CoreDocument::new();
    let max_id = page.node_rows.iter().map(|row| row.node).max().unwrap_or(0);
    while doc.nodes.len() <= max_id as usize {
        doc.create_text(String::new());
    }
    for row in &page.node_rows {
        let kind = match row.kind {
            0 | 1 => NodeKind::Element,
            3 => NodeKind::Text,
            8 => NodeKind::Comment,
            9 => NodeKind::Document,
            _ => NodeKind::Doctype,
        };
        let tag = doc.intern(&row.tag);
        let attrs = row
            .attrs
            .iter()
            .map(|(name, value)| (doc.intern(name), value.clone()))
            .collect::<Vec<_>>();
        let classes = row
            .classes
            .iter()
            .map(|class| doc.intern(class))
            .collect::<Vec<_>>();
        let id_attr = if row.id.is_empty() {
            None
        } else {
            doc.lookup(&row.id)
        };
        let inline_style = row
            .attrs
            .iter()
            .find(|(name, _)| name == "style")
            .map(|(_, value)| value.clone());
        let child_nodes = if row.child_nodes.is_empty() {
            &row.children
        } else {
            &row.child_nodes
        };
        let first = child_nodes.first().copied().map(NodeId).unwrap_or(NULL);
        let last = child_nodes.last().copied().map(NodeId).unwrap_or(NULL);
        let data = match kind {
            NodeKind::Text | NodeKind::Comment | NodeKind::Doctype => row.text.clone(),
            _ => String::new(),
        };
        doc.nodes[row.node as usize] = NodeData {
            kind,
            parent: if row.parent == NO_NODE {
                NULL
            } else {
                NodeId(row.parent)
            },
            first,
            last,
            prev: NULL,
            next: NULL,
            tag,
            data,
            attrs,
            id_attr,
            classes,
            inline_style,
        };
    }
    // The snapshot stores each parent's child list, so use it to restore sibling links as well as
    // the parent links. This is what makes serialize_fragment walk exactly the snapshotted tree.
    for row in &page.node_rows {
        let child_nodes = if row.child_nodes.is_empty() {
            &row.children
        } else {
            &row.child_nodes
        };
        for (index, child) in child_nodes.iter().enumerate() {
            let previous = index
                .checked_sub(1)
                .and_then(|index| child_nodes.get(index))
                .copied()
                .map(NodeId)
                .unwrap_or(NULL);
            let next = child_nodes
                .get(index + 1)
                .copied()
                .map(NodeId)
                .unwrap_or(NULL);
            if let Some(node) = doc.node_mut(NodeId(*child)) {
                node.parent = NodeId(row.node);
                node.prev = previous;
                node.next = next;
            }
        }
    }
    doc
}

/// Serialize a snapshot node, or only its children when `whole` is false.
fn serialize_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let node = NodeId(ordinal(args, 0));
    let whole = args.get(1).map(|value| value.to_boolean()).unwrap_or(false);
    let page = page_of(context);
    let doc = snapshot_document(&page);
    if doc.node(node).is_none() {
        return Ok(js_string!("").into());
    }
    let html = if whole {
        frits_html::serialize(&doc, node)
    } else {
        frits_html::serialize_fragment(&doc, node)
    };
    Ok(js_string!(html).into())
}

/// Parse an HTML fragment for the realm's detached-node description.
///
/// The engine applies DOM effects only after a script returns, while DOM APIs such as
/// `template.content` and `Range.createContextualFragment` must be readable in that same script.
/// Parse here with the same HTML parser the engine uses for `innerHTML`, and return inert rows.
/// The prelude turns those rows into its existing made-node descriptions; this function has no
/// effect on the document and emits no effects of its own.
fn parse_fragment_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let html = arg(args, 0, context);
    let context_tag = arg(args, 1, context).trim().to_ascii_lowercase();
    let valid_context = !context_tag.is_empty()
        && context_tag
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && context_tag
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-');
    let wrapped = if valid_context {
        format!("<{context_tag}>{html}</{context_tag}>")
    } else {
        html
    };
    let parsed = frits_html::parse(&wrapped);
    let Some(body) = parsed.body() else {
        return Ok(JsArray::new(context)?.into());
    };
    let source = &parsed.doc;
    let roots = if valid_context {
        source
            .descendants(NodeId::ROOT)
            .into_iter()
            .find(|id| {
                source
                    .tag_of(*id)
                    .is_some_and(|tag| source.atom(tag) == context_tag.as_str())
            })
            .map(|id| source.children(id))
            .unwrap_or_else(|| source.children(body))
    } else {
        source.children(body)
    };
    let rows = JsArray::new(context)?;
    for id in roots {
        rows.push(parsed_node(context, source, id)?, context)?;
    }
    Ok(rows.into())
}

/// Convert one parser node to the plain row shape consumed by the prelude.
fn parsed_node(context: &mut Context, doc: &CoreDocument, id: NodeId) -> Result<JsValue, JsError> {
    let Some(node) = doc.node(id) else {
        return Ok(JsValue::null());
    };
    let kind = match node.kind {
        NodeKind::Document => 9,
        NodeKind::Element => 1,
        NodeKind::Text => 3,
        NodeKind::Comment => 8,
        NodeKind::Doctype => 10,
    };
    let attrs = JsArray::new(context)?;
    for (name, value) in &node.attrs {
        let pair = JsArray::new(context)?;
        pair.push(js_string!(doc.atom(*name).to_string()), context)?;
        pair.push(js_string!(value.clone()), context)?;
        attrs.push(pair, context)?;
    }
    let children = JsArray::new(context)?;
    for child in doc.children(id) {
        children.push(parsed_node(context, doc, child)?, context)?;
    }
    let mut row = ObjectInitializer::new(context);
    row.property(js_string!("kind"), kind as u32, Attribute::all())
        .property(
            js_string!("tag"),
            js_string!(doc.atom(node.tag).to_string()),
            Attribute::all(),
        )
        .property(
            js_string!("text"),
            js_string!(node.data.clone()),
            Attribute::all(),
        )
        .property(js_string!("attrs"), attrs, Attribute::all())
        .property(js_string!("children"), children, Attribute::all());
    Ok(row.build().into())
}

/// Build the forgiving decoder used by `atob`. Browsers accept unused trailing bits, so the
/// default strict trailing-bit check is deliberately turned off; padding is normalized below.
fn base64_decoder() -> GeneralPurpose {
    GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    )
}

/// Decode the HTML "forgiving-base64" input accepted by `atob`.
///
/// ASCII whitespace is ignored. Padding is optional, but it is only accepted as the final one or
/// two characters of a four-character quantum; embedded or misplaced `=` characters are errors.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let compact: String = input
        .chars()
        .filter(|character| !matches!(character, ' ' | '\t' | '\n' | '\u{000c}' | '\r'))
        .collect();
    let mut encoded = compact.into_bytes();
    if encoded.len().is_multiple_of(4) && encoded.last() == Some(&b'=') {
        encoded.pop();
        if encoded.last() == Some(&b'=') {
            encoded.pop();
        }
    }
    if encoded.len() % 4 == 1
        || encoded
            .iter()
            .any(|byte| !byte.is_ascii_alphanumeric() && !matches!(*byte, b'+' | b'/'))
    {
        return None;
    }
    while !encoded.len().is_multiple_of(4) {
        encoded.push(b'=');
    }
    base64_decoder().decode(encoded).ok()
}

/// Turn a failed base64 operation into the same named exception a browser gives the page.
fn invalid_character(context: &mut Context, message: &str) -> JsError {
    let constructor = context
        .global_object()
        .get(js_string!("DOMException"), context);
    if let Ok(constructor) = constructor {
        if let Some(function) = constructor.as_object() {
            if let Ok(error) = function.call(
                &JsValue::undefined(),
                &[
                    js_string!(message).into(),
                    js_string!("InvalidCharacterError").into(),
                ],
                context,
            ) {
                return JsError::from_opaque(error);
            }
        }
    }
    // The prelude installs DOMException before any page script can call these functions. This
    // fallback keeps the native useful during realm setup without panicking if that invariant breaks.
    JsError::from_opaque(js_string!("InvalidCharacterError").into())
}

/// Decode a base64 string into a JavaScript binary string (one UTF-16 code unit per byte).
fn atob_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let input = args.first().cloned().unwrap_or_else(JsValue::undefined);
    let input = input.to_string(context)?.to_std_string_lossy();
    let Some(bytes) = decode_base64(&input) else {
        return Err(invalid_character(
            context,
            "The string to be decoded is not correctly encoded.",
        ));
    };
    let output: String = bytes.into_iter().map(char::from).collect();
    Ok(js_string!(output).into())
}

/// Encode a JavaScript binary string, rejecting code points outside the Latin-1 byte range.
fn btoa_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let input = args.first().cloned().unwrap_or_else(JsValue::undefined);
    let input = input.to_string(context)?.to_std_string_lossy();
    let mut bytes = Vec::with_capacity(input.len());
    for character in input.chars() {
        let value = character as u32;
        if value > 255 {
            return Err(invalid_character(
                context,
                "The string to be encoded contains characters outside of the Latin1 range.",
            ));
        }
        bytes.push(value as u8);
    }
    Ok(js_string!(STANDARD.encode(bytes)).into())
}

/// Hash a JavaScript array of byte values for Web Crypto's SHA-256 operation.
///
/// The prelude turns an `ArrayBuffer` or an array view into this ordinary array before crossing
/// the native boundary. Keeping the conversion here in JavaScript also makes the native function
/// useful to tests without having to expose Boa's typed-array internals.
fn sha256_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let Some(object) = args.first().and_then(JsValue::as_object) else {
        return Err(JsError::from_opaque(
            js_string!("SHA-256 wants an array of bytes").into(),
        ));
    };
    let input = JsArray::from_object(object.clone())?;
    let length = input.length(context)?;
    if length > 1_048_576 {
        return Err(JsError::from_opaque(
            js_string!("SHA-256 input is too large").into(),
        ));
    }
    let mut bytes = Vec::with_capacity(length as usize);
    for index in 0..length {
        let value = input.at(index as i64, context)?;
        let byte = value
            .as_number()
            .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 255.0 && n.fract() == 0.0)
            .map(|n| n as u8)
            .ok_or_else(|| {
                JsError::from_opaque(js_string!("SHA-256 wants an array of bytes").into())
            })?;
        bytes.push(byte);
    }
    let digest = crate::crypto::sha256(&bytes);
    let output = JsArray::new(context)?;
    for byte in digest {
        output.push(JsValue::from(byte), context)?;
    }
    Ok(output.into())
}

/// Fill a bounded byte array from the operating system's random source.
///
/// The prelude uses this for Web Crypto's `getRandomValues` and `randomUUID`; it deliberately does
/// not substitute `Math.random`, which is not a cryptographic random source. Web Crypto limits one
/// call to 65,536 bytes, and keeping that limit here also bounds the allocation and JS array.
fn random_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let length = ordinal(args, 0) as usize;
    if length > 65_536 {
        return Err(JsError::from_opaque(
            js_string!("getRandomValues wants at most 65536 bytes").into(),
        ));
    }
    let mut bytes = vec![0u8; length];
    getrandom::fill(&mut bytes).map_err(|error| {
        JsError::from_opaque(
            js_string!(format!("operating system randomness failed: {error}")).into(),
        )
    })?;
    let values = JsArray::new(context)?;
    for byte in bytes {
        values.push(JsValue::from(byte), context)?;
    }
    Ok(values.into())
}

/// `document.createElement(tag)` — a number, and nothing else.
///
/// The element is not made here. A node id comes out of the document's own vector, and the engine is
/// the one holding it, so all this realm can do is invent a number of its own and say later what the
/// element was to be. Counting is downward from [`MADE_NEXT`] and stops at [`MADE_FROM`], which is
/// far enough from the document's own ids that the two can never be confused for one another.
fn make_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let Some(host) = host(context) else {
        return Ok(JsValue::from(MADE_NEXT));
    };
    let id = host.borrow_mut().made;
    // Stopped rather than wrapped: running past the bottom would hand out [`NO_NODE`], which is the
    // parent no element has, and a page that has made a million elements has other problems.
    host.borrow_mut().made = id.saturating_sub(1).max(MADE_FROM);
    Ok(JsValue::from(id))
}

/// Mark a script element produced by the HTML fragment parser as already started.
fn script_seen_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    push(context, Effect::ScriptSeen(ordinal(args, 0)));
    Ok(JsValue::undefined())
}

/// An element the page has made is going somewhere, so the document is told what it is.
///
/// This is the moment an element stops being a description and becomes a node — which is why an
/// element made and never put anywhere never reaches the document at all, and costs it nothing.
fn build_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    invalidate_rows(context);
    let temp = ordinal(args, 0);
    let words = args.get(1).map(|v| v.to_boolean()).unwrap_or(false);
    let tag = arg(args, 2, context).trim().to_ascii_lowercase();
    let text = arg(args, 3, context);
    let comment = args.get(4).map(|v| v.to_boolean()).unwrap_or(false);
    push(
        context,
        Effect::Create {
            temp,
            tag,
            words,
            comment,
            text,
        },
    );
    Ok(JsValue::undefined())
}

/// `parent.appendChild(child)`, and `insertBefore` with a sibling to go in front of.
///
/// `before` is `undefined` for an append, which is the ordinary case and the one worth not making a
/// caller spell out. Every number may be one this realm invented on an earlier line of the same
/// script; the engine answers those from what it has just built.
fn put_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let parent = ordinal(args, 0);
    let child = ordinal(args, 1);
    let before = match args.get(2) {
        Some(value) if !value.is_undefined() && !value.is_null() => Some(ordinal(args, 2)),
        _ => None,
    };
    invalidate_rows(context);
    push(
        context,
        Effect::Put {
            parent,
            child,
            before,
        },
    );
    Ok(JsValue::undefined())
}

/// `parent.removeChild(child)`.
fn take_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let parent = ordinal(args, 0);
    let child = ordinal(args, 1);
    invalidate_rows(context);
    push(context, Effect::Take { parent, child });
    Ok(JsValue::undefined())
}

/// `el.textContent = …`.
fn words_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let text = arg(args, 1, context);
    invalidate_rows(context);
    push(context, Effect::Text { node, text });
    Ok(JsValue::undefined())
}

/// `el.innerHTML = …`.
fn html_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let html = arg(args, 1, context);
    invalidate_rows(context);
    push(context, Effect::Html { node, html });
    Ok(JsValue::undefined())
}

/// `el.setAttribute(name, value)`, and `className` and `id`, which are attributes underneath.
///
/// The name is lowercased here rather than in the prelude, because an HTML document lowercases
/// attribute names and a page asking for `HREF` is not asking for a different attribute.
fn mark_native(_t: &JsValue, args: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let name = arg(args, 1, context).to_ascii_lowercase();
    let value = arg(args, 2, context);
    invalidate_row(context, node);
    push(context, Effect::SetAttr { node, name, value });
    Ok(JsValue::undefined())
}

/// `el.removeAttribute(name)`.
fn unmark_native(
    _t: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> Result<JsValue, JsError> {
    let node = ordinal(args, 0);
    let name = arg(args, 1, context).to_ascii_lowercase();
    invalidate_row(context, node);
    push(context, Effect::RemoveAttr { node, name });
    Ok(JsValue::undefined())
}

/// What the elements the page made have become, as a flat list of pairs: the number this realm
/// invented, then the node the document gave it.
///
/// This is the answer to a question the realm cannot ask while a script is running, because the
/// engine is the one waiting on the script. It arrives on the next page rather than the one that
/// asked for it, and the prelude moves the handles it handed out onto the nodes they became.
fn adopted_native(_t: &JsValue, _a: &[JsValue], context: &mut Context) -> Result<JsValue, JsError> {
    // Only the pairs are needed here. In particular, do not clone the whole element snapshot on
    // every request just to move a newly made node's listeners to its real id.
    let adopted = host(context)
        .map(|host| host.borrow().page.adopted.clone())
        .unwrap_or_default();
    let out = JsArray::new(context)?;
    for (temp, real) in &adopted {
        out.push(JsValue::from(*temp), context)?;
        out.push(JsValue::from(*real), context)?;
    }
    Ok(out.into())
}

/// The window, as far as a page is concerned — kept in a file of its own so that it is written, and
/// read, as the JavaScript it is.
///
/// What is *not* in it matters as much as what is. Fragment writes through `innerHTML` are parsed
/// by the engine, but other unsupported APIs and attributes still answer `not a function` rather
/// than a stub that answers `null` and leaves the page believing its markup had landed. What *is*
/// here is the tree a page can build — `createElement`, `appendChild` and the rest
/// — and the one thing built to say so out loud is a selector this engine cannot read, which throws
/// rather than returning the empty list it cannot honestly mean.
///
/// Reading the document and listening for what happens to it are two different things, and only the
/// first of them is a snapshot: elements take listeners and the engine hands events to them. What a
/// page can hear is still limited by what the engine can say happened — a click and a key press — and
/// not by anything the prelude declined to write.
const PRELUDE: &str = include_str!("prelude.js");
const MESSAGE_CODEC: &str = include_str!("message_codec.js");
const WORKER_PRELUDE: &str = include_str!("worker_prelude.js");
