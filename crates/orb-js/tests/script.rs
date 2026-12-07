//! What a page can do from inside the realm, asked through the same channel the engine uses.
//!
//! These go over the real thread rather than calling into Boa directly, because the thread *is* the
//! design: an effect that only arrives when the realm is called in person is worth nothing to the
//! engine.

use orb_core::engine::ConsoleLevel;
use orb_js::{Effect, Page, Runtime};

/// A page worth answering for: an address with a port, a query and a fragment, cookies already set,
/// and a name — so that everything derived from it is tested against something that has all the
/// parts in it.
fn page() -> Page {
    Page {
        url: "https://example.test:8443/a/b?q=1#frag".to_string(),
        cookie: "sid=1; theme=dark".to_string(),
        user_agent: "orb-test/1".to_string(),
        title: "Example".to_string(),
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
fn the_dom_is_absent_rather_than_stubbed() {
    let mut runtime = opened();
    let out = runtime.evaluate(
        "[typeof document.getElementById, typeof document.querySelector, typeof document.body, \
         typeof document.createElement].join(',')",
        &page(),
    );
    assert_eq!(out.value, "undefined,undefined,undefined,undefined", "no DOM method pretends to exist");
    // …and so the page's own error is a real one. Boa names the callee for a missing binding and
    // not for a missing method, which is its wording rather than this browser's; either way the
    // script stops where a stub would have let it go on pretending.
    let out = runtime.run("document.getElementById('app')", &page());
    let error = out.error.unwrap_or_default();
    assert!(error.starts_with("TypeError"), "reaching for the DOM has to fail loudly, got: {error}");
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
}


