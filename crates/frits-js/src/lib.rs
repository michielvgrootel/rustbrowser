//! Script: a realm the engine answers for.
//!
//! A page's `<script>` runs here, in a [Boa](boa_engine) realm with the objects a script reaches
//! for first — `console`, `location`, `URL`, `URLSearchParams`, `document.cookie`, `setTimeout`, and the
//! document's own elements to read *and write* — and nothing else. What is not here answers for itself:
//! a script that reaches for an unsupported API gets `not a function` back as a console line rather
//! than a broken page, because *this page wanted something this engine does not have* is a fact worth
//! reporting, and silently doing nothing is how a page ends up blank with no explanation anywhere.
//!
//! ## What a script can do to the document
//!
//! [`Page::elements`] carries the whole document in data — one [`Element`] per element, in document
//! order, with its tag, `id`, classes, attributes, text and place in the tree — and the prelude
//! arranges that table into `document.getElementById`, `querySelector` and element objects with
//! `textContent` on them. The one part of it that is not the page as written is where the reader stands
//! among a field's words, [`Element::selection`], which comes and goes with the keyboard — and is the
//! reason the realm is handed the document afresh with every request rather than reading it once. It is a
//! snapshot rather than a handle, and that is not a shortcut: a script writes to the document by
//! naming what it wants changed, and the change comes back as an [`Effect`] for the engine to carry
//! out, so the snapshot is still the one that can cross a thread. What a page writes is visible to
//! the script that wrote it at once — see [`Page::adopted`] for how an element a page has just made
//! comes back to it as a node.
//!
//! ## What a page hears when something happens
//!
//! A button pressed, that button released, the click when the two land on one and the same element, a
//! key pressed and let go while the document or one element inside it had the keyboard, the keyboard
//! itself moving from one element to another — which is two tellings, one to the element that lost it and
//! one to the element that gained it — and what a field holds changing, told to the field once the words
//! are in it: those are the things the engine can say have happened, and each
//! arrives as an [`Event`] naming the element it happened to.
//! Everything after that is the page's doing and happens inside the realm — who has a listener, in what
//! order the element and the elements around it are told, what one of them throwing costs the rest —
//! because a listener is a function, and a function cannot cross to another thread to be called.
//!
//! The one thing the engine has to learn back is whether the page objects to what the event would
//! ordinarily do, and that arrives as an [`Effect::PreventDefault`] among the run's other effects: a
//! press the page refused leaves the keyboard with whoever had it, a link the page refused stays where it
//! is, and a `Tab` it refused does not move the focus ring. What the engine does not have to know is *who*
//! is listening — the realm keeps the listeners, so no element's table carries them and no answer is owed
//! in the middle of a script.
//!
//! The keyboard's own two tellings are the exception, and are shaped by one decision: they arrive once the
//! ring has already moved, because the press or key that moved it was itself refused or allowed a moment
//! earlier. A page cannot be asked to approve the move twice, so [`Event::cancelable`] is false for them
//! and [`Event::bubbles`] is false with it — as they are in a DOM, and for the same reason.
//!
//! ## What a script does to the world comes out as data
//!
//! [`Runtime::run`] answers with an [`Outcome`]: the value the script evaluated to and the
//! [`Effect`]s it had — a line for the console, a cookie for the jar, an address to navigate to, a
//! timer to arm or cancel. The engine applies them in its own terms. That boundary is what keeps
//! this a stage of the pipeline rather than a second engine: nothing here names a URL, a socket or
//! a DOM node, and a test can say exactly what a script did without any of them.
//!
//! ## Why the realm has a thread of its own
//!
//! A Boa realm is full of non-atomic reference counts, so it is not `Send`, while
//! [`EngineBackend`] is — the shell is allowed to move an engine between threads. Holding the realm
//! inside the engine would break one of those two, so the realm runs on a thread and the two ends
//! pass requests and outcomes. It is the same shape as the fetch client's thread in `frits-net`, and
//! it is why `pump` can answer without owning a garbage collector.
//!
//! What that costs is worth saying plainly: a script that never returns holds its thread, and the
//! tab with it, exactly as a real browser's tab hangs. There is no interrupt and no watchdog here.
//! A script that *panics* the realm instead is survivable: the panic is caught and answered, and
//! the next [`Runtime::open`] builds a fresh realm, so one bad page cannot take the browser with it.
//!
//! [`EngineBackend`]: frits_core::engine::EngineBackend

use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use frits_core::dom::Quirks;
use frits_core::engine::{ConsoleLevel, Modifiers};
use frits_css::MediaCtx;

mod computed;
mod crypto;
mod geometry;
mod module;
mod realm;

/// Which Web Storage area a mutation belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageArea {
    /// Profile-wide storage, shared by tabs with the same origin.
    Local,
    /// Storage belonging to this tab alone.
    Session,
}

/// The kind of DOM change in a [`Mutation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationKind {
    ChildList,
    Attributes,
    CharacterData,
}

/// A DOM change, with the node ids and old value needed to build a `MutationRecord` in the realm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutation {
    pub kind: MutationKind,
    pub target: u32,
    pub added_nodes: Vec<u32>,
    pub removed_nodes: Vec<u32>,
    pub previous_sibling: Option<u32>,
    pub next_sibling: Option<u32>,
    /// Parent-first ancestor ids captured when the mutation happened.
    pub ancestors: Vec<u32>,
    /// The realm write tag used to acknowledge a synchronous journal entry.
    pub tag: Option<u32>,
    pub attribute_name: Option<String>,
    pub old_value: Option<String>,
}

/// One imported module specifier, with the address of the module that requested it.
///
/// The engine resolves `referrer` and `specifier` before fetching anything. Keeping the raw pair
/// here means the realm never needs a URL parser or a network client.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleRequest {
    pub referrer: String,
    pub specifier: String,
    /// Import attributes, sorted by key as Boa supplies them.
    pub attributes: Vec<(String, String)>,
}

/// A source answer for one module URL, optionally answering one raw import request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleSource {
    pub url: String,
    pub text: String,
    /// A transport, HTTP, or URL failure. `None` means the text is a successful answer.
    pub error: Option<String>,
    /// The import request this answer resolves, or `None` for a script's root module.
    pub request: Option<ModuleRequest>,
}

impl ModuleSource {
    pub fn new(
        url: impl Into<String>,
        text: impl Into<String>,
        request: Option<ModuleRequest>,
    ) -> Self {
        ModuleSource {
            url: url.into(),
            text: text.into(),
            error: None,
            request,
        }
    }

    pub fn failure(
        url: impl Into<String>,
        error: impl Into<String>,
        request: Option<ModuleRequest>,
    ) -> Self {
        ModuleSource {
            url: url.into(),
            text: String::new(),
            error: Some(error.into()),
            request,
        }
    }
}

/// The result of one asynchronous `XMLHttpRequest` or `fetch`, rendered for the realm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XhrResponse {
    pub status: u16,
    pub body: String,
    /// HTTP response headers in their wire-like `name: value` form.
    pub headers: String,
    /// A transport or URL error; an HTTP error status is not a transport error.
    pub error: Option<String>,
}

/// A WebSocket payload crossing a realm boundary. Binary data is bytes, not a UTF-8 lossy string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketData {
    Text(String),
    Binary(Vec<u8>),
}

/// One event produced by a WebSocket transport thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketEvent {
    Open {
        protocol: String,
    },
    Message {
        data: SocketData,
    },
    /// The transport accepted a send and wrote its frame; `bytes` is the payload size.
    Sent(usize),
    Error(String),
    Close {
        code: u16,
        reason: String,
    },
}

/// The credential mode attached to an asynchronous HTTP request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HttpCredentials {
    /// Send and accept cookies for every origin.
    #[default]
    Include,
    /// Send and accept cookies only for the initiator's origin.
    SameOrigin,
    /// Send no cookies and accept no response cookies.
    Omit,
}

/// What the page asked the world to do, as data the engine can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// `console.log` and friends, already rendered to text.
    Console { level: ConsoleLevel, text: String },
    /// An asynchronous `XMLHttpRequest` or `fetch`: the engine performs it on its fetch worker.
    HttpRequest {
        id: u32,
        method: String,
        url: String,
        body: String,
        headers: Vec<(String, String)>,
        credentials: HttpCredentials,
    },
    /// Start a classic dedicated Worker. The engine fetches `url` before starting its realm.
    WorkerStart { id: u32, url: String },
    /// Send an already encoded structured-clone message to a Worker or from one to its creator.
    WorkerPost { id: u32, data: String },
    /// Stop a dedicated Worker and discard any work still queued for it.
    WorkerTerminate(u32),
    /// Open a WebSocket transport. Protocol names are already validated by the prelude.
    WebSocketStart {
        id: u32,
        url: String,
        protocols: Vec<String>,
    },
    /// Send one text or binary WebSocket message.
    WebSocketSend { id: u32, data: SocketData },
    /// Begin the WebSocket closing handshake.
    WebSocketClose { id: u32, code: u16, reason: String },
    /// `document.cookie = "…"`, the string as the page wrote it. The jar decides what it means.
    Cookie(String),
    /// `Storage.setItem`: store a string under a key in one Web Storage area.
    StorageSet {
        area: StorageArea,
        key: String,
        value: String,
    },
    /// `Storage.removeItem`: remove a key when it exists.
    StorageRemove { area: StorageArea, key: String },
    /// `Storage.clear`: empty one Web Storage area for the current origin.
    StorageClear { area: StorageArea },
    /// `location.href = …`, `assign`, `replace`, or `location = …`. The address is **raw**: the
    /// engine resolves it against the document, because that is where the base URL lives.
    Navigate(String),
    /// A same-document `history.pushState` or `history.replaceState`. `state` is JSON so it can
    /// cross the realm thread without carrying a Boa value; the engine stores it with the entry.
    HistoryNavigate {
        url: String,
        state: String,
        replace: bool,
    },
    /// `history.go`, `back`, or `forward`; the engine moves its existing per-tab list.
    HistoryGo(isize),
    /// `location.reload()`.
    Reload,
    /// Tag the next DOM effect so the realm can acknowledge its synchronous journal entry.
    MutationTag(u32),
    /// Whether any `IntersectionObserver` or `ResizeObserver` has a target. The engine uses this
    /// to avoid a realm round trip on every pump for pages that never observe geometry.
    IntersectionWatch(bool),
    /// `Element.scrollIntoView`: align the element's layout box in the document scroller.
    /// `block` and `inline` are the normalized `start`, `center`, `end`, or `nearest` keywords.
    ScrollIntoView {
        node: u32,
        block: String,
        inline: String,
    },
    /// Arm a timer. `every` marks an interval, which the engine re-arms rather than drops.
    /// `source` is what to run when it comes due — the realm writes `__fritsFire(id)` — and running
    /// it is all the engine has to do: the callback itself stays in the realm's own registry, so
    /// no function, closure or Boa value ever crosses here.
    Arm {
        id: u32,
        delay_ms: u64,
        every: bool,
        source: String,
    },
    /// A timer the page called off.
    Cancel(u32),
    /// `document.title = …`: give the tab this name.
    Title(String),
    /// `event.preventDefault()`: the page will do what this event was heading for instead of the
    /// engine doing it. Nothing else can say this, and nothing outside the run of a dispatched event
    /// reads it — there is no default action to refuse at any other moment.
    PreventDefault,
    /// `document.createElement(tag)`: make an element that is not in the document yet.
    ///
    /// `temp` is the number the realm invented for it, and it is the engine's to answer for: the
    /// document hands out node ids of its own, so the realm cannot guess which node this became.
    /// [`Page::adopted`] is how the answer gets back.
    ///
    /// An element made and never put anywhere is never built at all, which is the point — a page
    /// that makes ten thousand elements and attaches one hundred should not leave ninety-nine
    /// hundred of them in the document, findable by `getElementById` and invisible to everything
    /// else. The realm therefore holds what the element was made to be and only speaks of it once
    /// something is being done with it.
    Create {
        temp: u32,
        /// The tag, lowercased. Meaningless for a text node, which has none.
        tag: String,
        /// Whether this is a run of words rather than an element. A text node has no tag and no
        /// children, and the document keeps the two as different kinds of node — which is why this
        /// says which it is rather than leaving the engine to guess from an empty tag.
        words: bool,
        /// Whether this is a comment rather than a text node. Comments have the same detached
        /// creation path but a different node kind and must not be cloned as words.
        comment: bool,
        /// What the node holds: the words of a text node, or what `textContent` was set to before
        /// an element went anywhere. Empty means nothing was written.
        text: String,
    },
    /// Mark a script element created by an HTML fragment parser as already started.
    ///
    /// Scripts written by `innerHTML` or `createContextualFragment` are inert when inserted;
    /// dynamically created script elements do not take this path.
    ScriptSeen(u32),
    /// `parent.appendChild(child)`, `insertBefore` and `replaceChild`: put a node into a parent.
    ///
    /// `before` is `None` for an append and names the sibling an insert goes in front of. Every
    /// number here may be one the realm invented on an earlier line of the same script, which the
    /// engine answers from what it has just built rather than from the document it was handed.
    Put {
        parent: u32,
        child: u32,
        before: Option<u32>,
    },
    /// `parent.removeChild(child)`: take a node out. The subtree goes with it, and the node is not
    /// freed — this engine has no garbage collector for a document, and a detached subtree that
    /// nothing can reach is not worth a sweep of every page to find out.
    Take { parent: u32, child: u32 },
    /// `el.textContent = …`: every child of `node` goes, and one text node of `text` takes their
    /// place. Writing the empty string leaves the element with nothing inside it rather than with
    /// an empty text node, which is what makes `el.textContent = ''` a way to empty an element.
    Text { node: u32, text: String },
    /// `el.innerHTML = …`: parse a fragment and replace the element's children.
    Html { node: u32, html: String },
    /// `el.setAttribute(name, value)`, and the `className` and `id` that are attributes underneath
    /// all along.
    SetAttr {
        node: u32,
        name: String,
        value: String,
    },
    /// `el.removeAttribute(name)`. The only way to say the opposite of a flag attribute, `checked`
    /// and `selected` meaning *present*.
    RemoveAttr { node: u32, name: String },
}

/// Something the engine knows happened to the page, and which element it happened to.
///
/// The engine is the only author of these input events: nothing a script does moves a pointer or a
/// keyboard. Page-created events are dispatched inside the realm and are not part of this enum. That
/// is what makes the list short and worth listing — every event in it is something that genuinely
/// happened to the page, and there is no half-second where the engine has invented a gesture on its
/// behalf.
///
/// The engine's say in what follows lasts exactly as long as it takes to hear back whether the page
/// objects; everything else, from the order the listeners go off in to what a throwing handler costs
/// the next one, is the realm's. See [`Runtime::dispatch`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The button went down. A press is its own happening and not the first half of a click: it is what
    /// a page watching the pointer rather than the reader wants, and it is the moment the keyboard would
    /// ordinarily change hands — which is why a press a page refuses leaves the keyboard where it was.
    MouseDown {
        /// The frontmost element under the pointer, or [`NO_NODE`] when the press landed on the canvas
        /// behind the page and so belongs to the document.
        target: u32,
        /// Where the pointer is, in the window's own coordinates — what `clientX` and `clientY`
        /// report, with no further arithmetic anywhere.
        x: f64,
        y: f64,
        /// Which button, in the numbering every shell arrives with: `0` is the one that means this.
        button: u8,
    },
    /// The button came back up, wherever it had gone down. The press is what decides whether a click
    /// follows; the release is told where it happened, because that is where the pointer was when the
    /// reader let go. Refusing one holds off nothing, a release having no action of the engine's riding
    /// on it — the navigating belongs to the click.
    MouseUp {
        /// As in [`Event::MouseDown`]: the element under the pointer as the button was let go.
        target: u32,
        x: f64,
        y: f64,
        button: u8,
    },
    /// A press and a release on one and the same element — which is what a click is, and the reason
    /// dragging off a link and letting go is not one.
    Click {
        /// The frontmost element under the pointer, which is the target the DOM would name: a text
        /// node's click belongs to the element holding the text.
        target: u32,
        x: f64,
        y: f64,
        button: u8,
    },
    /// A key pressed while the document, or one element inside it, had the keyboard.
    KeyDown {
        /// The element that had the keyboard, or [`NO_NODE`] when nothing did and the key belongs to
        /// the document itself.
        target: u32,
        /// The named key (`"Enter"`, `"Tab"`) or the single character the key produced.
        key: String,
        /// The physical code, when the shell knows it. Empty is the honest answer when it does not.
        code: String,
        /// Which keys were held down with it.
        mods: Modifiers,
    },
    /// The same key coming back up, told to whatever holds the keyboard. It is reported because a shell
    /// hears it — the window says so, and nothing here has to invent the release — and it is the one
    /// telling that holds nothing off: there is no caret to move and nothing to submit, so the only
    /// default an engine that writes no text can give away is the release going back to the window.
    KeyUp {
        /// As in [`Event::KeyDown`]: the element holding the keyboard, or [`NO_NODE`] when nothing does.
        target: u32,
        /// The key being let go and the code it was named by, as the press reported them.
        key: String,
        code: String,
        /// What was held down with it — the state after the release rather than the one during it, which
        /// is why the release of a shift key reports no shift.
        mods: Modifiers,
    },
    /// The keyboard has just left an element. This one is told *after* the ring has moved rather than
    /// before, because the move is not the page's to approve: a press, a `Tab` or an `Escape` did it, and
    /// each of those the page was already asked about. What is told here is that the ring is somewhere
    /// else now, which is what a page validating a field or dismissing its own tooltip needs to hear.
    Blur {
        /// The element that has lost the keyboard. There is always one: an element that never had it is
        /// not being told it has lost it.
        target: u32,
        /// The element that has taken the keyboard, or [`NO_NODE`] when nothing has — which is what
        /// `Escape` and a press on bare canvas leave behind.
        related: u32,
    },
    /// The keyboard has just come to an element, told to the element holding it now. The pairing with
    /// [`Event::Blur`] is the DOM's own and not a convenience: the one that lost the keyboard is told
    /// first, and each names the other as its `relatedTarget`.
    Focus {
        /// The element that has taken the keyboard, which is the one now wearing the ring.
        target: u32,
        /// The element that gave it up, or [`NO_NODE`] when the keyboard came from nowhere — the first
        /// `Tab` into a page that had no focus.
        related: u32,
    },
    /// What a field holds has changed, told to the field after the change is already in the document —
    /// the third telling that arrives after the fact, and the reason it carries no new words: a page
    /// reads them off the element, which is where they were written before this was sent. This is what
    /// a page validating as the reader types, or completing a search box from, is waiting to hear; a
    /// `keydown` is too early, being a key rather than a change.
    Input {
        /// The control that changed: a text field or a `<textarea>` whose words are new, or a checkbox, a
        /// radio or a `<select>` whose state the reader just settled — in which case [`Event::Change`]
        /// follows it.
        target: u32,
    },
    /// A choice the reader settles has been settled — a box ticked or un-ticked, one button of a group
    /// chosen over the others, one option of a list standing where another wore the mark — told after the
    /// change is in the document, like [`Event::Input`].
    ///
    /// A DOM sends both `input` and `change` for these controls, and sends them in that order: the first
    /// says the state moved, this one says the reader has finished moving it. Both are
    /// told here because pages listen for either — a form that redraws its totals on `input` and a form
    /// that sends itself on `change` are the same page's work — and a page listening only for the second
    /// would sit silent.
    Change {
        /// The control whose settled state moved: a checkbox, a radio, or the `<select>` whose option the
        /// reader left the mark on — never a field one writes in, which has [`Event::Input`] and no
        /// `change` of its own until it loses the keyboard.
        target: u32,
    },
    /// The reader asked a form to send its words: `Enter` in one of its fields or a press of its submit
    /// button, both of which are this one telling, and told to the `<form>` rather than to the control
    /// that moved — which is whose name and value ride along with the rest.
    ///
    /// It is the one telling here that the engine waits on. Every other is either told after the thing
    /// has already happened or refuses only the engine's own small piece of it; a submission is the whole
    /// of what the reader asked for, and a page that runs its own validation, or its own request, or its
    /// own idea of what the words mean takes the navigation by refusing this.
    Submit {
        /// The `<form>` being sent, whether the reader pressed its button or typed `Enter` into a field
        /// standing inside it.
        target: u32,
    },
    /// An external script finished loading and running. The target is the script element, not the
    /// window's document-level `load` event.
    ScriptLoad { target: u32 },
    /// An external script could not be fetched or decoded. The target is the script element.
    ScriptError { target: u32 },
    /// An image finished fetching and decoding. The target is the image element.
    ImageLoad { target: u32 },
    /// An image could not be fetched or decoded. The target is the image element.
    ImageError { target: u32 },
}

impl Event {
    /// What kind of happening this is, in the name a page compares against — the `type` of the event the
    /// realm is handed, and the only place that name is settled.
    pub fn kind(&self) -> &'static str {
        match self {
            Event::MouseDown { .. } => "mousedown",
            Event::MouseUp { .. } => "mouseup",
            Event::Click { .. } => "click",
            Event::KeyDown { .. } => "keydown",
            Event::KeyUp { .. } => "keyup",
            Event::Blur { .. } => "blur",
            Event::Focus { .. } => "focus",
            Event::Input { .. } => "input",
            Event::Change { .. } => "change",
            Event::Submit { .. } => "submit",
            Event::ScriptLoad { .. } | Event::ImageLoad { .. } => "load",
            Event::ScriptError { .. } | Event::ImageError { .. } => "error",
        }
    }

    /// The element this happened to, or [`NO_NODE`] when the document itself is the one it happened to.
    pub fn target(&self) -> u32 {
        match self {
            Event::MouseDown { target, .. }
            | Event::MouseUp { target, .. }
            | Event::Click { target, .. }
            | Event::KeyDown { target, .. }
            | Event::KeyUp { target, .. }
            | Event::Blur { target, .. }
            | Event::Focus { target, .. }
            | Event::Input { target, .. }
            | Event::Change { target, .. }
            | Event::Submit { target, .. }
            | Event::ScriptLoad { target, .. }
            | Event::ScriptError { target, .. }
            | Event::ImageLoad { target, .. }
            | Event::ImageError { target, .. } => *target,
        }
    }

    /// Whether this event travels out from the element it happened to to the elements written around it.
    ///
    /// The keyboard's two tellings do not, exactly as they do not in a DOM — which is worth a page knowing,
    /// because it is the reason `document.addEventListener('focus', …)` hears nothing while the same call
    /// listening in the capture phase hears everything. The pair that *does* travel, `focusin` and
    /// `focusout`, is not dispatched here; capture is what a delegated page has to work with.
    pub fn bubbles(&self) -> bool {
        !matches!(
            self,
            Event::Blur { .. }
                | Event::Focus { .. }
                | Event::ScriptLoad { .. }
                | Event::ScriptError { .. }
                | Event::ImageLoad { .. }
                | Event::ImageError { .. }
        )
    }

    /// Whether a page can hold off what this event was heading for by refusing it.
    ///
    /// Every event that arrives *before* the engine's answer to it is worth a refusal, which is most
    /// of them. The ones that come after the fact have nothing left to decline: the keyboard's two
    /// tellings, because the ring has already moved and the style is already redrawn, `input`, because
    /// the character is already in the field and the page can read it there, and `change`, because the
    /// reader has already settled the box and the tick is already on it. A DOM agrees on all four, and a
    /// refusal that changed nothing would be a worse answer than a page being told, by `cancelable`
    /// being false, that it cannot try.
    pub fn cancelable(&self) -> bool {
        !matches!(
            self,
            Event::Blur { .. }
                | Event::Focus { .. }
                | Event::Input { .. }
                | Event::Change { .. }
                | Event::ScriptLoad { .. }
                | Event::ScriptError { .. }
                | Event::ImageLoad { .. }
                | Event::ImageError { .. }
        )
    }
}

/// The loading state of one image element, as the engine has decoded it.
///
/// `src` is the resolved address of the current request, not the raw attribute. A missing or
/// invalid source is complete with no intrinsic size; a request still in flight is not complete.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageState {
    pub src: String,
    pub natural_width: u32,
    pub natural_height: u32,
    pub complete: bool,
}

/// One element of the document, as the engine has to say it: everything a script may read about
/// an element, and nothing it could use to change one.
///
/// The list of these in [`Page::elements`] *is* the document as far as a script can see it — every
/// element, in document order, elements only. Text has no row of its own; it arrives as the
/// `text` of the element it is inside, which is the whole of what a script can ask it for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Element {
    /// The engine's own handle for the node. Nothing here can do anything with it except tell one
    /// element from another, which is all it is used for.
    pub node: u32,
    /// The tag, lowercase as HTML stores it. `tagName` reads it back uppercased, as the DOM does.
    pub tag: String,
    /// The element this one sits in, or [`NO_NODE`] for the outermost element, whose parent is the
    /// document and so has no row to be found in.
    pub parent: u32,
    /// The elements inside this one, in document order — `children`, which is not `childNodes`.
    pub children: Vec<u32>,
    /// Every direct child, including text and comment nodes, for `childNodes`.
    pub child_nodes: Vec<u32>,
    /// DOM node type: 1 for an element, 3 for text, 8 for a comment, 9 for a document.
    /// Zero is treated as an element for compatibility with hand-written test rows.
    pub kind: u8,
    /// `id`, empty when the element carries none.
    pub id: String,
    /// `class`, already split the way HTML splits it.
    pub classes: Vec<String>,
    /// Every attribute the element carries, `id` and `class` among them, as the page wrote them — and, for
    /// the things a reader has since changed, as the engine has rewritten them: what a field holds is its
    /// `value` here, and the mark a checkbox or radio stands settled under is its `checked`. That is where a
    /// page's `value` and `checked` are read out of, which is what keeps the tick, the form's words and the
    /// page's own reading of a box four tellings of one state rather than four states to keep in step.
    pub attrs: Vec<(String, String)>,
    /// The text of the whole subtree — `textContent` — with the whitespace and line breaks the
    /// parser left in it, which is what makes `textContent.trim()` worth its keep.
    pub text: String,
    /// Where the reader's place stands among the words of the field that has the keyboard: the two
    /// ends of a choice, the lower first, counted in characters of the very words a page reads back as
    /// `value` — the two numbers it knows as `selectionStart` and `selectionEnd`, and equal when the
    /// reader is standing somewhere without choosing anything.
    ///
    /// The engine keeps a place for one element at a time, the field the keyboard is in, and gives
    /// this to no other row: a checkbox, a `<select>` and a paragraph have no place a caret could
    /// stand in. A field the keyboard is *not* in is answered by the realm rather than here, from
    /// the length of what it holds — which is the engine's own answer for a field nobody has
    /// written in, and where it puts a reader the moment they enter one.
    pub selection: Option<[u32; 2]>,
}

/// The parent no element has: the document node, which has no row because it is not an element.
pub const NO_NODE: u32 = u32::MAX;

/// Where the numbers the realm invents for elements it has made begin, counting *down*.
///
/// A page can make an element before anything has put it anywhere, and until it is put somewhere
/// there is no node for it to be: the document hands out ids of its own and the realm cannot know
/// the next one. So the realm counts down from just under [`NO_NODE`] instead, and the engine says
/// which node each of those became on the next page — see [`Page::adopted`].
///
/// The two never meet. A document's own ids are indices into its node vector and start at zero, so
/// telling them apart is a comparison against this bound rather than a question asked of anyone.
/// A million invented numbers is far more than one script makes, and a document large enough to
/// reach up here would have long since run out of memory doing it.
pub const MADE_FROM: u32 = u32::MAX - 1_000_000;

/// Whether `node` is a number the realm invented rather than one the document gave.
pub fn is_made(node: u32) -> bool {
    node >= MADE_FROM && node != NO_NODE
}

/// What the host knows about the page a script is about to run against.
///
/// Passed with every command rather than remembered, so the realm always answers with what the
/// engine believes *now*: a page that reads `document.cookie` after a navigation sees the cookies
/// of the page it is on, not of the one that set them.
#[derive(Clone, Debug, Default)]
pub struct Page {
    /// The document's address, as `location.href` should answer.
    pub url: String,
    /// What `document.cookie` should read: the jar's pairs for this address, `name=value` joined by
    /// `"; "`. `HttpOnly` ones are the engine's to leave out before they get here.
    pub cookie: String,
    /// Whether this document has a storage origin. Opaque origins such as `about:` and `data:`
    /// refuse both Web Storage areas with `SecurityError`.
    pub storage_available: bool,
    /// `localStorage` for the document's origin, snapshotted when this request starts.
    pub local_storage: BTreeMap<String, String>,
    /// `sessionStorage` for this tab and the document's origin, snapshotted with it.
    pub session_storage: BTreeMap<String, String>,
    /// `navigator.userAgent`, so a script that branches on it sees the request that was actually
    /// made rather than Boa's own.
    pub user_agent: String,
    /// The tab's name, which is what `document.title` reads.
    pub title: String,
    /// The rendering mode chosen from the document's doctype. Standards and almost-standards
    /// documents answer `CSS1Compat`; quirks documents answer `BackCompat`.
    pub quirks: Quirks,
    /// The current history entry's JSON state and the tab's entry count. The realm keeps the
    /// values optimistic within one script and refreshes them from this snapshot next time.
    pub history_state: String,
    pub history_length: usize,
    /// The viewport and media preferences the current page was laid out with. `matchMedia` and the
    /// window's dimensions are answers about this state, not values invented by the realm.
    pub media: MediaCtx,
    /// Viewport width, height, and scroll x/y in CSS pixels.
    pub viewport: [f64; 4],
    /// Element rectangles in layer coordinates as `[x, y, width, height]` pairs.
    pub rects: Vec<(u32, [f64; 4])>,
    /// Content-box rectangles for resize observation, in the same coordinates as `rects`.
    pub content_rects: Vec<(u32, [f64; 4])>,
    /// Per-element scroll extents as `[width, height]` pairs.
    pub scroll_sizes: Vec<(u32, [f64; 2])>,
    /// Decoded image state for every image node, including detached nodes made by a script.
    pub image_states: Vec<(u32, ImageState)>,
    /// The document's elements, in document order, as [`Element`] describes them. Empty for a tab
    /// that has no document — `about:blank` has no elements either.
    ///
    /// A script changes the document by naming what it wants changed rather than by reaching into
    /// this table and rewriting it, which is what keeps the table something that can cross a thread
    /// and keeps one answer to any question about what an element holds.
    ///
    /// The realm walks it once per request — the prelude is told to forget the document it was handed last
    /// time before every script, event and timer — so that a page reading a field mid-event gets the words
    /// and the reader's place as they are now. Nothing in a script can make it a moment out of date, and
    /// the engine may still have moved the document along between two of these.
    pub elements: Vec<Element>,
    /// A snapshot of every node, including text and detached nodes. Live selectors still use
    /// `elements` above; this separate view lets `childNodes`, cloning and mutation records name
    /// text nodes and nodes that have already been detached.
    pub node_rows: Vec<Element>,
    /// What the elements the page made have become, as pairs of the number the realm invented and the
    /// node id the document gave.
    ///
    /// The realm cannot know this itself. A node id comes out of the document's own vector, so the one
    /// number that says which node `document.createElement` made is a number only the engine has — and
    /// the engine cannot say it while the script is still running, because the engine is the one waiting
    /// on the script. So the answer travels the other way, on the next page rather than the one that
    /// asked for it, and the realm moves the handles it handed out onto the nodes they became.
    ///
    /// Without this a page could build a document and then lose it: `el` would still be the number it
    /// was made as, `el.textContent` would read out of a row that no longer exists, and the element
    /// the page is holding would be one the document has never heard of.
    pub adopted: Vec<(u32, u32)>,
}

/// A script's answer: what it said, what it did, and what it produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// Everything the script asked the host for, in the order it asked.
    pub effects: Vec<Effect>,
    /// The completion value, rendered for a person.
    pub value: String,
    /// The script's own failure — a syntax error, a thrown value. A page does not end here: the
    /// engine reports it and carries on with the document that parsed.
    pub error: Option<String>,
    /// Raw imports whose source has not been supplied yet. The engine fetches these and asks the
    /// realm to retry the module's loading phase.
    pub module_requests: Vec<ModuleRequest>,
    /// Whether module loading is waiting for those requests rather than failing.
    pub module_pending: bool,
}

impl Outcome {
    /// The one answer a lost realm thread can give, and the reason losing it is not a hang.
    fn gone() -> Self {
        Outcome {
            effects: Vec::new(),
            value: String::new(),
            error: Some("the script engine is gone".to_string()),
            ..Default::default()
        }
    }
}

/// One command for the realm thread, with the page it runs against.
#[derive(Clone, Debug)]
pub enum Request {
    /// A new document: build a fresh realm, dropping the last page's globals, timers and closures.
    Open { page: Arc<Page> },
    /// Run a `<script>` body. The source a timer armed comes back the same way.
    Run { source: String, page: Arc<Page> },
    /// Load, link, and evaluate a module root, supplying any newly arrived source answers.
    RunModule {
        root: ModuleSource,
        sources: Vec<ModuleSource>,
        page: Arc<Page>,
    },
    /// Run source and keep its value, for the shell's console and for tests.
    Evaluate { source: String, page: Arc<Page> },
    /// Something happened to the document. The realm decides which listeners hear it and in what
    /// order; the answer is an [`Outcome`] like any other run's, whose effects say whether the page
    /// objects to what the engine was about to do in response.
    Dispatch { event: Event, page: Arc<Page> },
    /// Check listener registration without sending a DOM snapshot. The answer is
    /// carried in `Outcome::value` as `1` or `0` because the realm channel has
    /// one response type for every request.
    HasListeners {
        kind: String,
        target: u32,
        bubbles: bool,
        /// Event path supplied by the engine, outermost first.
        path: Vec<u32>,
    },
    /// Check whether a mutation batch has a recipient. This is a lightweight realm query: it does
    /// not build or invalidate a DOM snapshot.
    HasMutationObservers,
    /// The engine applied a batch of DOM mutations. Deliver them to registered observers after the
    /// document snapshot has been updated.
    Mutate {
        mutations: Vec<Mutation>,
        page: Arc<Page>,
    },
    /// A network reply for an asynchronous `XMLHttpRequest` or `fetch`.
    XhrComplete {
        id: u32,
        response: XhrResponse,
        page: Arc<Page>,
    },
    /// Evaluate a classic Worker source in a fresh dedicated-worker global scope.
    WorkerOpen { source: String, page: Arc<Page> },
    /// Deliver one encoded message to a dedicated worker's `message` listeners.
    WorkerReceive { data: String, page: Arc<Page> },
    /// Deliver a Worker result or failure to the creator's `Worker` object.
    WorkerEvent {
        id: u32,
        data: Option<String>,
        error: Option<String>,
        page: Arc<Page>,
    },
    /// Deliver one transport event to the creator's `WebSocket` object.
    WebSocketEvent {
        id: u32,
        event: SocketEvent,
        page: Arc<Page>,
    },
    /// Close the thread.
    Quit,
}

/// The engine's end of the realm thread.
///
/// Every call is a round trip: the engine asks, the realm answers with an [`Outcome`]. `pump` must
/// not block, so the engine decides how often to ask — a script runs when its document arrives and
/// a timer when it comes due, and nothing is asked in between.
pub struct Runtime {
    to: Sender<Request>,
    from: Receiver<Outcome>,
    /// Cleared once the thread is lost, so the first failure is reported and later calls do not
    /// hand work to a thread that is not there.
    live: bool,
    worker: Option<JoinHandle<()>>,
}

impl Runtime {
    /// Start a realm thread. It holds no page until [`Runtime::open`].
    pub fn new() -> Runtime {
        let (to_tx, to_rx) = channel::<Request>();
        let (from_tx, from_rx) = channel::<Outcome>();
        let worker = thread::Builder::new()
            .name("frits-js".to_string())
            .spawn(move || realm::serve(to_rx, from_tx))
            .expect("a thread to run scripts in");
        Runtime {
            to: to_tx,
            from: from_rx,
            live: true,
            worker: Some(worker),
        }
    }

    /// A document arrived. The old page's realm — its globals, its held closures, whatever it was
    /// mid-way through — goes with it.
    pub fn open(&mut self, page: &Page) -> Outcome {
        self.open_shared(&Arc::new(page.clone()))
    }

    /// Open with an already shared snapshot, avoiding a deep copy of its DOM tables.
    pub fn open_shared(&mut self, page: &Arc<Page>) -> Outcome {
        self.ask(Request::Open {
            page: Arc::clone(page),
        })
    }

    /// Run one `<script>` body against `page`. A timer that came due comes back through here too,
    /// running the `source` its [`Effect::Arm`] named.
    pub fn run(&mut self, source: &str, page: &Page) -> Outcome {
        self.run_shared(source, &Arc::new(page.clone()))
    }

    /// Run with an already shared snapshot.
    pub fn run_shared(&mut self, source: &str, page: &Arc<Page>) -> Outcome {
        self.ask(Request::Run {
            source: source.to_string(),
            page: Arc::clone(page),
        })
    }

    /// Load and evaluate a module, returning any imports the engine still needs to fetch.
    pub fn run_module(
        &mut self,
        root: ModuleSource,
        sources: Vec<ModuleSource>,
        page: &Page,
    ) -> Outcome {
        self.run_module_shared(root, sources, &Arc::new(page.clone()))
    }

    /// Module evaluation with an already shared snapshot.
    pub fn run_module_shared(
        &mut self,
        root: ModuleSource,
        sources: Vec<ModuleSource>,
        page: &Arc<Page>,
    ) -> Outcome {
        self.ask(Request::RunModule {
            root,
            sources,
            page: Arc::clone(page),
        })
    }

    /// Run source and keep the value it produced.
    pub fn evaluate(&mut self, source: &str, page: &Page) -> Outcome {
        self.evaluate_shared(source, &Arc::new(page.clone()))
    }

    /// Evaluate with an already shared snapshot.
    pub fn evaluate_shared(&mut self, source: &str, page: &Arc<Page>) -> Outcome {
        self.ask(Request::Evaluate {
            source: source.to_string(),
            page: Arc::clone(page),
        })
    }

    /// Tell the page what just happened to it, and let its answer come back as effects.
    ///
    /// The engine has already settled what happened and to which element. Which listeners run, in what
    /// order the element and the elements around it are told, and what one of them throwing does to the
    /// rest all happen inside the realm, because a listener is a function and a function cannot leave
    /// the thread that made it — the same reason a timer's callback stays there and comes back as the
    /// source that fires it.
    ///
    /// What comes back is an [`Outcome`] like any other run's, with one effect in it that no other run
    /// can produce: [`Effect::PreventDefault`], the page's objection to what the event was heading for.
    /// That is the only part of an event the engine has to read, and reading it is the only reason this
    /// waits.
    pub fn dispatch(&mut self, event: &Event, page: &Page) -> Outcome {
        self.dispatch_shared(event, &Arc::new(page.clone()))
    }

    /// Dispatch with an already shared snapshot.
    pub fn dispatch_shared(&mut self, event: &Event, page: &Arc<Page>) -> Outcome {
        self.ask(Request::Dispatch {
            event: event.clone(),
            page: Arc::clone(page),
        })
    }

    /// Tell the realm about mutations the engine has already applied. The prelude queues records
    /// for its observers and schedules their callbacks as microtasks.
    pub fn mutate(&mut self, mutations: &[Mutation], page: &Page) -> Outcome {
        self.mutate_shared(mutations, &Arc::new(page.clone()))
    }

    /// Ask whether any listener can hear an engine resource event. This is a
    /// lightweight realm query: it does not build or invalidate a DOM snapshot.
    pub fn has_listeners(&mut self, event: &Event, path: &[u32]) -> bool {
        if !self.live {
            return false;
        }
        let outcome = self.ask(Request::HasListeners {
            kind: event.kind().to_string(),
            target: event.target(),
            bubbles: event.bubbles(),
            path: path.to_vec(),
        });
        // If the query itself fails, dispatch normally rather than silently
        // dropping an event because the optimization could not answer.
        outcome.error.is_some() || outcome.value == "1"
    }

    /// Ask whether a mutation batch has a recipient. Pending local records count too: the
    /// engine still has to send their acknowledgements even after an observer disconnects.
    /// A failed query is conservative and answers `true` so delivery is not lost.
    pub fn has_mutation_observers(&mut self) -> bool {
        let outcome = self.ask(Request::HasMutationObservers);
        outcome.error.is_some() || outcome.value == "1"
    }

    /// Deliver mutations with an already shared snapshot.
    pub fn mutate_shared(&mut self, mutations: &[Mutation], page: &Arc<Page>) -> Outcome {
        self.ask(Request::Mutate {
            mutations: mutations.to_vec(),
            page: Arc::clone(page),
        })
    }

    /// Deliver an asynchronous XHR reply to the realm that requested it.
    pub fn xhr_complete(&mut self, id: u32, response: XhrResponse, page: &Arc<Page>) -> Outcome {
        self.ask(Request::XhrComplete {
            id,
            response,
            page: Arc::clone(page),
        })
    }

    /// Evaluate classic Worker source in a fresh dedicated-worker realm.
    pub fn open_worker(&mut self, source: &str, page: &Page) -> Outcome {
        self.open_worker_shared(source, &Arc::new(page.clone()))
    }

    /// Worker startup with an already shared snapshot.
    pub fn open_worker_shared(&mut self, source: &str, page: &Arc<Page>) -> Outcome {
        self.ask(Request::WorkerOpen {
            source: source.to_string(),
            page: Arc::clone(page),
        })
    }

    /// Deliver an encoded message to a dedicated worker.
    pub fn receive_worker_message(&mut self, data: &str, page: &Page) -> Outcome {
        self.receive_worker_message_shared(data, &Arc::new(page.clone()))
    }

    /// Worker message delivery with an already shared snapshot.
    pub fn receive_worker_message_shared(&mut self, data: &str, page: &Arc<Page>) -> Outcome {
        self.ask(Request::WorkerReceive {
            data: data.to_string(),
            page: Arc::clone(page),
        })
    }

    /// Deliver a worker's encoded reply to its creator.
    pub fn worker_message_shared(&mut self, id: u32, data: &str, page: &Arc<Page>) -> Outcome {
        self.ask(Request::WorkerEvent {
            id,
            data: Some(data.to_string()),
            error: None,
            page: Arc::clone(page),
        })
    }

    /// Deliver a worker loading or execution failure to its creator.
    pub fn worker_error_shared(&mut self, id: u32, error: &str, page: &Arc<Page>) -> Outcome {
        self.ask(Request::WorkerEvent {
            id,
            data: None,
            error: Some(error.to_string()),
            page: Arc::clone(page),
        })
    }

    /// Deliver a WebSocket transport event to its creator.
    pub fn web_socket_event_shared(
        &mut self,
        id: u32,
        event: SocketEvent,
        page: &Arc<Page>,
    ) -> Outcome {
        self.ask(Request::WebSocketEvent {
            id,
            event,
            page: Arc::clone(page),
        })
    }

    /// True while the thread is answering. A shell that wants to say "scripts are not running"
    /// rather than nothing at all asks this once after a failure.
    pub fn is_alive(&self) -> bool {
        self.live
    }

    /// One round trip. A realm thread that has stopped answering is reported, not waited for.
    fn ask(&mut self, request: Request) -> Outcome {
        if !self.live || self.to.send(request).is_err() {
            self.live = false;
            return Outcome::gone();
        }
        match self.from.recv() {
            Ok(outcome) => outcome,
            Err(_) => {
                self.live = false;
                Outcome::gone()
            }
        }
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Runtime::new()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Asked politely first: the thread ends its loop and the join is instant. A page whose
        // script never returns would leave that request unread, and a browser closing a tab must
        // not wait for the page in it — so the thread is left to itself in that case.
        let _ = self.to.send(Request::Quit);
        if let Some(worker) = self.worker.take() {
            if worker.is_finished() {
                // A panic inside the realm was already turned into an `Outcome::error` for the
                // caller that was waiting; nothing left to say when the handle goes away.
                let _ = worker.join();
            } else {
                drop(worker);
            }
        }
    }
}
