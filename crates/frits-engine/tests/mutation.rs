use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use frits_core::engine::{EngineBackend, LoadRequest};
use frits_engine::Engine;

fn settle(engine: &mut Engine) {
    let deadline = Instant::now() + Duration::from_millis(200);
    for _ in 0..100 {
        engine.pump();
        if !engine.has_pending_work_until(deadline) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("the page did not come to rest");
}

#[test]
fn engine_delivers_mutation_records_with_detached_node_identity() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-mutation-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><body><div id="root"><span id="existing"></span></div><script>
             window.seen = [];
             window.sameRemovedNode = false;
             var child = document.createElement('span');
             child.id = 'child';
             child.textContent = 'words';
             var observer = new MutationObserver(function (records) {
               for (var i = 0; i < records.length; i++) {
                 var r = records[i];
                 window.seen.push([r.type, r.target.id, r.addedNodes.length,
                                   r.removedNodes.length, r.attributeName, r.oldValue].join(','));
                 if (r.removedNodes.length && r.removedNodes[0] === child) {
                   window.sameRemovedNode = true;
                 }
               }
             });
             observer.observe(document.getElementById('root'), {
               childList: true, subtree: true, attributes: true, attributeOldValue: true
             });
             window.immediate = [];
             var existing = document.getElementById('existing');
             existing.setAttribute('data-value', 'one');
             window.immediate.push(observer.takeRecords().length);
             document.getElementById('root').appendChild(existing);
             window.immediate.push(observer.takeRecords().length);
             existing.remove();
             window.immediate.push(observer.takeRecords().length);
             document.getElementById('root').appendChild(child);
             child.setAttribute('data-value', 'one');
             child.remove();
           </script></body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    let seen = engine
        .evaluate("window.seen.join('|')")
        .expect("read mutations");
    assert_eq!(
        seen, "childList,root,1,0,,|attributes,child,0,0,data-value,|childList,root,0,1,,",
        "each applied mutation is delivered exactly once"
    );
    assert_eq!(
        engine
            .evaluate("window.immediate.join('|')")
            .expect("read synchronous mutation records"),
        "1|2|1"
    );
    assert_eq!(
        engine
            .evaluate("String(window.sameRemovedNode)")
            .expect("check removed node identity"),
        "true"
    );
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}

#[test]
fn engine_journals_text_and_new_node_records_synchronously() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-mutation-text-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><body><div id="root"><p id="text">old<span id="inner">inner</span></p></div><script>
             window.seen = [];
             window.sameFresh = false;
             window.sameAddedNode = false;
             window.sameRemovedNode = false;
             var taken = new MutationObserver(function () {});
             var seenObserver = new MutationObserver(function (records) {
               for (var i = 0; i < records.length; i++) {
                 var r = records[i];
                 window.seen.push([r.type, r.target.id || '#' + r.target.nodeType,
                                   r.addedNodes.length, r.removedNodes.length,
                                   r.attributeName, r.oldValue].join(','));
                 if (r.type === 'characterData' && r.target === fresh) window.sameFresh = true;
                 if (r.addedNodes.length && r.addedNodes[0] === child) window.sameAddedNode = true;
                 if (r.removedNodes.length && r.removedNodes[0] === child) window.sameRemovedNode = true;
               }
             });
             var options = { childList: true, subtree: true, attributes: true,
                             attributeOldValue: true, characterData: true,
                             characterDataOldValue: true };
             taken.observe(document.getElementById('root'), options);
             seenObserver.observe(document.getElementById('root'), options);
             window.immediate = [];
             var text = document.getElementById('text');
             text.textContent = 'new';
             window.immediate.push(taken.takeRecords().length);
             var fresh = text.firstChild;
             window.sameFreshChild = fresh === text.firstChild;
             fresh.textContent = 'changed';
             window.immediate.push(taken.takeRecords().length);
             var child = document.createElement('span');
             child.id = 'child';
             document.getElementById('root').appendChild(child);
             window.immediate.push(taken.takeRecords().length);
             child.setAttribute('data-value', 'one');
             window.immediate.push(taken.takeRecords().length);
             child.remove();
             window.immediate.push(taken.takeRecords().length);
           </script></body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    assert_eq!(
        engine
            .evaluate("window.immediate.join('|')")
            .expect("read synchronous text and node records"),
        "3|1|1|1|1"
    );
    assert_eq!(
        engine
            .evaluate("String(window.sameFreshChild)")
            .expect("check the fresh text node"),
        "true"
    );
    assert_eq!(
        engine.evaluate("window.seen.join('|')").expect("read mutations"),
        "childList,text,0,1,,|childList,text,0,1,,|childList,text,1,0,,|characterData,#3,0,0,,new|childList,root,1,0,,|attributes,child,0,0,data-value,|childList,root,0,1,,",
        "each local record is delivered once, with no engine duplicate"
    );
    assert_eq!(
        engine
            .evaluate("[window.sameFresh, window.sameAddedNode, window.sameRemovedNode].join('|')")
            .expect("check mutation node identity"),
        "true|true|true"
    );
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}

#[test]
fn engine_journals_comment_character_data() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-mutation-comment-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><body><div id="root"><!--old--></div><script>
             window.seen = [];
             var taken = new MutationObserver(function () {});
             var seenObserver = new MutationObserver(function (records) {
               for (var i = 0; i < records.length; i++) {
                 var r = records[i];
                 window.seen.push([r.type, '#' + r.target.nodeType, r.oldValue].join(','));
               }
             });
             var options = { characterData: true, characterDataOldValue: true, subtree: true };
             taken.observe(document.getElementById('root'), options);
             seenObserver.observe(document.getElementById('root'), options);
             var comment = document.getElementById('root').firstChild;
             comment.textContent = 'new';
             window.immediate = taken.takeRecords().length;
             window.commentText = comment.textContent;
           </script></body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    assert_eq!(
        engine
            .evaluate("String(window.immediate)")
            .expect("read records"),
        "1"
    );
    assert_eq!(
        engine
            .evaluate("window.seen.join('|')")
            .expect("read mutations"),
        "characterData,#8,old"
    );
    assert_eq!(
        engine
            .evaluate("window.commentText")
            .expect("read comment text"),
        "new"
    );
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}

#[test]
fn fragment_scripts_are_inert_but_dynamic_scripts_run() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-fragment-scripts-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><body><div id="root"><span id="move">move</span></div><div id="other"></div><script>
             window.runs = [];
             var root = document.getElementById('root');
             var moving = document.getElementById('move');
             var holder = document.createDocumentFragment();
             holder.appendChild(moving);
             var range = document.createRange();
             range.selectNode(root);
             var fragment = range.createContextualFragment('<script>window.runs.push("fragment")<\/script><p id="parsed">ok</p>');
             root.appendChild(fragment);
             var other = document.getElementById('other');
             other.innerHTML = '<script>window.runs.push("html")<\/script><span>html</span>';
             var dynamic = document.createElement('script');
             dynamic.textContent = 'window.runs.push("dynamic")';
             root.appendChild(dynamic);
           </script></body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    assert_eq!(
        engine
            .evaluate("window.runs.join('|')")
            .expect("read script runs"),
        "dynamic",
        "only the dynamically created script is executable"
    );
    assert_eq!(
        engine
            .evaluate("document.getElementById('parsed').textContent")
            .expect("read the parsed element"),
        "ok"
    );
    assert_eq!(
        engine
            .evaluate("document.getElementById('move') === null")
            .expect("check the detached live node"),
        "true",
        "moving a live node into an unused fragment detaches it from the document"
    );
    let html = engine
        .evaluate("document.getElementById('other').innerHTML")
        .expect("serialize the fragment");
    assert!(
        html.contains("<script>"),
        "the inert script remains in the DOM: {html}"
    );
    assert!(
        html.contains("<span>html</span>"),
        "the other fragment node remains: {html}"
    );
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}

#[test]
fn engine_reads_optimistic_nodes_before_and_after_adoption() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-adoption-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><body><div id="root"></div><script>
             var root = document.getElementById('root');
             var child = document.createElement('span');
             child.id = 'child';
             child.textContent = 'words';
             root.appendChild(child);
             window.immediate = [
               document.getElementById('child') === child,
               root.querySelector('#child') === child,
               root.textContent,
               child.parentNode === root
             ].join('|');
           </script></body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    assert_eq!(
        engine
            .evaluate("window.immediate")
            .expect("read same-script DOM"),
        "true|true|words|true"
    );
    assert_eq!(
        engine
            .evaluate(
                r#"[document.getElementById('child') === child, child.textContent,
                    child.parentNode === document.getElementById('root')].join('|')"#,
            )
            .expect("read adopted DOM"),
        "true|words|true"
    );

    let replaced = engine
        .evaluate(
            r#"root.textContent = 'replacement';
               var extra = document.createElement('span');
               extra.id = 'extra'; extra.textContent = '!';
               root.appendChild(extra);
               [root.textContent, document.getElementById('extra') === extra].join('|');"#,
        )
        .expect("replace text and append before adoption");
    assert_eq!(replaced, "replacement!|true");
    settle(&mut engine);
    assert_eq!(
        engine
            .evaluate("root.textContent")
            .expect("read replaced text"),
        "replacement!"
    );

    let removed = engine
        .evaluate("root.removeChild(extra); root.textContent")
        .expect("remove the appended node");
    assert_eq!(removed, "replacement");
    settle(&mut engine);
    assert_eq!(
        engine.evaluate("root.textContent").expect("read removal"),
        "replacement"
    );
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}

#[test]
fn engine_editing_commands_use_live_dom_and_design_mode() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-editing-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><body>
             <div id="host" contenteditable="true">abcd</div>
             <div id="plain">plain</div>
           </body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    let formatted = engine
        .evaluate(
            r#"var host = document.getElementById('host'), text = host.firstChild;
               var selection = window.getSelection(); selection.collapse(text, 1);
               var inserted = document.execCommand('insertText', false, 'X');
               var range = document.createRange();
               range.setStart(host.firstChild, 0); range.setEnd(host.firstChild, 2);
               selection.removeAllRanges(); selection.addRange(range);
               var bold = document.execCommand('bold');
               [inserted, bold].join('|');"#,
        )
        .expect("format adopted DOM nodes");
    assert_eq!(formatted, "true|true");
    let adopted = engine
        .evaluate(
            "[document.getElementById('host').textContent, document.getElementById('host').querySelector('b').textContent].join('|')",
        )
        .expect("read the applied formatting effects");
    assert_eq!(adopted, "aXbcd|aX");

    let live = engine
        .evaluate(
            r#"var host = document.getElementById('host'), bold = host.querySelector('b');
               var text = bold.firstChild, selection = window.getSelection();
               selection.collapse(text, 1);
               var inserted = document.execCommand('insertText', false, '!');
               var range = document.createRange();
               range.setStart(text, 0); range.setEnd(text, text.data.length);
               selection.removeAllRanges(); selection.addRange(range);
               var unbold = document.execCommand('bold');
               [inserted, unbold].join('|');"#,
        )
        .expect("edit adopted formatting nodes");
    assert_eq!(live, "true|true");
    let unformatted = engine
        .evaluate(
            "[document.getElementById('host').textContent, document.getElementById('host').querySelector('b') === null].join('|')",
        )
        .expect("read the applied unformatting effects");
    assert_eq!(unformatted, "a!Xbcd|true");

    let designed = engine
        .evaluate(
            r#"document.designMode = 'on';
               var plain = document.getElementById('plain'), selection = window.getSelection();
               selection.collapse(plain.firstChild, 1);
               var inserted = document.execCommand('insertText', false, '!');
               var off = document.createElement('div'); off.contentEditable = 'false';
               off.innerHTML = 'no'; document.body.appendChild(off);
               selection.collapse(off.firstChild, 1);
               var refused = document.execCommand('insertText', false, 'X');
               document.designMode = 'off';
               [inserted, refused].join('|');"#,
        )
        .expect("honor designMode and contenteditable false");
    assert_eq!(designed, "true|false");
    let design_state = engine
        .evaluate(
            "[plain.textContent, off.textContent, document.queryCommandEnabled('insertText')].join('|')",
        )
        .expect("read the applied designMode edits");
    assert_eq!(design_state, "p!lain|no|false");
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}
