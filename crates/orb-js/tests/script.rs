//! What a page can do from inside the realm, asked through the same channel the engine uses.
//!
//! These go over the real thread rather than calling into Boa directly, because the thread *is* the
//! design: an effect that only arrives when the realm is called in person is worth nothing to the
//! engine.

use orb_core::engine::ConsoleLevel;
use orb_js::{Effect, Element, Page, Runtime};

/// The document the fixture page is made of, written the way the engine writes it: one row per
/// element, in document order. The node ids are the parser's rather than consecutive, because a
/// tree full of text nodes leaves holes, and nothing may read an id as an index into this list.
///
/// ```html
/// <html>
///   <head></head>
///   <body id="top" class="page">
///     <h1 id="headline" class="big lead">Hello <em>world</em></h1>
///     <ul class="list"><li class="item">one</li><li class="item sel">two</li></ul>
///     <a href="/two.html" rel="next">two</a>
///   </body>
/// </html>
/// ```
fn document() -> Vec<Element> {
    vec![
        Element { node: 1, tag: "html".into(), parent: orb_js::NO_NODE, children: vec![2, 3], ..Default::default() },
        Element { node: 2, tag: "head".into(), parent: 1, ..Default::default() },
        Element {
            node: 3,
            tag: "body".into(),
            parent: 1,
            children: vec![4, 7, 10],
            id: "top".into(),
            classes: vec!["page".into()],
            attrs: vec![("id".into(), "top".into()), ("class".into(), "page".into())],
            text: "Hello world one two two".into(),
        },
        Element {
            node: 4,
            tag: "h1".into(),
            parent: 3,
            children: vec![5],
            id: "headline".into(),
            classes: vec!["big".into(), "lead".into()],
            attrs: vec![("id".into(), "headline".into()), ("class".into(), "big lead".into())],
            text: "Hello world".into(),
        },
        Element { node: 5, tag: "em".into(), parent: 4, text: "world".into(), ..Default::default() },
        Element {
            node: 7,
            tag: "ul".into(),
            parent: 3,
            children: vec![8, 9],
            classes: vec!["list".into()],
            attrs: vec![("class".into(), "list".into())],
            text: "onetwo".into(),
            ..Default::default()
        },
        Element {
            node: 8,
            tag: "li".into(),
            parent: 7,
            classes: vec!["item".into()],
            attrs: vec![("class".into(), "item".into())],
            text: "one".into(),
            ..Default::default()
        },
        Element {
            node: 9,
            tag: "li".into(),
            parent: 7,
            classes: vec!["item".into(), "sel".into()],
            attrs: vec![("class".into(), "item sel".into())],
            text: "two".into(),
            ..Default::default()
        },
        Element {
            node: 10,
            tag: "a".into(),
            parent: 3,
            attrs: vec![("href".into(), "/two.html".into()), ("rel".into(), "next".into())],
            text: "two".into(),
            ..Default::default()
        },
    ]
}

/// A page worth answering for: an address with a port, a query and a fragment, cookies already set,
/// a name, and the document above to read.
fn page() -> Page {
    Page {
        url: "https://example.test:8443/a/b?q=1#frag".to_string(),
        cookie: "sid=1; theme=dark".to_string(),
        user_agent: "orb-test/1".to_string(),
        title: "Example".to_string(),
        elements: document(),
    }
}

/// A realm with a document open in it.
fn opened() -> Runtime {
    let mut runtime = Runtime::new();
    let out = runtime.open(&page());
    assert_eq!(out.error, None, "opening a realm should not fail");
    runtime
}

/// The one effect a script should have produced, or the list it produced instead.
fn one(outcome: &orb_js::Outcome) -> &Effect {
    assert_eq!(outcome.effects.len(), 1, "expected exactly one effect, got {:?}", outcome.effects);
    &outcome.effects[0]
}

/// Fire an armed timer the way the engine does: by running the `source` the `Arm` effect named.
/// There is no other way in, which is the point — the callback never leaves the realm.
fn fire(runtime: &mut Runtime, id: u32) -> orb_js::Outcome {
    runtime.run(&format!("__orbFire({id})"), &page())
}

#[test]
fn console_lines_come_back_as_effects() {
    let mut runtime = opened();
    let out = runtime.run("console.log('hello', 1 + 1); console.warn('careful'); console.error('bad');", &page());
    assert_eq!(out.error, None);
    assert_eq!(
        out.effects,
        vec![
            Effect::Console { level: ConsoleLevel::Log, text: "hello 2".to_string() },
            Effect::Console { level: ConsoleLevel::Warn, text: "careful".to_string() },
            Effect::Console { level: ConsoleLevel::Error, text: "bad".to_string() },
        ],
        "the level is kept and the arguments joined with a space"
    );
}

#[test]
fn a_script_sees_the_page_it_was_asked_about() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        "[location.href, document.cookie, navigator.userAgent, document.title, document.URL].join('|')",
        &page(),
    );
    assert_eq!(
        out.value,
        "https://example.test:8443/a/b?q=1#frag|sid=1; theme=dark|orb-test/1|Example|https://example.test:8443/a/b?q=1#frag"
    );
}

#[test]
fn location_is_read_out_of_the_address_it_was_given() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        "[location.protocol, location.host, location.hostname, location.port, location.pathname, \
         location.search, location.hash, location.origin].join('|')",
        &page(),
    );
    assert_eq!(
        out.value,
        "https:|example.test:8443|example.test|8443|/a/b|?q=1|#frag|https://example.test:8443"
    );
}

#[test]
fn every_way_a_page_leaves_is_a_navigation() {
    let mut runtime = opened();
    for (source, expected) in [
        ("location.href = '/next'", "/next"),
        ("location.assign('/away')", "/away"),
        ("location.replace('/instead')", "/instead"),
        ("location = 'https://other.test/'", "https://other.test/"),
    ] {
        let out = runtime.run(source, &page());
        assert_eq!(out.effects, vec![Effect::Navigate(expected.to_string())], "`{source}` said {out:?}");
    }
    assert_eq!(runtime.run("location.reload()", &page()).effects, vec![Effect::Reload]);
}

#[test]
fn rewriting_part_of_the_address_sends_the_whole_thing() {
    let mut runtime = opened();
    // The page writes a fragment; what the engine has to resolve is an address, because that is all
    // a navigation can be.
    let out = runtime.run("location.hash = '#top'", &page());
    assert_eq!(out.effects, vec![Effect::Navigate("https://example.test:8443/a/b?q=1#top".to_string())]);
    let out = runtime.run("location.pathname = '/elsewhere'", &page());
    assert_eq!(out.effects, vec![Effect::Navigate("https://example.test:8443/elsewhere?q=1#frag".to_string())]);
}

#[test]
fn a_cookie_read_is_the_pages_and_a_write_is_an_effect() {
    let mut runtime = opened();
    assert_eq!(runtime.evaluate("document.cookie", &page()).value, "sid=1; theme=dark");
    let out = runtime.run("document.cookie = 'consent=yes; path=/; max-age=60'", &page());
    assert_eq!(one(&out), &Effect::Cookie("consent=yes; path=/; max-age=60".to_string()));
    // Reading it back is the engine's business: the jar has to say yes first, so a *later* call
    // answers with whatever the host hands in — a realm that remembered on its own would tell a
    // page about a cookie the jar refused.
    assert_eq!(runtime.evaluate("document.cookie", &page()).value, "sid=1; theme=dark");
}

#[test]
fn a_cookie_written_is_read_back_by_the_script_that_wrote_it() {
    let mut runtime = opened();
    let out = runtime.run("document.cookie = 'consent=yes; path=/'; console.log(document.cookie);", &page());
    // The effect is what the engine hands to the jar; the console line is the realm's own answer,
    // read on the line after the write. A page that sets a consent flag and reads the jar straight
    // back is the shape almost every consent banner has, and answering it with the cookies from
    // before the script started is a page that never sees its own answer.
    assert_eq!(
        out.effects,
        vec![
            Effect::Cookie("consent=yes; path=/".to_string()),
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "sid=1; theme=dark; consent=yes".to_string()
            },
        ],
        "the write lands first and the read sees it: {out:?}"
    );

    // The same name is a replacement rather than a second cookie, which is what a jar is.
    let out = runtime.run("document.cookie = 'theme=light'; console.log(document.cookie);", &page());
    assert_eq!(read_back(&out), "sid=1; theme=light");

    // `Max-Age=0` is how a page deletes one, and a page that deletes its session id should not be
    // told the session id is still there.
    let out = runtime.run("document.cookie = 'sid=; max-age=0'; console.log(document.cookie);", &page());
    assert_eq!(read_back(&out), "theme=dark");
}

/// What a script logged as its own `document.cookie`, which is the only part of the two effects
/// that is the realm's answer rather than the engine's errand.
fn read_back(outcome: &orb_js::Outcome) -> String {
    for effect in &outcome.effects {
        if let Effect::Console { text, .. } = effect {
            return text.clone();
        }
    }
    panic!("the script logged nothing: {outcome:?}");
}

#[test]
fn a_timer_is_armed_and_fired_by_the_engine() {
    let mut runtime = opened();
    let out = runtime.run("var ticks = 0; var id = setTimeout(function () { ticks += 1; console.log('tick ' + ticks); }, 250);", &page());
    let Effect::Arm { id, delay_ms, every, source } = one(&out) else {
        panic!("arming a timer should be the effect, got {out:?}");
    };
    assert_eq!(*delay_ms, 250);
    assert!(!every);
    assert_eq!(source, &format!("__orbFire({id})"));

    let fired = fire(&mut runtime, *id);
    assert_eq!(fired.effects, vec![Effect::Console { level: ConsoleLevel::Log, text: "tick 1".to_string() }]);
    assert!(fire(&mut runtime, *id).effects.is_empty(), "a timeout that has fired does not fire twice");
}

#[test]
fn an_interval_keeps_going_until_the_page_calls_it_off() {
    let mut runtime = opened();
    let out = runtime.run("var beats = 0; var id = setInterval(function () { beats += 1; console.log('beat ' + beats); }, 10);", &page());
    let Effect::Arm { id, every, .. } = one(&out) else { panic!("expected an Arm, got {out:?}") };
    assert!(every, "setInterval is the one that re-arms");
    let id = *id;

    assert_eq!(fire(&mut runtime, id).effects.len(), 1);
    let second = fire(&mut runtime, id);
    assert_eq!(second.effects, vec![Effect::Console { level: ConsoleLevel::Log, text: "beat 2".to_string() }]);

    let out = runtime.run("clearInterval(id)", &page());
    assert_eq!(one(&out), &Effect::Cancel(id));
    // The engine would not fire it after the Cancel, but the realm let go of the callback as well
    // rather than keeping a closure a page has no way to reach any more.
    assert!(fire(&mut runtime, id).effects.is_empty());
}

#[test]
fn a_timer_written_as_source_runs_as_global_code() {
    let mut runtime = opened();
    let out = runtime.run("var hits = 0; setTimeout('hits += 1; console.log(\"hit \" + hits);', 5);", &page());
    let Effect::Arm { id, delay_ms, .. } = one(&out) else { panic!("expected an Arm, got {out:?}") };
    assert_eq!(*delay_ms, 5);
    let fired = fire(&mut runtime, *id);
    assert_eq!(fired.effects, vec![Effect::Console { level: ConsoleLevel::Log, text: "hit 1".to_string() }]);
}

#[test]
fn a_broken_script_is_reported_and_the_realm_survives_it() {
    let mut runtime = opened();
    let out = runtime.run("this is not javascript", &page());
    assert!(out.error.is_some(), "a syntax error has to be said out loud");
    assert!(out.effects.is_empty());
    // The next script on the same page runs as if nothing had happened.
    assert_eq!(runtime.evaluate("1 + 1", &page()).value, "2");
}

#[test]
fn a_thrown_value_is_the_pages_own_problem() {
    let mut runtime = opened();
    let out = runtime.run("console.log('before'); nothingLikeThis(); console.log('after');", &page());
    let error = out.error.unwrap_or_default();
    assert!(error.contains("nothingLikeThis"), "the error should name what was missing: {error}");
    assert_eq!(out.effects, vec![Effect::Console { level: ConsoleLevel::Log, text: "before".to_string() }]);
}

#[test]
fn effects_before_a_failure_are_not_lost_with_it() {
    let mut runtime = opened();
    let out = runtime.run("document.cookie = 'kept=1'; throw new Error('stopped here');", &page());
    assert!(out.effects.contains(&Effect::Cookie("kept=1".to_string())), "the cookie was set before the throw: {out:?}");
    assert!(out.error.unwrap_or_default().contains("stopped here"));
}

#[test]
fn a_script_can_read_the_document_but_not_write_it() {
    let mut runtime = opened();
    // Reading the document is built. Writing it is not, and what is not built is *missing* rather
    // than stubbed: a `createElement` that returned an object nothing could attach it to would
    // leave the page believing it had painted something.
    let out = runtime.evaluate(
        "[typeof document.createElement, typeof document.body.innerHTML, \
         typeof document.body.addEventListener, typeof document.body.classList.add].join(',')",
        &page(),
    );
    assert_eq!(out.value, "undefined,undefined,undefined,undefined", "no half of a DOM pretends to exist");

    // The three properties a page would normally write are the exception: they are there to be read,
    // so writing one answers with the reason rather than doing nothing at all.
    let out = runtime.run("document.getElementById('headline').textContent = 'Goodbye'", &page());
    let error = out.error.unwrap_or_default();
    assert!(error.contains("cannot change this document"), "a write has to be refused out loud: {error}");
    assert_eq!(
        runtime.evaluate("document.getElementById('headline').textContent", &page()).value,
        "Hello world",
        "and the refusal means it, in this script and in the next"
    );
}

#[test]
fn a_selector_this_engine_cannot_read_is_an_error_not_an_empty_list() {
    let mut runtime = opened();
    // Every one of these is a selector that *means* something, in a grammar this engine does not
    // read. Answering with no matches would tell the page that nothing on it is hovered, adjacent
    // or first, which is a claim about the page rather than about the engine.
    for selector in ["a:hover", "ul > li", "li + li", "li ~ li", "li:nth-child(1)", "#headline em(", ""]
    {
        let source = format!("document.querySelectorAll({selector:?})");
        let out = runtime.evaluate(&source, &page());
        let error = out.error.unwrap_or_default();
        assert!(
            error.contains("this engine cannot read the selector"),
            "{selector:?} should be refused by name, got: {error}"
        );
        assert!(error.contains(selector), "{selector:?} should appear in the message: {error}");
    }
    // What is read is read properly, so a page that stays inside the grammar is never told it
    // cannot do something it just did.
    assert_eq!(runtime.evaluate("document.querySelectorAll('ul .item').length", &page()).value, "2");
}

#[test]
fn the_document_is_only_ready_when_the_engine_says_it_is() {
    let mut runtime = opened();
    assert_eq!(runtime.evaluate("document.readyState", &page()).value, "loading");
    runtime.run(
        "document.addEventListener('DOMContentLoaded', function () { console.log('ready ' + document.readyState); }); \
         window.addEventListener('load', function () { console.log('loaded ' + document.readyState); });",
        &page(),
    );
    let out = runtime.run("__orbReady()", &page());
    assert_eq!(
        out.effects,
        vec![Effect::Console { level: ConsoleLevel::Log, text: "ready interactive".to_string() }],
        "the scripts having run is DOMContentLoaded and nothing more: the page's images are still \
         out there, and `load` waits for them"
    );
    assert_eq!(runtime.evaluate("document.readyState", &page()).value, "interactive");
    let out = runtime.run("__orbLoad()", &page());
    assert_eq!(
        out.effects,
        vec![Effect::Console { level: ConsoleLevel::Log, text: "loaded complete".to_string() }]
    );
    assert_eq!(runtime.evaluate("document.readyState", &page()).value, "complete");
}

#[test]
fn a_promises_body_runs_before_the_answer_comes_back() {
    let mut runtime = opened();
    let out = runtime.run(
        "Promise.resolve().then(function () { console.log('later'); }); console.log('now');",
        &page(),
    );
    assert_eq!(
        out.effects,
        vec![
            Effect::Console { level: ConsoleLevel::Log, text: "now".to_string() },
            Effect::Console { level: ConsoleLevel::Log, text: "later".to_string() },
        ],
        "the microtask queue is drained before the script is answered"
    );
}

#[test]
fn a_title_change_reaches_the_tab() {
    let mut runtime = opened();
    assert_eq!(one(&runtime.run("document.title = 'New name'", &page())), &Effect::Title("New name".to_string()));
}

#[test]
fn calling_the_host_wrongly_does_not_take_the_realm_down() {
    let mut runtime = opened();
    let out = runtime.run(
        "__orbArm(); __orbConsole(); __orbCancel('not a number'); setTimeout(); clearTimeout(); \
         location.href = undefined; document.cookie = 7; console.log({}, null, undefined);",
        &page(),
    );
    assert!(runtime.is_alive(), "none of that is fatal: {out:?}");
    assert_eq!(runtime.evaluate("'still here'", &page()).value, "still here");
}

#[test]
fn a_realm_does_not_outlive_the_document_it_was_made_for() {
    let mut runtime = opened();
    runtime.run("var secret = 42; console.log('first page');", &page());
    assert_eq!(runtime.evaluate("typeof secret", &page()).value, "number");

    let mut elsewhere = page();
    elsewhere.url = "https://other.test/".to_string();
    runtime.open(&elsewhere);
    assert_eq!(
        runtime.evaluate("[typeof secret, location.href].join(' ')", &elsewhere).value,
        "undefined https://other.test/"
    );
    // The new document's own elements come back with it: the realm that forgot the last page forgot
    // its table too, and asked for this one again.
    assert_eq!(runtime.evaluate("document.getElementById('headline').id", &elsewhere).value, "headline");
}

// -- the document ----------------------------------------------------------------------------
//
// A script reading the page it was written into. Everything here is answered out of the element
// table the engine sends with the page — the realm has no tree of its own and no way back into the
// engine's — so these are the tests that say what that table is good for.

/// Ask the realm about its document and get one joined string back, so that a wrong answer shows
/// which of the reads is wrong rather than only that one of them is.
fn read(re: &mut Runtime, source: &str) -> String {
    let out = re.evaluate(source, &page());
    assert_eq!(out.error, None, "the script should not fail: {out:?}");
    out.value
}
#[test]
fn a_script_reads_what_the_page_was_written_with() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"[document.getElementById('headline').tagName,
                document.getElementById('headline').nodeName,
                document.getElementById('headline').localName,
                document.getElementById('headline').className,
                document.getElementById('headline').id,
                document.getElementById('headline').textContent,
                document.body.id,
                document.getElementsByTagName('li').length,
                document.getElementsByTagName('LI').length,
                document.title].join('|')"#
        ),
        "H1|H1|h1|big lead|headline|Hello world|top|2|2|Example",
        "the tag comes back as the DOM writes it and the classes as the page joined them"
    );
    // Attributes keep the value the page wrote and the ones that are not special, and are not
    // case-sensitive about their names, because that is how an HTML document stores them.
    assert_eq!(
        read(
            &mut runtime,
            r#"[document.body.querySelector('a').getAttribute('href'),
                document.body.querySelector('a').getAttribute('HREF'),
                document.body.querySelector('a').getAttribute('rel'),
                document.body.querySelector('a').hasAttribute('rel'),
                document.body.querySelector('a').hasAttribute('title'),
                document.body.querySelector('a').getAttribute('title') === null,
                document.getElementById('headline').getAttribute('class'),
                document.body.classList.contains('page'),
                document.body.classList.length,
                String(document.body.classList)].join('|')"#
        ),
        "/two.html|/two.html|next|true|false|true|big lead|true|1|page"
    );
}

#[test]
fn a_selector_finds_the_elements_a_page_would_have_found() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"[document.querySelectorAll('*').length,
                document.querySelectorAll('li').length,
                document.querySelectorAll('ul .item').length,
                document.querySelectorAll('.list .item.sel').length,
                document.querySelectorAll('.item.nonexistent').length,
                document.querySelectorAll('h1 em, a').length,
                document.querySelectorAll('a[href="/two.html"]').length,
                document.querySelectorAll('a[href="/three.html"]').length,
                document.querySelectorAll('a[rel]').length,
                document.querySelector('#headline').tagName,
                document.body.querySelector('li').textContent,
                document.querySelector('li').parentElement.className,
                document.querySelector('li.sel').closest('body').id,
                document.querySelector('em').matches('h1.lead em'),
                document.querySelector('em').matches('ul em')].join('|')"#
        ),
        // `*` counts every element of the fixture; a space means anywhere inside, so `ul .item`
        // reaches the two `<li>`s two levels down; and a descendant selector that runs off the top
        // of the tree simply does not match.
        "9|2|2|1|0|2|1|0|1|H1|one|list|top|true|false"
    );
    // A query asked of an element searches inside it and not around it: `li` is below `body` and not
    // below `h1`, and an element is never its own descendant.
    assert_eq!(
        read(
            &mut runtime,
            r#"[document.body.querySelectorAll('li').length,
                document.getElementById('headline').querySelectorAll('li').length,
                document.getElementById('headline').querySelector('em').textContent,
                document.body.querySelectorAll('*').length,
                document.documentElement.tagName].join('|')"#
        ),
        "2|0|world|6|HTML"
    );
}
#[test]
fn one_element_is_one_object_while_its_document_lives() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"var h1 = document.getElementById('headline');
               [h1 === document.getElementById('headline'),
                h1.parentNode === document.body,
                h1.parentElement.id,
                document.documentElement.parentNode === null,
                document.body.children.length,
                h1.children.length,
                h1.firstElementChild.textContent,
                document.body.lastElementChild.getAttribute('href'),
                h1.querySelector('li') === null,
                document.body.contains(h1.firstElementChild),
                h1.contains(document.querySelector('li')),
                h1.nodeType,
                String(h1)].join('|')"#
        ),
        // `<html>`'s parent is the document, which is not an element and so has no row: the tree
        // ends at the top rather than dangling. And `String(h1)` is the realm's own wording — there
        // is no `HTMLHeadingElement` here for a console to print, and an invented one would be a lie
        // about what the object is.
        "true|true|top|true|3|1|world|/two.html|true|true|false|1|[element h1]"
    );
    // The tree is the same tree in the next script the document runs, because the realm is the same
    // realm and the document it was made for has not changed underneath it.
    runtime.run("var seen = document.querySelector('.item')", &page());
    assert_eq!(
        read(&mut runtime, "seen === document.querySelector('.item')"),
        "true",
        "an element read twice, even in two scripts, is the one element it was the first time"
    );
}

#[test]
fn a_document_with_nothing_in_it_still_answers() {
    // `about:blank` has no elements at all, and a page that looks for one is told there is none
    // rather than being handed an object that answers with nothing.
    let blank = Page::default();
    let mut runtime = Runtime::new();
    runtime.open(&blank);
    let out = runtime.evaluate(
        "[document.body === null, document.head === null, document.documentElement === null, \
         document.getElementById('headline') === null, document.querySelectorAll('*').length, \
         document.getElementsByTagName('p').length, document.readyState].join('|')",
        &blank,
    );
    assert_eq!(out.error, None, "an empty document is not an error: {out:?}");
    assert_eq!(out.value, "true|true|true|true|0|0|loading");
    // And it stays answerable afterwards: reaching into a missing element is the page's own mistake,
    // the same as anywhere else, and no more fatal than that.
    let out = runtime.run("document.body.id = 'nope'", &blank);
    let error = out.error.unwrap_or_default();
    assert!(error.starts_with("TypeError"), "a missing element fails the script that reached for it: {error}");
    assert!(runtime.is_alive(), "and not the realm with it");
}


