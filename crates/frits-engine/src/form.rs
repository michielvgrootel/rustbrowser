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
//!
//! The choices a reader makes — a box ticked, one button of a group chosen over the rest, one option of a
//! list taken over the others written beside it — arrive as the same question with one more part: which of
//! them stands chosen now, and what choosing one does to the others written with the same name or inside the
//! same select. That answer is kept where the words a reader types are kept, in the document itself, and so
//! this module writes to the document — see [`settle`] and [`choose`] — because the rule that says which
//! choices one choosing clears is the rule it would otherwise have to keep in step with somewhere else.

use frits_core::dom::{Document, NodeId};
use frits_layout::control_of;

/// The `<input>` types HTML does not count as a field a reader might be part-way through writing: the
/// buttons, the image, the carrier a page fills in for itself, and the two kinds of choice a reader
/// flicks between rather than settles in. Everything else blocks — an unrecognised `type` included,
/// which is HTML's way of saying a text field — and what blocking buys is described on [`enters`].
const NEVER_BLOCKS_ENTER: &[&str] = &[
    "hidden", "image", "submit", "reset", "button", "checkbox", "radio",
];

/// The controls a `<label>` is written to speak for. HTML's list is `button`, `input`, `meter`, `output`,
/// `progress`, `select` and `textarea`; this engine lays out four of the seven, and among those only the
/// boxes have a choice in them for a label to settle — see [`labelled`].
const LABELABLE: &[&str] = &["button", "input", "select", "textarea"];

/// The `<form>` a control belongs to: the one its `form` attribute names, or — nothing being said — the
/// one it stands inside.
///
/// HTML lets a control join a form it is not inside at all, which is how a page whose fields sit in one
/// part of the layout and whose button sits in another is still one form: a search box up in a header, the
/// submit at the foot of the page, a table of fields with its button written after the `</form>`. Naming is
/// the page saying which form it means, so a name outranks standing inside — and it outranks even when it
/// matches nothing, the control then belonging to no form rather than to the one it happens to be standing
/// in. `None` is a common answer rather than an edge: a `<button>` on the open page is a page's own
/// control, and its words go nowhere this engine knows about.
pub fn form_of(doc: &Document, node: NodeId) -> Option<NodeId> {
    let form = doc.lookup("form")?;
    if let Some(name) = said(doc, node, "form") {
        return doc
            .descendants(NodeId::ROOT)
            .into_iter()
            .find(|id| doc.tag_of(*id) == Some(form) && named(doc, *id, "id") == name);
    }
    doc.ancestors(node)
        .into_iter()
        .find(|a| doc.tag_of(*a) == Some(form))
}

/// The controls of a form, in the order the document holds them: every control whose form this is, whether
/// it stands inside the `<form>` tag or names it with a `form=` from wherever the page put it. That order
/// is the order a form sends its words in, inside the form and out of it alike.
///
/// The whole document is walked rather than the form's own subtree because a control that names its form
/// may be standing anywhere in it. The three questions that ask it — who sends, who blocks `Enter`, what
/// goes — therefore cost the document rather than the form, which is affordable: they are asked on a press
/// and not on a frame.
fn members(doc: &Document, form: NodeId) -> Vec<NodeId> {
    doc.descendants(NodeId::ROOT)
        .into_iter()
        .filter(|id| form_of(doc, *id) == Some(form))
        .collect()
}

/// The control a press is a press *of*, out of a hit chain — frontmost first, as a hit reports it, which
/// is the order that finds the button rather than the word inside it. A reader pressing
/// `<button><b>Go</b></button>` pressed the button; the `<b>` is how the button got its looks.
pub fn submitter_in(doc: &Document, chain: &[NodeId]) -> Option<NodeId> {
    chain.iter().copied().find(|id| submits(doc, *id))
}

/// The first submit of a form: the one `Enter` stands for when the reader pressed nothing, and the reason
/// a form's words can include a button's name and value with no button touched. The document's order is
/// asked in, so a button written outside the form it names is found wherever the page wrote it.
pub fn default_button(doc: &Document, form: NodeId) -> Option<NodeId> {
    members(doc, form).into_iter().find(|id| submits(doc, *id))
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
/// HTML answers twice. A form with a submit button takes `Enter` from any of its fields, the button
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
    for id in members(doc, form) {
        if submits(doc, id) {
            return true;
        }
        if writing(id) {
            boxes_ += 1;
        }
    }
    boxes_ <= 1
}

/// The control a press is a press *of* where a reader settles a choice, out of a hit chain — frontmost
/// first, as a hit reports it, which is the order that finds the box rather than the `<p>` written around
/// it.
///
/// A `<label>` in the chain answers for the box it was written beside, which is what makes the word next to
/// a box a second way of settling it — see [`labelled`]. Either way the answer handed back is the *box*, so
/// the mark, the `input` and the `change` are the box's and not the label's, which is what a page listening
/// on the box is waiting for.
pub fn settler_in(doc: &Document, chain: &[NodeId]) -> Option<NodeId> {
    chain.iter().copied().find_map(|id| {
        // The box the pointer landed on, or the box a label written around it speaks for.
        let box_ = chooses(doc, id)
            .then_some(id)
            .or_else(|| labelled(doc, id))?;
        settles(doc, box_).then_some(box_)
    })
}

/// The box a `<label>` speaks for: the control its `for` names, or — there being no other way for a page to
/// say which box a word belongs to, and holding a box being how most pages say it — the first control
/// written inside the label.
///
/// Only a box answers. A label pointing at a field the reader writes in is left alone, since a field has no
/// choice to settle, and a label that holds a field and a box speaks for the field the way HTML says: the
/// first control inside is the one the label is about, whichever of them this engine can settle. A page that
/// closes its box gets this answer too and settles nothing, the box keeping the mark the page wrote.
fn labelled(doc: &Document, label: NodeId) -> Option<NodeId> {
    if tag(doc, label) != Some("label") {
        return None;
    }
    // A `for` is the page saying out loud which control it means, and so reaches anywhere in the document
    // by `id`; with nothing said, the label reaches only into itself.
    match said(doc, label, "for") {
        Some(id) => doc
            .descendants(NodeId::ROOT)
            .into_iter()
            .find(|d| named(doc, *d, "id") == id)
            .filter(|d| chooses(doc, *d)),
        None => doc
            .descendants(label)
            .into_iter()
            .find(|d| LABELABLE.iter().any(|t| tag(doc, *d) == Some(*t)))
            .filter(|d| chooses(doc, *d)),
    }
}

/// Whether this control is one a reader *chooses* rather than writes — an `<input>` whose `type` is
/// `checkbox` or `radio` — before any question of whether the page has closed it. These are the two whose
/// state has nothing in between: a box either stands settled or it does not, and there are no words in it.
fn chooses(doc: &Document, node: NodeId) -> bool {
    if tag(doc, node) != Some("input") {
        return false;
    }
    let typ = named(doc, node, "type");
    typ.eq_ignore_ascii_case("checkbox") || typ.eq_ignore_ascii_case("radio")
}

/// Whether pressing this control settles it: a box a reader chooses, and the door not closed. A closed box
/// keeps whatever mark its page wrote for it and settles for nobody, which is the same answer the form gives
/// it — not to be sent at all.
pub fn settles(doc: &Document, node: NodeId) -> bool {
    !unusable(doc, node) && chooses(doc, node)
}

/// Whether this control stands settled, which is where the reader's choice is kept: a checkbox's `checked`
/// is written when they tick it and taken away when they un-tick it, in the same attribute a page can read
/// back with `getAttribute` and the cascade answers `:checked` from.
///
/// A radio is settled by the same flag, and the group is what makes one of them stand settled — see
/// [`settle`].
pub fn is_settled(doc: &Document, node: NodeId) -> bool {
    doc.lookup("checked").is_some_and(|a| doc.has_attr(node, a))
}

/// Settle `node` — tick a box, or choose one button of a group over the others — and report whether
/// anything moved, which is what tells the engine whether the page has anything to be told about.
///
/// This is the one place the module writes to the document, and it is here rather than in the engine
/// because the group rule below is the same rule [`group`] answers with: a checkbox flips on its own, but
/// settling a radio takes the settled flag off every other button written with its name in its form, since
/// a group with two of them settled is a page told two answers to one question. Clicking a button that is
/// already settled moves nothing — a reader cannot un-settle a radio by pressing it again, only settle
/// another one — and that is why this reports instead of always saying yes.
///
/// A box outside every form is settled just the same: ticking is the control's own happening, and it is
/// the form around it that decides whether anybody hears about it. What a group is outside a form is
/// answered by [`group`], which follows HTML in grouping by name among the radios of the whole document.
pub fn settle(doc: &mut Document, node: NodeId) -> bool {
    if !settles(doc, node) {
        return false;
    }
    let checked = match doc.lookup("checked") {
        Some(atom) => atom,
        // A page that never wrote `checked` anywhere has never needed the name; the first reader to tick
        // a box is the first one to ask for it.
        None => doc.intern("checked"),
    };
    if is_settled(doc, node) {
        // A checkbox pressed again is un-ticked. A radio already settled has no opposite to be pressed
        // into — a reader takes the choice off it by settling another of its name — so its group stays
        // exactly as it stands.
        if is_radio(doc, node) {
            return false;
        }
        doc.remove_attr(node, checked);
        return true;
    }
    if is_radio(doc, node) {
        for other in group(doc, node) {
            doc.remove_attr(other, checked);
        }
    }
    doc.set_attr(node, checked, String::new());
    true
}

/// The other radios this one belongs to: the same `name`, in the same form, however the page spelled the
/// name — names are the page's own words rather than keywords, so they are compared as written. Which form
/// a radio belongs to is [`form_of`]'s answer, so a radio written outside its form and joining it by name
/// keeps its group with the form it named. A radio standing outside every form is grouped with the
/// document, which is HTML's answer and the reason a page of loose radios still behaves as one question.
fn group(doc: &Document, node: NodeId) -> Vec<NodeId> {
    if !is_radio(doc, node) {
        return Vec::new();
    }
    let name = named(doc, node, "name");
    let owner = form_of(doc, node);
    doc.descendants(NodeId::ROOT)
        .into_iter()
        .filter(|id| {
            *id != node
                && is_radio(doc, *id)
                && named(doc, *id, "name") == name
                && form_of(doc, *id) == owner
        })
        .collect()
}

/// A radio, which is the one of the two choices whose settling reaches outside itself. A `type` the page
/// left off is `text`, so an absent name answers `false` for both. The painter asks the same question to
/// decide between a tick and a dot.
pub fn is_radio(doc: &Document, node: NodeId) -> bool {
    tag(doc, node) == Some("input") && named(doc, node, "type").eq_ignore_ascii_case("radio")
}

/// What a settled box sends: the `value` the page wrote, and HTML's own `on` where it wrote none. An empty
/// `value` is written and stays empty — the page said what it wanted sent and said it as nothing — which is
/// why this asks whether the attribute is there rather than whether it has words in it.
fn settled_words(doc: &Document, node: NodeId) -> String {
    match doc.lookup("value").and_then(|a| doc.attr(node, a)) {
        Some(value) => value.to_string(),
        None => "on".to_string(),
    }
}

/// Whether this control is a `<select>`: the one whose answer is one of the answers the page wrote,
/// rather than words a reader writes or a box a reader settles. Its state is kept where a box's is kept
/// — in the document, on the elements themselves — which is what lets the cascade mark the chosen option,
/// the form read it back and a page ask for it, all off one answer. See [`choose`].
pub fn is_select(doc: &Document, node: NodeId) -> bool {
    tag(doc, node) == Some("select")
}

/// The `<select>` an option belongs to: the nearest element above it that is one. An `<optgroup>` is
/// walked through rather than answered, its options belonging to the select the group stands in.
pub fn select_of(doc: &Document, option: NodeId) -> Option<NodeId> {
    doc.ancestors(option)
        .into_iter()
        .find(|a| is_select(doc, *a))
}

/// The options written inside a `<select>`, in the order the page wrote them — which is the order a
/// reader reads down the list and the order the keyboard steps through.
fn options(doc: &Document, select: NodeId) -> Vec<NodeId> {
    let Some(option) = doc.lookup("option") else {
        return Vec::new();
    };
    doc.descendants(select)
        .into_iter()
        .filter(|id| doc.tag_of(*id) == Some(option))
        .collect()
}

/// Whether a press of this node chooses one of a `<select>`'s answers: an option, of a select the page
/// has not closed, that has not closed itself. A closed option is the page saying it is not on offer,
/// which is the same answer the keyboard gives it — see [`hop`].
fn pickable(doc: &Document, node: NodeId) -> bool {
    tag(doc, node) == Some("option")
        && !unusable(doc, node)
        && select_of(doc, node).is_some_and(|select| !unusable(doc, select))
}

/// The option a press is a press *of*, out of a hit chain — frontmost first, as a hit reports it, which
/// is the order that finds the option rather than the words written inside it.
pub fn option_in(doc: &Document, chain: &[NodeId]) -> Option<NodeId> {
    chain.iter().copied().find(|id| pickable(doc, *id))
}

/// The option a `<select>` stands at: the last one written `selected`, and none being written the first
/// of them. That is HTML's rule and the reason a page that marked nothing still sends an answer, and it
/// is why a reader pressing the first option of such a page has changed nothing. Where a page marks two —
/// which no page means — the last of them stands chosen, being the one a reader would have moved to last.
pub fn chosen(doc: &Document, select: NodeId) -> Option<NodeId> {
    let list = options(doc, select);
    let marked = |id: NodeId| doc.lookup("selected").is_some_and(|a| doc.has_attr(id, a));
    list.iter()
        .rev()
        .copied()
        .find(|id| marked(*id))
        .or_else(|| list.first().copied())
}

/// What the option a select stands at sends: the `value` the page wrote, and where it wrote none the
/// words it shows the reader with the ends trimmed away — the indentation a page writes its options on
/// being nothing anybody meant to send. An empty `value` stays empty, as a settled box's does.
fn chosen_words(doc: &Document, option: NodeId) -> String {
    match doc.lookup("value").and_then(|a| doc.attr(option, a)) {
        Some(value) => value.to_string(),
        None => doc.text_content(option).trim().to_string(),
    }
}

/// Choose `option` over the others written with it, and report whether anything moved — which is what
/// tells the engine whether the page has anything to be told. Pressing the option a select already
/// stands at moves nothing and tells nobody: a reader at the bottom of a list who presses the bottom
/// again has the same bargain as one who presses a settled radio again.
///
/// The mark is the `selected` attribute, written and taken away exactly as [`settle`] does with
/// `checked`, so one write is what the cascade marks the option from, what a page reads back with
/// `getAttribute`, and what the form sends. Keeping the reader's choice in the attribute rather than
/// beside it is the same trade this engine already makes with `checked` — the attribute is HTML's
/// *starting* answer rather than the live one — and it is made openly: what a page wrote and what a
/// reader chose are the same question here, asked of the same element.
pub fn choose(doc: &mut Document, option: NodeId) -> bool {
    let Some(select) = select_of(doc, option) else {
        return false;
    };
    if !pickable(doc, option) || chosen(doc, select) == Some(option) {
        return false;
    }
    let selected = match doc.lookup("selected") {
        Some(atom) => atom,
        // A page that never wrote `selected` anywhere has never needed the name; the first reader to
        // choose an option is the first one to ask for it.
        None => doc.intern("selected"),
    };
    for other in options(doc, select) {
        doc.remove_attr(other, selected);
    }
    doc.set_attr(option, selected, String::new());
    true
}

/// Which way a reader moves a `<select>`'s choice with the keyboard: one option along the list either
/// way, or to its first or last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hop {
    Onward,
    Backward,
    First,
    Last,
}

/// Move a `<select>`'s choice, and report whether anything moved. The ends of a list are walls rather
/// than a loop, which is what every listbox a reader has used does; options the page closed are stepped
/// over, a closed select moves for nobody, and a select with no options has nowhere to go.
pub fn hop(doc: &mut Document, select: NodeId, hop: Hop) -> bool {
    if unusable(doc, select) {
        return false;
    }
    let open: Vec<NodeId> = options(doc, select)
        .into_iter()
        .filter(|id| !unusable(doc, *id))
        .collect();
    if open.is_empty() {
        return false;
    }
    let at = chosen(doc, select)
        .and_then(|was| open.iter().position(|id| *id == was))
        .unwrap_or(0);
    let last = open.len() - 1;
    let next = match hop {
        Hop::Onward => (at + 1).min(last),
        Hop::Backward => at.saturating_sub(1),
        Hop::First => 0,
        Hop::Last => last,
    };
    choose(doc, open[next])
}

/// Write the starting answer of every `<select>` into the document: HTML says a select with no option
/// written `selected` stands at its first one — a page is never obliged to say which of its answers is the
/// current one, the first being that — and this engine keeps where a select stands in the same attribute a
/// page would have written (see [`choose`]). So the rule is said once, here, before anything reads the
/// document, rather than answered three ways by the painter, the form and a page that asks. A page that did
/// mark an option is left exactly as it wrote it, and a page with no options in it has nothing to mark.
pub fn mark_default_options(doc: &mut Document) {
    let Some(select_tag) = doc.lookup("select") else {
        return;
    };
    let mut named = doc.lookup("selected");
    for id in doc.descendants(NodeId::ROOT) {
        if doc.tag_of(id) != Some(select_tag) {
            continue;
        }
        let list = options(doc, id);
        if list.is_empty() {
            continue;
        }
        // A page that marked an option stands exactly as it wrote it, and the name it marked it with is
        // the name every select after it is written with too.
        if let Some(atom) = named {
            if list.iter().any(|id| doc.has_attr(*id, atom)) {
                continue;
            }
        }
        let selected = match named {
            Some(atom) => atom,
            // A page that never wrote `selected` anywhere has never needed the name; the first select
            // without a marked option is the first to ask for it.
            None => {
                let atom = doc.intern("selected");
                named = Some(atom);
                atom
            }
        };
        if let Some(&first) = list.first() {
            doc.set_attr(first, selected, String::new());
        }
    }
}

/// What the form sends: every named control whose form this is, in the order the document holds them, and
/// the control that was pressed after all of them if it has a name.
///
/// Named is the whole of the filter. A control with no `name` has nothing to be sent *as*, and a
/// `disabled` one is the page saying it is not part of the answer — which is a different thing from
/// `readonly`, which closes a field to the reader and not to the form, and so goes the opposite way here
/// from the way it goes where keys are decided.
///
/// The words are the ones the field *holds*, which for a password means its letters rather than the marks
/// it shows: the marks are a courtesy to whoever is standing behind the reader, and a form that sent them
/// would be useless on arrival. A choice a reader settles goes the same way as words a reader writes —
/// what the box stands at when the form is sent, not what it started at — and a box nobody settled is not
/// sent as `off`, or as anything: it is simply not on the address. A `<select>` sends the one option it
/// stands at, which is a choice the reader may have moved — see [`chosen`].
pub fn entries(doc: &Document, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for id in members(doc, form) {
        // The control that was pressed is sent last wherever it stands, so leaving it out of the walk
        // loses nothing and sends it no twice.
        if Some(id) == submitter || unusable(doc, id) {
            continue;
        }
        let Some(name) = said(doc, id, "name") else {
            continue;
        };
        if let Some(field) = control_of(doc, id) {
            out.push((name.to_string(), field.value));
        } else if settles(doc, id) {
            // A box the reader settled carries its name and what it stands for; one nobody settled carries
            // nothing, which is how a page knows the reader did not ask for it.
            if is_settled(doc, id) {
                out.push((name.to_string(), settled_words(doc, id)));
            }
        } else if is_select(doc, id) {
            // The option the select stands at, its words where the page wrote it no `value`. A select with
            // no options has nothing to say and sends nothing, name or no name.
            if let Some(option) = chosen(doc, id) {
                out.push((name.to_string(), chosen_words(doc, option)));
            }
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
    if tag(doc, button) == Some("input") {
        "Submit".to_string()
    } else {
        String::new()
    }
}

/// The tag as the page wrote it, or `None` for text and for nothing at all.
fn tag(doc: &Document, node: NodeId) -> Option<&str> {
    doc.tag_of(node).map(|a| doc.atom(a))
}

/// An attribute as written, empty where the page left it off. Every attribute asked of here reads the
/// same way: absent and empty are one answer for all of them.
fn named<'d>(doc: &'d Document, node: NodeId, what: &str) -> &'d str {
    doc.lookup(what)
        .and_then(|a| doc.attr(node, a))
        .unwrap_or("")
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
    doc.lookup("disabled")
        .is_some_and(|a| doc.has_attr(node, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(html: &str) -> Document {
        frits_html::parse(html).doc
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
        let d = doc("<form id=f>\
               <input name=q value=hello>\
               <input value=never-named>\
               <input name=gone value=unchecked disabled>\
               <input name=seen value=not-the-readers-to-change readonly>\
               <input name=carry type=hidden value=7>\
               <textarea name=note>two lines\nof it</textarea>\
             </form>");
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

    /// A placeholder is something to look at, not something to send: the named field still goes,
    /// with the empty value the reader actually holds.
    #[test]
    fn a_placeholder_is_not_a_form_value() {
        let d = doc("<form id=f><input name=q placeholder='Zoek in de site'></form>");
        assert_eq!(
            entries(&d, by_id(&d, "f"), None),
            vec![("q".to_string(), String::new())]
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
        let d = doc("<form id=f>\
               <input id=first name=a value=1>\
               <input id=go type=submit name=go value=Send>\
               <input id=bare type=submit name=bare>\
               <button id=plain name=plain>Send it</button>\
             </form>");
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
        assert_eq!(
            submitter_in(&d, &[word, button]),
            Some(button),
            "the button, not its letter"
        );
        assert_eq!(
            submitter_in(&d, &[span]),
            None,
            "a span is nobody's submit control"
        );
        assert_eq!(
            default_button(&d, by_id(&d, "f")),
            Some(button),
            "and `Enter` means this one"
        );
    }

    /// A `<button type=button>` and a disabled submit control are the page's own business, and a form of
    /// nothing but them has no button for `Enter` to mean.
    #[test]
    fn a_button_that_does_not_send_is_not_a_button() {
        let d = doc("<form id=f>\
               <button id=plain type=button>Click me</button>\
               <input id=shut type=submit name=shut disabled>\
             </form>");
        let form = by_id(&d, "f");
        assert_eq!(
            default_button(&d, form),
            None,
            "neither of them sends anything"
        );
        assert_eq!(submitter_in(&d, &[by_id(&d, "plain")]), None);
        assert_eq!(
            submitter_in(&d, &[by_id(&d, "shut")]),
            None,
            "a closed button presses nothing"
        );
    }

    /// `Enter` is a request to send a form with a button of its own, and one without only from the single
    /// box a reader could be writing in — and the choices a reader flicks through are not a box.
    #[test]
    fn enter_sends_a_form_with_a_button_and_a_lone_field() {
        let one_of_many = doc("<form id=f><input name=a><input name=b><button>Go</button></form>");
        assert!(
            enters(&one_of_many, by_id(&one_of_many, "f")),
            "the button has already said what sending means"
        );

        let lone = doc("<form id=f><input name=a></form>");
        assert!(
            enters(&lone, by_id(&lone, "f")),
            "one box, and only one answer it could be"
        );

        let two_boxes = doc("<form id=f><input name=a><input name=b></form>");
        assert!(
            !enters(&two_boxes, by_id(&two_boxes, "f")),
            "two boxes and no button says nothing about which"
        );

        let choices =
            doc("<form id=f><input type=checkbox name=a><input type=checkbox name=b></form>");
        assert!(
            enters(&choices, by_id(&choices, "f")),
            "a reader ticking boxes is not mid-word"
        );

        let shut = doc("<form id=f><input name=a><input name=b disabled></form>");
        assert!(
            enters(&shut, by_id(&shut, "f")),
            "and a closed box is not one being written in"
        );
    }

    /// Which form a control belongs to is which form it is standing in — nearest, and nobody's if the page
    /// wrote no form around it. Naming a form with a `form=` is the other way in, and outranks this one.
    #[test]
    fn the_form_a_control_is_in_is_the_nearest_one() {
        let d = doc(
            "<div id=out><form id=in><input id=q name=q></form></div><button id=b>Loose</button>",
        );
        let (inner, outer, field, loose) = (
            by_id(&d, "in"),
            by_id(&d, "out"),
            by_id(&d, "q"),
            by_id(&d, "b"),
        );
        assert_eq!(
            form_of(&d, field),
            Some(inner),
            "the form the field stands in"
        );
        assert_eq!(
            form_of(&d, inner),
            None,
            "a form is in no form: it is the one"
        );
        assert_eq!(
            form_of(&d, outer),
            None,
            "and a div around it belongs to none either"
        );
        assert_eq!(
            form_of(&d, loose),
            None,
            "a button on the open page is a page's own control"
        );
    }

    /// A control joins the form its `form=` names from wherever the page put it, which is how a page with
    /// its fields in one corner of the layout and its button in another is still one form. A name outranks
    /// standing inside, so a control whose name matches nothing is in no form at all — the one it happens to
    /// be standing in included.
    #[test]
    fn a_control_reaches_the_form_it_names() {
        let d = doc(
            "<form id=card><input id=inside name=a value=1>                            \
             <input id=stray name=b value=2 form=nope></form>                          \
             <input id=joined name=c value=3 form=card>                                \
             <input id=loose name=d value=4>                                           \
             <footer><button id=go name=go value=Send form=card>Send</button></footer>",
        );
        let card = by_id(&d, "card");
        assert_eq!(
            form_of(&d, by_id(&d, "joined")),
            Some(card),
            "the form it names from outside it"
        );
        assert_eq!(
            form_of(&d, by_id(&d, "stray")),
            None,
            "a name that matches nothing beats the form it is standing in"
        );
        assert_eq!(
            form_of(&d, by_id(&d, "loose")),
            None,
            "and naming nothing leaves a control its own"
        );
        assert_eq!(
            default_button(&d, card),
            Some(by_id(&d, "go")),
            "the form's first submit is the one written outside it, it being the only one it has"
        );
        assert_eq!(
            entries(&d, card, Some(by_id(&d, "go"))),
            vec![
                ("a".to_string(), "1".to_string()),
                ("c".to_string(), "3".to_string()),
                ("go".to_string(), "Send".to_string()),
            ],
            "the control that joined by name goes in document order, and the one that named nothing stays"
        );
        // One field and a button the field cannot see: `Enter` is still the reader asking the form to send,
        // the button having said what sending means wherever the page wrote it.
        assert!(
            enters(&d, card),
            "a form whose button stands outside it takes `Enter` all the same"
        );
    }

    /// Radios of one name are one question where their form is one form, and a radio written outside the
    /// `<form>` tag it names is of that form — so settling it takes the choice off the radios inside. A
    /// same-named radio that belongs to no form is a different question, and keeps its own answer.
    #[test]
    fn a_radio_outside_its_form_is_still_of_its_group() {
        let mut d = doc(
            "<form id=f><input id=inside type=radio name=c value=in></form> \
             <input id=joined type=radio name=c value=out form=f>           \
             <input id=loose type=radio name=c value=loose>",
        );
        let (inside, joined, loose) =
            (by_id(&d, "inside"), by_id(&d, "joined"), by_id(&d, "loose"));
        assert!(
            settle(&mut d, inside),
            "the radio inside the form takes the choice"
        );
        assert!(
            settle(&mut d, loose),
            "the radio belonging to nothing is another question"
        );
        assert!(
            is_settled(&d, inside),
            "settling it does not reach across forms"
        );
        assert!(
            settle(&mut d, joined),
            "the radio that joined by name is the same question as the one inside"
        );
        assert!(
            !is_settled(&d, inside),
            "and settling it takes the choice off the one inside"
        );
        assert!(
            is_settled(&d, loose),
            "still its own question, and still answered"
        );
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
        assert_eq!(
            action(&d, b),
            None,
            "no action, which is this address again"
        );
    }

    /// A box the reader settled goes with the words, with the value the page wrote for it or HTML's own
    /// `on`; a box nobody settled goes nowhere at all, and a closed one neither.
    #[test]
    fn a_settled_box_goes_and_an_untouched_one_stays_home() {
        let d = doc("<form id=f>                                        \
               <input id=on type=checkbox name=agree checked>   \
               <input id=off type=checkbox name=skip>           \
               <input id=blank type=checkbox name=blank value=\"\" checked>  \
               <input id=shut type=checkbox name=shut checked disabled>  \
               <input id=red type=radio name=size value=red checked>  \
               <input id=blu type=radio name=size value=blue>   \
               <input id=anon type=radio value=nomime>          \
             </form>");
        assert_eq!(
            entries(&d, by_id(&d, "f"), None),
            vec![
                ("agree".to_string(), "on".to_string()),
                ("blank".to_string(), String::new()),
                ("size".to_string(), "red".to_string()),
            ],
            "the settled ones, in the order the page wrote them, and a radio once to its name — while the \
             unchecked box, the closed one, the radio its group chose against, and the radio with no name \
             to be sent as have nothing to say"
        );
    }

    /// A box is pressed, and pressed again: the tick comes and goes, and the document is the record of
    /// which it is — the same place a page reads it back from and the cascade answers `:checked` from.
    #[test]
    fn a_box_pressed_twice_is_back_where_it_started() {
        let mut d = doc("<input id=c type=checkbox name=c>");
        let box_ = by_id(&d, "c");
        assert!(!is_settled(&d, box_), "as the page wrote it");
        assert!(settle(&mut d, box_), "the first press settles it");
        assert!(is_settled(&d, box_), "and the document knows");
        assert!(
            settle(&mut d, box_),
            "and the second press is somebody's business too"
        );
        assert!(!is_settled(&d, box_), "back where the page left it");
    }

    /// One button of a group, and only one: settling a radio takes the tick off every other one written
    /// with the same name in the same form, and pressing the settled one again moves nothing.
    #[test]
    fn one_radio_of_a_name_is_settled_at_a_time() {
        let mut d = doc("<form id=f>                                        \
               <input id=red type=radio name=size value=red>     \
               <input id=blu type=radio name=size value=blue>    \
               <input id=say type=radio name=say value=yes checked>  \
             </form>                                            \
             <input id=elsewhere type=radio name=size value=other checked>");
        let (red, blu, say, outside) = (
            by_id(&d, "red"),
            by_id(&d, "blu"),
            by_id(&d, "say"),
            by_id(&d, "elsewhere"),
        );
        assert!(settle(&mut d, blu), "the reader chooses blue");
        assert!(
            is_settled(&d, blu) && !is_settled(&d, red),
            "blue stands, red does not"
        );
        assert!(
            is_settled(&d, say),
            "another name in the same form is another question and keeps its answer"
        );
        assert!(
            is_settled(&d, outside),
            "and a radio outside the form is not this group at all"
        );
        assert!(
            entries(&d, by_id(&d, "f"), None).contains(&("size".to_string(), "blue".to_string())),
            "and the group sends the one that stands"
        );
        assert!(
            !settle(&mut d, blu),
            "pressing the settled one again is not a happening"
        );
        assert!(is_settled(&d, blu), "and the group is left as it stood");
    }

    /// Two radios with no form around them are still one question — HTML groups them by name among the
    /// document — and a checkbox is in nobody's group.
    #[test]
    fn radios_loose_on_a_page_are_one_question_and_boxes_are_their_own() {
        let mut d = doc("<input id=a type=radio name=colour value=a checked>  \
             <input id=b type=radio name=colour value=b>          \
             <input id=c type=checkbox name=c>");
        let (a, b, c) = (by_id(&d, "a"), by_id(&d, "b"), by_id(&d, "c"));
        assert!(
            settle(&mut d, b),
            "a box with no form is still a box a reader can choose"
        );
        assert!(
            is_settled(&d, b) && !is_settled(&d, a),
            "and it took the choice off its group"
        );
        assert!(
            settle(&mut d, c),
            "a loose checkbox settles on its own, nobody else being touched"
        );
        assert!(is_settled(&d, c));
    }

    /// A closed box answers to a press the way it answers to everything — not at all — and the chain of a
    /// hit is asked frontmost first, so a press finds the box rather than the element holding it.
    #[test]
    fn a_closed_box_settles_nothing_and_a_press_finds_the_box() {
        let mut d = doc(
            "<label id=l><input id=shut type=checkbox name=s disabled></label>  \
             <p id=p><input id=ok type=checkbox name=o></p>",
        );
        let (shut, ok, about, label) = (
            by_id(&d, "shut"),
            by_id(&d, "ok"),
            by_id(&d, "p"),
            by_id(&d, "l"),
        );
        assert!(!settles(&d, shut), "a closed box presses nothing");
        assert!(!settle(&mut d, shut), "nor is it settled by anything else");
        assert_eq!(
            settler_in(&d, &[ok, about]),
            Some(ok),
            "the box, not the paragraph around it"
        );
        assert_eq!(
            settler_in(&d, &[about]),
            None,
            "a paragraph is nobody's choice"
        );
        assert_eq!(
            settler_in(&d, &[label]),
            None,
            "and neither is the word written beside a box the page has closed"
        );
    }

    /// The word beside a box is a second way of settling it. A `<label>` speaks for the box its `for` names,
    /// from wherever the page put either of them, or for the box it holds; a label whose control is a field
    /// the reader writes in has no choice to settle and so says nothing.
    #[test]
    fn the_word_beside_a_box_is_a_second_way_to_settle_it() {
        let mut d = doc(
            "<label id=word for=terms>Agree</label>                        \
             <input id=terms type=checkbox name=terms>                     \
             <label id=inside>Red <input id=red type=radio name=c></label> \
             <label id=name>Name <input id=write type=text></label>        \
             <label id=both>Both <input id=also type=text><input id=later type=checkbox></label>",
        );
        let (word, inside, name, both) = (
            by_id(&d, "word"),
            by_id(&d, "inside"),
            by_id(&d, "name"),
            by_id(&d, "both"),
        );
        let (terms, red, later) = (by_id(&d, "terms"), by_id(&d, "red"), by_id(&d, "later"));
        assert_eq!(
            settler_in(&d, &[word]),
            Some(terms),
            "a `for` reaches the box it names from anywhere"
        );
        assert_eq!(
            settler_in(&d, &[inside]),
            Some(red),
            "and a label holding a box speaks for that box"
        );
        assert_eq!(
            settler_in(&d, &[name]),
            None,
            "a label about a field has nothing a reader settles"
        );
        assert_eq!(
            settler_in(&d, &[both]),
            None,
            "and a label holding a field and a box is about the field, which is HTML's rule"
        );
        assert_eq!(
            settler_in(&d, &[later, both]),
            Some(later),
            "while the box itself answers for a press that landed on it"
        );

        let pressed = settler_in(&d, &[word]).expect("the word speaks for a box");
        assert!(
            settle(&mut d, pressed),
            "and a press of the word settles the box it was written for"
        );
        assert!(
            is_settled(&d, terms),
            "the mark is on the box, where the painter and the form look"
        );
    }

    /// Whether an option wears the mark — read off the attribute, which is where the painter, the cascade and
    /// the form all read it from.
    fn marked(doc: &Document, option: NodeId) -> bool {
        doc.lookup("selected")
            .is_some_and(|a| doc.has_attr(option, a))
    }

    /// A `<select>` sends the option it stands at: the one the page marked, or — none being marked — its
    /// first. An option with no `value` of its own sends the words it shows, and a select with nothing in it,
    /// or with the page's hand still on it, says nothing at all.
    #[test]
    fn a_select_sends_the_option_it_stands_at() {
        let d = doc(
            "<form id=f>                                                                      \
               <select name=size><option value=s>Small</option><option value=l selected>Large</option></select> \
               <select name=plain><option>  first one  </option><option>second</option></select> \
               <select name=empty></select>                                                  \
               <select name=closed disabled><option value=x>Off</option></select>             \
             </form>",
        );
        assert_eq!(
            entries(&d, by_id(&d, "f"), None),
            vec![
                ("size".to_string(), "l".to_string()),
                ("plain".to_string(), "first one".to_string()),
            ],
            "the marked option, then the first of a select that marked none — its words with the ends \
             trimmed away, a page writing them as a sentence rather than as luggage"
        );
    }

    /// Choosing an option is the mark moving: one option wears it and the rest stop wearing it, the option
    /// the page closed is not on offer, and a select pressed back onto where it stands has moved nothing.
    #[test]
    fn choosing_an_option_moves_the_mark_and_leaves_the_rest() {
        let mut d = doc("<select id=s>                                         \
               <option id=a>One</option>                          \
               <option id=b selected>Two</option>                 \
               <option id=c disabled>Three</option>               \
             </select>");
        let (s, a, b, c) = (
            by_id(&d, "s"),
            by_id(&d, "a"),
            by_id(&d, "b"),
            by_id(&d, "c"),
        );
        assert_eq!(
            chosen(&d, s),
            Some(b),
            "the option the page marked is where the select stands"
        );
        assert!(
            !choose(&mut d, b),
            "pressing where it already stands moves nothing"
        );
        assert!(choose(&mut d, a), "pressing another moves it");
        assert_eq!(chosen(&d, s), Some(a));
        assert!(
            !marked(&d, b),
            "and the option the mark came off wears nothing now"
        );
        assert!(
            !choose(&mut d, c),
            "an option the page closed is not one a reader can choose"
        );
        assert_eq!(
            chosen(&d, s),
            Some(a),
            "the select stands where the reader left it"
        );
    }

    /// The keyboard walks a select's list and stops at its ends, stepping over the options the page closed —
    /// the ends being walls rather than a loop, which is what a reader pressing on at the bottom expects.
    #[test]
    fn the_keyboard_walks_a_select_and_stops_at_its_ends() {
        let mut d = doc("<select id=s>                                         \
               <option id=a>One</option>                          \
               <option id=b disabled>Two</option>                 \
               <option id=c>Three</option>                        \
             </select>");
        let (s, a, c) = (by_id(&d, "s"), by_id(&d, "a"), by_id(&d, "c"));
        assert_eq!(
            chosen(&d, s),
            Some(a),
            "the first option, none having been marked"
        );
        assert!(
            hop(&mut d, s, Hop::Onward),
            "the closed option is stepped over"
        );
        assert_eq!(chosen(&d, s), Some(c));
        assert!(
            !hop(&mut d, s, Hop::Onward),
            "the end of a list is a wall, not a loop"
        );
        assert!(
            hop(&mut d, s, Hop::First),
            "`First` reaches the top of the list from the bottom"
        );
        assert_eq!(chosen(&d, s), Some(a));
        assert!(!hop(&mut d, s, Hop::First), "and is a wall the other way");
        assert!(
            hop(&mut d, s, Hop::Last),
            "`Last` reaches the bottom from the top"
        );
        assert_eq!(chosen(&d, s), Some(c));
    }

    /// A page that marked no option still has an answer for its select, and this engine says so once, when
    /// the document arrives, rather than leaving the painter, the form and a page asking each to remember
    /// HTML's rule on their own.
    #[test]
    fn a_page_that_marked_no_option_is_marked_for() {
        let mut d = doc(
            "<select id=one><option id=a>A</option><option id=b>B</option></select>          \
             <select id=two><option id=c>C</option><option id=d selected>D</option></select>",
        );
        mark_default_options(&mut d);
        let (a, b, c, dd) = (
            by_id(&d, "a"),
            by_id(&d, "b"),
            by_id(&d, "c"),
            by_id(&d, "d"),
        );
        assert!(
            marked(&d, a),
            "the first option of a select that marked nothing wears the mark"
        );
        assert!(!marked(&d, b), "and its other options wear nothing");
        assert!(
            !marked(&d, c),
            "a select that marked an option is left exactly as it was written"
        );
        assert!(marked(&d, dd));
        assert_eq!(
            chosen(&d, by_id(&d, "one")),
            Some(a),
            "the answer the form reads is the marked one"
        );
    }
}
