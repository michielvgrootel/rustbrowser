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
fn intersection_delivery_uses_layout_and_scroll_geometry() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("frits-intersection-{unique}"));
    std::fs::create_dir_all(&dir).expect("create the fixture directory");
    let page = dir.join("page.html");
    std::fs::write(
        &page,
        r#"<!doctype html><html><head><style>
             body { margin: 0 } #target { height: 100px; margin-top: 1000px; }
           </style></head><body><div id="target"></div><div style="height: 1000px"></div><script>
             window.seen = [];
             var observer = new IntersectionObserver(function (records) {
               for (var i = 0; i < records.length; i++) {
                 var r = records[i];
                 window.seen.push(r.target.id + ':' + r.isIntersecting + ':' + r.intersectionRatio);
               }
             }, { threshold: [0, 0.5] });
             observer.observe(document.getElementById('target'));
           </script></body></html>"#,
    )
    .expect("write the fixture");
    let url = format!("file://{}", page.display());
    let mut engine = Engine::new();
    engine
        .load(&LoadRequest::new(&url, 800.0, 600.0))
        .expect("load the fixture");
    settle(&mut engine);

    let initial = engine
        .evaluate("window.seen.join('|')")
        .expect("read the initial intersection entry");
    assert!(
        initial.contains("target:false:0"),
        "an offscreen target starts non-intersecting: {initial}"
    );

    engine.scroll_to(0.0, 950.0);
    settle(&mut engine);
    let after = engine
        .evaluate("window.seen.join('|')")
        .expect("read the intersection entries after scrolling");
    assert!(
        after.contains("target:true:1"),
        "scrolling the target into view produces a full intersection: {after}"
    );
    assert_eq!(
        engine
            .evaluate("document.getElementById('target').getBoundingClientRect().top")
            .expect("read the target rectangle"),
        "50"
    );
    std::fs::remove_dir_all(&dir).expect("remove the fixture directory");
}
