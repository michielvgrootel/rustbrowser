//! Which form a control belongs to, and what sending it means.
//!
//! A field's words live in the document and go nowhere on their own. A form is what decides that they go
//! somewhere: to which address, with which of the controls around them sent along, and on which press of
//! a button. Layout and the caret each have their own notion of a control — what shows words, what a
//! caret may stand between — and none of those is the question a submission asks, which is mostly *which
//! of these has a name*. So that question is answered here, over the document as it stands at the moment
//! the reader asks, since a reader may have been typing until a moment ago and nothing here is worth
//! caching between one press and the next.
//!
//! What the answers are used for is the engine's: when a form is being sent, and where the address it
//! arrived with ends up. What they are asked about is HTML's, and where HTML's rule is finer than this
//! engine is, the note says so rather than leaving a page to find out by being quietly ignored.

use orb_core::dom::{Document, NodeId};
use orb_layout::control_of;

/// The `<input>` types HTML does not count as a field a reader might be part-way through writing: the
/// buttons, the image, the carrier a page fills in for itself, and the two kinds of choice a reader
/// flicks between rather than settles in. Everything else blocks — an unrecognised `type` included,
/// which is HTML's way of saying a text field — and what blocking buys is described on [`enters`].
const NEVER_BLOCKS_ENTER: &[&str] =
    &["hidden", "image", "submit", "reset", "button", "checkbox", "radio"];

/// The `<form>` a control is inside: the nearest ancestor that is one.
///
/// HTML lets a control join a form it is not inside at all — the `form=` attribute names one anywhere in
/// the document, which is how a table full of fields and a button underneath it are one form — and that
/// is not here, which leaves nesting as the whole of the question. `None` is the answer for a control
/// standing outside every form, and it is a common answer rather than an edge: a `<button>` with no form
/// around it is a page's own control, and its words go nowhere this engine knows about.
pub fn form_of(doc: &Document, node: NodeId) -> Option<NodeId> {
    let form = doc.lookup("form")?;
    doc.ancestors(node).into_iter().find(|a| doc.tag_of(*a) == Some(form))
}

/// The control a press is a press *of*, out of a hit chain — frontmost first, as a hit reports it, which
/// is the order that finds the button rather than the word inside it. A reader pressing
/// `<button><b>Go</b></button>` pressed the button; the `<b>` is how the button got its looks.
pub fn submitter_in(doc: &Document, chain: &[NodeId]) -> Option<NodeId> {
    chain.iter().copied().find(|id| submits(doc, *id))
}

/// The first submit control inside `form`: the one `Enter` stands for when the reader pressed nothing,
/// and the reason a form's words can include a button's name and value with no button touched.
pub fn default_button(doc: &Document, form: NodeId) -> Option<NodeId> {
    doc.descendants(form).into_iter().find(|id| submits(doc, *id))
}

/// Whether pressing this control sends the form it stands in: an `<input type=submit>`, or a `<button>`
/// whose `type` says `submit` — or says nothing, which is the way a button is usually written and the
/// reason both answers are here. `type=button` and `type=reset` are the page's own business.
fn submits(doc: &Document, node: NodeId) -> bool {
    if unusable(doc, node) {
        return false;
    }
    match tag(doc, node) {
        Some("input") => named(doc, node, "type").eq_ignore_ascii_case("submit"),
        Some("button") => {
            let typ = named(doc, node, "type");
            typ.is_empty() || typ.eq_ignore_ascii_case("submit")
        }
        _ => false,
    }
}

/// The address the form sends to, as the page wrote it.
///
/// `None` is the page having written no `action`, which is not the same as nowhere: a form with no
/// `action` sends to the document's own address, and it is the caller's job to say so with the address it
/// is holding.
pub fn action(doc: &Document, form: NodeId) -> Option<&str> {
    let raw = named(doc, form, "action");
    (!raw.trim().is_empty()).then_some(raw)
}

/// Whether the page asked for its words to be posted rather than written into the address.
///
/// The one thing the engine does with the answer is decline it: a body would have to travel through the
/// load, the history entry and the cache, all three of which are built on an address being enough to ask
/// for a document again, and a history entry that cannot be re-fetched the way it was sent is worse than
/// no submission at all. Everything that is not `post` — `get`, nothing at all, or a word that is neither
/// — is `get`, which is HTML's own answer for the last two.
pub fn posts(doc: &Document, form: NodeId) -> bool {
    named(doc, form, "method").eq_ignore_ascii_case("post")
}

/// Whether `Enter` in one of this form's fields is the reader asking it to send.
///
/// HTML answers twice. A form with a submit button takes `Enter` from anywhere inside it, the button
/// being the page having already said what sending means. A form *without* one takes `Enter` only while
/// it holds a single field a reader could be writing in: two boxes and no button is the page not having
/// said which of them the reader meant to send, and a browser that navigated anyway would be guessing an
/// address out of one of two half-written answers.
pub fn enters(doc: &Document, form: NodeId) -> bool {
    let writing = |id: NodeId| {
        tag(doc, id) == Some("input")
            && !unusable(doc, id)
            && !NEVER_BLOCKS_ENTER
                .iter()
                .any(|typ| named(doc, id, "type").eq_ignore_ascii_case(typ))
    };
    let mut boxes_ = 0;
    for id in doc.descendants(form) {
        if submits(doc, id) {
            return true;
        }
        if writing(id) {
            boxes_ += 1;
        }
    }
    boxes_ <= 1
}

/// What the form sends: every named control it holds, in the order the page wrote them, and the control
/// that was pressed after all of them if it has a name.
///
/// Named is the whole of the filter. A control with no `name` has nothing to be sent *as*, and a
/// `disabled` one is the page saying it is not part of the answer — which is a different thing from
/// `readonly`, which closes a field to the reader and not to the form, and so goes the opposite way here
/// from the way it goes where keys are decided.
///
/// The words are the ones the field *holds*, which for a password means its letters rather than the marks
/// it shows: the marks are a courtesy to whoever is standing behind the reader, and a form that sent them
/// would be useless on arrival. A `<select>`, a checkbox and a radio are controls this engine does not
/// model anywhere — nothing to check, nothing to choose — so their share of the answer is missing here
/// too, and nothing below pretends otherwise.
pub fn entries(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for id in doc.descendants(form) {
        // The control that was pressed is sent last wherever it stands, so leaving it out of the walk
        // loses nothing and sends it no twice.
        if Some(id) == submitter || unusable(doc, id) {
            continue;
        }
        let Some(name) = said(doc, id, "name") else { continue };
        if let Some(field) = control_of(doc, id) {
            out.push((name.to_string(), field.value));
        } else if tag(doc, id) == Some("input")
            && named(doc, id, "type").eq_ignore_ascii_case("hidden")
        {
            // A page's own luggage: it shows nothing, no reader writes in it, and it goes with the rest.
            out.push((name.to_string(), named(doc, id, "value").to_string()));
        }
    }
    if let Some(button) = submitter {
        if let Some(name) = said(doc, button, "name") {
            out.push((name.to_string(), pressed_words(doc, button)));
        }
    }
    out
}

/// The words a pressed button sends along: its `value` where it wrote one, and where it did not the word
/// it showed the reader — which for an `<input type=submit>` is HTML's own `Submit`, and for a
/// `<button>` is its text, which is not a value and so sends nothing.
fn pressed_words(doc: &Document, button: NodeId) -> String {
    let value = named(doc, button, "value");
    if !value.is_empty() {
        return value.to_string();
    }
    // An `<input type=submit>` with no `value` is painted with HTML's own word and sends it; a
    // `<button>`'s word is its text, which is not a value and so sends nothing.
    if tag(doc, button) == Some("input") { "Submit".to_string() } else { String::new() }
}

/// The tag as the page wrote it, or `None` for text and for nothing at all.
fn tag(doc: &Document, node: NodeId) -> Option<&str> {
    doc.tag_of(node).map(|a| doc.atom(a))
}

/// An attribute as written, empty where the page left it off. Every attribute asked of here reads the
/// same way: absent and empty are one answer for all of them.
fn named<'d>(doc: &'d Document, node: NodeId, what: &str) -> &'d str {
    doc.lookup(what).and_then(|a| doc.attr(node, a)).unwrap_or("")
}

/// An attribute that says something — `None` when it is absent or all spaces, which for a `name` or an
/// `action` is the page not having written one.
fn said<'d>(doc: &'d Document, node: NodeId, what: &str) -> Option<&'d str> {
    let raw = named(doc, node, what);
    (!raw.trim().is_empty()).then_some(raw)
}

/// `disabled`, which takes a control out of the answer and out of a press alike — however it was written,
/// since these flags mean *present*.
fn unusable(doc: &Document, node: NodeId) -> bool {
    doc.lookup("disabled").is_some_and(|a| doc.has_attr(node, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(html: &str) -> Document {
        orb_html::parse(html).doc
    }

    /// The element a test means, found by the `id` the page gave it — which is how a test names a control
    /// without counting the numbers the parser handed out.
    fn by_id(doc: &Document, id: &str) -> NodeId {
        let name = doc.lookup("id").expect("this page uses `id`");
        doc.descendants(NodeId::ROOT)
            .into_iter()
            .find(|d| doc.tag_of(*d).is_some() && doc.attr(*d, name) == Some(id))
            .unwrap_or_else(|| panic!("no element of this page is called `{id}`"))
    }

    /// Which of the controls in a form go, in which order, and which stay home.
    #[test]
    fn the_named_controls_of_a_form_go_and_the_rest_stay() {
        let d = doc(
            "<form id=f>\
               <input name=q value=hello>\
               <input value=never-named>\
               <input name=gone value=unchecked disabled>\
               <input name=seen value=not-the-readers-to-change readonly>\
               <input name=carry type=hidden value=7>\
               <textarea name=note>two lines\nof it</textarea>\
             </form>",
        );
        assert_eq!(
            entries(&d, by_id(&d, "f"), None),
            vec![
                ("q".to_string(), "hello".to_string()),
                ("seen".to_string(), "not-the-readers-to-change".to_string()),
                ("carry".to_string(), "7".to_string()),
                ("note".to_string(), "two lines\nof it".to_string()),
            ],
            "in the order the page wrote them, with the nameless and the disabled left out"
        );
    }

    /// A password shows marks and holds letters, and the form wants the letters: the marks are a courtesy
    /// to whoever is standing behind the reader, and a page sent them could not use any of it.
    #[test]
    fn a_password_sends_its_letters_and_not_its_marks() {
        let d = doc("<form id=f><input name=pw type=password value=abc></form>");
        assert_eq!(
            entries(&d, by_id(&d, "f"), None),
            vec![("pw".to_string(), "abc".to_string())]
        );
    }

    /// The control that was pressed goes last, once, and with the words it showed only where it has no
    /// value of its own to send.
    #[test]
    fn the_button_that_was_pressed_goes_last_and_once() {
        let d = doc(
            "<form id=f>\
               <input id=first name=a value=1>\
               <input id=go type=submit name=go value=Send>\
               <input id=bare type=submit name=bare>\
               <button id=plain name=plain>Send it</button>\
             </form>",
        );
        let form = by_id(&d, "f");
        let fields = || vec![("a".to_string(), "1".to_string())];
        assert_eq!(
            entries(&d, form, Some(by_id(&d, "go"))),
            [fields(), vec![("go".to_string(), "Send".to_string())]].concat(),
            "the pressed button after the fields, wherever it stands in the page"
        );
        assert_eq!(
            entries(&d, form, Some(by_id(&d, "bare"))),
            [fields(), vec![("bare".to_string(), "Submit".to_string())]].concat(),
            "a submit control with no value sends the word it would have been painted with"
        );
        assert_eq!(
            entries(&d, form, Some(by_id(&d, "plain"))),
            [fields(), vec![("plain".to_string(), String::new())]].concat(),
            "while a button's words are its text, which is not a value and so sends nothing"
        );
        assert_eq!(
            entries(&d, form, None),
            fields(),
            "and a button nobody pressed contributes nothing, named or not"
        );
    }

    /// A press lands on the words inside a button, and the button is what was pressed.
    #[test]
    fn a_press_is_the_button_and_not_the_word_inside_it() {
        let d = doc(
            "<form id=f><button id=b type=submit><b id=w>Go</b></button></form>\
             <span id=s>elsewhere</span>",
        );
        let (button, word, span) = (by_id(&d, "b"), by_id(&d, "w"), by_id(&d, "s"));
        assert_eq!(submitter_in(&d, &[word, button]), Some(button), "the button, not its letter");
        assert_eq!(submitter_in(&d, &[span]), None, "a span is nobody's submit control");
        assert_eq!(default_button(&d, by_id(&d, "f")), Some(button), "and `Enter` means this one");
    }

    /// A `<button type=button>` and a disabled submit control are the page's own business, and a form of
    /// nothing but them has no button for `Enter` to mean.
    #[test]
    fn a_button_that_does_not_send_is_not_a_button() {
        let d = doc(
            "<form id=f>\
               <button id=plain type=button>Click me</button>\
               <input id=shut type=submit name=shut disabled>\
             </form>",
        );
        let form = by_id(&d, "f");
        assert_eq!(default_button(&d, form), None, "neither of them sends anything");
        assert_eq!(submitter_in(&d, &[by_id(&d, "plain")]), None);
        assert_eq!(submitter_in(&d, &[by_id(&d, "shut")]), None, "a closed button presses nothing");
    }

    /// `Enter` is a request to send a form with a button of its own, and one without only from the single
    /// box a reader could be writing in — and the choices a reader flicks through are not a box.
    #[test]
    fn enter_sends_a_form_with_a_button_and_a_lone_field() {
        let one_of_many = doc("<form id=f><input name=a><input name=b><button>Go</button></form>");
        assert!(enters(&one_of_many, by_id(&one_of_many, "f")), "the button has already said what sending means");

        let lone = doc("<form id=f><input name=a></form>");
        assert!(enters(&lone, by_id(&lone, "f")), "one box, and only one answer it could be");

        let two_boxes = doc("<form id=f><input name=a><input name=b></form>");
        assert!(!enters(&two_boxes, by_id(&two_boxes, "f")), "two boxes and no button says nothing about which");

        let choices =
            doc("<form id=f><input type=checkbox name=a><input type=checkbox name=b></form>");
        assert!(enters(&choices, by_id(&choices, "f")), "a reader ticking boxes is not mid-word");

        let shut = doc("<form id=f><input name=a><input name=b disabled></form>");
        assert!(enters(&shut, by_id(&shut, "f")), "and a closed box is not one being written in");
    }

    /// Which form a control belongs to is which form it is standing in — nearest, and nobody's if the page
    /// wrote no form around it.
    #[test]
    fn the_form_a_control_is_in_is_the_nearest_one() {
        let d = doc("<div id=out><form id=in><input id=q name=q></form></div><button id=b>Loose</button>");
        let (inner, outer, field, loose) =
            (by_id(&d, "in"), by_id(&d, "out"), by_id(&d, "q"), by_id(&d, "b"));
        assert_eq!(form_of(&d, field), Some(inner), "the form the field stands in");
        assert_eq!(form_of(&d, inner), None, "a form is in no form: it is the one");
        assert_eq!(form_of(&d, outer), None, "and a div around it belongs to none either");
        assert_eq!(form_of(&d, loose), None, "a button on the open page is a page's own control");
    }

    /// Method and action, read the way HTML reads them: absent is the default, and the default of an
    /// action is this same address again.
    #[test]
    fn method_and_action_are_read_as_written() {
        // Two forms side by side, which is all the parser allows: a `<form>` written inside a `<form>` is
        // dropped on the way in, so nesting is not a thing a page can do to this by accident.
        let d = doc("<form id=a method=POST action=/search><input name=x></form><form id=b><input name=q></form>");
        let (a, b) = (by_id(&d, "a"), by_id(&d, "b"));
        assert!(posts(&d, a), "`POST`, in whichever case the page chose");
        assert!(!posts(&d, b), "and no method written at all means `get`");
        assert_eq!(action(&d, a), Some("/search"));
        assert_eq!(action(&d, b), None, "no action, which is this address again");
    }
}
