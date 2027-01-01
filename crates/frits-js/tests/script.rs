//! What a page can do from inside the realm, asked through the same channel the engine uses.
//!
//! These go over the real thread rather than calling into Boa directly, because the thread *is* the
//! design: an effect that only arrives when the realm is called in person is worth nothing to the
//! engine.

use frits_core::engine::{ConsoleLevel, Modifiers};
use frits_js::{
    Effect, Element, Event, Mutation, MutationKind, Outcome, Page, Runtime, SocketEvent,
    StorageArea, NO_NODE,
};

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
        Element {
            node: 1,
            tag: "html".into(),
            parent: frits_js::NO_NODE,
            children: vec![2, 3],
            ..Default::default()
        },
        Element {
            node: 2,
            tag: "head".into(),
            parent: 1,
            ..Default::default()
        },
        Element {
            node: 3,
            tag: "body".into(),
            parent: 1,
            children: vec![4, 7, 10],
            id: "top".into(),
            classes: vec!["page".into()],
            attrs: vec![("id".into(), "top".into()), ("class".into(), "page".into())],
            text: "Hello world one two two".into(),
            ..Default::default()
        },
        Element {
            node: 4,
            tag: "h1".into(),
            parent: 3,
            children: vec![5],
            id: "headline".into(),
            classes: vec!["big".into(), "lead".into()],
            attrs: vec![
                ("id".into(), "headline".into()),
                ("class".into(), "big lead".into()),
            ],
            text: "Hello world".into(),
            ..Default::default()
        },
        Element {
            node: 5,
            tag: "em".into(),
            parent: 4,
            text: "world".into(),
            ..Default::default()
        },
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
            attrs: vec![
                ("href".into(), "/two.html".into()),
                ("rel".into(), "next".into()),
            ],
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
        user_agent: "frits-test/1".to_string(),
        title: "Example".to_string(),
        media: Default::default(),
        elements: document(),
        // Nothing has been made yet, so there is nothing to say what it became.
        adopted: Vec::new(),
        ..Default::default()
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
fn one(outcome: &frits_js::Outcome) -> &Effect {
    assert_eq!(
        outcome.effects.len(),
        1,
        "expected exactly one effect, got {:?}",
        outcome.effects
    );
    &outcome.effects[0]
}

/// Fire an armed timer the way the engine does: by running the `source` the `Arm` effect named.
/// There is no other way in, which is the point — the callback never leaves the realm.
fn fire(runtime: &mut Runtime, id: u32) -> frits_js::Outcome {
    runtime.run(&format!("__fritsFire({id})"), &page())
}

#[test]
fn image_elements_expose_their_dom_collection_and_loading_state() {
    let mut elements = document();
    elements[2].children.push(11);
    elements.push(Element {
        node: 11,
        tag: "img".into(),
        parent: 3,
        id: "hero".into(),
        attrs: vec![
            ("id".into(), "hero".into()),
            ("src".into(), "pic.png".into()),
            ("width".into(), "20".into()),
            ("height".into(), "30".into()),
        ],
        ..Default::default()
    });
    let mut page = page();
    page.elements = elements;
    page.image_states = vec![(
        11,
        frits_js::ImageState {
            src: "https://example.test:8443/a/pic.png".into(),
            natural_width: 2,
            natural_height: 3,
            complete: true,
        },
    )];
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.evaluate(
        r#"[
          typeof Image,
          typeof HTMLImageElement,
          document.images.length,
          document.images.item(0) === document.querySelector('img'),
          document.images.namedItem('hero') === document.images[0],
          document.images[0] instanceof HTMLImageElement,
          document.images[0].src,
          document.images[0].currentSrc,
          document.images[0].naturalWidth,
          document.images[0].naturalHeight,
          document.images[0].complete,
          document.images[0].width,
          document.images[0].height,
          (function () {
            var im = new Image(32, 16);
            return [im instanceof HTMLImageElement, im.width, im.height,
                    im.complete, im.naturalWidth].join(':');
          })()
        ].join('|')"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "function|function|1|true|true|true|https://example.test:8443/a/pic.png|https://example.test:8443/a/pic.png|2|3|true|20|30|true:32:16:true:0"
    );
}

#[test]
fn svg_elements_have_their_own_constructor_without_capturing_html() {
    let mut elements = document();
    elements[2].children.push(11);
    elements.push(Element {
        node: 11,
        tag: "svg".into(),
        parent: 3,
        children: vec![12],
        ..Default::default()
    });
    elements.push(Element {
        node: 12,
        tag: "path".into(),
        parent: 11,
        ..Default::default()
    });
    let mut page = page();
    page.elements = elements;
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.evaluate(
        "[document.querySelector('svg') instanceof SVGElement, document.querySelector('path') instanceof SVGElement, document.body instanceof SVGElement, document.createElement('svg') instanceof SVGElement, document.createElement('div') instanceof SVGElement, document.createElementNS('http://www.w3.org/2000/svg', 'path') instanceof SVGElement].join('|')",
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "true|true|false|true|false|true");
    let namespaces = runtime.evaluate(
        "[document.querySelector('svg').namespaceURI, document.body.namespaceURI, document.createElementNS('http://www.w3.org/2000/svg', 'path').namespaceURI].join('|')",
        &page,
    );
    assert_eq!(namespaces.error, None, "{namespaces:?}");
    assert_eq!(
        namespaces.value,
        "http://www.w3.org/2000/svg|http://www.w3.org/1999/xhtml|http://www.w3.org/2000/svg"
    );
}

#[test]
fn console_lines_come_back_as_effects() {
    let mut runtime = opened();
    let out = runtime.run(
        "console.log('hello', 1 + 1); console.warn('careful'); console.error('bad');",
        &page(),
    );
    assert_eq!(out.error, None);
    assert_eq!(
        out.effects,
        vec![
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "hello 2".to_string()
            },
            Effect::Console {
                level: ConsoleLevel::Warn,
                text: "careful".to_string()
            },
            Effect::Console {
                level: ConsoleLevel::Error,
                text: "bad".to_string()
            },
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
        "https://example.test:8443/a/b?q=1#frag|sid=1; theme=dark|frits-test/1|Example|https://example.test:8443/a/b?q=1#frag"
    );
}

#[test]
fn media_queries_are_answered_from_the_current_viewport() {
    let mut runtime = opened();
    let mut current = page();
    current.media.width = 1280.0;
    current.media.height = 800.0;
    current.media.dppx = 2.0;
    current.media.dark = true;

    let out = runtime.evaluate(
        "[innerWidth, innerHeight, devicePixelRatio,\n\
         matchMedia('(min-width: 1000px)').matches,\n\
         matchMedia('(max-width: 600px)').matches,\n\
         matchMedia('(prefers-color-scheme: dark)').matches,\n\
         matchMedia('(prefers-color-scheme: light)').matches,\n\
         matchMedia('(min-resolution: 2dppx)').matches].join('|')",
        &current,
    );
    assert_eq!(out.error, None, "media queries should not fail: {out:?}");
    assert_eq!(out.value, "1280|800|2|true|false|true|false|true");

    // Keep the same MediaQueryList alive and change the page handed to the next request. Its
    // `matches` getter must ask the engine again rather than freeze the first answer.
    runtime.run(
        "window.narrowQuery = matchMedia('(max-width: 600px)')",
        &current,
    );
    current.media.width = 500.0;
    current.media.height = 700.0;
    current.media.dppx = 1.0;
    current.media.dark = false;
    let out = runtime.evaluate(
        "[innerWidth, innerHeight, devicePixelRatio, narrowQuery.matches,\n\
         matchMedia('(prefers-color-scheme: dark)').matches,\n\
         matchMedia('(prefers-color-scheme: light)').matches].join('|')",
        &current,
    );
    assert_eq!(out.error, None, "media queries should not fail: {out:?}");
    assert_eq!(out.value, "500|700|1|true|false|true");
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
        assert_eq!(
            out.effects,
            vec![Effect::Navigate(expected.to_string())],
            "`{source}` said {out:?}"
        );
    }
    assert_eq!(
        runtime.run("location.reload()", &page()).effects,
        vec![Effect::Reload]
    );
}

#[test]
fn history_writes_are_visible_immediately_and_cross_as_plain_effects() {
    let mut page = page();
    page.history_state = "{\"from\":\"host\"}".into();
    page.history_length = 4;
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.run(
        "console.log([history.state.from, history.length, location.href].join('|'));\n\
         history.pushState({ page: 2 }, '', '/next');\n\
         console.log([history.state.page, history.length, location.href].join('|'));\n\
         history.replaceState({ page: 3 }, '', '/replaced');\n\
         console.log([history.state.page, history.length, location.href].join('|'));\n\
         history.go(-1);",
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert!(out.effects.contains(&Effect::Console {
        level: ConsoleLevel::Log,
        text: "host|4|https://example.test:8443/a/b?q=1#frag".into(),
    }));
    assert!(out.effects.contains(&Effect::Console {
        level: ConsoleLevel::Log,
        text: "2|5|https://example.test:8443/next".into(),
    }));
    assert!(out.effects.contains(&Effect::Console {
        level: ConsoleLevel::Log,
        text: "3|5|https://example.test:8443/replaced".into(),
    }));
    assert!(out.effects.contains(&Effect::HistoryNavigate {
        url: "https://example.test:8443/next".into(),
        state: "{\"page\":2}".into(),
        replace: false,
    }));
    assert!(out.effects.contains(&Effect::HistoryNavigate {
        url: "https://example.test:8443/replaced".into(),
        state: "{\"page\":3}".into(),
        replace: true,
    }));
    assert!(out.effects.contains(&Effect::HistoryGo(-1)));

    let mut next = page.clone();
    next.url = "https://example.test:8443/replaced".into();
    next.history_state = "{\"page\":3}".into();
    next.history_length = 5;
    assert_eq!(
        runtime
            .evaluate(
                "[history.state.page, history.length, location.href].join('|')",
                &next
            )
            .value,
        "3|5|https://example.test:8443/replaced"
    );
}

#[test]
fn rewriting_part_of_the_address_sends_the_whole_thing() {
    let mut runtime = opened();
    // The page writes a fragment; what the engine has to resolve is an address, because that is all
    // a navigation can be.
    let out = runtime.run("location.hash = '#top'", &page());
    assert_eq!(
        out.effects,
        vec![Effect::Navigate(
            "https://example.test:8443/a/b?q=1#top".to_string()
        )]
    );
    let out = runtime.run("location.pathname = '/elsewhere'", &page());
    assert_eq!(
        out.effects,
        vec![Effect::Navigate(
            "https://example.test:8443/elsewhere?q=1#frag".to_string()
        )]
    );
}

#[test]
fn a_cookie_read_is_the_pages_and_a_write_is_an_effect() {
    let mut runtime = opened();
    assert_eq!(
        runtime.evaluate("document.cookie", &page()).value,
        "sid=1; theme=dark"
    );
    let out = runtime.run(
        "document.cookie = 'consent=yes; path=/; max-age=60'",
        &page(),
    );
    assert_eq!(
        one(&out),
        &Effect::Cookie("consent=yes; path=/; max-age=60".to_string())
    );
    // Reading it back is the engine's business: the jar has to say yes first, so a *later* call
    // answers with whatever the host hands in — a realm that remembered on its own would tell a
    // page about a cookie the jar refused.
    assert_eq!(
        runtime.evaluate("document.cookie", &page()).value,
        "sid=1; theme=dark"
    );
}

#[test]
fn a_cookie_written_is_read_back_by_the_script_that_wrote_it() {
    let mut runtime = opened();
    let out = runtime.run(
        "document.cookie = 'consent=yes; path=/'; console.log(document.cookie);",
        &page(),
    );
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
    let out = runtime.run(
        "document.cookie = 'theme=light'; console.log(document.cookie);",
        &page(),
    );
    assert_eq!(read_back(&out), "sid=1; theme=light");

    // `Max-Age=0` is how a page deletes one, and a page that deletes its session id should not be
    // told the session id is still there.
    let out = runtime.run(
        "document.cookie = 'sid=; max-age=0'; console.log(document.cookie);",
        &page(),
    );
    assert_eq!(read_back(&out), "theme=dark");
}

/// What a script logged as its own `document.cookie`, which is the only part of the two effects
/// that is the realm's answer rather than the engine's errand.
fn read_back(outcome: &frits_js::Outcome) -> String {
    for effect in &outcome.effects {
        if let Effect::Console { text, .. } = effect {
            return text.clone();
        }
    }
    panic!("the script logged nothing: {outcome:?}");
}

#[test]
fn storage_reads_come_from_the_current_origin_snapshots() {
    let mut runtime = opened();
    let mut current = page();
    current.storage_available = true;
    current.local_storage = [("alpha".into(), "1".into()), ("beta".into(), "2".into())]
        .into_iter()
        .collect();
    current.session_storage = [("session".into(), "yes".into())].into_iter().collect();

    let out = runtime.evaluate(
        "[localStorage.length, localStorage.key(0), localStorage.getItem('alpha'),\n\
          localStorage.getItem('missing') === null, sessionStorage.getItem('session'),\n\
          localStorage === window.localStorage, localStorage instanceof Storage].join('|')",
        &current,
    );
    assert_eq!(out.error, None, "storage reads should not fail: {out:?}");
    assert_eq!(out.value, "2|alpha|1|true|yes|true|true");
}

#[test]
fn storage_writes_are_effects_and_are_visible_to_the_same_script() {
    let mut runtime = opened();
    let mut current = page();
    current.storage_available = true;
    current.local_storage = [("alpha".into(), "1".into()), ("beta".into(), "2".into())]
        .into_iter()
        .collect();
    current.session_storage = [("session".into(), "yes".into())].into_iter().collect();

    let out = runtime.run(
        "localStorage.setItem('gamma', 42);\n\
         localStorage.setItem('alpha', 'updated');\n\
         sessionStorage.setItem('tab', true);\n\
         console.log([localStorage.getItem('gamma'), localStorage.getItem('alpha'),\n\
           sessionStorage.getItem('tab'), localStorage.length].join('|'));\n\
         localStorage.removeItem('missing'); localStorage.removeItem('beta');\n\
         sessionStorage.clear();",
        &current,
    );
    assert_eq!(out.error, None, "storage writes should not fail: {out:?}");
    assert_eq!(
        out.effects,
        vec![
            Effect::StorageSet {
                area: StorageArea::Local,
                key: "gamma".into(),
                value: "42".into(),
            },
            Effect::StorageSet {
                area: StorageArea::Local,
                key: "alpha".into(),
                value: "updated".into(),
            },
            Effect::StorageSet {
                area: StorageArea::Session,
                key: "tab".into(),
                value: "true".into(),
            },
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "42|updated|true|3".into(),
            },
            Effect::StorageRemove {
                area: StorageArea::Local,
                key: "beta".into(),
            },
            Effect::StorageClear {
                area: StorageArea::Session,
            },
        ],
        "writes retain their order and a missing removal is a no-op: {out:?}"
    );

    let mut empty = page();
    empty.storage_available = true;
    let out = runtime.run(
        "localStorage.setItem('x', '1'); localStorage.setItem('x', '1');\n\
         localStorage.removeItem('x'); localStorage.removeItem('x');\n\
         localStorage.clear(); sessionStorage.clear();",
        &empty,
    );
    assert_eq!(
        out.effects,
        vec![
            Effect::StorageSet {
                area: StorageArea::Local,
                key: "x".into(),
                value: "1".into(),
            },
            Effect::StorageRemove {
                area: StorageArea::Local,
                key: "x".into(),
            },
        ],
        "same-value writes and empty removals or clears change nothing"
    );
}

#[test]
fn opaque_origins_refuse_storage_and_storage_cannot_be_constructed() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        "var names = [];\n\
         ['localStorage', 'sessionStorage'].forEach(function (name) {\n\
           try { window[name]; names.push('allowed'); } catch (e) { names.push(e.name); }\n\
         });\n\
         var constructor;\n\
         try { new Storage(); } catch (e) { constructor = e.name; }\n\
         names.join('|') + '|' + constructor",
        &page(),
    );
    assert_eq!(
        out.error, None,
        "the feature detection should catch: {out:?}"
    );
    assert_eq!(out.value, "SecurityError|SecurityError|TypeError");
}

#[test]
fn a_timer_is_armed_and_fired_by_the_engine() {
    let mut runtime = opened();
    let out = runtime.run("var ticks = 0; var id = setTimeout(function () { ticks += 1; console.log('tick ' + ticks); }, 250);", &page());
    let Effect::Arm {
        id,
        delay_ms,
        every,
        source,
    } = one(&out)
    else {
        panic!("arming a timer should be the effect, got {out:?}");
    };
    assert_eq!(*delay_ms, 250);
    assert!(!every);
    assert_eq!(source, &format!("__fritsFire({id})"));

    let fired = fire(&mut runtime, *id);
    assert_eq!(
        fired.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "tick 1".to_string()
        }]
    );
    assert!(
        fire(&mut runtime, *id).effects.is_empty(),
        "a timeout that has fired does not fire twice"
    );
}

#[test]
fn an_interval_keeps_going_until_the_page_calls_it_off() {
    let mut runtime = opened();
    let out = runtime.run("var beats = 0; var id = setInterval(function () { beats += 1; console.log('beat ' + beats); }, 10);", &page());
    let Effect::Arm { id, every, .. } = one(&out) else {
        panic!("expected an Arm, got {out:?}")
    };
    assert!(every, "setInterval is the one that re-arms");
    let id = *id;

    assert_eq!(fire(&mut runtime, id).effects.len(), 1);
    let second = fire(&mut runtime, id);
    assert_eq!(
        second.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "beat 2".to_string()
        }]
    );

    let out = runtime.run("clearInterval(id)", &page());
    assert_eq!(one(&out), &Effect::Cancel(id));
    // The engine would not fire it after the Cancel, but the realm let go of the callback as well
    // rather than keeping a closure a page has no way to reach any more.
    assert!(fire(&mut runtime, id).effects.is_empty());
}

#[test]
fn a_timer_written_as_source_runs_as_global_code() {
    let mut runtime = opened();
    let out = runtime.run(
        "var hits = 0; setTimeout('hits += 1; console.log(\"hit \" + hits);', 5);",
        &page(),
    );
    let Effect::Arm { id, delay_ms, .. } = one(&out) else {
        panic!("expected an Arm, got {out:?}")
    };
    assert_eq!(*delay_ms, 5);
    let fired = fire(&mut runtime, *id);
    assert_eq!(
        fired.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "hit 1".to_string()
        }]
    );
}

#[test]
fn a_broken_script_is_reported_and_the_realm_survives_it() {
    let mut runtime = opened();
    let out = runtime.run("this is not javascript", &page());
    assert!(
        out.error.is_some(),
        "a syntax error has to be said out loud"
    );
    assert!(out.effects.is_empty());
    // The next script on the same page runs as if nothing had happened.
    assert_eq!(runtime.evaluate("1 + 1", &page()).value, "2");
}

#[test]
fn a_thrown_value_is_the_pages_own_problem() {
    let mut runtime = opened();
    let out = runtime.run(
        "console.log('before'); nothingLikeThis(); console.log('after');",
        &page(),
    );
    let error = out.error.unwrap_or_default();
    assert!(
        error.contains("nothingLikeThis"),
        "the error should name what was missing: {error}"
    );
    assert_eq!(
        out.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "before".to_string()
        }]
    );
}

#[test]
fn effects_before_a_failure_are_not_lost_with_it() {
    let mut runtime = opened();
    let out = runtime.run(
        "document.cookie = 'kept=1'; throw new Error('stopped here');",
        &page(),
    );
    assert!(
        out.effects.contains(&Effect::Cookie("kept=1".to_string())),
        "the cookie was set before the throw: {out:?}"
    );
    assert!(out.error.unwrap_or_default().contains("stopped here"));
}

#[test]
fn a_script_can_read_the_document_and_write_it() {
    let mut runtime = opened();
    // The tree can be written to and a fragment can be parsed into it. The
    // engine, rather than the realm, owns that parser and the resulting nodes.
    let out = runtime.evaluate(
        "[typeof document.createElement, typeof document.body.innerHTML, \
         typeof document.body.appendChild, typeof document.body.classList.add].join(',')",
        &page(),
    );
    assert_eq!(
        out.value, "function,string,function,function",
        "a page can build a tree and write a fragment into it"
    );

    assert_eq!(
        read(&mut runtime, "typeof document.body.addEventListener"),
        "function",
        "a page can hang something on an element, because the engine will knock on it"
    );

    // Writing to an element the document already holds is one effect naming the node and the words.
    let out = runtime.run(
        "document.getElementById('headline').textContent = 'Goodbye'",
        &page(),
    );
    assert_eq!(
        out.effects,
        vec![Effect::Text {
            node: 4,
            text: "Goodbye".to_string()
        }],
        "the write is the engine's to carry out: {out:?}"
    );

    // The script that wrote it reads back what it wrote, in the same script. The engine is not told
    // anything until the run returns, so a page reading its own write would otherwise be reading the
    // document as it was a moment before — which is the one thing nobody means by writing something.
    assert_eq!(
        read(
            &mut runtime,
            "document.getElementById('headline').textContent = 'Again'; \
             document.getElementById('headline').textContent"
        ),
        "Again"
    );

    // And the next script is answered out of the document the engine handed over, which still says
    // what the page was written with. The realm did not remember the write on its own account: the
    // effect is the only thing that left, and a page is told the truth about the document it was
    // given rather than about one that only exists in a script's imagination.
    assert_eq!(
        runtime
            .evaluate("document.getElementById('headline').textContent", &page())
            .value,
        "Hello world"
    );
}

#[test]
fn offset_dimensions_come_from_the_layout_rectangle() {
    let mut page = page();
    page.rects = vec![(3, [10.0, 20.0, 300.4, 400.6])];
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.evaluate(
        "[document.body.offsetWidth, document.body.offsetHeight, document.body.getBoundingClientRect().width].join('|')",
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "300|401|300.4");
}

#[test]
fn optimistic_geometry_tracks_details_and_image_buttons() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var box = document.createElement('div');
           box.style.cssText = 'width:120px;height:40px';
           document.body.appendChild(box);
           var boxSize = [box.offsetWidth, box.offsetHeight].join(':');
           var details = document.createElement('details');
           details.innerHTML = '<summary>a</summary>b';
           document.body.appendChild(details);
           var closed = details.offsetHeight;
           details.open = true;
           var opened = details.offsetHeight;
           var input = document.createElement('input');
           input.type = 'image';
           input.style.display = 'inline-block';
           document.body.appendChild(input);
           input.setAttribute('width', '100');
           input.setAttribute('height', '100');
           [boxSize, closed > 0, opened > closed, input.offsetWidth, input.offsetHeight].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "120:40|true|true|100|100",
        "geometry after optimistic writes comes from real layout: {out:?}"
    );
}

#[test]
fn optimistic_geometry_sizes_inline_svg() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var host = document.createElement('div');
           host.innerHTML = '<svg width="42" height="42" xmlns="http://www.w3.org/2000/svg"></svg>';
           document.body.appendChild(host);
           var box = host.firstChild.getBoundingClientRect();
           [box.width, box.height].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "42|42");
}

#[test]
fn scroll_into_view_requests_normalized_alignment_from_the_engine() {
    let mut runtime = opened();
    let out = runtime.run(
        "document.body.scrollIntoView({block: 'center', inline: 'end'});\n\
         document.body.scrollIntoView(false);",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.effects,
        vec![
            Effect::ScrollIntoView {
                node: 3,
                block: "center".into(),
                inline: "end".into(),
            },
            Effect::ScrollIntoView {
                node: 3,
                block: "end".into(),
                inline: "nearest".into(),
            },
        ]
    );
}

#[test]
fn scroll_into_view_is_visible_to_the_same_script() {
    let mut page = page();
    page.viewport = [800.0, 600.0, 0.0, 0.0];
    page.rects = vec![
        (1, [0.0, 0.0, 800.0, 1500.0]),
        (10, [20.0, 400.0, 100.0, 50.0]),
    ];
    page.scroll_sizes = vec![(1, [800.0, 1500.0]), (10, [100.0, 50.0])];
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.evaluate(
        r#"var target = document.querySelector('a');
           target.scrollIntoView({block: 'start'});
           var first = [scrollY, pageYOffset, target.getBoundingClientRect().top].join(':');
           target.scrollIntoView({block: 'nearest'});
           var second = [scrollY, target.getBoundingClientRect().top].join(':');
           document.body.removeChild(target);
           target.scrollIntoView({block: 'start'});
           [first, second, scrollY].join('|');"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "400:400:0|400:0|400",
        "offset, aliases, rectangles, repeated nearest alignment, and detached targets agree"
    );
}

#[test]
fn scroll_into_view_measures_a_new_target_before_returning() {
    let mut page = page();
    page.viewport = [800.0, 600.0, 0.0, 0.0];
    page.rects = vec![(1, [0.0, 0.0, 800.0, 1500.0])];
    page.scroll_sizes = vec![(1, [800.0, 1500.0])];
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.evaluate(
        r#"var late = document.createElement('div');
           late.style.cssText = 'height:100px;margin-top:400px';
           document.body.appendChild(late);
           var after = document.createElement('div');
           after.style.height = '1000px';
           document.body.appendChild(after);
           late.scrollIntoView({block: 'start'});
           [scrollY, late.getBoundingClientRect().top].join('|');"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    let values: Vec<f64> = out
        .value
        .split('|')
        .map(|value| value.parse::<f64>().expect("numeric scroll result"))
        .collect();
    assert_eq!(values.len(), 2, "{out:?}");
    assert!(values[0] > 0.0, "a new target should scroll: {out:?}");
    assert!(
        values[1].abs() < 0.01,
        "the new target should be at the viewport start immediately: {out:?}"
    );
}

#[test]
fn anchor_href_resolves_and_rel_reflects_the_attribute() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var a = document.querySelector('a'); [a.href, a.rel].join('|')"
        ),
        "https://example.test:8443/two.html|next"
    );
    assert_eq!(
        read(
            &mut runtime,
            "var a = document.querySelector('a'); a.href = '../next'; a.rel = 'external'; \
             [a.href, a.getAttribute('href'), a.rel].join('|')"
        ),
        "https://example.test:8443/next|../next|external"
    );
}

#[test]
fn has_child_nodes_includes_text_and_element_children() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "[document.body.hasChildNodes(), document.createElement('div').hasChildNodes()].join('|')"
        ),
        "true|false"
    );
    assert_eq!(
        read(
            &mut runtime,
            "var d = document.createElement('div'); \
             d.appendChild(document.createTextNode('words')); d.hasChildNodes()"
        ),
        "true"
    );
}

// --- Writing the tree ---------------------------------------------------------------------------
//
// A page building a document rather than being given one. An element stays a description in the
// realm until something puts it anywhere, and what follows is what the engine is told when it does —
// so these say what a page's `createElement` and `appendChild` cost, and what they cost nothing.

/// The number the realm invents for the first element a page makes in a fresh realm. Counting is
/// downward from just under [`frits_js::NO_NODE`], so it is a number no document would hand out.
const FIRST_MADE: u32 = u32::MAX - 1;

#[test]
fn a_page_can_build_an_element_and_put_it_somewhere() {
    let mut runtime = opened();
    let out = runtime.run(
        "var el = document.createElement('p'); el.textContent = 'hi'; document.body.appendChild(el);",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.effects,
        vec![
            Effect::Create {
                temp: FIRST_MADE,
                tag: "p".to_string(),
                words: false,
                comment: false,
                text: "hi".to_string(),
            },
            Effect::Put {
                parent: 3,
                child: FIRST_MADE,
                before: None,
            },
        ],
        "the words written before the element went anywhere go in with it: {out:?}"
    );
}

#[test]
fn append_and_src_reflect_into_the_tree_and_attributes() {
    let mut runtime = opened();
    let out = runtime.run(
        "var s = document.createElement('script'); s.src = 'dynamic.js';\n\
         document.head.append(s, 'tail');\n\
         [s.src, s.getAttribute('src'), document.head.children.length,\n\
          document.head.children[1].nodeType].join('|');",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "dynamic.js|dynamic.js|2|3");
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::SetAttr { node, name, value }
                if *node == FIRST_MADE && name == "src" && value == "dynamic.js"
        )),
        "assigning src writes the attribute, not just a JavaScript property: {:?}",
        out.effects
    );
    assert!(
        out.effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Put { parent: 2, .. }))
            .count()
            == 2,
        "both the element and the string argument were inserted into head: {:?}",
        out.effects
    );
}

#[test]
fn remove_detaches_an_element_through_the_same_tree_effect() {
    let mut runtime = opened();
    let out = runtime.run(
        "var s = document.createElement('script'); document.head.append(s); s.remove();",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::Take { parent: 2, child } if *child == FIRST_MADE
        )),
        "remove uses the parent and child identity: {:?}",
        out.effects
    );
}

#[test]
fn an_element_made_and_never_put_anywhere_costs_the_document_nothing() {
    let mut runtime = opened();
    // The whole reason an element is a description until something places it: a page that builds a
    // list and throws half of it away should not leave the other half in the document, findable by
    // `getElementById` and painted by nobody.
    let out = runtime.run(
        "var a = document.createElement('div'); a.id = 'ghost'; \
         var b = document.createElement('span'); b.textContent = 'nowhere';",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert!(
        out.effects.is_empty(),
        "nothing was placed, so the document was not told about any of it: {out:?}"
    );
    // The elements are still there to be read, because the page is holding them.
    assert_eq!(
        read(
            &mut runtime,
            "var g = document.createElement('div'); \
             [g.tagName, g.nodeType, g.textContent, g.children.length].join('|')"
        ),
        "DIV|1||0"
    );
}

#[test]
fn the_class_list_writes_back_the_attribute_it_is_read_from() {
    let mut runtime = opened();
    let out = runtime.run(
        "var t = document.getElementById('headline'); \
         t.classList.add('fresh'); t.classList.remove('lead');",
        &page(),
    );
    assert_eq!(
        out.effects,
        vec![
            Effect::SetAttr {
                node: 4,
                name: "class".to_string(),
                value: "big lead fresh".to_string(),
            },
            Effect::SetAttr {
                node: 4,
                name: "class".to_string(),
                value: "big fresh".to_string(),
            },
        ],
        "the whole list written back each time, the attribute being the one place it lives: {out:?}"
    );
    // And the script that wrote it reads back what it wrote, in the same script.
    assert_eq!(
        read(
            &mut runtime,
            "var t = document.getElementById('headline'); t.classList.add('fresh'); t.className"
        ),
        "big lead fresh"
    );
}

#[test]
fn dom_exception_is_a_constructible_error() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var e = new DOMException('bad state', 'InvalidStateError'); \
             [typeof DOMException, e instanceof Error, e.name, e.message, e.code, \
              DOMException.prototype.constructor === DOMException].join('|')"
        ),
        "function|true|InvalidStateError|bad state|0|true"
    );
}

#[test]
fn dom_token_list_values_are_iterable() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "[...document.getElementById('headline').classList.values()].join('|')"
        ),
        "big|lead"
    );
    assert_eq!(
        read(
            &mut runtime,
            "Array.from(document.getElementById('headline').classList.values()).length"
        ),
        "2"
    );
}

#[test]
fn a_child_taken_out_is_told_to_the_engine() {
    let mut runtime = opened();
    let out = runtime.run(
        "document.body.removeChild(document.getElementById('headline'))",
        &page(),
    );
    assert_eq!(
        out.effects,
        vec![Effect::Take {
            parent: 3,
            child: 4
        }],
        "{out:?}"
    );
}

#[test]
fn a_child_replaced_takes_the_place_of_the_one_it_replaces() {
    let mut runtime = opened();
    // `replaceChild` is *replace*: the new node stands where the old one stood, and the list keeps
    // its order. Appending it instead would leave a page reading `firstChild` reading the wrong end
    // of a list it had only just reordered.
    assert_eq!(
        read(
            &mut runtime,
            r#"var list = document.createElement('ul');
               list.appendChild(document.createElement('li'));
               list.appendChild(document.createElement('li'));
               var fresh = document.createElement('li');
               list.replaceChild(fresh, list.firstChild);
               [list.children.length, list.firstChild === fresh].join('|')"#
        ),
        "2|true"
    );
    // And the engine is told: the new node in front of the old one, then the old one gone.
    let out = runtime.run(
        "var list = document.querySelector('ul'); \
         var fresh = document.createElement('li'); \
         list.replaceChild(fresh, list.firstChild);",
        &page(),
    );
    assert!(
        out.effects.iter().any(|e| matches!(e, Effect::Take { .. })),
        "the old child is taken out: {out:?}"
    );
    assert!(
        out.effects.iter().any(|e| matches!(e, Effect::Put { .. })),
        "and the new one put in: {out:?}"
    );
}

#[test]
fn element_tag_lookup_and_replace_children_follow_the_dom_tree() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "[document.getElementById('headline').getElementsByTagName('EM').length,\n\
              document.getElementById('headline').getElementsByTagName('h1').length,\n\
              document.body.getElementsByTagName('li').length].join('|')"
        ),
        "1|0|2",
        "an element searches its descendants, not itself, and tag names are ASCII-insensitive"
    );
    assert_eq!(
        read(
            &mut runtime,
            r#"var list = document.createElement('div');
               var old = document.createElement('span');
               list.appendChild(old);
               var fresh = document.createElement('strong');
               list.replaceChildren(fresh, 'words');
               [list.children.length, list.childNodes.length,
                list.firstChild === fresh, list.textContent].join('|')"#
        ),
        "1|2|true|words",
        "replaceChildren removes the old subtree and appends nodes and text in order"
    );
}

#[test]
fn form_data_collects_ordered_name_value_pairs() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"var data = new FormData();
               data.append('a', '1'); data.append('a', '2'); data.set('b', '3');
               [data.get('a'), data.getAll('a').join(','), data.get('b'),
                Array.from(data.keys()).join(','), Array.from(data.values()).join(',')].join('|')"#
        ),
        "1|1,2|3|a,a,b|1,2,3",
        "the click tracker's FormData can be assembled and inspected"
    );
}

#[test]
fn the_first_child_of_an_element_is_the_same_node_every_time_it_is_asked_for() {
    let mut runtime = opened();
    // A made element's words are one text node rather than a new one per reading, so a page that
    // walks `firstChild` twice is walking the same node twice and `contains` between the two answers
    // true about a node it was just handed.
    assert_eq!(
        read(
            &mut runtime,
            r#"var el = document.createElement('p');
               el.textContent = 'words';
               [el.firstChild === el.firstChild,
                el.contains(el.firstChild),
                el.firstChild.nodeType].join('|')"#
        ),
        "true|true|3"
    );
}

#[test]
fn a_node_put_in_front_of_another_names_the_sibling_it_goes_before() {
    let mut runtime = opened();
    let out = runtime.run(
        "var i = document.createElement('i'); \
         document.body.insertBefore(i, document.getElementById('headline'));",
        &page(),
    );
    assert_eq!(
        out.effects,
        vec![
            Effect::Create {
                temp: FIRST_MADE,
                tag: "i".to_string(),
                words: false,
                comment: false,
                text: String::new(),
            },
            Effect::Put {
                parent: 3,
                child: FIRST_MADE,
                before: Some(4),
            },
        ],
        "{out:?}"
    );
}

#[test]
fn a_run_of_words_is_a_node_of_its_own() {
    let mut runtime = opened();
    let out = runtime.run(
        "var t = document.createTextNode('words'); document.body.appendChild(t);",
        &page(),
    );
    assert_eq!(
        out.effects,
        vec![
            Effect::Create {
                temp: FIRST_MADE,
                tag: String::new(),
                words: true,
                comment: false,
                text: "words".to_string(),
            },
            Effect::Put {
                parent: 3,
                child: FIRST_MADE,
                before: None,
            },
        ],
        "a text node says it is one rather than leaving the engine to guess from an empty tag: \
         {out:?}"
    );
    assert_eq!(
        read(&mut runtime, "document.createTextNode('x').nodeType"),
        "3"
    );
}

#[test]
fn a_selector_this_engine_cannot_read_is_an_error_not_an_empty_list() {
    let mut runtime = opened();
    // Every one of these is a selector that *means* something, in a grammar this engine does not
    // read. Answering with no matches would tell the page that nothing on it is hovered, adjacent
    // or first, which is a claim about the page rather than about the engine.
    for selector in [
        "a:hover",
        ":scope >",
        "li + li",
        "li ~ li",
        "li:nth-child(1)",
        "#headline em(",
        "",
    ] {
        let source = format!("document.querySelectorAll({selector:?})");
        let out = runtime.evaluate(&source, &page());
        let error = out.error.unwrap_or_default();
        assert!(
            error.contains("this engine cannot read the selector"),
            "{selector:?} should be refused by name, got: {error}"
        );
        assert!(
            error.contains(selector),
            "{selector:?} should appear in the message: {error}"
        );
    }
    // What is read is read properly, so a page that stays inside the grammar is never told it
    // cannot do something it just did.
    assert_eq!(
        runtime
            .evaluate("document.querySelectorAll('ul .item').length", &page())
            .value,
        "2"
    );
}

#[test]
fn the_document_is_only_ready_when_the_engine_says_it_is() {
    let mut runtime = opened();
    assert_eq!(
        runtime.evaluate("document.readyState", &page()).value,
        "loading"
    );
    runtime.run(
        "document.addEventListener('DOMContentLoaded', function () { console.log('ready ' + document.readyState); }); \
         window.addEventListener('load', function () { console.log('loaded ' + document.readyState); });",
        &page(),
    );
    let out = runtime.run("__fritsReady()", &page());
    assert_eq!(
        out.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "ready interactive".to_string()
        }],
        "the scripts having run is DOMContentLoaded and nothing more: the page's images are still \
         out there, and `load` waits for them"
    );
    assert_eq!(
        runtime.evaluate("document.readyState", &page()).value,
        "interactive"
    );
    let out = runtime.run("__fritsLoad()", &page());
    assert_eq!(
        out.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "loaded complete".to_string()
        }]
    );
    assert_eq!(
        runtime.evaluate("document.readyState", &page()).value,
        "complete"
    );
}

#[test]
fn lifecycle_moments_advance_without_listeners() {
    let mut runtime = opened();
    let ready = runtime.run("__fritsReady()", &page());
    assert_eq!(ready.error, None, "{ready:?}");
    assert_eq!(
        runtime.evaluate("document.readyState", &page()).value,
        "interactive"
    );
    let loaded = runtime.run("__fritsLoad()", &page());
    assert_eq!(loaded.error, None, "{loaded:?}");
    assert_eq!(
        runtime.evaluate("document.readyState", &page()).value,
        "complete"
    );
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
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "now".to_string()
            },
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "later".to_string()
            },
        ],
        "the microtask queue is drained before the script is answered"
    );
}

#[test]
fn queue_microtask_is_not_routed_through_a_polyfilled_promise() {
    let mut runtime = opened();
    let out = runtime.run(
        "var NativePromise = Promise; \
         Promise.resolve = function () { queueMicrotask(function () {}); return NativePromise.resolve(); }; \
         queueMicrotask(function () { console.log('microtask'); });",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "microtask".to_string()
        }]
    );
}

#[test]
fn a_title_change_reaches_the_tab() {
    let mut runtime = opened();
    assert_eq!(
        one(&runtime.run("document.title = 'New name'", &page())),
        &Effect::Title("New name".to_string())
    );
}

#[test]
fn calling_the_host_wrongly_does_not_take_the_realm_down() {
    let mut runtime = opened();
    let out = runtime.run(
        "__fritsArm(); __fritsConsole(); __fritsCancel('not a number'); setTimeout(); clearTimeout(); \
         location.href = undefined; document.cookie = 7; console.log({}, null, undefined);",
        &page(),
    );
    assert!(runtime.is_alive(), "none of that is fatal: {out:?}");
    assert_eq!(
        runtime.evaluate("'still here'", &page()).value,
        "still here"
    );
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
        runtime
            .evaluate("[typeof secret, location.href].join(' ')", &elsewhere)
            .value,
        "undefined https://other.test/"
    );
    // The new document's own elements come back with it: the realm that forgot the last page forgot
    // its table too, and asked for this one again.
    assert_eq!(
        runtime
            .evaluate("document.getElementById('headline').id", &elsewhere)
            .value,
        "headline"
    );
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
fn attribute_maps_support_numeric_and_named_access() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"var attrs = document.body.querySelector('a').attributes;
               [attrs[0].nodeName, attrs[0].name, attrs[0].value,
                attrs[1].nodeName, attrs[1].value,
                attrs.item(0) === attrs[0],
                attrs.namedItem('HREF') === attrs[0]].join('|')"#
        ),
        "href|href|/two.html|rel|next|true|true"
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
                document.querySelector('em').matches('ul em'),
                document.querySelectorAll('ul > li').length,
                document.body.querySelectorAll(':scope > ul > li').length,
                document.querySelector('ul').querySelectorAll(':scope > li').length,
                document.querySelector('ul').querySelectorAll(':scope > a').length,
                document.getElementById('headline').querySelectorAll(':scope em').length].join('|')"#
        ),
        // `*` counts every element of the fixture; a space means anywhere inside, so `ul .item`
        // reaches the two `<li>`s two levels down; and a descendant selector that runs off the top
        // of the tree simply does not match. `>` requires a direct parent, and `:scope` keeps the
        // chain anchored at the element on which the query was made.
        "9|2|2|1|0|2|1|0|1|H1|one|list|top|true|false|2|2|2|0|1"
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
fn scoped_child_selectors_stay_inside_their_anchor() {
    let mut page = page();
    for element in &mut page.elements {
        match element.node {
            3 => element.children.push(11),
            4 => element.children.push(12),
            _ => {}
        }
    }
    page.elements.push(Element {
        node: 11,
        tag: "img".into(),
        parent: 3,
        attrs: vec![("src".into(), "direct.png".into())],
        ..Default::default()
    });
    page.elements.push(Element {
        node: 12,
        tag: "img".into(),
        parent: 4,
        attrs: vec![("src".into(), "nested.png".into())],
        ..Default::default()
    });
    let mut runtime = Runtime::new();
    runtime.open(&page);
    let out = runtime.evaluate(
        r#"[document.body.querySelectorAll(':scope > img').length,
            document.getElementById('headline').querySelectorAll(':scope > img').length,
            document.body.querySelectorAll(':scope img').length,
            document.body.querySelector(':scope > img').getAttribute('src')].join('|')"#,
        &page,
    );
    assert_eq!(out.error, None, "the scoped selectors should run: {out:?}");
    assert_eq!(out.value, "1|1|2|direct.png");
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
fn html_interfaces_and_control_reflections_are_shared_by_created_elements() {
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&fields()).error, None);
    let out = runtime.evaluate(
        r#"var parsed = document.getElementById('q');
           var created = document.createElement('input');
           created.type = 'checkbox';
           created.checked = true;
           created.value = 'yes';
           created.required = true;
           var area = document.createElement('textarea');
           area.value = 'hello';
           [parsed instanceof HTMLInputElement,
            document.getElementById('note') instanceof HTMLTextAreaElement,
            created instanceof HTMLInputElement,
            created instanceof HTMLElement,
            area instanceof HTMLTextAreaElement,
            created.value, created.checked, created.required,
            created.getAttribute('required'), area.value, area.textContent].join('|')"#,
        &fields(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "true|true|true|true|true|yes|true|true||hello|hello",
        "parsed and created elements share the same interfaces and writable reflections: {out:?}"
    );
}

#[test]
fn standard_dom_reflections_and_label_associations_stay_linked() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var input = document.createElement('input');
           input.id = 'new-field';
           document.body.appendChild(input);
           var label = document.createElement('label');
           label.htmlFor = 'new-field';
           document.body.appendChild(label);
           var choices = document.createElement('datalist');
           choices.id = 'choices';
           document.body.appendChild(choices);
           input.list = 'choices';
           var image = document.createElement('img');
           image.srcset = 'a.png 1x';
           image.sizes = '100vw';
           var script = document.createElement('script');
           script.async = true;
           script.defer = true;
           var file = document.createElement('input');
           file.type = 'file';
           [input.labels.length === 1 && input.labels[0] === label,
            label.control === input, image.srcset, image.sizes,
            script.async, script.defer, file.files instanceof FileList,
            file.files.length, input.list === choices, document.visibilityState,
            'autocomplete' in input, 'dirName' in input,
            'width' in input, 'height' in input].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|true|a.png 1x|100vw|true|true|true|0|true|visible|true|true|true|true"
    );
}

#[test]
fn form_state_selectors_use_live_constraint_state() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var input = document.createElement('input');
           input.id = 'selector-field';
           document.body.appendChild(input);
           var out = [
             !!document.querySelector('#selector-field:valid'),
             !!document.querySelector('#selector-field:optional'),
             !!document.querySelector('#selector-field:read-write')
           ];
           input.setCustomValidity('bad');
           out.push(!!document.querySelector('#selector-field:invalid'));
           input.setCustomValidity('');
           input.setAttribute('required', 'true');
           out.push(!!document.querySelector('#selector-field:required'));
           input.setAttribute('type', 'number');
           input.setAttribute('min', '10');
           input.setAttribute('max', '20');
           input.setAttribute('value', '15');
           out.push(!!document.querySelector('#selector-field:in-range'));
           input.setAttribute('value', '25');
           out.push(!!document.querySelector('#selector-field:out-of-range'));
           input.setAttribute('readonly', 'readonly');
           out.push(!!document.querySelector('#selector-field:read-only'));
           out.join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "true|true|true|true|true|true|true|true");
}

#[test]
fn read_state_selectors_include_contenteditable_and_inheritance() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var parent = document.createElement('div');
           parent.id = 'editable-parent'; parent.contentEditable = true;
           document.body.appendChild(parent);
           var nested = document.createElement('div');
           nested.id = 'editable-nested'; nested.contentEditable = false;
           parent.appendChild(nested);
           var inherited = document.createElement('div');
           inherited.id = 'editable-inherited'; parent.appendChild(inherited);
           var ordinary = document.createElement('div');
           ordinary.id = 'editable-ordinary'; document.body.appendChild(ordinary);
           document.designMode = 'on';
           var designed = document.createElement('div');
           designed.id = 'editable-designed'; document.body.appendChild(designed);
           var result = [
             document.querySelector('#editable-parent:read-write') === parent,
             document.querySelector('#editable-parent:read-only') === null,
             document.querySelector('#editable-nested:read-only') === nested,
             document.querySelector('#editable-nested:read-write') === null,
             document.querySelector('#editable-inherited:read-write') === inherited
           ];
           document.designMode = 'off';
           result.push(document.querySelector('#editable-ordinary:read-only') === ordinary);
           document.designMode = 'on';
           result.push(document.querySelector('#editable-designed:read-write') === designed);
           document.designMode = 'off';
           result.push(document.querySelector('#editable-designed:read-only') === designed);
           result.join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "true|true|true|true|true|true|true|true");
}

#[test]
fn parent_element_stops_at_the_document_instead_of_returning_it() {
    let mut page = page();
    page.elements[0].parent = 0;
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&page).error, None);
    let out = runtime.evaluate(
        "[document.documentElement.parentNode === document, document.documentElement.parentElement === null, (function () { var e = document.body; while (e && !e.hasAttribute('data-allow-mismatch')) e = e.parentElement; return e === null; })()].join('|')",
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "true|true|true");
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
    assert_eq!(
        out.error, None,
        "an empty document is not an error: {out:?}"
    );
    assert_eq!(out.value, "true|true|true|true|0|0|loading");
    // And it stays answerable afterwards: reaching into a missing element is the page's own mistake,
    // the same as anywhere else, and no more fatal than that.
    let out = runtime.run("document.body.id = 'nope'", &blank);
    let error = out.error.unwrap_or_default();
    assert!(
        error.starts_with("TypeError"),
        "a missing element fails the script that reached for it: {error}"
    );
    assert!(runtime.is_alive(), "and not the realm with it");
}

// --- Events -----------------------------------------------------------------------------------
//
// The engine is the only thing that can make something happen to a document, so these are written the
// way the engine writes them: an [`Event`] naming the node it landed on, handed over the same channel a
// script travels on, and an [`Outcome`] back.

/// A press as the engine reports one: the button went down at this point, whoever had the keyboard and
/// wherever the pointer had been a moment before.
fn press(re: &mut Runtime, node: u32) -> Outcome {
    re.dispatch(
        &Event::MouseDown {
            target: node,
            x: 40.0,
            y: 24.0,
            button: 0,
        },
        &page(),
    )
}

/// A release, at that same point, with the button already let go of.
fn release(re: &mut Runtime, node: u32) -> Outcome {
    re.dispatch(
        &Event::MouseUp {
            target: node,
            x: 40.0,
            y: 24.0,
            button: 0,
        },
        &page(),
    )
}

/// A click as the engine reports one: a press and a release on the same element, at a point in the
/// window's own coordinates.
fn click(re: &mut Runtime, node: u32) -> Outcome {
    re.dispatch(
        &Event::Click {
            target: node,
            x: 40.0,
            y: 24.0,
            button: 0,
        },
        &page(),
    )
}

/// A key the engine says was pressed while `node` had the keyboard.
fn key(re: &mut Runtime, node: u32, name: &str) -> Outcome {
    re.dispatch(
        &Event::KeyDown {
            target: node,
            key: name.to_string(),
            code: format!("Key{name}"),
            mods: Modifiers {
                shift: false,
                ctrl: false,
                alt: true,
                meta: false,
            },
        },
        &page(),
    )
}

/// A key the engine says was let go, `node` still holding the keyboard. The modifiers travel as the shell
/// found them *after* the key came up, which is why this one holds nothing where [`key`] holds `alt`.
fn let_go(re: &mut Runtime, node: u32, name: &str) -> Outcome {
    re.dispatch(
        &Event::KeyUp {
            target: node,
            key: name.to_string(),
            code: format!("Key{name}"),
            mods: Modifiers::default(),
        },
        &page(),
    )
}

/// What a run logged, in the order it logged it, with everything else it asked for left out.
fn said(outcome: &Outcome) -> Vec<String> {
    outcome
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Console { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_click_travels_from_the_element_it_hit_out_to_the_document() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.getElementById('headline').addEventListener('click', function (e) {\n\
           heard.push('h1/' + e.currentTarget.id + '/' + e.eventPhase);\n\
         });\n\
         document.body.addEventListener('click', function (e) {\n\
           heard.push('body/' + e.currentTarget.className);\n\
         });\n\
         document.addEventListener('click', function (e) {\n\
           heard.push('document/' + e.target.tagName);\n\
         });",
        &page(),
    );
    // The pointer landed on the `<em>` inside the heading — nobody listens for a text box's element,
    // and the elements written around it hear it for it, nearest first and the document last. Each of
    // them is told it is *passing* rather than arrived at, since the element it hit is elsewhere: the
    // phase a listener reads is 3, and only a listener on the `<em>` itself would have read 2.
    let out = click(&mut runtime, 5);
    assert_eq!(
        out.error, None,
        "the dispatch itself should not fail: {out:?}"
    );
    assert!(
        out.effects.is_empty(),
        "nobody said anything, so nothing came back: {:?}",
        out.effects
    );
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "h1/headline/3 | body/page | document/EM"
    );
}

#[test]
fn document_and_window_listeners_keep_their_own_current_target() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.addEventListener('click', function (e) {\n\
           heard.push('document:' + (e.currentTarget === document) + ':' + (this === document));\n\
         });\n\
         window.addEventListener('click', function (e) {\n\
           heard.push('window:' + (e.currentTarget === window) + ':' + (this === window));\n\
         });",
        &page(),
    );
    let out = click(&mut runtime, 5);
    assert_eq!(
        out.error, None,
        "the dispatch itself should not fail: {out:?}"
    );
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "document:true:true | window:true:true",
        "sharing the listener list must not change which object received the registration"
    );
}

#[test]
fn a_capture_listener_hears_it_before_the_element_it_was_heading_for() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.addEventListener('click', function () { heard.push('document first'); }, true);\n\
         document.body.addEventListener('click', function (e) {\n\
           heard.push('body capture/' + e.eventPhase);\n\
         }, true);\n\
         document.getElementById('headline').addEventListener('click', function () {\n\
           heard.push('h1 at last');\n\
         });",
        &page(),
    );
    click(&mut runtime, 4);
    // Down first and up afterwards, which is the whole of what `capture` has ever meant — and the
    // document's own capture listeners first of all, there being nothing outside it to hear before.
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "document first | body capture/1 | h1 at last"
    );
}

#[test]
fn a_page_that_refuses_what_a_click_was_heading_for_says_so_back() {
    let mut runtime = opened();
    runtime.run(
        "document.querySelector('a').addEventListener('click', function (e) {\n\
           console.log(e.type + ' on ' + e.target.getAttribute('href') + ' at ' + e.clientX + ',' + e.clientY);\n\
           e.preventDefault();\n\
           console.log('refused: ' + e.defaultPrevented);\n\
         });",
        &page(),
    );
    let out = click(&mut runtime, 10);
    // One effect per thing the page asked for, and the refusal last of them: every listener had its
    // turn before the verdict is handed over, and the engine reads it only when the run has come back.
    assert_eq!(
        out.effects,
        vec![
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "click on /two.html at 40,24".to_string()
            },
            Effect::Console { level: ConsoleLevel::Log, text: "refused: true".to_string() },
            Effect::PreventDefault,
        ],
        "the page's objection is an effect like any other, and the only one of them an event can make: \
         {out:?}"
    );
}

#[test]
fn a_page_that_says_nothing_about_a_click_leaves_the_engine_a_free_hand() {
    let mut runtime = opened();
    runtime.run(
        "document.body.addEventListener('click', function () { console.log('heard'); });",
        &page(),
    );
    let out = click(&mut runtime, 5);
    assert_eq!(said(&out), vec!["heard".to_string()]);
    assert!(
        !out.effects.contains(&Effect::PreventDefault),
        "a listener that did not refuse left the engine to it: {:?}",
        out.effects
    );
    // A click on an element with nothing written around it is not even worth a reply.
    let mut quiet = Runtime::new();
    quiet.open(&page());
    let out = click(&mut quiet, 4);
    assert!(out.effects.is_empty() && out.error.is_none(), "{out:?}");
}

#[test]
fn an_element_hears_its_own_type_at_its_own_element() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.body.addEventListener('mousedown', function () { heard.push('body mousedown'); });\n\
         document.querySelector('.sel').addEventListener('click', function () { heard.push('sel'); });",
        &page(),
    );
    // A `mousedown` the engine never reports stays unfired rather than being answered with the nearest
    // event it does have, and the second `<li>` is not the first one's listener's business.
    let out = click(&mut runtime, 8);
    assert_eq!(
        read(&mut runtime, "heard.length"),
        "0",
        "nothing on that path was listening: {out:?}"
    );
    click(&mut runtime, 9);
    assert_eq!(read(&mut runtime, "heard.join(' | ')"), "sel");
}

#[test]
fn a_listener_can_be_taken_back_and_another_can_be_asked_for_once() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         window.knock = function () { heard.push('knock'); };\n\
         document.body.addEventListener('click', window.knock);\n\
         document.getElementById('headline').addEventListener('click', window.knock, { once: true });",
        &page(),
    );
    click(&mut runtime, 5);
    assert_eq!(read(&mut runtime, "heard.join(' | ')"), "knock | knock");
    runtime.run(
        "document.body.removeEventListener('click', window.knock)",
        &page(),
    );
    // The `once` listener went away with its one knock and the body's was taken back, so a third click
    // is a click nobody was told about.
    click(&mut runtime, 5);
    assert_eq!(read(&mut runtime, "heard.join(' | ')"), "knock | knock");
}

#[test]
fn a_handler_that_throws_does_not_silence_the_one_written_behind_it() {
    let mut runtime = opened();
    runtime.run(
        "document.body.addEventListener('click', function () { throw new Error('the handler broke'); });\n\
         document.addEventListener('click', function () { console.log('still told'); });",
        &page(),
    );
    let out = click(&mut runtime, 5);
    let lines = said(&out);
    assert_eq!(lines.len(), 2, "both handlers had their turn: {lines:?}");
    assert!(
        lines[0].contains("the handler broke"),
        "the page's own error, in the console: {:?}",
        lines[0]
    );
    assert_eq!(lines[1], "still told");
    assert_eq!(
        out.error, None,
        "one handler's throw is not the run's end: {out:?}"
    );
    // The realm is still itself afterwards, and the same listener still hears the next click.
    assert!(runtime.is_alive());
    assert_eq!(
        said(&click(&mut runtime, 5)).last().map(String::as_str),
        Some("still told")
    );
}

#[test]
fn an_object_with_handle_event_is_a_listener_too() {
    let mut runtime = opened();
    runtime.run(
        "document.body.addEventListener('click', {\n\
           handleEvent: function (e) { console.log('object on ' + e.currentTarget.id); }\n\
         });",
        &page(),
    );
    assert_eq!(
        said(&click(&mut runtime, 5)),
        vec!["object on top".to_string()]
    );
}

#[test]
fn stop_propagation_keeps_an_event_off_the_elements_above_it() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.querySelector('.item').addEventListener('click', function (e) {\n\
           heard.push('li'); e.stopPropagation();\n\
         });\n\
         document.querySelector('ul').addEventListener('click', function () { heard.push('ul'); });\n\
         document.addEventListener('click', function () { heard.push('document'); });",
        &page(),
    );
    // The first `<li>` hushes the event on its way out, and neither the list around it nor the document
    // outside that hears anything of it.
    click(&mut runtime, 8);
    assert_eq!(read(&mut runtime, "heard.join(' | ')"), "li");
    // The stopping belonged to that event and not to the listener: the other `<li>`, which never said
    // hush, still reaches the list and the document.
    click(&mut runtime, 9);
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "li | ul | document"
    );
}

#[test]
fn a_stopped_event_still_answers_to_the_listeners_behind_it() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         var item = document.querySelector('.item');\n\
         item.addEventListener('click', function (e) { heard.push('first'); e.stopPropagation(); });\n\
         item.addEventListener('click', function () { heard.push('second'); });\n\
         document.querySelector('ul').addEventListener('click', function () { heard.push('ul'); });",
        &page(),
    );
    // The two stops are not the same stop. `stopPropagation()` keeps the event off the `<ul>` around it
    // and off the document beyond that; the listener written behind it on this very element is still this
    // event's to answer, and only `stopImmediatePropagation()` takes that turn away from it. Were it not,
    // a page that stopped a click would silently hush its own other handlers.
    click(&mut runtime, 8);
    assert_eq!(read(&mut runtime, "heard.join(' | ')"), "first | second");
    // And the stopping belonged to that event alone: clicked again, the same pair answers the same way.
    click(&mut runtime, 8);
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "first | second | first | second"
    );
}

#[test]
fn a_key_reaches_the_element_that_had_the_keyboard() {
    let mut runtime = opened();
    runtime.run(
        "document.body.addEventListener('keydown', function (e) {\n\
           console.log(e.type + ' ' + e.key + ' ' + e.code + ' alt=' + e.altKey + ' on ' + e.currentTarget.id);\n\
         });",
        &page(),
    );
    // The engine names the element that had the keyboard, and the key by name — which is what the shell
    // was told as well, so a page reading `e.key` reads what the reader pressed.
    assert_eq!(
        said(&key(&mut runtime, 3, "Enter")),
        vec!["keydown Enter KeyEnter alt=true on top".to_string()]
    );
    // A key is not a click, and says so: no coordinates were invented for it, because none were sent.
    assert_eq!(
        read(&mut runtime, "window.seen = null;\n\
                            document.body.addEventListener('click', function (e) { window.seen = e; });\n\
                            document.body.addEventListener('keydown', function (e) { window.seen = e; });\n\
                            'waited'"),
        "waited"
    );
    key(&mut runtime, 3, "a");
    assert_eq!(
        read(
            &mut runtime,
            "[typeof seen.clientX, typeof seen.button, seen.key, seen.repeat].join('|')"
        ),
        "undefined|undefined|a|false"
    );
}

#[test]
fn a_key_with_nothing_focused_belongs_to_the_document() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.addEventListener('keydown', function (e) {\n\
           heard.push('phase ' + e.eventPhase + ' window ' + (e.target === window) + ' document ' + (e.target === document));\n\
         });",
        &page(),
    );
    key(&mut runtime, NO_NODE, "Tab");
    // The document is the outermost thing here and the target when nothing else was, and this realm has
    // always kept the window's listeners and the document's in one list — so the target it hands over is
    // the object both of them were hung on.
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "phase 2 window true document false"
    );
}

/// A press and a release are each told in their own name, and a click answers to neither of them: a page
/// written against the pointer rather than against the reader hears all three tellings of one gesture.
#[test]
fn a_press_is_a_mousedown_and_a_release_is_a_mouseup() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         ['mousedown', 'mouseup', 'click'].forEach(function (type) {\n\
           document.addEventListener(type, function (e) {\n\
             heard.push(e.type + ' on ' + e.target.tagName + ' at ' + e.clientX + ',' + e.clientY);\n\
           });\n\
         });",
        &page(),
    );
    press(&mut runtime, 10);
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "mousedown on A at 40,24"
    );
    release(&mut runtime, 10);
    click(&mut runtime, 10);
    // The click is a third telling rather than the second half of the first: nothing was carried over from
    // the press, and each of the three came as an event of its own, carrying the point it happened at.
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "mousedown on A at 40,24 | mouseup on A at 40,24 | click on A at 40,24"
    );
}

/// Which button an event is about and which ones are still held are two facts rather than one, and the
/// pair of them is what a page dragging something reads: a press leaves its button in the hand, a release
/// has already let go of it.
#[test]
fn a_press_reports_the_button_it_left_held() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.addEventListener('mousedown', function (e) {\n\
           heard.push('down ' + e.button + '/' + e.buttons + ' key ' + typeof e.key);\n\
         });\n\
         document.addEventListener('mouseup', function (e) {\n\
           heard.push('up ' + e.button + '/' + e.buttons);\n\
         });",
        &page(),
    );
    runtime.dispatch(
        &Event::MouseDown {
            target: 10,
            x: 40.0,
            y: 24.0,
            button: 2,
        },
        &page(),
    );
    runtime.dispatch(
        &Event::MouseUp {
            target: 10,
            x: 40.0,
            y: 24.0,
            button: 2,
        },
        &page(),
    );
    // The shell's numbering — `2` the right button — becomes the bit a page compares against (`2` again,
    // left being `1` and middle `4`), and the release reports nothing left held. A pointer's event still
    // has no `key` invented for it, which is what the third field of the first line is checking.
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "down 2/2 key undefined | up 2/0"
    );
}

/// The keyboard is told twice about one key, the way the pointer is: the press and the release are separate
/// tellings in separate names, each carrying the key's own `key` and `code` and the modifiers as they stood
/// once that key had been dealt with — which is how a page tells the release of a shift key from the release
/// of a letter typed while holding it.
#[test]
fn a_key_is_told_pressed_and_let_go() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         ['keydown', 'keyup'].forEach(function (type) {\n\
           document.body.addEventListener(type, function (e) {\n\
             heard.push(e.type + ' ' + e.key + '/' + e.code + ' alt=' + e.altKey\n\
                        + ' x=' + typeof e.clientX + ' on ' + e.currentTarget.id);\n\
           });\n\
         });",
        &page(),
    );
    key(&mut runtime, 3, "Enter");
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "keydown Enter/KeyEnter alt=true x=undefined on top"
    );
    let_go(&mut runtime, 3, "Enter");
    // Two tellings rather than one event changing its mind: the release arrived as an event of its own,
    // named for the release, and carries no coordinates because no pointer was in it.
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "keydown Enter/KeyEnter alt=true x=undefined on top | keyup Enter/KeyEnter alt=false x=undefined on top"
    );
}

/// The keyboard changing hands is two tellings rather than one, each told to the element it belongs to and
/// each naming the other as the element on the far side of the move. Neither of them travels past the
/// element it is told to — a document delegated to hear them hears nothing, while one listening on the way
/// in hears everything — and neither can be refused, the ring having moved before either was spoken.
#[test]
fn the_keyboard_changing_hands_names_whoever_stands_on_either_side() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.addEventListener('focus', function (e) {\n\
           heard.push('document saw ' + e.type + ' phase ' + e.eventPhase);\n\
         }, true);\n\
         document.addEventListener('blur', function (e) {\n\
           heard.push('document saw ' + e.type + ' phase ' + e.eventPhase);\n\
         }, true);\n\
         document.addEventListener('focus', function (e) { heard.push('delegated ' + e.type); });\n\
         document.addEventListener('blur', function (e) { heard.push('delegated ' + e.type); });\n\
         document.getElementById('top').addEventListener('blur', function (e) {\n\
           e.preventDefault();\n\
           heard.push('left ' + e.target.id + ' for ' + e.relatedTarget.id + ' bubbles=' + e.bubbles\n\
                    + ' cancelable=' + e.cancelable + ' prevented=' + e.defaultPrevented\n\
                    + ' phase ' + e.eventPhase);\n\
         });\n\
         document.getElementById('headline').addEventListener('focus', function (e) {\n\
           heard.push('arrived ' + e.target.id + ' from ' + e.relatedTarget.id + ' key=' + typeof e.key);\n\
         });\n\
         document.getElementById('headline').addEventListener('blur', function (e) {\n\
           heard.push('left ' + e.target.id + ' for ' + (e.relatedTarget === null\n\
                    ? 'nobody' : e.relatedTarget.id));\n\
         });",
        &page(),
    );
    // The keyboard passing from `<body id=top>` to the `<h1 id=headline>` inside it, the way the engine
    // does it: the one that loses it first, and each of the two naming the other.
    let gone = runtime.dispatch(
        &Event::Blur {
            target: 3,
            related: 4,
        },
        &page(),
    );
    let come = runtime.dispatch(
        &Event::Focus {
            target: 4,
            related: 3,
        },
        &page(),
    );
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "document saw blur phase 1 \
         | left top for headline bubbles=false cancelable=false prevented=false phase 2 \
         | document saw focus phase 1 \
         | arrived headline from top key=undefined",
        "each side told, nobody above them, and nothing delegated to the document"
    );
    // A page cannot refuse either of them, and does not get to pretend it has: the move is not on the
    // table any more by the time the page hears of it, so `preventDefault()` finds nothing to hold off.
    assert!(
        !gone.effects.contains(&Effect::PreventDefault)
            && !come.effects.contains(&Effect::PreventDefault),
        "the keyboard moving is not a thing a page can refuse: {gone:?} {come:?}"
    );
    // And a keyboard handed back with nothing to take it is told as nobody rather than as the document,
    // the window or any other element the engine would have to invent to fill the field.
    runtime.run("heard = []", &page());
    runtime.dispatch(
        &Event::Blur {
            target: 4,
            related: NO_NODE,
        },
        &page(),
    );
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "document saw blur phase 1 | left headline for nobody",
        "a move to nowhere leaves `relatedTarget` null"
    );
}

#[test]
fn an_event_tells_the_page_what_happened_and_to_which_element() {
    let mut runtime = opened();
    runtime.run(
        "window.seen = null;\n\
         document.getElementById('headline').addEventListener('click', function (e) { window.seen = e; });",
        &page(),
    );
    click(&mut runtime, 4);
    assert_eq!(
        read(
            &mut runtime,
            r#"[seen === window.seen, seen.target === document.getElementById('headline'),
                seen.currentTarget === seen.target, seen.type, seen.target.tagName,
                seen.clientX, seen.clientY, seen.button, seen.bubbles, seen.cancelable,
                seen.isTrusted, seen.defaultPrevented, typeof seen.timeStamp, typeof seen.key].join('|')"#
        ),
        // The target is the very element object the page would have fetched for itself — the same one
        // `getElementById` answers with, because it is the same element — and an event nobody refused
        // reports itself as not refused rather than leaving the page to remember whether it did.
        "true|true|true|click|H1|40|24|0|true|true|true|false|number|undefined"
    );
    // And the refusal is readable from inside the handler that made it, not only from outside.
    assert_eq!(
        said(&{
            runtime.run(
                "document.querySelector('ul').addEventListener('click', function (e) {\n\
                   e.preventDefault(); console.log('inside: ' + e.defaultPrevented);\n\
                 });",
                &page(),
            );
            click(&mut runtime, 7)
        }),
        vec!["inside: true".to_string()]
    );
    // An event's moment is its own: read twice it is the same moment, and it is reckoned from the same
    // start as `performance.now()`, so a page can subtract one from the other and get an age.
    assert_eq!(
        read(
            &mut runtime,
            "[seen.timeStamp === seen.timeStamp, seen.timeStamp < 1e10].join('|')"
        ),
        "true|true"
    );
}

#[test]
fn a_pages_own_event_is_refused_only_when_it_was_written_to_be() {
    let mut runtime = opened();
    runtime.run(
        "window.heard = [];\n\
         document.addEventListener('ping', function (e) {\n\
           e.preventDefault();\n\
           heard.push(e.type + ' cancelable=' + e.cancelable + ' prevented=' + e.defaultPrevented);\n\
         });\n\
         window.cancelled = dispatchEvent({ type: 'ping', cancelable: true });\n\
         window.plain = dispatchEvent({ type: 'ping' });\n\
         window.notype = dispatchEvent({});",
        &page(),
    );
    // Only an event written to be refused can be refused, and `dispatchEvent` says which one was: `false`
    // for the event whose listener objected, `true` for the one that was never refusing anything — the
    // same answer a browser gives, which is the only reason a page bothers to look at it.
    assert_eq!(
        read(
            &mut runtime,
            "[heard[0], heard[1], cancelled, plain, notype].join('|')"
        ),
        "ping cancelable=true prevented=true|ping cancelable=false prevented=false|false|true|true"
    );
}

#[test]
fn resource_listener_queries_use_the_actual_event_path() {
    let mut runtime = opened();
    let headline = Event::ImageLoad { target: 4 };
    let link = Event::ImageLoad { target: 10 };

    assert!(!runtime.has_listeners(&headline, &[1, 3, 4]));
    runtime.run(
        "document.getElementById('headline').addEventListener('load', function () {});",
        &page(),
    );
    assert!(runtime.has_listeners(&headline, &[1, 3, 4]));
    assert!(
        !runtime.has_listeners(&link, &[1, 3, 10]),
        "a listener on another element must not keep this event alive"
    );

    runtime.run(
        "document.addEventListener('load', function () {});",
        &page(),
    );
    assert!(
        !runtime.has_listeners(&link, &[1, 3, 10]),
        "a non-bubbling resource event does not reach a document bubble listener"
    );
    runtime.run(
        "document.addEventListener('load', function () {}, true);",
        &page(),
    );
    assert!(
        runtime.has_listeners(&link, &[1, 3, 10]),
        "a document capture listener can hear the event"
    );
}

#[test]
fn legacy_event_creation_initializes_and_dispatches_through_the_same_path() {
    let mut runtime = opened();
    let out = runtime.run(
        "var event = document.createEvent('Event');\n\
         event.initEvent('pym:marked-embedded', true, true);\n\
         document.addEventListener('pym:marked-embedded', function (e) {\n\
           console.log([e.type, e.bubbles, e.cancelable, e instanceof Event].join('|'));\n\
           e.preventDefault();\n\
         });\n\
         console.log(document.dispatchEvent(event) + '|' + event.defaultPrevented);",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.effects,
        vec![
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "pym:marked-embedded|true|true|true".to_string(),
            },
            Effect::Console {
                level: ConsoleLevel::Log,
                text: "false|true".to_string(),
            },
        ]
    );
}

#[test]
fn script_events_keep_their_detail_and_dispatch_to_elements() {
    let mut runtime = opened();
    let out = runtime.run(
        "window.heard = [];\n\
         document.addEventListener('themeChanged', function (e) {\n\
           heard.push([e === window.themeEvent, e.detail.theme, e.bubbles, e.cancelable, e.composed, e.isTrusted].join(':'));\n\
           e.preventDefault();\n\
         });\n\
         window.themeEvent = new CustomEvent('themeChanged', { detail: { theme: 'dark' }, cancelable: true, composed: true });\n\
         window.themeResult = document.dispatchEvent(window.themeEvent);\n\
         document.getElementById('headline').addEventListener('change', function (e) {\n\
           heard.push('element:' + e.target.id + ':' + e.currentTarget.id);\n\
         });\n\
         document.addEventListener('change', function (e) { heard.push('document:' + e.target.id); });\n\
         window.elementResult = document.getElementById('headline').dispatchEvent(new Event('change', { bubbles: true }));",
        &page(),
    );
    assert_eq!(out.error, None, "script events should not fail: {out:?}");
    assert_eq!(
        read(&mut runtime, "heard.join(' | ')"),
        "true:dark:false:true:true:false | element:headline:headline | document:headline",
        "the CustomEvent keeps its identity and detail, and a bubbling Event reaches the document"
    );
    assert_eq!(
        read(
            &mut runtime,
            "[themeResult, elementResult, themeEvent.defaultPrevented,\n\
             themeEvent instanceof CustomEvent, themeEvent instanceof Event].join('|')",
        ),
        "false|true|true|true|true",
        "cancellation and the constructor prototypes survive dispatch"
    );
}

#[test]
fn window_messages_are_message_events_on_a_later_task() {
    let mut runtime = opened();
    let out = runtime.run(
        "window.messageSeen = 0;\n\
         window.addEventListener('message', function (e) {\n\
           window.messageSeen++;\n\
           console.log([e.data, e.origin, e.source === window, e.target === window,\n\
                        e.currentTarget === window, e instanceof MessageEvent].join('|'));\n\
         });\n\
         window.parent.postMessage('pymx-height', '*');",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    let id = match one(&out) {
        Effect::Arm { id, .. } => *id,
        other => panic!("expected a message timer, got {other:?}"),
    };
    assert_eq!(read(&mut runtime, "window.messageSeen"), "0");

    let fired = fire(&mut runtime, id);
    assert_eq!(fired.error, None, "{fired:?}");
    assert!(fired.effects.contains(&Effect::Console {
        level: ConsoleLevel::Log,
        text: "pymx-height|https://example.test:8443|true|true|true|true".to_string(),
    }));
    assert_eq!(read(&mut runtime, "window.messageSeen"), "1");
}

#[test]
fn the_documents_two_own_moments_are_not_ones_a_page_can_refuse() {
    let mut runtime = opened();
    runtime.run(
        "document.addEventListener('DOMContentLoaded', function (e) {\n\
           e.preventDefault();\n\
           console.log(e.type + ' cancelable=' + e.cancelable + ' prevented=' + e.defaultPrevented\n\
                       + ' ready=' + document.readyState + ' target=' + (e.target === window));\n\
         });\n\
         window.addEventListener('load', function (e) {\n\
           console.log(e.type + ' ' + e.eventPhase + ' ready=' + document.readyState);\n\
         });",
        &page(),
    );
    let out = runtime.run("__fritsReady()", &page());
    assert_eq!(
        said(&out),
        vec![
            "DOMContentLoaded cancelable=false prevented=false ready=interactive target=true"
                .to_string()
        ]
    );
    assert!(
        !out.effects.contains(&Effect::PreventDefault),
        "a document that has arrived has nothing for a page to refuse: {:?}",
        out.effects
    );
    assert_eq!(
        said(&runtime.run("__fritsLoad()", &page())),
        vec!["load 2 ready=complete".to_string()]
    );
}

// -- what a field holds -----------------------------------------------------------------------
//
// A field is the one part of a page a reader writes into, which makes its words the one part of the
// document the engine changes underneath a running script. Both halves of that matter to a page: the
// words have to be readable at all, and readable as they are *now* rather than as they were when the
// page first looked. A box a reader settles rather than writes into — the checkbox and the two radios
// below — has the same problem one step narrower: its mark is written into the document too, and is what
// a page watching the settling has to read back.
//
// ```html
// <input id="q" value="search">
// <input id="blank">
// <input id="pw" type="password" value=ab>
// <textarea id="note">a note</textarea>
// <p id="plain">not a field</p>
// <input id="box" type="checkbox" value="on">
// <input id="s" type="radio" name="size" value="s">
// <input id="m" type="radio" name="size" value="m">
// ```
fn fields() -> Page {
    Page {
        media: Default::default(),
        elements: vec![
            Element {
                node: 1,
                tag: "html".into(),
                parent: NO_NODE,
                children: vec![2],
                ..Default::default()
            },
            Element {
                node: 2,
                tag: "body".into(),
                parent: 1,
                children: vec![3, 4, 5, 6, 7, 8, 9, 10],
                text: "searcha note not a field".into(),
                ..Default::default()
            },
            Element {
                node: 3,
                tag: "input".into(),
                parent: 2,
                id: "q".into(),
                attrs: vec![("id".into(), "q".into()), ("value".into(), "search".into())],
                ..Default::default()
            },
            Element {
                node: 4,
                tag: "input".into(),
                parent: 2,
                id: "blank".into(),
                attrs: vec![("id".into(), "blank".into())],
                ..Default::default()
            },
            Element {
                node: 5,
                tag: "input".into(),
                parent: 2,
                id: "pw".into(),
                attrs: vec![
                    ("id".into(), "pw".into()),
                    ("type".into(), "password".into()),
                    ("value".into(), "ab".into()),
                ],
                ..Default::default()
            },
            Element {
                node: 6,
                tag: "textarea".into(),
                parent: 2,
                id: "note".into(),
                attrs: vec![("id".into(), "note".into())],
                text: "a note".into(),
                ..Default::default()
            },
            Element {
                node: 7,
                tag: "p".into(),
                parent: 2,
                id: "plain".into(),
                attrs: vec![("id".into(), "plain".into())],
                text: "not a field".into(),
                ..Default::default()
            },
            // A box a reader settles rather than writes into: it has words of a sort — the `value` the form
            // sends — but nowhere among them for a caret to stand.
            Element {
                node: 8,
                tag: "input".into(),
                parent: 2,
                id: "box".into(),
                attrs: vec![
                    ("id".into(), "box".into()),
                    ("type".into(), "checkbox".into()),
                    ("value".into(), "on".into()),
                ],
                ..Default::default()
            },
            // Two answers to one question, written with the same `name`: the engine keeps the mark on one
            // of them at a time, which is the shape of a state a page has to read off *two* boxes.
            Element {
                node: 9,
                tag: "input".into(),
                parent: 2,
                id: "s".into(),
                attrs: vec![
                    ("id".into(), "s".into()),
                    ("type".into(), "radio".into()),
                    ("name".into(), "size".into()),
                    ("value".into(), "s".into()),
                ],
                ..Default::default()
            },
            Element {
                node: 10,
                tag: "input".into(),
                parent: 2,
                id: "m".into(),
                attrs: vec![
                    ("id".into(), "m".into()),
                    ("type".into(), "radio".into()),
                    ("name".into(), "size".into()),
                    ("value".into(), "m".into()),
                ],
                ..Default::default()
            },
        ],
        ..page()
    }
}

/// The same document with different words in the one field a reader types into — which is all the engine
/// does between two tellings, and the reason the realm may not go on answering out of the rows it read
/// the last time it was asked.
fn field_holding(words: &str) -> Page {
    let mut page = fields();
    for element in page.elements.iter_mut() {
        if element.node == 3 {
            element.attrs = vec![
                ("id".into(), "q".into()),
                ("value".into(), words.to_string()),
            ];
        }
    }
    page
}

/// Ask the realm about its fields and get one joined string back.
fn read_fields(runtime: &mut Runtime, source: &str) -> String {
    let out = runtime.evaluate(source, &fields());
    assert_eq!(out.error, None, "the script should not fail: {out:?}");
    out.value
}

#[test]
fn what_a_field_holds_is_read_as_value_and_a_paragraph_has_no_such_thing() {
    let mut runtime = Runtime::new();
    runtime.open(&fields());
    assert_eq!(
        read_fields(
            &mut runtime,
            r#"[document.getElementById('q').value,
                document.getElementById('blank').value,
                document.getElementById('pw').value,
                document.getElementById('note').value].join('|')"#
        ),
        "search||ab|a note",
        "an `<input>` answers with the words of its `value` and a `<textarea>` with the words written \
         inside it, which is where a reader's typing goes; a field with no words answers empty rather \
         than null, and a password answers with the characters rather than the marks shown for them"
    );
    // On a paragraph there is no such thing. Answering `''` there would tell a page it was looking at an
    // empty field, which is a claim about the element rather than the truth about it.
    assert_eq!(
        read_fields(
            &mut runtime,
            "String(document.getElementById('plain').value)"
        ),
        "undefined"
    );

    // A script can write the current value of a field. The write is an attribute effect, so the engine
    // can apply it, and the same script immediately reads the new value back.
    let out = runtime.evaluate(
        "var field = document.getElementById('q'); field.value = 'typed'; [field.value, field.getAttribute('value')].join('|')",
        &fields(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "typed|typed", "{out:?}");
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::SetAttr { node: 3, name, value }
                if name == "value" && value == "typed"
        )),
        "writing value should reach the engine as an attribute write: {:?}",
        out.effects
    );

    // A textarea's value is its text, so writing it replaces the text rather than an attribute.
    let out = runtime.evaluate(
        "var field = document.getElementById('note'); field.value = 'edited'; [field.value, field.textContent].join('|')",
        &fields(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "edited|edited", "{out:?}");
    assert!(
        out.effects
            .iter()
            .any(|effect| matches!(effect, Effect::Text { node: 6, .. })),
        "writing a textarea value should reach the engine as a text write: {:?}",
        out.effects
    );
}

/// The same document with the boxes a reader settles wearing their marks — `marks` being the boxes left
/// wearing the `checked` mark and the rest of them without it, which is exactly the shape of one radio
/// taking a group's mark off the others written with its name. The mark is written as the engine writes it:
/// the attribute there, and nothing in it.
fn boxes_marked(marks: &[u32]) -> Page {
    const BOXES: [u32; 3] = [8, 9, 10];
    let mut page = fields();
    for element in page.elements.iter_mut() {
        if !BOXES.contains(&element.node) {
            continue;
        }
        element.attrs.retain(|(name, _)| name != "checked");
        if marks.contains(&element.node) {
            element.attrs.push(("checked".into(), String::new()));
        }
    }
    page
}

/// Ask the realm about the boxes it is holding and get one joined string back.
fn read_boxes(runtime: &mut Runtime, page: &Page, source: &str) -> String {
    let out = runtime.evaluate(source, page);
    assert_eq!(out.error, None, "the script should not fail: {out:?}");
    out.value
}

/// A box keeps its mark in the document rather than in a script's memory, and reading it back is what lets
/// a page be told about a settling at all. Read the same way the painter, the cascade and the form read it,
/// with a field and a paragraph answering nothing beside it: `value` and this are the two shapes the one
/// state a control holds comes to a page in.
#[test]
fn what_a_box_stands_settled_at_is_read_as_checked_and_a_field_has_no_such_thing() {
    let mut runtime = Runtime::new();
    let marked = boxes_marked(&[8, 10]);
    runtime.open(&marked);
    let three_boxes = "[document.getElementById('box').checked,\n\
                       document.getElementById('m').checked,\n\
                       document.getElementById('s').checked].join('|')";

    assert_eq!(
        read_boxes(&mut runtime, &marked, three_boxes),
        "true|true|false",
        "a box the page wrote settled answers true and one it did not answers false, and the radio whose \
         group stands on the other answer of that name is the one left answering false"
    );
    let unmarked = boxes_marked(&[]);
    assert_eq!(
        read_boxes(&mut runtime, &unmarked, three_boxes),
        "false|false|false",
        "and the mark coming off is the answer changing, the document being where the mark lives"
    );

    // Every input exposes the `checked` IDL attribute, although only checkbox and radio inputs use its
    // state. An unrelated element does not expose it.
    assert_eq!(
        read_boxes(
            &mut runtime,
            &marked,
            "[String(document.getElementById('q').checked), \
             String(document.getElementById('plain').checked)].join('|')"
        ),
        "false|undefined",
        "a text input answers false for the unused checkbox state; a paragraph has no such property"
    );

    // A script can set the mark on a box. The write is an attribute effect and is visible immediately.
    let out = runtime.evaluate(
        "var field = document.getElementById('box'); field.checked = true; [field.checked, field.hasAttribute('checked')].join('|')",
        &unmarked,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "true|true", "{out:?}");
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::SetAttr { node: 8, name, .. } if name == "checked"
        )),
        "writing checked should reach the engine as an attribute write: {:?}",
        out.effects
    );
}

/// The engine writes a box's mark into the document and only then tells the page, so a handler written on
/// either of the tellings a settling has finds the box as the reader left it. A radio group is the case
/// that shows what the ordering buys: one press moves two boxes, and the page is told once about both.
#[test]
fn a_box_the_reader_settles_tells_a_page_the_mark_it_now_wears() {
    let mut runtime = Runtime::new();
    let chosen = boxes_marked(&[9]);
    runtime.open(&chosen);
    let installed = runtime.run(
        "window.heard = [];\n\
         document.getElementById('box').addEventListener('change', function (e) {\n\
           heard.push(e.type + ' ' + e.target.checked\n\
                    + ' again ' + document.getElementById('box').checked\n\
                    + ' bubbles=' + e.bubbles + ' cancelable=' + e.cancelable);\n\
         });\n\
         document.getElementById('m').addEventListener('change', function (e) {\n\
           heard.push('radio ' + e.target.checked\n\
                    + ' left behind ' + document.getElementById('s').checked);\n\
         });\n\
         document.addEventListener('change', function (e) {\n\
           heard.push('delegated ' + e.target.checked);\n\
         });",
        &chosen,
    );
    assert_eq!(
        installed.error, None,
        "listeners install cleanly: {installed:?}"
    );

    // The reader ticks the box: the mark was written into the document before the page was told, so both
    // looks — out of the event and back out of the document — say true.
    let ticked = boxes_marked(&[8, 9]);
    runtime.dispatch(&Event::Change { target: 8 }, &ticked);
    assert_eq!(
        read_boxes(&mut runtime, &ticked, "window.heard.join(' | ')"),
        "change true again true bubbles=true cancelable=false | delegated true",
        "the mark read out of the event is the mark the reader left, and a listener written higher up \
         reaches the very same answer"
    );

    // The same box pressed again with the mark taken back off it: the answer follows the document rather
    // than staying as the first telling left it, which is the half a realm that held its boxes would get
    // wrong whatever it was told.
    let empty = boxes_marked(&[9]);
    runtime.run("window.heard = []", &ticked);
    runtime.dispatch(&Event::Change { target: 8 }, &empty);
    assert_eq!(
        read_boxes(&mut runtime, &empty, "window.heard.join(' | ')"),
        "change false again false bubbles=true cancelable=false | delegated false",
        "an unticking is told with an unticked box, `change` being one of the tellings that come with the \
         document the reader has left behind"
    );

    // One radio taking the group's mark: one telling, and two boxes whose answers moved with it.
    let other = boxes_marked(&[10]);
    runtime.run("window.heard = []", &empty);
    runtime.dispatch(&Event::Change { target: 10 }, &other);
    assert_eq!(
        read_boxes(&mut runtime, &other, "window.heard.join(' | ')"),
        "radio true left behind false | delegated true",
        "the box the reader settled answers true and the one of the same name it displaced answers false, \
         both out of the one telling"
    );
}

/// The engine writes a character into the document and only then tells the page, so a handler written
/// against `input` — which is what a page validating as the reader types, or completing a search box
/// from, waits for — reads the field to find out what it holds now. Everything the realm keeps of the
/// document is a copy, and the copy has to go when a telling arrives; the element objects do not, since
/// a page that held on to one holds on to the same element the engine just wrote into.
#[test]
fn a_field_written_between_events_is_read_as_the_words_it_now_holds() {
    let mut runtime = Runtime::new();
    runtime.open(&fields());
    runtime.run(
        "window.heard = []; var kept = null;\n\
         document.getElementById('q').addEventListener('input', function (e) {\n\
           heard.push(e.type + ' ' + e.target.value\n\
                    + ' again ' + document.getElementById('q').value\n\
                    + ' kept ' + (kept === e.target)\n\
                    + ' bubbles=' + e.bubbles + ' cancelable=' + e.cancelable\n\
                    + ' key=' + typeof e.key + ' x=' + typeof e.clientX + ' phase ' + e.eventPhase);\n\
           kept = e.target;\n\
           e.preventDefault();\n\
         });\n\
         document.addEventListener('input', function (e) {\n\
           heard.push('delegated ' + e.target.value + ' phase ' + e.eventPhase);\n\
         });",
        &fields(),
    );

    // Two keystrokes, each written into the document before the page heard of it. The realm read the
    // first document when it opened — before any typing — so the second line is the one that could only
    // come from a copy thrown away and asked again.
    runtime.dispatch(&Event::Input { target: 3 }, &field_holding("s"));
    assert_eq!(
        read_fields(&mut runtime, "heard.join(' | ')"),
        "input s again s kept false bubbles=true cancelable=false key=undefined x=undefined phase 2 \
         | delegated s phase 3",
        "the field was read as the words it now holds, by the handler written on the field and by the one \
         the page hung on the document"
    );
    runtime.dispatch(&Event::Input { target: 3 }, &field_holding("sx"));
    assert_eq!(
        read_fields(&mut runtime, "heard.join(' | ')"),
        "input s again s kept false bubbles=true cancelable=false key=undefined x=undefined phase 2 \
         | delegated s phase 3 \
         | input sx again sx kept true bubbles=true cancelable=false key=undefined x=undefined phase 2 \
         | delegated sx phase 3",
        "again on the second keystroke, and `kept` says the element handed to this handler is the one \
         object the page was given before any typing"
    );
    // A change that has already happened is not a thing a page can hold off, so the refusal above finds
    // nothing to refuse — which the page can see for itself in `cancelable` being false.
    let refused = runtime.dispatch(&Event::Input { target: 3 }, &field_holding("sx"));
    assert!(
        !refused.effects.contains(&Effect::PreventDefault),
        "a field that has changed has nothing left to decline: {refused:?}"
    );
    // And handing the keyboard back is not an edit: a page listening for `input` is told one time the
    // field's words change and nothing at all when the keyboard merely leaves the field.
    runtime.run("heard = []", &fields());
    let moved = runtime.dispatch(
        &Event::Blur {
            target: 3,
            related: NO_NODE,
        },
        &fields(),
    );
    assert_eq!(
        read_fields(&mut runtime, "heard.length"),
        "0",
        "`blur` is not `input`, and nothing on the way out of a field counts as writing in it: {moved:?}"
    );
}

// -- what a select stands at -------------------------------------------------------------------
//
// A `<select>` keeps no words of its own: what it holds is which of its options it stands at, which is a
// mark on one of its children rather than an attribute of its own. A page reaches for it under the same
// name it reaches for a field's words, so the realm reads it out of the options — the same answer the
// cascade paints the mark from, the painter draws, and the form sends. The list it stands in comes with
// it: `options`, `length`, `selectedIndex`, and `selected` on the one of them it stands at, since a page
// that offers a choice wants to count the choices and know which one the reader is standing on.
//
// ```html
// <select id="marked"><option id="m-a" value="a">Alpha</option>
//                     <option id="m-b" value="b" selected>Beta</option>
//                     <option id="m-c" value="c">Gamma</option></select>
// <select id="unmarked"><option id="u-a">  First  </option>
//                       <option id="u-b">Second</option></select>
// <select id="grouped"><optgroup label="G"><option id="g-a" value="ga">G alpha</option></optgroup>
//                      <option id="g-b" value="gb" selected>G beta</option></select>
// <select id="twice"><option id="t-a" value="ta" selected>One</option>
//                    <option id="t-b" value="tb" selected>Two</option></select>
// <select id="bare"></select>
// <p id="nothing">not a control</p>
// <datalist id="hints"><option id="d-a" value="da" selected>Hint one</option>
//                      <option id="d-b" value="db">Hint two</option></datalist>
// ```

/// One `<option>` row: its `id`, its `value` where the page wrote one, its words, and the `selected` mark
/// where this document leaves the select standing.
fn option(
    node: u32,
    parent: u32,
    id: &str,
    value: Option<&str>,
    words: &str,
    marked: bool,
) -> Element {
    let mut attrs = vec![("id".to_string(), id.to_string())];
    if let Some(value) = value {
        attrs.push(("value".to_string(), value.to_string()));
    }
    if marked {
        attrs.push(("selected".to_string(), String::new()));
    }
    Element {
        node,
        tag: "option".into(),
        parent,
        id: id.into(),
        attrs,
        text: words.into(),
        ..Default::default()
    }
}

fn selects() -> Page {
    Page {
        media: Default::default(),
        elements: vec![
            Element {
                node: 1,
                tag: "html".into(),
                parent: NO_NODE,
                children: vec![2],
                ..Default::default()
            },
            Element {
                node: 2,
                tag: "body".into(),
                parent: 1,
                children: vec![3, 8, 12, 16, 19, 20, 21],
                ..Default::default()
            },
            Element {
                node: 3,
                tag: "select".into(),
                parent: 2,
                children: vec![4, 5, 6],
                id: "marked".into(),
                attrs: vec![
                    ("id".into(), "marked".into()),
                    ("name".into(), "size".into()),
                ],
                text: "AlphaBetaGamma".into(),
                ..Default::default()
            },
            option(4, 3, "m-a", Some("a"), "Alpha", false),
            option(5, 3, "m-b", Some("b"), "Beta", true),
            option(6, 3, "m-c", Some("c"), "Gamma", false),
            // Two options written with nothing but their words, the first indented the way a page written
            // by hand indents it — the trimming a page sees is the same one the form applies.
            Element {
                node: 8,
                tag: "select".into(),
                parent: 2,
                children: vec![9, 10],
                id: "unmarked".into(),
                attrs: vec![("id".into(), "unmarked".into())],
                text: "FirstSecond".into(),
                ..Default::default()
            },
            option(9, 8, "u-a", None, "  First  ", false),
            option(10, 8, "u-b", None, "Second", false),
            // The options of an `<optgroup>` are the select's own as much as the ones written beside it.
            Element {
                node: 12,
                tag: "select".into(),
                parent: 2,
                children: vec![13, 15],
                id: "grouped".into(),
                attrs: vec![("id".into(), "grouped".into())],
                text: "G alphaG beta".into(),
                ..Default::default()
            },
            Element {
                node: 13,
                tag: "optgroup".into(),
                parent: 12,
                children: vec![14],
                attrs: vec![("label".into(), "G".into())],
                text: "G alpha".into(),
                ..Default::default()
            },
            option(14, 13, "g-a", Some("ga"), "G alpha", false),
            option(15, 12, "g-b", Some("gb"), "G beta", true),
            // A page that marked two of them left the engine one answer to pick, and it picks the last.
            Element {
                node: 16,
                tag: "select".into(),
                parent: 2,
                children: vec![17, 18],
                id: "twice".into(),
                attrs: vec![("id".into(), "twice".into())],
                text: "OneTwo".into(),
                ..Default::default()
            },
            option(17, 16, "t-a", Some("ta"), "One", true),
            option(18, 16, "t-b", Some("tb"), "Two", true),
            Element {
                node: 19,
                tag: "select".into(),
                parent: 2,
                id: "bare".into(),
                attrs: vec![("id".into(), "bare".into())],
                ..Default::default()
            },
            Element {
                node: 20,
                tag: "p".into(),
                parent: 2,
                id: "nothing".into(),
                attrs: vec![("id".into(), "nothing".into())],
                text: "not a control".into(),
                ..Default::default()
            },
            // A `<datalist>` is a page's own list of suggestions: its options belong to no `<select>`, so
            // nothing stands at them and the engine's load-time mark never lands on one. What the page
            // wrote is the whole of what they say.
            Element {
                node: 21,
                tag: "datalist".into(),
                parent: 2,
                children: vec![22, 23],
                id: "hints".into(),
                attrs: vec![("id".into(), "hints".into())],
                text: "Hint oneHint two".into(),
                ..Default::default()
            },
            option(22, 21, "d-a", Some("da"), "Hint one", true),
            option(23, 21, "d-b", Some("db"), "Hint two", false),
        ],
        ..page()
    }
}

/// The same document with the reader's mark on one option and off every other — which is all the engine
/// does between one telling of a choice and the next.
fn selects_with_mark_on(chosen: u32) -> Page {
    let mut page = selects();
    for element in page.elements.iter_mut() {
        if element.tag != "option" {
            continue;
        }
        element.attrs.retain(|(name, _)| name != "selected");
        if element.node == chosen {
            element.attrs.push(("selected".to_string(), String::new()));
        }
    }
    page
}

/// Ask the realm about its selects and get one joined string back.
fn read_selects(runtime: &mut Runtime, source: &str) -> String {
    let out = runtime.evaluate(source, &selects());
    assert_eq!(out.error, None, "the script should not fail: {out:?}");
    out.value
}

#[test]
fn a_select_tells_a_script_the_option_it_stands_at() {
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    assert_eq!(
        read_selects(
            &mut runtime,
            r#"[document.getElementById('marked').value,
                document.getElementById('unmarked').value,
                document.getElementById('grouped').value,
                document.getElementById('twice').value,
                document.getElementById('bare').value].join('|')"#
        ),
        "b|First|gb|tb|",
        "a select answers with the `value` of the option it stands at rather than that option's word; \
         where the page marked none it stands at its first option, whose words it answers with once the \
         source's indentation is dropped; an option under an `<optgroup>` is one of its own; where the \
         page marked two it stands at the last of them, which is the answer the form sends; and a select \
         with no options has no answer, so it answers empty rather than nothing"
    );

    // On an element that holds no choice there is no such thing, the same answer a paragraph gives.
    assert_eq!(
        read_selects(&mut runtime, "String(document.getElementById('nothing').value)"),
        "undefined",
        "a select is a control and a paragraph is not; answering `''` on the paragraph would tell a page \
         it was looking at an empty one"
    );

    // Choosing from a script moves the selection and writes the corresponding option attributes. The
    // new value and selectedIndex are visible in the same script.
    let out = runtime.evaluate(
        "var s = document.getElementById('marked'); s.value = 'c'; [s.value, s.selectedIndex, s.options[2].selected, s.options[1].selected].join('|')",
        &selects(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "c|2|true|false", "{out:?}");
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::SetAttr { node: 6, name, .. } if name == "selected"
        )),
        "selecting an option should write its selected attribute: {:?}",
        out.effects
    );
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::RemoveAttr { node: 5, name } if name == "selected"
        )),
        "a single select should clear the previously selected option: {:?}",
        out.effects
    );
}

#[test]
fn an_option_answers_with_its_value_and_otherwise_with_its_own_words() {
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    assert_eq!(
        read_selects(
            &mut runtime,
            r#"[document.getElementById('m-b').value,
                document.getElementById('u-a').value,
                document.getElementById('g-a').value].join('|')"#
        ),
        "b|First|ga",
        "a page walking the list of options lays hands on the same words the form will send, whether the \
         page wrote them as a `value` or as the option's own text"
    );
}

/// A choice the reader makes is a change to the document told after it has happened, exactly as a
/// character written is, and it lands on the same copy of the document the realm read when the page
/// opened. A select that went on answering with the option the page was written with would tell a page
/// the reader had chosen nothing.
#[test]
fn a_choice_made_between_events_is_read_as_the_choice_it_now_is() {
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    runtime.run(
        "document.getElementById('marked').addEventListener('change', function (e) {\n\
           console.log('stood at ' + e.target.value\n\
                    + ' read ' + document.getElementById('marked').value\n\
                    + ' mark moved off ' + !document.getElementById('m-b').hasAttribute('selected')\n\
                    + ' bubbles=' + e.bubbles + ' cancelable=' + e.cancelable);\n\
         });",
        &selects(),
    );

    // The reader pressed the third option, so by the time the page hears of it the mark is on that one
    // and off the one it was on.
    let told = runtime.dispatch(&Event::Change { target: 3 }, &selects_with_mark_on(6));
    assert_eq!(
        told.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "stood at c read c mark moved off true bubbles=true cancelable=false".to_string()
        }],
        "the handler finds the choice the document holds now, both through the element the event names \
         and through the one the page looks out again: {told:?}"
    );
}

/// The whole list, not only the answer at the end of it. A page that offers its reader a choice wants to
/// count the choices, walk them, and know which one the reader is standing on; every one of those is the
/// same one answer the form sends, told as a place rather than as words.
#[test]
fn a_select_shows_a_script_the_list_it_stands_in() {
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    assert_eq!(
        read_selects(
            &mut runtime,
            r#"[document.getElementById('marked').options.length,
                document.getElementById('grouped').options.length,
                document.getElementById('bare').options.length,
                document.getElementById('marked').length,
                document.getElementById('bare').length].join('|')"#
        ),
        "3|2|0|3|0",
        "a page counts the options as the reader reads them down the list, an `<optgroup>`'s options \
         among them rather than behind it; `length` is the select's own word for the same count; and a \
         select with nothing in it counts nothing rather than refusing to answer"
    );

    assert_eq!(
        read_selects(
            &mut runtime,
            r#"[document.getElementById('marked').selectedIndex,
                document.getElementById('unmarked').selectedIndex,
                document.getElementById('grouped').selectedIndex,
                document.getElementById('twice').selectedIndex,
                document.getElementById('bare').selectedIndex].join('|')"#
        ),
        "1|0|1|1|-1",
        "`selectedIndex` is where the select stands in that list: the option the page marked, its first \
         where the page marked none, the last of two marked, and `-1` where it has no option to stand at"
    );

    assert_eq!(
        read_selects(
            &mut runtime,
            r#"var s = document.getElementById('marked');
               s.options.map(function (o) { return o.value; }).join(',')
                 + ' at ' + s.options[s.selectedIndex].textContent
                 + ' standing=' + s.options[1].selected
                 + ' other=' + s.options[0].selected
                 + ' same object=' + (s.options[1] === document.getElementById('m-b'))"#
        ),
        "a,b,c at Beta standing=true other=false same object=true",
        "the list walks and maps like the one `querySelectorAll` hands back, every option answering with \
         the words the form would send; one of them says it is the one the select stands at and it is the \
         one `selectedIndex` points at; and an option read out of the list is the object the page already \
         has, not a twin of it"
    );

    // A select the page left unmarked stands at its first option and says so the same way whichever way
    // it is asked — the engine writes that mark into a real document before a page hears anything.
    assert_eq!(
        read_selects(
            &mut runtime,
            r#"var u = document.getElementById('unmarked');
               u.selectedIndex + ' ' + u.options[0].selected + ' ' + u.options[1].selected"#
        ),
        "0 true false",
        "asking an option and asking its select cannot disagree about where the select stands"
    );

    // The list belongs to a `<select>` and the mark to an `<option>`; on anything else there is no such
    // thing, which is the same answer `value` gives a paragraph.
    assert_eq!(
        read_selects(
            &mut runtime,
            r#"[String(document.getElementById('nothing').options),
                String(document.getElementById('nothing').length),
                String(document.getElementById('nothing').selectedIndex),
                String(document.getElementById('nothing').selected)].join('|')"#
        ),
        "undefined|undefined|undefined|undefined",
        "a paragraph has no list to stand in and nothing to stand at; answering `0` or `-1` there would \
         tell a page it was looking at an empty select"
    );

    // A `<datalist>`'s options belong to no select and nothing stands at them, so each says exactly what
    // the page wrote it with — the mark as written, and not the first-of-the-list answer a select's
    // options are given.
    assert_eq!(
        read_selects(
            &mut runtime,
            r"[document.getElementById('d-a').value, document.getElementById('d-a').selected,
               document.getElementById('d-b').selected].join('|')"
        ),
        "da|true|false",
        "a suggestion nobody stands at still answers with its `value`, and its mark is the one the page \
         wrote rather than one the engine handed it"
    );

    // The selection setters are writable, while the live `options` collection itself remains
    // read-only. Each write is visible through the select and its options in the same script.
    for (source, expected) in [
        ("var s = document.getElementById('marked'); s.selectedIndex = 2; [s.selectedIndex, s.value, s.options[2].selected].join('|')", "2|c|true"),
        ("var s = document.getElementById('marked'), o = s.options[2]; o.selected = true; [o.selected, s.selectedIndex, s.options[1].selected].join('|')", "true|2|false"),
    ] {
        let out = runtime.evaluate(source, &selects());
        assert_eq!(out.error, None, "{source}: {out:?}");
        assert_eq!(out.value, expected, "{source}");
    }
    let out = runtime.run("document.getElementById('marked').options = []", &selects());
    let error = out.error.unwrap_or_default();
    assert!(
        error.contains("cannot change this document"),
        "the options collection itself is read-only: {error}"
    );
    assert_eq!(
        read_selects(
            &mut runtime,
            "document.getElementById('marked').selectedIndex"
        ),
        "1",
        "a refused collection write does not move the selection"
    );
}

#[test]
fn script_created_selects_and_optgroups_keep_selection_state() {
    // An option below an optgroup belongs to the select's selection state, and selecting it clears
    // the old sibling's attribute as well as changing the getter's answer.
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    let out = runtime.evaluate(
        "var s = document.getElementById('grouped'); s.options[0].selected = true; [s.selectedIndex, s.value, s.options[1].hasAttribute('selected')].join('|')",
        &selects(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "0|ga|false", "{out:?}");

    // Clearing the standing option in a grouped select really leaves it with no selection. The
    // fallback-to-first rule for an initially unmarked select must not resurrect an option here.
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    let out = runtime.evaluate(
        "var s = document.getElementById('grouped'); s.selectedIndex = -1; [s.selectedIndex, s.value, s.options[0].selected, s.options[1].selected].join('|')",
        &selects(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "-1||false|false", "{out:?}");

    // The same rules apply after a page builds the whole tree itself, before inserting it into the
    // document: an optgroup is still just a branch in the select's option list.
    let mut runtime = Runtime::new();
    runtime.open(&page());
    let out = runtime.evaluate(
        r#"var s = document.createElement('select');
           var group = document.createElement('optgroup');
           var a = document.createElement('option');
           var b = document.createElement('option');
           a.value = 'a'; a.textContent = 'A';
           b.value = 'b'; b.textContent = 'B';
           group.appendChild(a); s.appendChild(group); s.appendChild(b);
           s.selectedIndex = 1;
           var first = [s.options.length, s.selectedIndex, s.value, s.options[0].selected, s.options[1].selected].join('|');
           s.options[0].selected = true;
           var second = [s.selectedIndex, s.value, s.options[0].selected, s.options[1].hasAttribute('selected')].join('|');
           first + ' / ' + second"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "2|1|b|false|true / 0|a|true|false",
        "a detached select and its grouped options use the same selection semantics: {out:?}"
    );
}

/// The list is read out of the document every time it is asked about, so the reader's choice is already in
/// it by the time the page is told about the choice — the same bargain a typed character keeps with
/// `input`. A select that went on answering with the list it read when the document opened would tell a
/// page its reader had chosen nothing.
#[test]
fn the_list_a_page_reads_moves_with_the_choice_the_reader_made() {
    let mut runtime = Runtime::new();
    runtime.open(&selects());
    runtime.run(
        "document.getElementById('marked').addEventListener('change', function (e) {\n\
           var s = e.target;\n\
           console.log('at ' + s.selectedIndex + ' of ' + s.options.length\n\
                    + ' value ' + s.value\n\
                    + ' standing on ' + s.options[s.selectedIndex].id\n\
                    + ' left behind ' + !s.options[1].selected);\n\
         });",
        &selects(),
    );

    // The reader pressed the third option, so the mark is on that one and off the one it was on.
    let told = runtime.dispatch(&Event::Change { target: 3 }, &selects_with_mark_on(6));
    assert_eq!(
        told.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "at 2 of 3 value c standing on m-c left behind true".to_string()
        }],
        "the place, the answer and the mark all moved before the page heard of the choice, and they moved \
         together: {told:?}"
    );
}

// -- where the reader stands in a field -----------------------------------------------------------
//
// A choice is the engine's: a place a reader stands at, an end they measured from, and the one field that
// has the keyboard they were made in. Up to now a page could read a field's words and no more than that —
// it could not see which of them the reader meant. The two ends come across as the pair the engine
// measured, low first, counted in characters of the very words `value` answers, and the fields the engine
// holds no place in are answered the way the engine answers them: at the end of what they hold, which is
// where a reader is put the moment they walk into one.
//
// ```html
// <input id="q" value="search">              <input id="blank">
// <input id="pw" type="password" value=ab>   <input id="box" type="checkbox" value="on">
// <textarea id="note">a note</textarea>      <p id="plain">not a field</p>
// ```

/// The fields with the engine holding a reader's place in one of them: the two ends as the engine measured
/// them, the lower first. That pair is the whole of what crosses the boundary — the realm is not told which
/// end moved, and has no need of it.
fn field_with_place(node: u32, ends: [u32; 2]) -> Page {
    let mut page = fields();
    for element in page.elements.iter_mut() {
        if element.node == node {
            element.selection = Some(ends);
        }
    }
    page
}

/// A realm that has just been handed this document, asked one question about it. A document arrives whole
/// rather than in pieces, so what a fresh realm answers is what the engine sent with it — the pairs below
/// are read once, the way a page's first script reads them.
fn ask(page: &Page, source: &str) -> String {
    let mut runtime = Runtime::new();
    runtime.open(page);
    let out = runtime.evaluate(source, page);
    assert_eq!(out.error, None, "the script should not fail: {out:?}");
    out.value
}

/// Ask a fresh realm about some fields and get one joined string back, `undefined` and all.
fn read_places(page: &Page, what: &[&str]) -> String {
    let each: Vec<String> = what
        .iter()
        .map(|one| {
            let (id, property) = one.split_once('.').expect("a field and what to ask it");
            format!("String(document.getElementById('{id}').{property})")
        })
        .collect();
    ask(page, &format!("[{}].join('|')", each.join(", ")))
}

#[test]
fn a_page_reads_where_the_reader_stands_in_a_field() {
    // Nobody has written in any of them, so the engine holds no place anywhere and each field is answered
    // from its own length — the place at the end of its words, choosing nothing.
    assert_eq!(
        read_places(
            &fields(),
            &[
                "q.selectionStart",
                "q.selectionEnd",
                "blank.selectionStart",
                "blank.selectionEnd",
                "pw.selectionStart",
                "pw.selectionEnd",
                "note.selectionStart",
                "note.selectionEnd",
            ]
        ),
        "6|6|0|0|2|2|6|6",
        "a field the reader has not entered has their place at the end of what it holds, and a field with \
         no words at all has it at nought"
    );

    // A place is one number and a choice is two, and the pair the engine sends arrives low end first no
    // matter which way the reader pulled it — so a page can hand the pair to `slice` and get the words the
    // reader is pointing at.
    let chosen = ask(
        &field_with_place(3, [3, 6]),
        "var q = document.getElementById('q');\n\
         var s = q.selectionStart, e = q.selectionEnd;\n\
         [s, e, q.value.slice(s, e)].join('|')",
    );
    assert_eq!(
        chosen, "3|6|rch",
        "the words between the two ends are the ones chosen"
    );

    // The two ends standing on one place is the engine's own way of saying nothing is chosen, and the
    // engine narrows a choice back to that the moment the reader moves without shift held.
    let standing = ask(
        &field_with_place(3, [2, 2]),
        "var q = document.getElementById('q');\n\
         [q.selectionStart, q.selectionEnd,\n\
          q.value.slice(q.selectionStart, q.selectionEnd) === ''].join('|')",
    );
    assert_eq!(
        standing, "2|2|true",
        "standing somewhere is not choosing anything"
    );

    // Script can choose the same range as the reader, including its direction. The ends remain
    // clamped to the field's words and the direction is exposed to the page.
    let mut runtime = Runtime::new();
    runtime.open(&fields());
    let out = runtime.evaluate(
        "var q = document.getElementById('q'); \
         q.setSelectionRange(1, 4, 'backward'); \
         [q.selectionStart, q.selectionEnd, q.selectionDirection].join('|')",
        &fields(),
    );
    assert_eq!(out.error, None, "selection should be writable: {out:?}");
    assert_eq!(out.value, "1|4|backward");
}

/// …and holding those words into the bargain, which is what a keystroke does: the words change and the
/// reader's place moves with them, both of them before the page hears a word about it.
fn field_holding_place(words: &str, ends: [u32; 2]) -> Page {
    let mut page = field_holding(words);
    for element in page.elements.iter_mut() {
        if element.node == 3 {
            element.selection = Some(ends);
        }
    }
    page
}

#[test]
fn the_two_ends_are_counted_out_of_the_verysame_words_a_page_reads() {
    // Which words a field holds and where among them the reader stands have to be counted out of one
    // string, or a page slicing the first with the second gets at nothing.
    assert_eq!(
        read_places(
            &field_with_place(6, [2, 5]),
            &["note.selectionStart", "note.selectionEnd"]
        ),
        "2|5",
        "a `<textarea>`'s words are the text written inside it, and the pair counts among those"
    );
    assert_eq!(
        read_places(&field_with_place(5, [1, 2]), &["pw.selectionStart", "pw.selectionEnd"]),
        "1|2",
        "a password is measured in the bullets a reader is shown, which is one to each of the characters a \
         page reads back as its value — so the two number the words the page can see"
    );

    // A box is settled rather than written into and a paragraph holds nothing a reader is writing, so
    // neither has a place among words at all — the same nothing they answer for `value`.
    assert_eq!(
        read_places(
            &field_with_place(8, [0, 2]),
            &[
                "box.selectionStart",
                "box.selectionEnd",
                "plain.selectionStart"
            ]
        ),
        "undefined|undefined|undefined",
        "a checkbox has words the form will send and nowhere among them for a reader to stand"
    );

    // Counted in characters, which is how the engine counts the words it paints, rather than in the pairs
    // a screen spells one emoji with — those would put the place a step along from where it is drawn.
    assert_eq!(
        read_places(
            &field_holding("a\u{1F600}b"),
            &["q.selectionStart", "q.selectionEnd"]
        ),
        "3|3",
        "three characters, whichever way the bytes of them are counted"
    );
}

/// A field's words and the reader's place in them both change before a page is told about either, so the
/// copy of the document the realm read when the page opened has to go — including the pair, which is the
/// newest thing the engine sends and the one a page validating as the reader types waits to hear.
#[test]
fn a_page_reads_the_place_the_reader_moved_to_rather_than_the_one_they_left() {
    let mut runtime = Runtime::new();
    runtime.open(&fields());
    runtime.run(
        "document.getElementById('q').addEventListener('input', function (e) {\n\
           var t = e.target;\n\
           console.log('at ' + t.selectionStart + '-' + t.selectionEnd\n\
                    + ' chose [' + t.value.slice(t.selectionStart, t.selectionEnd) + ']'\n\
                    + ' again ' + document.getElementById('q').selectionEnd);\n\
         });",
        &fields(),
    );

    let chose = runtime.dispatch(
        &Event::Input { target: 3 },
        &field_holding_place("search terms", [0, 3]),
    );
    assert_eq!(
        chose.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "at 0-3 chose [sea] again 3".to_string()
        }],
        "the handler written on the field finds the choice already made, both through the event and \
         through the element it looks the field out again: {chose:?}"
    );

    let moved = runtime.dispatch(
        &Event::Input { target: 3 },
        &field_holding_place("search terms", [7, 10]),
    );
    assert_eq!(
        moved.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "at 7-10 chose [ter] again 10".to_string()
        }],
        "and the next telling is read from the document as it is now, not from the one the realm kept \
         when the page first looked: {moved:?}"
    );
}

// ---------------------------------------------------------------------------
// An address a page can hold in its hand: `URL` and `URLSearchParams`
// ---------------------------------------------------------------------------

/// The addresses every test below reads are asked of a page whose own address is the fixture's — with a
/// port, a query and a fragment on it, since those are the pieces a page is most often reaching for.
#[test]
fn a_page_breaks_an_address_into_its_pieces() {
    let parts = ask(
        &page(),
        "var u = new URL('https://example.test:8443/a/b?q=1#frag');\n\
         [u.href, u.origin, u.protocol, u.host, u.hostname, u.port,\n\
          u.pathname, u.search, u.hash].join('|')",
    );
    assert_eq!(
        parts,
        "https://example.test:8443/a/b?q=1#frag|https://example.test:8443|https:|example.test:8443|\
         example.test|8443|/a/b|?q=1|#frag",
        "every piece answers what the address wrote, and `origin` is the three pieces a place is made of"
    );

    // The object is a string too, which is most of how a page uses one: written into an address, a
    // link's `href`, or a log.
    assert_eq!(
        ask(
            &page(),
            "String(new URL('https://example.test/a')) + '|' + new URL('https://example.test/a').toString()"
        ),
        "https://example.test/a|https://example.test/a",
        "`String(u)` and `u.toString()` are the one address"
    );

    // A port the scheme would use anyway is not part of an address's name for anything, so that a page
    // comparing the address it was given with the one it built is comparing one address and not two
    // spellings of it.
    assert_eq!(
        ask(
            &page(),
            "[new URL('https://example.com:443/x').href, new URL('https://example.com/x').href,\n\
             new URL('https://example.com:443/x').origin].join('|')"
        ),
        "https://example.com/x|https://example.com/x|https://example.com",
        "https://example.com:443/x and https://example.com/x are one address, named one way"
    );

    // The scheme and the host are written down lower and the path is left exactly as it was: the first
    // two are names, and the third is a question to a server, which may well be case-sensitive.
    assert_eq!(
        ask(&page(), "new URL('HTTPS://Example.COM/Reviews').href"),
        "https://example.com/Reviews",
        "the name is normalised and the path is not"
    );

    // An address with nothing after the host still has a path — the root — because that is the address a
    // request is sent to, and the dots a path is written with are walked out of it.
    assert_eq!(
        ask(
            &page(),
            "[new URL('https://example.com').pathname,\n\
             new URL('https://example.com/a/../b/./c').pathname,\n\
             new URL('https://example.com/a/../../b').pathname].join('|')"
        ),
        "/|/b/c|/b",
        "the root is written, and a `..` at the top of a path stays where it was rather than climbing out"
    );

    // The two ends of an address with credentials on it.
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://user:pw@example.com/x');\n\
             [u.username, u.password, u.host, u.href].join('|')"
        ),
        "user|pw|example.com|https://user:pw@example.com/x",
        "the credentials belong to the address and are read back out of it"
    );

    // And what is not an address, refused by name rather than answered with an object missing pieces.
    let mut runtime = Runtime::new();
    runtime.open(&page());
    for bad in ["'not an address'", "'https://example.com:99999/'", "''"] {
        let out = runtime.run(&format!("new URL({bad});"), &page());
        let error = out.error.unwrap_or_default();
        assert!(
            error.contains("invalid URL"),
            "{bad} is not an address and has to be refused: {error}"
        );
    }
}

/// The relative forms are what a page actually writes, and they are also what a consent gate, a search
/// box and a `?callbackUrl=` are built out of. Each is read against a base the page names — as it is in
/// a browser, where the document's own address is *not* the stand-in and a page that forgot to name one
/// is told so rather than sent off relative to wherever it happens to be.
#[test]
fn a_relative_address_is_read_against_the_base_a_page_names() {
    let joined = ask(
        &page(),
        "var b = 'https://example.test:8443/a/b?q=1#frag';\n\
         [new URL('c/d', b).href, new URL('../up', b).href, new URL('/x?y=1#z', b).href,\n\
          new URL('?q=2', b).href, new URL('#here', b).href, new URL('//other.test/p', b).href,\n\
          new URL('', b).href].join('|')",
    );
    assert_eq!(
        joined,
        "https://example.test:8443/a/c/d|https://example.test:8443/up|\
         https://example.test:8443/x?y=1#z|https://example.test:8443/a/b?q=2|\
         https://example.test:8443/a/b?q=1#here|https://other.test/p|\
         https://example.test:8443/a/b?q=1",
        "the pieces of the base survive in the order the relative address stops naming its own"
    );

    // A `URL` is a base just as the string of one is, which is what lets a page build an address out of
    // another page's address without string surgery.
    assert_eq!(
        ask(
            &page(),
            "new URL('callback', new URL('https://policies.test/consent/')).href"
        ),
        "https://policies.test/consent/callback",
        "a `URL` stands in for its own string where a base is wanted"
    );

    // What cannot be resolved is refused: nothing written against an address with no path of its own to
    // sit in, and nothing relative with no base named at all.
    let mut runtime = Runtime::new();
    runtime.open(&page());
    for (what, why) in [
        ("new URL('x/y')", "a relative address with no base named"),
        (
            "new URL('x', 'about:blank')",
            "an address with no path of its own is no base",
        ),
        (
            "new URL('x', 'mailto:someone@example.com')",
            "nor is an address that is one opaque path",
        ),
    ] {
        let out = runtime.run(&format!("{what};"), &page());
        let error = out.error.unwrap_or_default();
        assert!(
            error.contains("invalid URL"),
            "{why} has to be said out loud, not answered: {error}"
        );
    }

    // And the question of a page that is only sniffing for a usable address: the constructor's rule,
    // answered without the throw.
    assert_eq!(
        ask(
            &page(),
            "[URL.canParse('https://example.test'), URL.canParse('nope'),\n\
             URL.canParse('/x', 'https://example.test')].join('|')"
        ),
        "true|false|true",
        "`canParse` answers `false` where the constructor throws"
    );
}

/// A page writes one piece of an address and reads the whole of it back. Every piece is read out of the
/// one table of pieces the address was parsed into, so there is nowhere for an `href` to fall behind the
/// `pathname` it is made of — and a write that is not a piece of an address changes nothing at all,
/// rather than leaving a half of one to be navigated to.
#[test]
fn a_page_writes_one_piece_of_an_address_and_reads_the_whole() {
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test:8443/a/b?q=1#frag');\n\
             u.search = 'q=2'; u.hash = 'top'; u.pathname = '/reviews'; u.hostname = 'other.test';\n\
             u.href"
        ),
        "https://other.test:8443/reviews?q=2#top",
        "the pieces are one address, rewritten piece by piece — and a `hostname` is the host alone, so \
         the port the address was written with goes with it to the new name"
    );

    // The two shorthands a page writes most, and the two that are written with or without their marker.
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test/a');\n\
             u.search = '?a=1'; u.hash = '#b'; u.port = '9000'; u.href"
        ),
        "https://example.test:9000/a?a=1#b",
        "a `?` or a `#` already written on the front of it is not written twice"
    );
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test:8443/a?q=1#frag');\n\
             u.hash = ''; u.search = ''; u.href"
        ),
        "https://example.test:8443/a",
        "and emptying one takes it away rather than leaving the mark of it behind"
    );

    // A port written as the scheme's own is not a port the address carries, and a piece that is not a
    // piece — a port of `x`, a host with a space in it, an `href` that is not an address — leaves the
    // address exactly as it stood.
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test:8443/a');\n\
             u.port = '443';\n\
             var with_default = u.href;\n\
             u.port = 'x'; u.hostname = 'two words'; u.href = 'nowhere at all';\n\
             [with_default, u.href].join('|')"
        ),
        "https://example.test/a|https://example.test/a",
        "a piece that cannot be a piece changes nothing, and the address is not left half-written"
    );

    // The characters a path or a query cannot hold plain are written out, which is what turns an address
    // built out of the words of a page into one a request can be sent to.
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test/a b');\n\
             u.search = 'q=two words'; u.hash = 'a b'; u.href"
        ),
        "https://example.test/a%20b?q=two%20words#a%20b",
        "a space in an address is written as the three characters that mean it"
    );

    // An address that is not a hierarchical one keeps its own shape: where the whole remainder is one
    // opaque path, there is no host for a page to read and nowhere for a piece of one to go.
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('mailto:post@example.com');\n\
             [u.host, u.pathname, u.origin, u.href].join('|')"
        ),
        "|post@example.com|null|mailto:post@example.com",
        "a `mailto:` has no host and no origin, and everything after its scheme is one path"
    );
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('mailto:post@example.com'); u.pathname = '/nope'; u.href"
        ),
        "mailto:post@example.com",
        "and writing a piece of an address that has no pieces changes nothing at all"
    );
}

/// `URLSearchParams` is a query read as pairs rather than as a string, which is how a page gets one
/// value out of an address and how it writes one back. The codings are the form's own: `+` for a space,
/// `%XX` for the rest, and a stray `%` left for the character it is rather than a broken escape a page
/// is punished for in its own address.
#[test]
fn a_page_reads_a_query_as_pairs_and_writes_it_back() {
    let read = ask(
        &page(),
        "var q = new URLSearchParams('a=1&a=2&b=hello%20world&c=&nothing&note=100%');\n\
         [q.get('a'), q.getAll('a').join(','), q.get('b'), q.get('c'), q.get('nothing'),\n\
          String(q.get('missing')), String(q.has('nothing')), String(q.has('missing')), q.size].join('|')",
    );
    assert_eq!(
        read,
        "1|1,2|hello world|||null|true|false|6",
        "the first of a name's values answers `get` and all of them answer `getAll`; a name with nothing \
         after the `=`, or with no `=` at all, is still a name the page wrote"
    );

    assert_eq!(
        ask(
            &page(),
            "var q = new URLSearchParams('keep=1&a=1&a=2');\n\
             q.append('new', 'x y&z'); q.set('a', 'only'); q.delete('a');\n\
             q.toString()"
        ),
        "keep=1&new=x+y%26z",
        "`set` replaces every pair of that name, `delete` takes them all off, and the query that comes \
         back out is coded the way a form sends one"
    );

    // The second argument of the newer `delete` and `has` is a whole pair rather than a name.
    assert_eq!(
        ask(
            &page(),
            "var q = new URLSearchParams('a=1&b=2&b=3');\n\
             q.delete('b', 'nope');\n\
             var untouched = q.toString();\n\
             q.delete('b', '2');\n\
             [untouched, q.toString(), String(q.has('a')), String(q.has('a', '2'))].join('|')"
        ),
        "a=1&b=2&b=3|a=1&b=3|true|false",
        "a pair named with a value it does not hold is left where it was"
    );

    // Sorted by name, and stable within one name: the order a page wrote two values in is the order it
    // reads them back in.
    assert_eq!(
        ask(
            &page(),
            "var q = new URLSearchParams('b=1&a=2&b=3&a=4'); q.sort(); q.toString()"
        ),
        "a=2&a=4&b=1&b=3",
        "the sort is by name, and one name's pairs keep the order they were written in"
    );

    // The ways out of a list of pairs, which is what a page walks when it wants all of them rather than
    // one, and the shapes a page may hand the constructor.
    assert_eq!(
        ask(
            &page(),
            "var q = new URLSearchParams('x=1&y=2'), seen = [];\n\
             q.forEach(function (v, k) { seen.push(k + '=' + v); });\n\
             [Array.from(q).map(function (p) { return p.join(':'); }).join(','),\n\
              Array.from(q.keys()).join(','), Array.from(q.values()).join(','), seen.join(',')].join('|')"
        ),
        "x:1,y:2|x,y|1,2|x=1,y=2",
        "a page can walk the pairs, the names, the values, or be handed each pair one at a time"
    );
    assert_eq!(
        ask(
            &page(),
            "[new URLSearchParams('?a=1').toString(),\n\
             new URLSearchParams({ a: 1, b: 'x y' }).toString(),\n\
             new URLSearchParams([['k', 'v'], ['n', 3]]).toString(),\n\
             new URLSearchParams(new URL('https://example.test/?a=1')).toString(),\n\
             new URLSearchParams(new URL('https://example.test/?a=1').searchParams).toString(),\n\
             new URLSearchParams('').size].join('|')"
        ),
        "a=1|a=1&b=x+y|k=v&n=3|a=1|a=1|0",
        "a query, an object, a list of pairs, an address and another list all make one of these, and \
         nothing written makes none"
    );
}

/// The pairs a `URL` hands out are not a copy of its query. That is the whole reason a page can hold
/// `url.searchParams` in a variable, set one pair, and navigate to a new `url.href` on the line after —
/// and the reason a page writing the query itself is heard by the list it was already holding.
#[test]
fn an_addresses_pairs_are_its_query_and_not_a_copy_of_it() {
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test/p?a=1');\n\
             u.searchParams.set('b', '2');\n\
             [u.href, String(u.searchParams === u.searchParams)].join('|')"
        ),
        "https://example.test/p?a=1&b=2|true",
        "one list per address, and setting a pair on it has rewritten the address"
    );

    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://example.test/p?a=1'), q = u.searchParams;\n\
             u.search = '?c=3';\n\
             [String(q.get('a')), String(q.get('c')), u.href].join('|')"
        ),
        "null|3|https://example.test/p?c=3",
        "and the list a page was already holding reads the address as it is now, the way the document's \
         rows do, rather than the query as it was when the list was first taken"
    );

    // The consent gate's own question, which is the reason this object exists in this browser: the
    // address a page was sent to is broken open for the address it is meant to come back to.
    assert_eq!(
        ask(
            &page(),
            "var u = new URL('https://policies.test/consent/?callbackUrl=https%3A%2F%2Ftweakers.net%2F&lang=nl');\n\
             [u.searchParams.get('callbackUrl'), u.searchParams.get('lang')].join('|')"
        ),
        "https://tweakers.net/|nl",
        "a callback address comes back as the address it was written from"
    );

    // And building an address is nothing to the engine: no request, no navigation, no effect at all. A
    // page can take every link on its own document to pieces and the tab does not move.
    let mut runtime = opened();
    let out = runtime.run(
        "var u = new URL('https://elsewhere.test/away'), q = new URLSearchParams('a=1');\n\
         q.set('back', u.href); u.search = q.toString(); u.href;",
        &page(),
    );
    assert_eq!(out.error, None, "the script should not fail: {out:?}");
    assert!(
        out.effects.is_empty(),
        "an address a page is only holding asks the engine for nothing: {out:?}"
    );
    assert_eq!(
        out.value,
        "https://elsewhere.test/away?a=1&back=https%3A%2F%2Felsewhere.test%2Faway"
    );
}

#[test]
fn dataset_and_deep_clone_reflect_attributes_text_and_siblings() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"var el = document.createElement('div');
               el.dataset.fooBar = 'one';
               el.textContent = 'hello';
               var clone = el.cloneNode(true);
               [el.getAttribute('data-foo-bar'), clone.getAttribute('data-foo-bar'),
                clone.textContent, clone.childNodes.length, clone === el,
                clone.firstChild.nodeType].join('|')"#
        ),
        "one|one|hello|1|false|3"
    );
    assert_eq!(
        read(
            &mut runtime,
            r#"var parent = document.createElement('div');
               var a = document.createElement('a'), b = document.createElement('b');
               parent.append(a, b);
               var c = document.createElement('c');
               b.before(c);
               [parent.children.length, parent.children[1] === c,
                c.nextSibling === b, b.previousElementSibling === c].join('|')"#
        ),
        "3|true|true|true"
    );
}

#[test]
fn mutation_observers_batch_records_and_take_records() {
    let mut runtime = opened();
    assert!(!runtime.has_mutation_observers());
    runtime.run(
        "var observer = new MutationObserver(function (records) { \
           console.log(records.map(function (r) { \
             return [r.type, r.target.tagName, r.addedNodes.length, r.removedNodes.length, \
                     String(r.attributeName), String(r.oldValue)].join(':'); \
           }).join('|')); \
         }); \
         observer.observe(document.body, { childList: true, attributes: true, \
                           attributeOldValue: true, subtree: true });",
        &page(),
    );
    assert!(runtime.has_mutation_observers());
    let mutations = vec![
        Mutation {
            kind: MutationKind::ChildList,
            target: 3,
            added_nodes: vec![10],
            removed_nodes: vec![4],
            previous_sibling: Some(7),
            next_sibling: None,
            ancestors: vec![1, 0],
            tag: None,
            attribute_name: None,
            old_value: None,
        },
        Mutation {
            kind: MutationKind::Attributes,
            target: 4,
            added_nodes: Vec::new(),
            removed_nodes: Vec::new(),
            previous_sibling: None,
            next_sibling: None,
            ancestors: vec![3, 1, 0],
            tag: None,
            attribute_name: Some("class".to_string()),
            old_value: Some("big lead".to_string()),
        },
    ];
    let out = runtime.mutate(&mutations, &page());
    assert!(
        out.effects.iter().any(|effect| matches!(
            effect,
            Effect::Console { text, .. }
                if text == "childList:BODY:1:1:null:null|attributes:H1:0:0:class:big lead"
        )),
        "the callback receives both records with their node identities: {out:?}"
    );

    let taken = runtime.evaluate(
        "var o = new MutationObserver(function () {}); \
         o.observe(document.getElementById('headline'), { attributes: true, attributeOldValue: true }); \
         __fritsMutate([{ type: 'attributes', target: 4, addedNodes: [], removedNodes: [], \
                         previousSibling: null, nextSibling: null, attributeName: 'class', \
                         oldValue: 'big lead' }]); \
         var records = o.takeRecords(); \
         [records.length, records[0].oldValue, o.takeRecords().length].join('|')",
        &page(),
    );
    assert_eq!(taken.value, "1|big lead|0");
}

#[test]
fn cached_rows_follow_applied_writes_but_not_unapplied_ones() {
    let mut runtime = opened();
    let write = runtime.run(
        "document.getElementById('headline').textContent = 'changed'",
        &page(),
    );
    assert!(
        write
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::Text { .. })),
        "the write should ask the engine to change the text: {write:?}"
    );

    // The realm may optimistically update its row for the current script. If the engine does not
    // apply that effect, the next request must be rebuilt from the page it was actually given.
    let unchanged = runtime.evaluate("document.getElementById('headline').textContent", &page());
    assert_eq!(unchanged.error, None, "{unchanged:?}");
    assert_eq!(unchanged.value, "Hello world");

    let mut changed = page();
    changed.elements[3].text = "changed".into();
    let applied = runtime.evaluate("document.getElementById('headline').textContent", &changed);
    assert_eq!(applied.error, None, "{applied:?}");
    assert_eq!(applied.value, "changed");
}

#[test]
fn attribute_writes_invalidate_only_their_row() {
    let mut runtime = opened();
    runtime.evaluate("var originalRows = __fritsDocument();", &page());
    let write = runtime.run(
        "document.getElementById('headline').setAttribute('data-x', 'y')",
        &page(),
    );
    assert!(
        write
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::SetAttr { .. })),
        "the attribute write should reach the engine: {write:?}"
    );

    // The engine did not apply the write. The optimistically edited row must come back from the
    // original snapshot, while unchanged rows can retain their converted objects.
    let unchanged = runtime.evaluate(
        "__fritsDocument()[3].attrs['data-x'] === undefined",
        &page(),
    );
    assert_eq!(unchanged.error, None, "{unchanged:?}");
    assert_eq!(unchanged.value, "true");

    let mut changed = page();
    changed.elements[3]
        .attrs
        .push(("data-x".into(), "y".into()));
    let applied = runtime.evaluate(
        "var current = __fritsDocument(); [current[0] === originalRows[0], \
         current[3] === originalRows[3], current[3].attrs['data-x']].join('|')",
        &changed,
    );
    assert_eq!(applied.error, None, "{applied:?}");
    assert_eq!(applied.value, "true|false|y");
}

#[test]
fn disconnected_observers_do_not_force_mutation_delivery() {
    let mut runtime = opened();
    runtime.run(
        "var observer = new MutationObserver(function () {}); \
         observer.observe(document.body, { childList: true }); observer.disconnect();",
        &page(),
    );
    assert!(!runtime.has_mutation_observers());
}

#[test]
fn lazy_all_node_rows_include_text_nodes() {
    let mut page = page();
    page.node_rows = page.elements.clone();
    page.node_rows.push(Element {
        node: 20,
        parent: 4,
        kind: 3,
        text: "Hello ".into(),
        ..Default::default()
    });
    page.elements[3].child_nodes = vec![20, 5];
    let mut runtime = Runtime::new();
    runtime.open(&page);
    let out = runtime.evaluate(
        "var text = document.getElementById('headline').firstChild; \
         [text.nodeType, text.textContent, text === text].join('|')",
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "3|Hello |true");
}

#[test]
fn simple_tag_alternatives_keep_complex_matches_and_document_order() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "document.querySelectorAll('em, h1.big').map(function (e) { return e.tagName; }).join(',')"
        ),
        "H1,EM"
    );
    assert_eq!(
        read(&mut runtime, "document.querySelector('em, h1.big').tagName"),
        "H1"
    );
}

#[test]
fn inner_html_writes_a_fragment_effect_for_the_engine_to_parse() {
    let mut runtime = opened();
    let out = runtime.run(
        "document.body.innerHTML = '<svg><use href=\"sprite.svg#icon\"></use></svg>'",
        &page(),
    );
    assert!(
        out.effects.contains(&Effect::Html {
            node: 3,
            html: "<svg><use href=\"sprite.svg#icon\"></use></svg>".to_string(),
        }),
        "the fragment belongs to the engine: {out:?}"
    );
}

#[test]
fn inner_html_materializes_made_children_and_form_owners() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var detached = document.createElement('div');
           detached.innerHTML = '<form id="detached-form"></form><input form="detached-form">';
           var attached = document.createElement('div');
           document.body.appendChild(attached);
           attached.innerHTML = '<form id="attached-form"></form><input form="attached-form">';
           var foreign = document.createElement('div');
           foreign.innerHTML = '<svg><circle></circle></svg><math><mspace></mspace></math>';
           [detached.firstChild.nodeName, detached.lastChild.form === detached.firstChild,
            attached.firstChild.nodeName, attached.lastChild.form === attached.firstChild,
            detached.firstChild.nextSibling === detached.lastChild,
            document.getElementById('attached-form') === attached.firstChild,
            document.getElementById('detached-form') === null,
            foreign.firstChild.namespaceURI, foreign.firstChild.firstChild.namespaceURI,
            foreign.lastChild.firstChild.namespaceURI].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "FORM|true|FORM|true|true|true|true|http://www.w3.org/2000/svg|http://www.w3.org/2000/svg|http://www.w3.org/1998/Math/MathML"
    );
}

#[test]
fn insert_adjacent_html_parses_and_inserts_at_every_position() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var target = document.getElementById('headline');
           target.insertAdjacentHTML('beforebegin', '<span id="before"></span><span id="before2"></span>');
           target.insertAdjacentHTML('afterbegin', '<span id="begin"></span>');
           target.insertAdjacentHTML('beforeend', '<span id="end"></span>');
           target.insertAdjacentHTML('afterend', '<span id="after"></span><span id="after2"></span>');
           var detached = document.createElement('div');
           detached.insertAdjacentHTML('afterbegin', '<i id="detached-begin"></i>middle');
           detached.insertAdjacentHTML('beforeend', '<i id="detached-end"></i>');
           detached.insertAdjacentHTML('beforebegin', '<i id="ignored"></i>');
           detached.insertAdjacentHTML('afterend', '<i id="also-ignored"></i>');
           var error = '';
           try { target.insertAdjacentHTML('bad', '<span></span>'); }
           catch (e) { error = e.name; }
           [document.getElementById('before2').nextSibling === target,
            target.firstChild.id, target.lastChild.id,
            target.nextSibling.id, target.nextSibling.nextSibling.id,
            detached.children.length, detached.firstChild.id, detached.textContent,
            detached.lastChild.id, document.getElementById('ignored') === null,
            document.getElementById('also-ignored') === null, error].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|begin|end|after|after2|2|detached-begin|middle|detached-end|true|true|SyntaxError"
    );
}

#[test]
fn compat_mode_comes_from_the_documents_rendering_mode() {
    let mut runtime = opened();
    let cases = [
        (frits_core::dom::Quirks::NoQuirks, "CSS1Compat"),
        (frits_core::dom::Quirks::LimitedQuirks, "CSS1Compat"),
        (frits_core::dom::Quirks::QuirksMode, "BackCompat"),
    ];
    for (quirks, expected) in cases {
        let mut page = page();
        page.quirks = quirks;
        let out = runtime.evaluate(
            "[document.compatMode, document.compatibility].join('|')",
            &page,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value, format!("{expected}|{expected}"));
    }
}

#[test]
fn computed_styles_use_the_cascade_and_current_inline_declarations() {
    let mut css_page = page();
    let mut elements = document();
    elements[1].children.push(11);
    elements.push(Element {
        node: 11,
        tag: "style".into(),
        parent: 2,
        text: "#headline { display: inline; color: rgb(1, 2, 3); \
               background-color: rgb(4, 5, 6); position: relative; visibility: hidden }"
            .into(),
        ..Default::default()
    });
    css_page.elements = elements;
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&css_page).error, None);
    let out = runtime.evaluate(
        r#"var headline = document.getElementById('headline');
           var computed = getComputedStyle(headline);
           var before = [computed.display, computed.getPropertyValue('color'),
               computed.getPropertyValue('background-color'), computed.position,
               computed.visibility, computed instanceof CSSStyleDeclaration,
               document.defaultView === window].join('|');
           headline.style.setProperty('color', 'rgb(7, 8, 9)');
           headline.setAttribute('data-style-test', 'yes');
           [before, computed.color, computed.getPropertyValue('DISPLAY'),
            computed.getPropertyPriority('color'), headline.style.color].join('|')"#,
        &css_page,
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "inline|rgb(1, 2, 3)|rgb(4, 5, 6)|relative|hidden|true|true|rgb(7, 8, 9)|inline||rgb(7, 8, 9)"
    );
}

#[test]
fn computed_styles_cover_semantic_elements_and_detached_nodes() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var mark = document.createElement('mark');
           var ruby = document.createElement('div');
           ruby.innerHTML = '<ruby><rp></rp><rt></rt></ruby>';
           var rp = ruby.firstChild.firstChild, rt = rp.nextSibling;
           var figure = document.createElement('figure');
           var figcaption = document.createElement('figcaption');
           [getComputedStyle(mark).backgroundColor,
            getComputedStyle(mark).display, getComputedStyle(rp).display,
            getComputedStyle(rt).display,
            mark instanceof HTMLElement && !(mark instanceof HTMLUnknownElement),
            ruby.firstChild instanceof HTMLElement && !(ruby.firstChild instanceof HTMLUnknownElement),
            rp instanceof HTMLElement && !(rp instanceof HTMLUnknownElement),
            rt instanceof HTMLElement && !(rt instanceof HTMLUnknownElement),
            figure instanceof HTMLElement && !(figure instanceof HTMLUnknownElement),
            figcaption instanceof HTMLElement && !(figcaption instanceof HTMLUnknownElement)].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "rgb(255, 255, 0)|inline|none|inline|true|true|true|true|true|true"
    );
}

#[test]
fn a_custom_element_is_upgraded_and_connected() {
    let mut elements = document();
    elements[2].children.push(11);
    elements.push(Element {
        node: 11,
        tag: "twk-icon".into(),
        parent: 3,
        attrs: vec![("name".into(), "fa-rss".into())],
        ..Default::default()
    });
    let mut page = page();
    page.elements = elements;
    let mut runtime = Runtime::new();
    runtime.open(&page);
    let out = runtime.run(
        "class Icon extends HTMLElement {\n\
           connectedCallback() { this.innerHTML = '<svg><use href=\"sprite.svg#fa-rss\"></use></svg>'; }\n\
         }\n\
         customElements.define('twk-icon', Icon);",
        &page,
    );
    assert!(
        out.effects.contains(&Effect::Html {
            node: 11,
            html: "<svg><use href=\"sprite.svg#fa-rss\"></use></svg>".to_string(),
        }),
        "connectedCallback should write the icon: {out:?}"
    );
}

#[test]
fn dom_views_reflect_styles_attributes_and_owner_document() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var link = document.querySelector('a'), style = link.style;
           var initial = [link.ownerDocument === document, document.ownerDocument === null,
               link.attributes === link.attributes, link.attributes.length,
               link.attributes.item(0).name, link.attributes.href.nodeValue,
               link.attributes.namedItem('HREF') === link.attributes.href].join('|');
           style.cssText = 'display: none; color: red !important';
           style.setProperty('background-color', 'blue');
           style.height = '20px';
           var removed = style.removeProperty('color');
           link.attributes.href.nodeValue = '/next.html';
           [initial, style.cssText, style.getPropertyValue('display'),
            style.getPropertyPriority('background-color'), style.height, removed,
            link.getAttribute('style'), link.getAttribute('href'),
            link.attributes.href === link.attributes.href].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|true|true|2|href|/two.html|true|display: none; background-color: blue; height: 20px|none||20px|red|display: none; background-color: blue; height: 20px|/next.html|true"
    );
}

#[test]
fn microdata_values_properties_and_top_level_items_follow_the_dom() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var container = document.createElement('div');
           container.innerHTML =
             '<div id="root" itemscope itemtype="http://example.net/user">' +
               '<span id="name" itemprop="name">Elizabeth</span>' +
               '<meta itemprop="code" content="X">' +
               '<a itemprop="url" href="/me">Me</a>' +
               '<data itemprop="product" value="42">Answer</data>' +
               '<time itemprop="date" datetime="2024-01-02">yesterday</time>' +
               '<div id="child" itemprop="child" itemscope itemtype="http://example.net/child">' +
                 '<span itemprop="name">Nested</span></div></div>' +
             '<div id="other" itemscope itemtype="http://example.net/other">' +
               '<span itemprop="name">Other</span></div>';
           document.body.appendChild(container);
           var root = document.getElementById('root');
           var name = document.getElementById('name');
           var child = document.getElementById('child');
           var properties = root.properties;
           name.itemProp.add('alias');
           var all = document.getItems();
           var users = document.getItems('http://example.net/user');
           [root.itemScope, root.itemType, name.itemValue, properties.name.length,
            properties.name[0].itemValue, properties.code[0].itemValue,
            properties.url[0].itemValue, properties.product[0].itemValue,
            properties.date[0].itemValue, properties.child.length,
            child.properties.name[0].itemValue, name.itemProp.contains('alias'),
            all.length, users.length, users[0] === root].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|http://example.net/user|Elizabeth|1|Elizabeth|X|https://example.test:8443/me|42|2024-01-02|1|Nested|true|2|1|true",
        "microdata values, nested boundaries, token lists, and top-level lookup agree: {out:?}"
    );
}

#[test]
fn document_and_file_constructors_are_available_to_feature_detecting_scripts() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var file = new File(['hello'], 'hello.txt',
               { type: 'TEXT/PLAIN', lastModified: 7 });
           [typeof Document, document instanceof Document, document instanceof Node,
            Document.prototype instanceof Node, file instanceof File, file instanceof Blob,
            file.name, file.type, file.size, file.lastModified].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "function|true|true|true|true|true|hello.txt|text/plain|5|7"
    );
}

#[test]
fn file_readers_complete_asynchronous_text_binary_and_data_url_reads() {
    let mut runtime = opened();
    let started = runtime.run(
        r#"var readEvents = [];
           var textReader = new FileReader(), bufferReader = new FileReader();
           var dataReader = new FileReader();
           textReader.onloadstart = function (event) {
             readEvents.push('start:' + textReader.readyState + ':' + event.loaded + '/' +
               event.total + ':' + event.lengthComputable + ':' +
               (event instanceof ProgressEvent));
           };
           textReader.addEventListener('progress', function (event) {
             readEvents.push('progress:' + textReader.readyState + ':' + event.loaded + '/' +
               event.total + ':' + event.lengthComputable);
           });
           textReader.onload = function (event) {
             readEvents.push('load:' + (this === textReader) + ':' +
               (event.target === textReader) + ':' + textReader.result);
           };
           textReader.onloadend = function (event) {
             readEvents.push('end:' + textReader.readyState + ':' + event.loaded + '/' +
               event.total + ':' + event.lengthComputable);
           };
           textReader.readAsText(new Blob(['Aé😀'], { type: 'text/plain' }));
           bufferReader.readAsArrayBuffer(new Blob([new Uint8Array([0, 1, 255])]));
           dataReader.readAsDataURL(new Blob(['hello'], { type: 'TEXT/PLAIN' }));
           var immediate = [textReader.readyState, bufferReader.readyState,
                            dataReader.readyState, readEvents.length].join('|');"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let ids: Vec<u32> = started
        .effects
        .iter()
        .map(|effect| match effect {
            Effect::Arm { id, .. } => *id,
            other => panic!("expected a FileReader timer, got {other:?}"),
        })
        .collect();
    assert_eq!(ids.len(), 3, "each read must be asynchronous: {started:?}");
    for id in ids {
        let completed = fire(&mut runtime, id);
        assert_eq!(completed.error, None, "{completed:?}");
    }
    let out = runtime.evaluate(
        r#"[immediate, readEvents.join('|'), textReader.result,
            Array.from(new Uint8Array(bufferReader.result)).join(','), dataReader.result,
            [textReader.readyState, bufferReader.readyState, dataReader.readyState].join(','),
            textReader.error === null && bufferReader.error === null && dataReader.error === null,
            [FileReader.EMPTY, FileReader.LOADING, FileReader.DONE,
             FileReader.prototype.EMPTY, FileReader.prototype.LOADING,
             FileReader.prototype.DONE].join('|')].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "1|1|1|1|start:1:0/7:true:true|progress:2:7/7:true|load:true:true:Aé😀|end:2:7/7:true|Aé😀|0,1,255|data:text/plain;base64,aGVsbG8=|2,2,2|true|0|1|2|0|1|2"
    );
}

#[test]
fn file_reader_abort_cancels_the_timer_and_allows_a_fresh_read() {
    let mut runtime = opened();
    let started = runtime.run(
        r#"var abortEvents = [], reader = new FileReader(), busyError = '';
           reader.onloadstart = function () { abortEvents.push('start:' + reader.readyState); };
           reader.onabort = function () { abortEvents.push('abort:' + reader.readyState); };
           reader.onloadend = function () { abortEvents.push('end:' + reader.readyState); };
           reader.readAsText(new Blob(['abc']));"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let id = match one(&started) {
        Effect::Arm { id, .. } => *id,
        other => panic!("expected a FileReader timer, got {other:?}"),
    };
    let aborted = runtime.run(
        r#"try { reader.readAsText(new Blob(['x'])); }
           catch (error) { busyError = error.name; }
           reader.abort();"#,
        &page(),
    );
    assert_eq!(aborted.error, None, "{aborted:?}");
    assert_eq!(one(&aborted), &Effect::Cancel(id));
    let stale = fire(&mut runtime, id);
    assert_eq!(stale.error, None, "{stale:?}");
    assert!(stale.effects.is_empty(), "a cancelled read fired again");
    let out = runtime.evaluate(
        r#"[busyError, abortEvents.join('|'), reader.readyState, reader.result === null,
            reader.error.name, reader.error instanceof DOMException].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "InvalidStateError|start:1|abort:2|end:2|2|true|AbortError|true"
    );

    let restarted = runtime.run("reader.readAsText(new Blob(['ok']));", &page());
    assert_eq!(restarted.error, None, "{restarted:?}");
    let id = match one(&restarted) {
        Effect::Arm { id, .. } => *id,
        other => panic!("expected a fresh FileReader timer, got {other:?}"),
    };
    assert_eq!(fire(&mut runtime, id).error, None);
    let reused = runtime.evaluate(
        "[reader.result, reader.error === null, abortEvents.join('|')].join('|')",
        &page(),
    );
    assert_eq!(reused.error, None, "{reused:?}");
    assert_eq!(reused.value, "ok|true|start:1|abort:2|end:2|start:1|end:2");
}

#[test]
fn blobs_snapshot_parts_and_expose_stable_slices_and_promises() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var source = new Uint8Array([65, 66, 67]);
           var blob = new Blob([source], { type: 'TEXT/PLAIN' });
           source[0] = 90;
           var sliced = blob.slice(1, 3, 'APPLICATION/OCTET-STREAM');
           var textResult = '', bufferResult = '';
           blob.text().then(function (text) { textResult = text; });
           sliced.arrayBuffer().then(function (buffer) {
             bufferResult = Array.from(new Uint8Array(buffer)).join(',');
           });
           [blob.size, blob.type, sliced.size, sliced.type].join('|')"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    assert_eq!(started.value, "3|text/plain|2|application/octet-stream");
    let out = runtime.evaluate("[textResult, bufferResult].join('|')", &page());
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "ABC|66,67");
}

#[test]
fn selector_negation_composes_with_scope_and_nested_not() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            r#"[document.querySelectorAll('ul > li:not(.sel)').length,
                document.querySelectorAll('ul > li:not(:not(.sel))').length,
                document.querySelectorAll('[data-x=":not(.sel)"]').length].join('|')"#
        ),
        "1|1|0"
    );
}

#[test]
fn base64_functions_use_binary_strings_and_forgiving_decoding() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var decoded = atob(' gP8=\n');
           [btoa('hello'), btoa('\x80\xff'), decoded.charCodeAt(0), decoded.charCodeAt(1),
            atob('Y W\nJj'), atob('YR=='), btoa(atob('6Q==')), btoa()].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "aGVsbG8=|gP8=|128|255|abc|a|6Q==|dW5kZWZpbmVk");
}

#[test]
fn base64_functions_reject_invalid_input_with_dom_exceptions() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var errors = [];
           ['A', 'YQ=', 'AA=A', '====', '😀'].forEach(function (value) {
             try { atob(value); errors.push('allowed'); }
             catch (e) { errors.push(e.name + ':' + (e instanceof DOMException)); }
           });
           ['\u0100', '😀'].forEach(function (value) {
             try { btoa(value); errors.push('allowed'); }
             catch (e) { errors.push(e.name + ':' + (e instanceof DOMException)); }

           });
           errors.join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "InvalidCharacterError:true|InvalidCharacterError:true|InvalidCharacterError:true|InvalidCharacterError:true|InvalidCharacterError:true|InvalidCharacterError:true|InvalidCharacterError:true"
    );
}

#[test]
fn web_crypto_fills_typed_arrays_and_makes_rfc_uuids() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var bytes = new Uint8Array(16), returned = crypto.getRandomValues(bytes);
           var uuid = crypto.randomUUID();
           [returned === bytes, bytes.length, uuid.length,
            /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(uuid)]
            .join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "true|16|36|true");
}

#[test]
fn media_query_listeners_follow_changes_without_duplicate_callbacks() {
    let mut viewport_page = page();
    viewport_page.viewport = [800.0, 600.0, 0.0, 0.0];
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open(&viewport_page).error, None);
    let initial = runtime.evaluate(
        r#"var mediaQuery = matchMedia('(max-width: 500px)');
           window.mediaEvents = [];
           window.modernMedia = function (event) {
             mediaEvents.push('modern:' + event.matches + ':' + (event.target === mediaQuery));
           };
           window.legacyMedia = function (event) { mediaEvents.push('legacy:' + event.matches); };
           mediaQuery.addEventListener('change', modernMedia);
           mediaQuery.addListener(legacyMedia);
           mediaQuery.addEventListener('change', modernMedia);
           [mediaQuery.matches, typeof mediaQuery.addEventListener,
            typeof mediaQuery.addListener, screen.width, screen.availHeight].join('|')"#,
        &viewport_page,
    );
    assert_eq!(initial.error, None, "{initial:?}");
    assert_eq!(initial.value, "false|function|function|800|600");

    let mut narrow = viewport_page.clone();
    narrow.media.width = 400.0;
    narrow.viewport[0] = 400.0;
    let changed = runtime.evaluate("__fritsTick(); mediaEvents.join('|')", &narrow);
    assert_eq!(changed.error, None, "{changed:?}");
    assert_eq!(changed.value, "modern:true:true|legacy:true");

    let unchanged = runtime.evaluate("__fritsTick(); mediaEvents.join('|')", &narrow);
    assert_eq!(
        unchanged.value, changed.value,
        "an unchanged query must not fire again"
    );

    let removed = runtime.evaluate(
        "mediaQuery.removeEventListener('change', modernMedia); \
         mediaQuery.removeListener(legacyMedia); __fritsTick(); mediaEvents.join('|')",
        &viewport_page,
    );
    assert_eq!(removed.error, None, "{removed:?}");
    assert_eq!(
        removed.value, changed.value,
        "removed listeners must stay silent"
    );
}

#[test]
fn text_decoder_round_trips_utf8_and_handles_bom_and_errors() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var encoder = new TextEncoder(), decoder = new TextDecoder();
           var encoded = encoder.encode('Aé😀');
           var bom = new Uint8Array([0xef, 0xbb, 0xbf, 0x41]);
           var fatal = false;
           try { new TextDecoder('utf-8', {fatal:true}).decode(new Uint8Array([0xff])); }
           catch (e) { fatal = e instanceof TypeError; }
           var unsupported = false;
           try { new TextDecoder('latin1'); } catch (e) { unsupported = e instanceof RangeError; }
           [decoder.decode(encoded), decoder.decode(bom),
            new TextDecoder('utf-8', {ignoreBOM:true}).decode(bom),
            decoder.decode(new Uint8Array([0xff])), fatal, unsupported,
            decoder.encoding].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "Aé😀|A|\u{feff}A|\u{fffd}|true|true|utf-8");
}

#[test]
fn web_crypto_hashes_utf8_and_array_views() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var encoded = new TextEncoder().encode('Aé😀');
           var digestText = '';
           crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc')).then(function (buffer) {
             var view = new DataView(buffer), words = [];
             for (var i = 0; i < view.byteLength; i += 4) {
               words.push(('00000000' + view.getUint32(i).toString(16)).slice(-8));
             }
             digestText = words.join('');
           });"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let out = runtime.evaluate(
        "[digestText, Array.from(encoded).join(',')].join('|')",
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad|65,195,169,240,159,152,128"
    );
}

#[test]
fn fetch_uses_the_xhr_transport_and_exposes_a_response() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let out = runtime.run_shared(
        r#"var fetched = [];
           var controller = new AbortController();
           fetch('/data', { method: 'POST', body: 'hello',
                            headers: { 'X-Test': 'yes' }, signal: controller.signal })
             .then(function (response) {
               fetched.push([response.ok, response.status, response.url,
                             response.headers.get('X-Reply')].join('|'));
               return response.json();
             })
             .then(function (value) {
               fetched.push(String(value.ok));
               console.log(fetched.join('|'));
             })
             .catch(function (error) { console.error('fetch error: ' + error); });"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    let (id, method, url, body, headers, credentials) = match one(&out) {
        Effect::HttpRequest {
            id,
            method,
            url,
            body,
            headers,
            credentials,
        } => (*id, method, url, body, headers, *credentials),
        other => panic!("expected a fetch request, got {other:?}"),
    };
    assert_eq!(method, "POST");
    assert_eq!(url, "https://example.test:8443/data");
    assert_eq!(body, "hello");
    assert_eq!(credentials, frits_js::HttpCredentials::SameOrigin);
    assert!(
        headers.contains(&("x-test".to_string(), "yes".to_string())),
        "{headers:?}"
    );

    let completed = runtime.xhr_complete(
        id,
        XhrResponse {
            status: 200,
            body: "{\"ok\":true}".into(),
            headers: "X-Reply: yes\r\nServer: test\r\n".into(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");
    assert_eq!(
        completed.effects,
        vec![Effect::Console {
            level: ConsoleLevel::Log,
            text: "true|200|https://example.test:8443/data|yes|true".to_string(),
        }],
        "{completed:?}"
    );
    let iterated = runtime.evaluate_shared(
        "Array.from(new Headers([['X-Test', 'yes']])).map(function (pair) { return pair.join(':'); }).join('|');",
        &page,
    );
    assert_eq!(iterated.error, None, "{iterated:?}");
    assert_eq!(iterated.value, "x-test:yes");
}

#[test]
fn fetch_resolves_http_errors_and_rejects_an_aborted_request() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let out = runtime.run_shared(
        r#"fetch('/missing').then(function (response) {
             console.log('status:' + response.ok + ':' + response.status);
             return response.text();
           }).then(function (body) { console.log('body:' + body); });"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    let id = match one(&out) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected a fetch request, got {other:?}"),
    };
    let completed = runtime.xhr_complete(
        id,
        XhrResponse {
            status: 404,
            body: "not found".into(),
            headers: String::new(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");
    assert!(
        completed.effects.contains(&Effect::Console {
            level: ConsoleLevel::Log,
            text: "status:false:404".to_string(),
        }),
        "{completed:?}"
    );
    assert!(
        completed.effects.contains(&Effect::Console {
            level: ConsoleLevel::Log,
            text: "body:not found".to_string(),
        }),
        "{completed:?}"
    );

    let aborted = runtime.run_shared(
        r#"var controller = new AbortController();
           fetch('/slow', { signal: controller.signal, credentials: 'omit' })
             .then(function () { console.log('unexpected load'); })
             .catch(function (error) { console.log('aborted:' + error.name); });
           controller.abort();"#,
        &page,
    );
    assert_eq!(aborted.error, None, "{aborted:?}");
    assert!(
        aborted.effects.iter().any(|effect| matches!(
            effect,
            Effect::HttpRequest {
                credentials: frits_js::HttpCredentials::Omit,
                ..
            }
        )),
        "the omitted request should have started before it was aborted: {aborted:?}"
    );
    assert!(
        aborted.effects.contains(&Effect::Console {
            level: ConsoleLevel::Log,
            text: "aborted:AbortError".to_string(),
        }),
        "{aborted:?}"
    );
}

#[test]
fn xhr_event_listeners_receive_the_request_lifecycle() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let out = runtime.run_shared(
        r#"var xhr = new XMLHttpRequest();
           var events = [];
           function loaded(event) {
             events.push('load:' + event.type + ':' + (this === xhr) + ':' + (event.target === xhr));
           }
           function removed() { events.push('removed'); }
           xhr.addEventListener('readystatechange', function (event) {
             if (xhr.readyState === 4) events.push('state:' + event.type);
           });
           xhr.addEventListener('readystatechange', function () { events.push('once-state'); }, { once: true });
           xhr.addEventListener('load', loaded);
           xhr.addEventListener('load', loaded);
           xhr.addEventListener('load', function () { events.push('once-load'); }, { once: true });
           xhr.addEventListener('load', removed);
           xhr.removeEventListener('load', removed);
           xhr.addEventListener('loadend', function (event) { events.push('end:' + event.type); });
           xhr.onload = function (event) { events.push('property:' + event.type); };
           xhr.open('GET', '/data', true);
           xhr.send();"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    let id = match one(&out) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected an XHR request, got {other:?}"),
    };
    let completed = runtime.xhr_complete(
        id,
        XhrResponse {
            status: 200,
            body: "ok".into(),
            headers: String::new(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");
    let events = runtime.evaluate_shared("events.join('|')", &page);
    assert_eq!(events.error, None, "{events:?}");
    assert_eq!(
        events.value,
        "once-state|state:readystatechange|load:load:true:true|once-load|property:load|end:loadend"
    );
}

#[test]
fn reopening_xhr_ignores_a_reply_from_the_previous_request() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let first = runtime.run_shared(
        r#"var xhr = new XMLHttpRequest();
           var events = [];
           xhr.open('GET', '/first', true);
           xhr.onload = function () { events.push('old:' + this.status + ':' + this.responseText); };
           xhr.send();"#,
        &page,
    );
    assert_eq!(first.error, None, "{first:?}");
    let first_id = match one(&first) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected the first XHR request, got {other:?}"),
    };

    let second = runtime.run_shared(
        r#"xhr.open('GET', '/second', true);
           xhr.onload = function () { events.push('new:' + this.status + ':' + this.responseText); };
           xhr.send();"#,
        &page,
    );
    assert_eq!(second.error, None, "{second:?}");
    let second_id = match one(&second) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected the second XHR request, got {other:?}"),
    };
    assert_ne!(first_id, second_id);

    let completed = runtime.xhr_complete(
        second_id,
        XhrResponse {
            status: 202,
            body: "new".into(),
            headers: "X-Reply: new\r\n".into(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");
    // The old transport reply may still arrive. It must not touch the reopened request.
    let stale = runtime.xhr_complete(
        first_id,
        XhrResponse {
            status: 200,
            body: "old".into(),
            headers: "X-Reply: old\r\n".into(),
            error: None,
        },
        &page,
    );
    assert_eq!(stale.error, None, "{stale:?}");

    let state = runtime.evaluate_shared(
        "[events.join('|'), xhr.status, xhr.responseText, xhr.responseURL, xhr.getResponseHeader('X-Reply')].join('|')",
        &page,
    );
    assert_eq!(state.error, None, "{state:?}");
    assert_eq!(
        state.value,
        "new:202:new|202|new|https://example.test:8443/second|new"
    );
}

#[test]
fn reopening_xhr_during_readystatechange_stops_the_old_completion() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let out = runtime.run_shared(
        r#"var xhr = new XMLHttpRequest();
           var events = [];
           xhr.onreadystatechange = function () {
             if (xhr.readyState === 4) {
               events.push('done:' + xhr.status);
               xhr.open('GET', '/replacement', true);
             }
           };
           xhr.onload = function () { events.push('old-load'); };
           xhr.onloadend = function () { events.push('old-end'); };
           xhr.open('GET', '/original', true);
           xhr.send();"#,
        &page,
    );
    assert_eq!(out.error, None, "{out:?}");
    let id = match one(&out) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected an XHR request, got {other:?}"),
    };
    let completed = runtime.xhr_complete(
        id,
        XhrResponse {
            status: 200,
            body: "old".into(),
            headers: String::new(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");

    let state = runtime.evaluate_shared(
        "[events.join('|'), xhr.readyState, xhr.status, xhr.responseText, xhr.responseURL].join('|')",
        &page,
    );
    assert_eq!(state.error, None, "{state:?}");
    assert_eq!(state.value, "done:200|1|0||");
}

#[test]
fn xhr_with_credentials_controls_cross_origin_credentials() {
    let page = std::sync::Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);

    let default = runtime.run_shared(
        r#"var defaultXhr = new XMLHttpRequest();
           defaultXhr.open('GET', 'https://other.test/data', true);
           defaultXhr.send();"#,
        &page,
    );
    assert_eq!(default.error, None, "{default:?}");
    match one(&default) {
        Effect::HttpRequest { credentials, .. } => assert_eq!(
            *credentials,
            frits_js::HttpCredentials::SameOrigin,
            "cross-origin XHR must not send credentials by default"
        ),
        other => panic!("expected an XHR request, got {other:?}"),
    }

    let opted_in = runtime.run_shared(
        r#"var optedInXhr = new XMLHttpRequest();
           optedInXhr.withCredentials = true;
           optedInXhr.open('GET', 'https://other.test/data', true);
           optedInXhr.send();"#,
        &page,
    );
    assert_eq!(opted_in.error, None, "{opted_in:?}");
    match one(&opted_in) {
        Effect::HttpRequest { credentials, .. } => assert_eq!(
            *credentials,
            frits_js::HttpCredentials::Include,
            "withCredentials=true should opt into cross-origin credentials"
        ),
        other => panic!("expected an XHR request, got {other:?}"),
    }
}

#[test]
fn contextual_fragments_parse_and_insert_in_order() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var range = document.createRange();
           range.selectNode(document.body);
           var fragment = range.createContextualFragment('<p id="fresh">Hello <b>world</b></p><span>tail</span>');
           var fresh = fragment.firstChild;
           var before = [fragment.nodeType, fragment.childNodes.length, fresh.tagName,
                         fragment.textContent, fresh === fragment.firstChild].join('|');
           document.body.appendChild(fragment);
           [before, document.body.lastChild.tagName, fragment.childNodes.length,
            fresh.textContent].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "11|2|P|Hello worldtail|true|SPAN|0|Hello world",
        "the fragment is parsed, readable, and emptied by insertion: {out:?}"
    );
}

#[test]
fn shadow_roots_keep_host_light_dom_and_slots_separate() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var host = document.createElement('div');
           document.body.appendChild(host);
           var root = host.attachShadow({mode: 'open', delegatesFocus: true});
           root.innerHTML = '<span id="shadow-label">Shadow</span><slot name="title"></slot><slot></slot>';
           var titled = document.createElement('span');
           titled.slot = 'title';
           titled.textContent = 'Titled';
           var fallback = document.createElement('span');
           fallback.textContent = 'Fallback';
           host.appendChild(titled);
           host.appendChild(fallback);
           var slots = root.querySelectorAll('slot');
           var named = root.querySelector('slot[name="title"]');
           var closedHost = document.createElement('div');
           var closed = closedHost.attachShadow({mode: 'closed'});
           var duplicate = false;
           try { host.attachShadow({mode: 'open'}); } catch (e) { duplicate = true; }
           [host.shadowRoot === root, root instanceof ShadowRoot, root.host === host,
            root.mode, root.delegatesFocus, root.nodeType, root.getRootNode() === root,
            root.querySelector('#shadow-label').textContent,
            host.querySelector('#shadow-label') === null, host.querySelector('span') === titled,
            named.assignedNodes()[0] === titled, named.assignedElements().length,
            slots[1].assignedNodes()[0] === fallback, slots[1].assignedElements().length,
            closedHost.shadowRoot === null, closed.mode, closed.host === closedHost,
            duplicate].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|true|true|open|true|11|true|Shadow|true|true|true|1|true|1|true|closed|true|true",
        "shadow trees, host boundaries, modes, and slot assignment stay distinct: {out:?}"
    );
}

#[test]
fn selection_ranges_follow_dom_boundaries_and_text() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var host = document.createElement('div');
           host.innerHTML = 'Hello <b>world</b>!';
           document.body.appendChild(host);
           var first = host.firstChild;
           var bold = host.querySelector('b');
           var last = bold.firstChild;
           var range = document.createRange();
           range.setStart(first, 2);
           range.setEnd(last, 3);
           var selection = window.getSelection();
           selection.removeAllRanges();
           selection.addRange(range);
           var selected = [selection instanceof Selection, selection === window.getSelection(),
             selection.rangeCount, selection.anchorNode === first, selection.focusNode === last,
             selection.anchorOffset, selection.focusOffset, selection.isCollapsed,
             selection.toString(), range.toString()].join('|');
           range.selectNode(bold);
           var node = [range.startContainer === host, range.startOffset, range.endOffset,
             range.commonAncestorContainer === host, range.toString()].join('|');
           range.selectNodeContents(host);
           var contents = range.toString();
           selection.collapse(first, 1);
           var collapsed = [selection.isCollapsed, selection.toString(), selection.type,
             selection.anchorNode === first, selection.anchorOffset].join('|');
           selection.extend(last, 2);
           var extended = [selection.isCollapsed, selection.anchorOffset, selection.focusOffset,
             selection.toString()].join('|');
           [selected, node, contents, collapsed, extended].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|true|1|true|true|2|3|false|llo wor|llo wor|true|1|2|true|world|Hello world!|true||Caret|true|1|false|1|2|ello wo",
        "range text, node boundaries, and selection direction use one DOM tree: {out:?}"
    );
}

#[test]
fn editing_commands_mutate_text_and_report_command_state() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var results = [];
           var host = document.createElement('div');
           host.contentEditable = 'true'; host.innerHTML = 'abcd';
           document.body.appendChild(host);
           var text = host.firstChild, selection = window.getSelection();
           selection.collapse(text, 1);
           results.push([document.execCommand('insertText', false, 'X'),
             host.textContent, selection.anchorOffset, selection.isCollapsed].join('|'));

           var formatted = document.createElement('div');
           formatted.contentEditable = 'true'; formatted.innerHTML = 'hello world';
           document.body.appendChild(formatted);
           var formattedText = formatted.firstChild, range = document.createRange();
           range.setStart(formattedText, 0); range.setEnd(formattedText, 5);
           selection.removeAllRanges(); selection.addRange(range);
           var bold = document.execCommand('bold'), boldElement = formatted.querySelector('b');
           results.push([bold, !!boldElement, boldElement && boldElement.textContent,
             selection.toString(), document.queryCommandState('bold')].join('|'));
           var unbold = document.execCommand('bold');
           results.push([unbold, formatted.querySelector('b') === null,
             formatted.textContent, selection.toString()].join('|'));

           var linkHost = document.createElement('div');
           linkHost.contentEditable = 'true'; linkHost.innerHTML = 'click here';
           document.body.appendChild(linkHost);
           var linkText = linkHost.firstChild;
           range = document.createRange(); range.setStart(linkText, 0); range.setEnd(linkText, 5);
           selection.removeAllRanges(); selection.addRange(range);
           var linked = document.execCommand('createLink', false, '/target');
           var anchor = linkHost.querySelector('a');
           results.push([linked, !!anchor, anchor && anchor.textContent,
             document.queryCommandState('createLink'), document.queryCommandValue('createLink')].join('|'));
           var unlinked = document.execCommand('unlink');
           results.push([unlinked, linkHost.querySelector('a') === null, linkHost.textContent].join('|'));

           var plain = document.createElement('div'); plain.innerHTML = 'plain';
           document.body.appendChild(plain); selection.collapse(plain.firstChild, 1);
           var refused = document.execCommand('insertText', false, 'no');
           results.push([refused, plain.textContent, document.queryCommandEnabled('insertText')].join('|'));

           var cross = document.createElement('div');
           cross.contentEditable = 'true'; cross.innerHTML = 'a<b>b</b>c';
           document.body.appendChild(cross);
           range = document.createRange();
           range.setStart(cross.firstChild, 0); range.setEnd(cross.lastChild, 1);
           selection.removeAllRanges(); selection.addRange(range);
           results.push([document.execCommand('insertText', false, 'no'), cross.textContent].join('|'));

           var reflected = document.createElement('div');
           reflected.setAttribute('contenteditable', '');
           var empty = reflected.contentEditable;
           reflected.contentEditable = 'invalid';
           var invalid = reflected.contentEditable + ':' + reflected.hasAttribute('contenteditable');
           reflected.contentEditable = '';
           results.push([empty, invalid, !reflected.hasAttribute('contenteditable')].join('|'));
           results.push([document.queryCommandSupported('bold'),
             document.queryCommandSupported('delete'), document.queryCommandIndeterm('bold')].join('|'));
           results.join(';');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|aXbcd|2|true;true|true|hello|hello|true;true|true|hello world|hello;true|true|click|true|https://example.test:8443/target;true|true|click here;false|plain|false;false|abc;true|inherit:false|true;true|false|false"
    );
}

#[test]
fn nested_slots_flatten_in_tree_order_and_closed_roots_stay_reachable() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var host = document.createElement('div');
           document.body.appendChild(host);
           var root = host.attachShadow({mode: 'open'});
           root.innerHTML = '<slot name="a"><slot name="b"><span id="fallback">F</span></slot></slot><slot name="b"></slot>';
           var assigned = document.createElement('span');
           assigned.slot = 'b';
           assigned.id = 'assigned';
           host.appendChild(assigned);
           var slots = root.querySelectorAll('slot');
           var flat = slots[0].assignedNodes({flatten: true});
           var closedHost = document.createElement('div');
           var closed = closedHost.attachShadow({mode: 'closed'});
           closed.innerHTML = '<span id="hidden">C</span><slot></slot>';
           var light = document.createElement('span');
           light.textContent = 'L';
           closedHost.appendChild(light);
           var closedSlot = closed.querySelector('slot');
           [slots.length, slots[0].assignedNodes().length,
            slots[1].assignedNodes()[0] === assigned, slots[2].assignedNodes().length,
            flat.length, flat[0] === assigned, closedHost.shadowRoot === null,
            closed.querySelector('#hidden').textContent, closed.getRootNode() === closed,
            closedSlot.assignedNodes()[0] === light, closedHost.querySelector('#hidden') === null].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "3|0|true|0|1|true|true|C|true|true|true",
        "nested fallback follows tree order and a closed root remains a real retained tree: {out:?}"
    );
}

#[test]
fn range_offsets_are_checked_and_selection_can_extend_backwards() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var host = document.createElement('div');
           host.innerHTML = 'abcdef';
           document.body.appendChild(host);
           var text = host.firstChild;
           var range = document.createRange();
           var errors = [];
           try { range.setStart(text, text.textContent.length + 1); }
           catch (e) { errors.push(e.name); }
           try { range.setStart(text, -1); }
           catch (e) { errors.push(e.name); }
           range.setStart(text, 4);
           range.setEnd(text, 1);
           var reversedRange = [range.startOffset, range.endOffset, range.collapsed].join(':');
           var selection = window.getSelection();
           selection.collapse(text, 4);
           selection.extend(text, 1);
           var backward = [selection.anchorOffset, selection.focusOffset,
             selection.getRangeAt(0).startOffset, selection.getRangeAt(0).endOffset].join(':');
           [errors.join(','), reversedRange, backward, selection.toString()].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "IndexSizeError,IndexSizeError|1:1:true|4:1:1:4|bcd",
        "invalid offsets throw and a backward extension keeps its direction: {out:?}"
    );
}

#[test]
fn slots_assign_once_and_flatten_fallback_content() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var host = document.createElement('div');
           document.body.appendChild(host);
           var root = host.attachShadow({mode: 'open'});
           root.innerHTML = '<slot name="x"></slot><slot name="x"></slot><slot><span id="fallback">F</span></slot>';
           var first = document.createElement('span');
           first.slot = 'x';
           var second = document.createElement('span');
           second.slot = 'x';
           host.appendChild(first);
           host.appendChild(second);
           var slots = root.querySelectorAll('slot');
           var fallback = slots[2].assignedNodes({flatten: true});
           [slots[0].assignedNodes().length, slots[1].assignedNodes().length,
            slots[0].assignedNodes()[0] === first, slots[0].assignedNodes()[1] === second,
            slots[2].assignedNodes().length, fallback.length, fallback[0].id].join('|');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "2|0|true|true|0|1|fallback",
        "only the first matching slot receives nodes and fallback is used when flattened: {out:?}"
    );
}

#[test]
fn template_content_is_a_fragment_and_can_be_inserted() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var template = document.createElement('template');
           template.innerHTML = '<div id="inside"><span>words</span></div>';
           var content = template.content;
           var before = [content.nodeType, content.childNodes.length,
                         content.firstChild.tagName, content.textContent,
                         content === template.content].join('|');
           document.body.appendChild(content);
           [before, content.childNodes.length, document.body.lastChild.tagName].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value, "11|1|DIV|words|true|0|DIV",
        "template markup belongs to a stable content fragment: {out:?}"
    );
}

#[test]
fn text_node_value_updates_character_data() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var text = document.createTextNode('before');
           text.nodeValue = 'after';
           var detached = [text.nodeType, text.nodeValue, text.textContent].join('|');
           document.body.appendChild(text);
           [detached, text.nodeValue, document.body.lastChild.nodeValue].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "3|after|after|after|after", "{out:?}");
}

#[test]
fn locale_time_options_use_the_requested_zone() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var date = new Date('2026-12-26T16:18:58Z'); \
             [date.toLocaleTimeString('nl-NL', {timeZone: 'CET', hour: '2-digit', minute: '2-digit'}), \
              date.toLocaleTimeString('nl-NL', {timeZone: 'UTC', hour: '2-digit', minute: '2-digit', second: '2-digit'})].join('|')"
        ),
        "17:18|16:18:58"
    );
}

#[test]
fn root_node_tracks_detached_and_connected_fragments() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var range = document.createRange(); range.selectNode(document.body); \
             var fragment = range.createContextualFragment('<p>root</p>'); \
             var child = fragment.firstChild; var detached = child.getRootNode() === fragment; \
             document.body.appendChild(fragment); \
             [detached, child.getRootNode() === document, document.getRootNode() === document].join('|')"
        ),
        "true|true|true"
    );
}

#[test]
fn mouse_event_constructor_preserves_mouse_fields() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var event = new MouseEvent('click', {clientX: 4, clientY: 5, button: 1, bubbles: true, ctrlKey: true}); \
             [event instanceof Event, event instanceof MouseEvent, event.type, event.clientX, \
              event.clientY, event.button, event.bubbles, event.ctrlKey].join('|')"
        ),
        "true|true|click|4|5|1|true|true"
    );
}

#[test]
fn document_fragment_factory_moves_a_live_node() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var fragment = document.createDocumentFragment(); \
             var child = document.getElementById('headline'); fragment.appendChild(child); \
             [fragment.nodeType, child.parentNode === fragment, fragment.firstChild === child, \
              child.getRootNode() === fragment].join('|')"
        ),
        "11|true|true|true"
    );
}

#[test]
fn input_value_sanitization_validity_and_temporal_apis_work_together() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var input = document.createElement('input'); \
             input.type = 'number'; input.value = 'not-a-number'; \
             var sanitized = input.value; \
             input.value = '5'; input.min = '1'; input.max = '10'; input.step = '2'; \
             var valid = input.checkValidity(); input.stepUp(); var up = input.value; \
             input.stepDown(); var down = input.value; \
             input.type = 'date'; input.value = '2024-02-29'; \
             var date = input.value; input.valueAsNumber = 0; \
             var epoch = input.valueAsNumber; var dateObject = input.valueAsDate.getTime(); \
             input.value = 'bad'; var badDate = input.value; \
             var time = document.createElement('input'); time.type = 'time'; \
             time.value = '12:34:56'; var timeValue = time.value; \
             time.valueAsNumber = 0; var timeEpoch = time.value; \
             var url = document.createElement('input'); url.type = 'url'; \
             url.value = 'not a url'; var badUrl = url.checkValidity(); \
             url.value = 'https://example.com/'; var goodUrl = url.checkValidity(); \
             var email = document.createElement('input'); email.type = 'email'; \
             email.value = 'not-an-email'; var badEmail = email.checkValidity(); \
             email.value = 'a@example.com'; var goodEmail = email.checkValidity(); \
             var form = document.createElement('form'); \
             var required = document.createElement('input'); required.required = true; \
             form.appendChild(required); var invalidForm = form.checkValidity(); \
             required.value = 'ok'; var validForm = form.checkValidity(); \
             var keyed = document.createElement('input'); keyed.accessKey = 'x'; \
             keyed.setSelectionRange(0, 0); \
             [sanitized, valid, up, down, date, epoch, dateObject, badDate, timeValue, \
              timeEpoch, badUrl, goodUrl, badEmail, goodEmail, invalidForm, validForm, \
              keyed.accessKeyLabel.indexOf('X') >= 0, keyed.selectionDirection].join('|')"
        ),
        "|true|7|5|2024-02-29|0|0||12:34:56|00:00|false|true|false|true|false|true|true|none"
    );
}

#[test]
fn indexeddb_upgrades_transacts_and_clones_binary_values() {
    fn apply_storage(page: &mut Page, outcome: &Outcome) {
        for effect in &outcome.effects {
            match effect {
                Effect::StorageSet { area, key, value } => match area {
                    StorageArea::Local => {
                        page.local_storage.insert(key.clone(), value.clone());
                    }
                    StorageArea::Session => {
                        page.session_storage.insert(key.clone(), value.clone());
                    }
                },
                Effect::StorageRemove { area, key } => match area {
                    StorageArea::Local => {
                        page.local_storage.remove(key);
                    }
                    StorageArea::Session => {
                        page.session_storage.remove(key);
                    }
                },
                Effect::StorageClear { area } => match area {
                    StorageArea::Local => page.local_storage.clear(),
                    StorageArea::Session => page.session_storage.clear(),
                },
                _ => {}
            }
        }
    }

    fn drain(runtime: &mut Runtime, page: &mut Page, mut outcome: Outcome) -> Outcome {
        use std::collections::VecDeque;
        apply_storage(page, &outcome);
        let mut pending = VecDeque::new();
        for effect in &outcome.effects {
            if let Effect::Arm { source, .. } = effect {
                pending.push_back(source.clone());
            }
        }
        for _ in 0..100 {
            let Some(source) = pending.pop_front() else {
                return outcome;
            };
            outcome = runtime.run(&source, page);
            assert_eq!(outcome.error, None, "IndexedDB timer failed: {outcome:?}");
            apply_storage(page, &outcome);
            for effect in &outcome.effects {
                if let Effect::Arm { source, .. } = effect {
                    pending.push_back(source.clone());
                }
            }
        }
        panic!("IndexedDB did not settle: {outcome:?}");
    }

    let mut runtime = Runtime::new();
    let mut current = page();
    current.storage_available = true;
    let out = runtime.open(&current);
    assert_eq!(out.error, None);
    let out = runtime.run(
        r#"
        globalThis.idbLog = [];
        var deleted = indexedDB.deleteDatabase('regression');
        deleted.onerror = function () { idbLog.push('delete-error:' + deleted.error.name); };
        deleted.onsuccess = function () {
          var opening = indexedDB.open('regression', 1);
          opening.onerror = function () { idbLog.push('open-error:' + opening.error.name); };
          opening.onupgradeneeded = function (event) {
            idbLog.push('upgrade:' + event.oldVersion + ':' + event.newVersion);
            opening.result.createObjectStore('store', { keyPath: 'id' });
          };
          opening.onsuccess = function () {
            var db = opening.result;
            var transaction = db.transaction('store', 'readwrite');
            var store = transaction.objectStore('store');
            store.put({ id: 'blob', value: new Blob(['Aé😀'], { type: 'text/plain' }) });
            store.put({ id: 'buffer', value: new Uint8Array([1, 2, 255]).buffer });
            var blobRead = store.get('blob');
            var bufferRead = store.get('buffer');
            blobRead.onsuccess = function () {
              var value = blobRead.result.value;
              idbLog.push('blob:' + (value instanceof Blob) + ':' + value.type + ':' + value.size);
              value.text().then(function (value) { idbLog.push('text:' + value); });
            };
            bufferRead.onsuccess = function () {
              var value = bufferRead.result.value;
              idbLog.push('buffer:' + (value instanceof ArrayBuffer));
              idbLog.push('bytes:' + Array.prototype.join.call(new Uint8Array(value), ','));
            };
            transaction.oncomplete = function () {
              idbLog.push('complete');
              db.close();
              var removal = indexedDB.deleteDatabase('regression');
              removal.onsuccess = function () { idbLog.push('deleted'); };
              removal.onerror = function () { idbLog.push('remove-error:' + removal.error.name); };
            };
          };
        };
        "#,
        &current,
    );
    assert_eq!(out.error, None, "IndexedDB setup failed: {out:?}");
    drain(&mut runtime, &mut current, out);
    let out = runtime.evaluate("idbLog.sort().join('|')", &current);
    assert_eq!(out.error, None, "IndexedDB result failed: {out:?}");
    assert_eq!(
        out.value,
        "blob:true:text/plain:7|buffer:true|bytes:1,2,255|complete|deleted|text:Aé😀|upgrade:0:1"
    );
}

#[test]
fn svg_editing_clipboard_and_performance_apis_have_behavior() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"
        var foreign = document.createElementNS('http://www.w3.org/2000/svg', 'foreignObject');
        var matrix = document.createElementNS('http://www.w3.org/2000/svg', 'feColorMatrix');
        var parent = document.createElement('div'), child = document.createElement('div');
        parent.contentEditable = true; parent.appendChild(child);
        var inherited = child.isContentEditable;
        child.contentEditable = 'false'; var disabled = child.isContentEditable;
        child.contentEditable = 'inherit';
        var spellDefault = child.spellcheck; child.spellcheck = false;
        var spellOff = child.spellcheck; child.draggable = true;
        document.designMode = 'on'; var design = document.createElement('div');
        var designOn = design.isContentEditable; document.designMode = 'off';
        var designOff = design.isContentEditable;
        var transfer = new DataTransfer(); transfer.setData('text/plain', 'hello');
        var clipboard = new ClipboardEvent('paste', { clipboardData: transfer });
        var observed = []; globalThis.observed = observed;
        var observer = new PerformanceObserver(function (records) {
          for (var i = 0; i < records.length; i++) observed.push(records[i].name);
        });
        observer.observe({ entryTypes: ['mark', 'measure'] });
        performance.mark('start'); performance.measure('work', 0, 10); performance.mark('observed');
        [foreign instanceof SVGForeignObjectElement,
         matrix instanceof SVGFEColorMatrixElement,
         SVGFEColorMatrixElement.SVG_FECOLORMATRIX_TYPE_SATURATE,
         parent.contentEditable, inherited, disabled, child.isContentEditable,
         spellDefault, spellOff, child.draggable, designOn, designOff,
         clipboard instanceof ClipboardEvent, transfer.getData('text/plain'), transfer.types[0],
         performance.getEntriesByName('work', 'measure')[0].duration,
         performance.getEntriesByType('mark').length].join('|');
        "#,
        &page(),
    );
    assert_eq!(out.error, None, "DOM/performance script failed: {out:?}");
    assert_eq!(
        out.value,
        "true|true|2|true|true|false|true|true|false|true|true|false|true|hello|text/plain|10|2"
    );
    assert_eq!(
        runtime.evaluate("observed.join(',')", &page()).value,
        "start,work,observed"
    );

    let out = runtime.run(
        "globalThis.idleResult = ''; requestIdleCallback(function (deadline) {\n\
           idleResult = [typeof deadline.timeRemaining, deadline.timeRemaining() >= 0,\n\
             typeof deadline.didTimeout].join('|');\n\
         });",
        &page(),
    );
    assert_eq!(out.error, None, "idle callback setup failed: {out:?}");
    let id = out
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Arm { id, .. } => Some(*id),
            _ => None,
        })
        .expect("idle callback should arm a timer");
    let fired = fire(&mut runtime, id);
    assert_eq!(fired.error, None, "idle callback failed: {fired:?}");
    assert_eq!(
        runtime.evaluate("idleResult", &page()).value,
        "function|true|boolean"
    );
}

#[test]
fn object_urls_fetch_blob_bytes_and_stop_after_revocation() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"
        globalThis.objectResult = 'pending';
        var objectBlob = new Blob(['object-url'], { type: 'text/plain' });
        var objectURL = URL.createObjectURL(objectBlob);
        fetch(objectURL).then(function (response) {
          return response.text().then(function (value) {
            objectResult = [objectURL.indexOf('blob:') === 0, response.status,
              response.headers.get('content-type'), value].join('|');
            URL.revokeObjectURL(objectURL);
            return fetch(objectURL).then(function () {
              objectResult += '|revoked:true';
            }, function () {
              objectResult += '|revoked:false';
            });
          });
        }).catch(function (error) { objectResult = 'error:' + error; });
        "#,
        &page(),
    );
    assert_eq!(out.error, None, "object URL setup failed: {out:?}");
    assert_eq!(
        runtime.evaluate("objectResult", &page()).value,
        "true|200|text/plain|object-url|revoked:false"
    );
}

#[test]
fn readable_and_writable_streams_queue_reads_and_serialize_writes() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"
        globalThis.streamResult = 'pending';
        var readable = new ReadableStream({
          start: function (controller) {
            controller.enqueue('a'); controller.enqueue('b'); controller.close();
          }
        });
        var reader = readable.getReader(), locked = false;
        try { readable.getReader(); } catch (e) { locked = e instanceof TypeError; }
        var chunks = [];
        reader.read().then(function (first) {
          return reader.read().then(function (second) {
            return reader.read().then(function (third) {
              var writable = new WritableStream({
                write: function (chunk) { chunks.push(chunk); },
                close: function () { chunks.push('closed'); }
              });
              var writer = writable.getWriter();
              return writer.write('x').then(function () {
                return writer.write('y');
              }).then(function () {
                return writer.close();
              }).then(function () {
                streamResult = [first.value, first.done, second.value, second.done,
                  third.done, locked, chunks.join(',')].join('|');
              });
            });
          });
        }).catch(function (error) { streamResult = 'error:' + error; });
        "#,
        &page(),
    );
    assert_eq!(out.error, None, "stream setup failed: {out:?}");
    assert_eq!(
        runtime.evaluate("streamResult", &page()).value,
        "a|false|b|false|true|true|x,y,closed"
    );
}

#[test]
fn canvas_2d_rasterizes_pixels_paths_text_and_offscreen_bitmaps() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var canvas = document.createElement('canvas');
           canvas.width = 12; canvas.height = 12;
           var context = canvas.getContext('2d');
           var sameContext = context === canvas.getContext('2d');
           context.fillStyle = '#fff'; context.fillRect(0, 0, 12, 12);
           context.globalCompositeOperation = 'screen'; context.fillStyle = '#000';
           context.fillRect(0, 0, 12, 12);
           var screened = Array.from(context.getImageData(0, 0, 1, 1).data).join(',');
           context.globalCompositeOperation = 'source-over'; context.fillStyle = '#f00';
           context.fillRect(1, 1, 2, 2);
           var red = Array.from(context.getImageData(1, 1, 1, 1).data).join(',');
           context.beginPath(); context.rect(4, 4, 2, 2); context.fillStyle = '#00f'; context.fill();
           var blue = Array.from(context.getImageData(4, 4, 1, 1).data).join(',');
           context.fillStyle = '#000'; context.font = '7px sans-serif'; context.textBaseline = 'top';
           context.fillText('A', 7, 0);
           var textPixel = context.getImageData(7, 0, 1, 1).data[3] > 0;
           var path = new Path2D('M0 0 L2 0 L2 2 Z');
           var pathCanvas = document.createElement('canvas'); pathCanvas.width = 3; pathCanvas.height = 3;
           var pathContext = pathCanvas.getContext('2d'); pathContext.fillStyle = '#0f0'; pathContext.fill(path);
           var pathPixel = Array.from(pathContext.getImageData(1, 1, 1, 1).data).join(',');
           var offscreen = new OffscreenCanvas(2, 2), offscreenContext = offscreen.getContext('2d');
           offscreenContext.fillStyle = '#fff'; offscreenContext.fillRect(0, 0, 2, 2);
           var bitmap = offscreen.transferToImageBitmap();
           var renderer = offscreen.getContext('bitmaprenderer'); renderer.transferFromImageBitmap(bitmap);
           var bitmapPixel = Array.from(offscreenContext.getImageData(0, 0, 1, 1).data).join(',');
           var url = canvas.toDataURL(), binary = atob(url.split(',')[1]);
           [sameContext, screened, red, blue, textPixel, pathPixel, bitmapPixel,
            url.indexOf('data:image/png;base64,') === 0, binary.charCodeAt(0), binary.charCodeAt(1),
            binary.charCodeAt(2), binary.charCodeAt(3)].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(
        out.value,
        "true|255,255,255,255|255,0,0,255|0,0,255,255|true|0,255,0,255|255,255,255,255|true|137|80|78|71"
    );
}

#[test]
fn canvas_blob_export_uses_the_png_fallback_instead_of_mislabelling_bytes() {
    let mut runtime = opened();
    let out = runtime.run(
        r#"var canvas = document.createElement('canvas');
           canvas.width = 1; canvas.height = 1;
           var exported = '';
           canvas.toBlob(function (blob) {
             blob.arrayBuffer().then(function (buffer) {
               var bytes = new Uint8Array(buffer);
               exported = [blob.type, blob.size > 0, bytes[0], bytes[1], bytes[2], bytes[3]].join('|');
             });
           }, 'image/jpeg');"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    let id = match one(&out) {
        Effect::Arm { id, .. } => *id,
        other => panic!("expected the canvas export timer, got {other:?}"),
    };
    let fired = fire(&mut runtime, id);
    assert_eq!(fired.error, None, "{fired:?}");
    let result = runtime.evaluate("exported", &page());
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "image/png|true|137|80|78|71");
}

#[test]
fn canvas_dimensions_reset_pixels_and_hit_regions_keep_their_rectangles() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        r#"var canvas = document.createElement('canvas'); canvas.width = 4; canvas.height = 4;
           var context = canvas.getContext('2d'); context.fillStyle = 'red'; context.fillRect(0, 0, 4, 4);
           var region = { rect: { x: 1, y: 1, width: 2, height: 2 }, id: 'region' };
           context.addHitRegion(region);
           var hit = context.hitTest(2, 2) === region, missed = context.hitTest(0, 0) === null;
           canvas.width = 5;
           var reset = Array.from(context.getImageData(0, 0, 1, 1).data).join(',');
           [canvas.width, canvas.height, hit, missed, reset, context.getLineDash().length].join('|')"#,
        &page(),
    );
    assert_eq!(out.error, None, "{out:?}");
    assert_eq!(out.value, "5|4|true|true|0,0,0,0|0");
}

#[test]
fn media_elements_expose_dom_state_without_claiming_decoder_support() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var audio = document.createElement('audio'), video = document.createElement('video');
           var track = document.createElement('track'), playError = '';
           var identity = [audio instanceof HTMLAudioElement, audio instanceof HTMLMediaElement,
             video instanceof HTMLVideoElement, track instanceof HTMLTrackElement].join(',');
           var initial = [typeof audio.canPlayType, audio.canPlayType('audio/mpeg'),
             audio.loop, audio.preload, audio.paused, video.audioTracks.length,
             video.videoTracks.length, 'track' in track].join('|');
           audio.loop = true; audio.preload = 'none'; audio.src = '/sound.mp3'; audio.volume = 2;
           track.kind = 'captions'; track.srclang = 'en'; track.label = 'English'; track.default = true;
           var added = video.addTextTrack('captions', 'English', 'en');
           audio.play().catch(function (error) { playError = error.name; });
           [identity, initial, audio.loop, audio.preload, audio.src, audio.volume,
            track.track.kind, track.track.language, track.track.label, track.default,
            video.textTracks.length, added === video.textTracks.__tracks[0]].join('|')"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    assert_eq!(
        started.value,
        "true,true,true,true|function||false|auto|true|0|0|true|true|none|/sound.mp3|1|captions|en|English|true|1|true"
    );
    let rejected = runtime.evaluate("playError", &page());
    assert_eq!(rejected.error, None, "{rejected:?}");
    assert_eq!(rejected.value, "NotSupportedError");
}

#[test]
fn pointer_events_and_xhr_upload_and_binary_responses_have_behavior() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let pointer = runtime.evaluate_shared(
        r#"var pointer = new PointerEvent('pointerdown', {
             pointerId: 7, pointerType: 'touch', isPrimary: true,
             clientX: 12, clientY: 18, pressure: 0.5, buttons: 1
           });
           [pointer instanceof PointerEvent, pointer instanceof MouseEvent, pointer.type,
            pointer.pointerId, pointer.pointerType, pointer.isPrimary, pointer.clientX,
            pointer.clientY, pointer.pressure, pointer.buttons].join('|')"#,
        &page,
    );
    assert_eq!(pointer.error, None, "{pointer:?}");
    assert_eq!(
        pointer.value,
        "true|true|pointerdown|7|touch|true|12|18|0.5|1"
    );

    let started = runtime.run_shared(
        r#"var uploadEvents = [], arrayRequest = new XMLHttpRequest(), blobRequest = new XMLHttpRequest();
           arrayRequest.upload.addEventListener('loadstart', function (event) {
             uploadEvents.push('loadstart:' + event.loaded + '/' + event.total);
           });
           arrayRequest.upload.addEventListener('progress', function (event) {
             uploadEvents.push('progress:' + event.loaded + '/' + event.total);
           });
           arrayRequest.upload.addEventListener('load', function (event) {
             uploadEvents.push('load:' + event.loaded + '/' + event.total);
           });
           arrayRequest.upload.addEventListener('loadend', function (event) {
             uploadEvents.push('loadend:' + event.loaded + '/' + event.total);
           });
           arrayRequest.open('POST', '/array'); arrayRequest.responseType = 'arraybuffer';
           arrayRequest.send('abc');
           blobRequest.open('GET', '/blob'); blobRequest.responseType = 'blob'; blobRequest.send();"#,
        &page,
    );
    assert_eq!(started.error, None, "{started:?}");
    let ids: Vec<u32> = started
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::HttpRequest { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.len(),
        2,
        "both requests should use the transport: {started:?}"
    );
    for id in ids {
        let completed = runtime.xhr_complete(
            id,
            XhrResponse {
                status: 200,
                body: "hello".into(),
                headers: "Content-Type: text/plain\r\n".into(),
                error: None,
            },
            &page,
        );
        assert_eq!(completed.error, None, "{completed:?}");
    }
    let result = runtime.evaluate_shared(
        r#"[uploadEvents.join(','), arrayRequest.response instanceof ArrayBuffer,
            new TextDecoder().decode(arrayRequest.response), blobRequest.response instanceof Blob,
            blobRequest.response.type, blobRequest.response.size].join('|')"#,
        &page,
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(
        result.value,
        "loadstart:0/3,progress:3/3,load:3/3,loadend:3/3|true|hello|true|text/plain|5"
    );
}

#[test]
fn event_source_parses_server_sent_events_and_closes_cleanly() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let started = runtime.run_shared(
        r#"var events = [], source = new EventSource('/events', { withCredentials: true });
           source.onopen = function () { events.push('open'); };
           source.onmessage = function (event) {
             events.push('message:' + event.data + ':' + event.lastEventId + ':' + event.origin);
           };
           source.addEventListener('notice', function (event) {
             events.push('notice:' + event.data + ':' + event.lastEventId + ':' + event.origin);
           });"#,
        &page,
    );
    assert_eq!(started.error, None, "{started:?}");
    let id = match one(&started) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected an EventSource request, got {other:?}"),
    };
    let completed = runtime.xhr_complete(
        id,
        XhrResponse {
            status: 200,
            body: "id: 42\nevent: notice\ndata: hello\ndata: world\n\ndata: plain\n\n".into(),
            headers: "Content-Type: text/event-stream\r\n".into(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");
    let result = runtime.evaluate_shared(
        "[events.join('|'), source.readyState, EventSource.OPEN, source.withCredentials].join('|')",
        &page,
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(
        result.value,
        "open|notice:hello\nworld:42:https://example.test:8443|message:plain:42:https://example.test:8443|1|1|true"
    );
    let closed = runtime.run_shared("source.close(); source.readyState", &page);
    assert_eq!(closed.error, None, "{closed:?}");
    assert_eq!(closed.value, "2");
}

#[test]
fn xhr_document_responses_are_parsed_into_a_detached_document() {
    use frits_js::XhrResponse;
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let started = runtime.run_shared(
        r#"var request = new XMLHttpRequest();
           request.open('GET', '/document'); request.responseType = 'document'; request.send();"#,
        &page,
    );
    assert_eq!(started.error, None, "{started:?}");
    let id = match one(&started) {
        Effect::HttpRequest { id, .. } => *id,
        other => panic!("expected an XHR request, got {other:?}"),
    };
    let completed = runtime.xhr_complete(
        id,
        XhrResponse {
            status: 200,
            body: "<html><head><title>Response</title></head><body><p id=\"message\">Hello</p></body></html>".into(),
            headers: "Content-Type: text/html\r\n".into(),
            error: None,
        },
        &page,
    );
    assert_eq!(completed.error, None, "{completed:?}");
    let result = runtime.evaluate_shared(
        r#"[request.response === request.responseXML, request.responseXML instanceof Document,
            request.responseXML.title, request.responseXML.querySelector('#message').textContent,
            request.responseXML.getElementById('message').id].join('|')"#,
        &page,
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "true|true|Response|Hello|message");
}

#[test]
fn media_devices_and_gamepads_report_the_absence_of_hardware_honestly() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var deviceCount = 'pending', cameraError = '', displayError = '';
           navigator.mediaDevices.enumerateDevices().then(function (devices) {
             deviceCount = devices.length;
           });
           navigator.mediaDevices.getUserMedia({ audio: true }).catch(function (error) {
             cameraError = error.name;
           });
           navigator.mediaDevices.getDisplayMedia({ video: true }).catch(function (error) {
             displayError = error.name;
           });
           var gamepads = navigator.getGamepads();"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let result = runtime.evaluate(
        r#"[deviceCount, cameraError, displayError, gamepads.length,
            gamepads.every(function (gamepad) { return gamepad === null; })].join('|')"#,
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "0|NotFoundError|NotFoundError|4|true");
}

#[test]
fn web_animations_interpolate_styles_on_the_engine_clock() {
    let mut runtime = opened();
    let started = runtime.run(
        r#"var animated = document.createElement('div');
           animated.style.setProperty('left', '0px');
           var animation = animated.animate([
             { left: '0px', opacity: 0 }, { left: '100px', opacity: 1 }
           ], { duration: 32 });
           var finished = false;
           animation.finished.then(function () { finished = true; });"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let first = match one(&started) {
        Effect::Arm { id, .. } => *id,
        other => panic!("expected an animation timer, got {other:?}"),
    };
    let halfway = fire(&mut runtime, first);
    assert_eq!(halfway.error, None, "{halfway:?}");
    let middle = runtime.evaluate(
        "[animated.style.getPropertyValue('left'), animated.style.getPropertyValue('opacity'), animation.currentTime, animated.getAnimations().length].join('|')",
        &page(),
    );
    assert_eq!(middle.error, None, "{middle:?}");
    assert_eq!(middle.value, "50px|0.5|16|1");
    let second = halfway
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Arm { id, .. } => Some(*id),
            _ => None,
        })
        .expect("the next animation frame should be armed");
    let finished = fire(&mut runtime, second);
    assert_eq!(finished.error, None, "{finished:?}");
    let result = runtime.evaluate(
        "[animated.style.getPropertyValue('left'), animated.style.getPropertyValue('opacity'), animation.playState, finished, animated.getAnimations().length].join('|')",
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "100px|1|finished|true|0");
}

#[test]
fn credentials_are_stored_and_retrieved_as_real_objects() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var stored = false, fetched = 'pending', empty = 'pending';
           var credential = new PasswordCredential({ id: 'user', password: 'secret', name: 'User' });
           navigator.credentials.get({ password: true }).then(function (value) { empty = value === null; });
           navigator.credentials.store(credential).then(function () {
             stored = true; return navigator.credentials.get({ password: true });
           }).then(function (value) { fetched = value && value.id; });"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let result = runtime.evaluate(
        "[stored, empty, fetched, credential.type, credential.name, navigator.credentials instanceof CredentialsContainer].join('|')",
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "true|true|user|password|User|true");
}

#[test]
fn unavailable_location_provider_and_motion_events_do_not_invent_readings() {
    let mut runtime = opened();
    let started = runtime.run(
        r#"var locationError = 'pending', watchError = 'pending';
           navigator.geolocation.getCurrentPosition(null, function (error) { locationError = error.code; });
           var watch = navigator.geolocation.watchPosition(null, function (error) { watchError = error.code; });
           var orientation = new DeviceOrientationEvent('deviceorientation');
           var motion = new DeviceMotionEvent('devicemotion', { interval: 16 });"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let ids: Vec<u32> = started
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Arm { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids.len(),
        2,
        "both location requests should be asynchronous: {started:?}"
    );
    for id in ids {
        assert_eq!(fire(&mut runtime, id).error, None);
    }
    let result = runtime.evaluate(
        "[locationError, watchError, orientation.alpha === null, orientation.beta === null, orientation.gamma === null, motion.interval, motion.acceleration === null].join('|')",
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "2|2|true|true|true|16|true");
}

#[test]
fn unavailable_notifications_and_fullscreen_fail_without_fake_output() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var permission = 'pending', fullscreenError = '', constructorError = '';
           Notification.requestPermission().then(function (value) { permission = value; });
           document.documentElement.requestFullscreen().catch(function (error) { fullscreenError = error.name; });
           try { new Notification('not shown'); } catch (error) { constructorError = error.name; }"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let result = runtime.evaluate(
        "[permission, fullscreenError, constructorError, document.fullscreenEnabled, document.fullscreenElement === null].join('|')",
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(
        result.value,
        "denied|NotSupportedError|TypeError|false|true"
    );
}

#[test]
fn dedicated_worker_realms_do_not_inherit_window_apis() {
    let mut worker = Runtime::new();
    let started = worker.open_worker(
        concat!(
            "postMessage([typeof document, typeof window, typeof fetch, typeof setTimeout, ",
            "typeof importScripts, typeof Worker, typeof self, location.href].join('|'));"
        ),
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let raw = started
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::WorkerPost { data, .. } => Some(data.clone()),
            _ => None,
        })
        .expect("the worker should report its actual global scope");
    let decoded = opened().evaluate(&format!("__fritsMessageDecode({raw:?})"), &page());
    assert_eq!(decoded.error, None, "{decoded:?}");
    assert_eq!(
        decoded.value,
        "undefined|undefined|undefined|undefined|undefined|undefined|object|https://example.test:8443/a/b?q=1#frag"
    );
}

#[test]
fn worker_messages_preserve_cycles_aliases_special_numbers_and_typed_arrays() {
    let mut creator = opened();
    let started = creator.evaluate(
        r#"var worker = new Worker('worker.js'), received = 'none', cloneError = '';
           worker.onmessage = function (event) { received = event.data; };
           var message = { text: 'hello', list: [1, 2], special: [NaN, Infinity, -0],
             bytes: new Uint16Array([4, 5, 6]) };
           message.self = message;
           message.again = message.list;
           worker.postMessage(message);
           try { worker.postMessage({ fn: function () {} }); }
           catch (error) { cloneError = error.name; }"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let id = started
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::WorkerStart { id, .. } => Some(*id),
            _ => None,
        })
        .expect("the creator should start one worker");
    let raw = started
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::WorkerPost { data, .. } => Some(data.clone()),
            _ => None,
        })
        .expect("the valid message should be posted");

    let mut worker = Runtime::new();
    let opened_worker = worker.open_worker(
        "onmessage = function (event) { postMessage(event.data); };",
        &page(),
    );
    assert_eq!(opened_worker.error, None, "{opened_worker:?}");
    let replied = worker.receive_worker_message(&raw, &page());
    assert_eq!(replied.error, None, "{replied:?}");
    let response = replied
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::WorkerPost { data, .. } => Some(data.clone()),
            _ => None,
        })
        .expect("the worker should echo the cloned message");
    let delivered = creator.worker_message_shared(id, &response, &std::sync::Arc::new(page()));
    assert_eq!(delivered.error, None, "{delivered:?}");

    let result = creator.evaluate(
        concat!(
            "[received.text, received.list[1], received.again === received.list, ",
            "received.self === received, isNaN(received.special[0]), ",
            "received.special[1] === Infinity, 1 / received.special[2], ",
            "received.bytes instanceof Uint16Array, received.bytes[2], cloneError].join('|')"
        ),
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(
        result.value,
        "hello|2|true|true|true|true|-Infinity|true|6|DataCloneError"
    );
}

#[test]
fn web_socket_events_update_state_and_deliver_blob_binary_data() {
    let mut runtime = opened();
    let started = runtime.evaluate(
        r#"var socket = new WebSocket('ws://example.test/socket', 'chat'), log = [];
           socket.onopen = function () { log.push('open:' + this.readyState + ':' + this.protocol); };
           socket.onmessage = function (event) {
             log.push(event.data instanceof Blob ? 'blob:' + event.data.size : 'not-blob');
           };
           socket.onclose = function (event) {
             log.push('close:' + event.code + ':' + event.reason);
           };"#,
        &page(),
    );
    assert_eq!(started.error, None, "{started:?}");
    let id = started
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::WebSocketStart { id, .. } => Some(*id),
            _ => None,
        })
        .expect("the socket should start its transport");
    let shared_page = std::sync::Arc::new(page());
    assert_eq!(
        runtime
            .web_socket_event_shared(
                id,
                SocketEvent::Open {
                    protocol: "chat".into()
                },
                &shared_page,
            )
            .error,
        None
    );
    assert_eq!(
        runtime
            .web_socket_event_shared(
                id,
                SocketEvent::Message {
                    data: frits_js::SocketData::Binary(vec![0, 1, 255]),
                },
                &shared_page,
            )
            .error,
        None
    );
    assert_eq!(
        runtime
            .web_socket_event_shared(
                id,
                SocketEvent::Close {
                    code: 1000,
                    reason: "done".into(),
                },
                &shared_page,
            )
            .error,
        None
    );
    let result = runtime.evaluate(
        "[socket.readyState, WebSocket.CLOSING, 'binaryType' in WebSocket.prototype, log.join('|')].join('|')",
        &page(),
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "3|2|true|open:1:chat|blob:3|close:1000:done");
}

#[test]
fn send_beacon_queues_text_posts_and_rejects_unrepresentable_payloads() {
    use frits_js::{HttpCredentials, XhrResponse};
    use std::sync::Arc;

    let page = Arc::new(page());
    let mut runtime = Runtime::new();
    assert_eq!(runtime.open_shared(&page).error, None);
    let started = runtime.run_shared(
        r#"var textResult = navigator.sendBeacon('/beacon', 'hello');
           var paramsResult = navigator.sendBeacon('/params', new URLSearchParams('a=hello+world'));
           var blobResult = navigator.sendBeacon('/blob', new Blob(['not text']));
           var invalidResult = navigator.sendBeacon('data:text/plain,invalid', 'invalid');"#,
        &page,
    );
    assert_eq!(started.error, None, "{started:?}");
    let requests: Vec<_> = started
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::HttpRequest {
                id,
                method,
                url,
                body,
                headers,
                credentials,
            } => Some((id, method, url, body, headers, credentials)),
            _ => None,
        })
        .collect();
    assert_eq!(requests.len(), 2, "only the two text requests are queued");
    for request in &requests {
        assert_eq!(request.1.as_str(), "POST");
        assert_eq!(request.5, &HttpCredentials::Include);
        assert!(request.4.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type")
                && (value == "text/plain;charset=UTF-8"
                    || value == "application/x-www-form-urlencoded;charset=UTF-8")
        }));
        let completed = runtime.xhr_complete(
            *request.0,
            XhrResponse {
                status: 200,
                body: String::new(),
                headers: String::new(),
                error: None,
            },
            &page,
        );
        assert_eq!(completed.error, None, "{completed:?}");
    }
    assert_eq!(requests[0].2.as_str(), "https://example.test:8443/beacon");
    assert_eq!(requests[0].3.as_str(), "hello");
    assert_eq!(requests[1].2.as_str(), "https://example.test:8443/params");
    assert_eq!(requests[1].3.as_str(), "a=hello+world");
    let result = runtime.evaluate_shared(
        "[textResult, paramsResult, blobResult, invalidResult].join('|')",
        &page,
    );
    assert_eq!(result.error, None, "{result:?}");
    assert_eq!(result.value, "true|true|false|false");
}

#[test]
fn link_rel_list_reports_only_implemented_resource_hints() {
    let mut runtime = opened();
    assert_eq!(
        read(
            &mut runtime,
            "var link = document.createElement('link'); \
             [link.relList.supports('dns-prefetch'), link.relList.supports('PREFETCH'), \
              link.relList.supports('preconnect'), link.relList.supports('preload'), \
              link.relList.supports('stylesheet')].join('|')"
        ),
        "true|true|false|true|false"
    );
}
