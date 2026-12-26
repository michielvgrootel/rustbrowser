//! Module loading through the same realm channel the engine uses.

use frits_core::engine::ConsoleLevel;
use frits_js::{Effect, ModuleRequest, ModuleSource, Page, Runtime};

fn page() -> Page {
    Page {
        url: "https://example.test/index.html".into(),
        ..Default::default()
    }
}

fn opened() -> Runtime {
    let mut runtime = Runtime::new();
    let outcome = runtime.open(&page());
    assert_eq!(outcome.error, None);
    runtime
}

fn root() -> ModuleSource {
    ModuleSource::new(
        "https://example.test/main.js",
        "import { value } from './dep.js'; console.log(value);",
        None,
    )
}

#[test]
fn a_missing_static_import_waits_for_its_source_and_then_runs() {
    let mut runtime = opened();
    let first = runtime.run_module(root(), Vec::new(), &page());
    assert!(first.module_pending, "{first:?}");
    assert_eq!(first.error, None);
    assert_eq!(first.module_requests.len(), 1);
    let request = first.module_requests[0].clone();
    assert_eq!(request.referrer, "https://example.test/main.js");
    assert_eq!(request.specifier, "./dep.js");

    let second = runtime.run_module(
        root(),
        vec![ModuleSource::new(
            "https://example.test/dep.js",
            "export const value = 'loaded';",
            Some(request),
        )],
        &page(),
    );
    assert!(!second.module_pending, "{second:?}");
    assert_eq!(second.error, None, "{second:?}");
    assert!(second.effects.iter().any(|effect| matches!(
        effect,
        Effect::Console {
            level: ConsoleLevel::Log,
            text,
        } if text == "loaded"
    )));
}

#[test]
fn import_meta_url_comes_from_the_engine_supplied_module_address() {
    let mut runtime = opened();
    let outcome = runtime.run_module(
        ModuleSource::new(
            "https://example.test/main.js",
            "console.log(import.meta.url);",
            None,
        ),
        Vec::new(),
        &page(),
    );
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert!(outcome.effects.iter().any(|effect| matches!(
        effect,
        Effect::Console {
            level: ConsoleLevel::Log,
            text,
        } if text == "https://example.test/main.js"
    )));
}

#[test]
fn a_failed_module_answer_is_an_error_not_pending_work() {
    let mut runtime = opened();
    let first = runtime.run_module(root(), Vec::new(), &page());
    let request = first.module_requests[0].clone();
    let second = runtime.run_module(
        root(),
        vec![ModuleSource::failure(
            "https://example.test/dep.js",
            "HTTP 404",
            Some(request),
        )],
        &page(),
    );
    assert!(!second.module_pending, "{second:?}");
    assert!(second
        .error
        .as_deref()
        .is_some_and(|error| error.contains("HTTP 404")));
    assert!(second.module_requests.is_empty());
}

#[test]
fn classic_dynamic_import_keeps_the_filesystem_fallback() {
    // Boa's simple loader is rooted at the process working directory. A bare specifier therefore
    // exercises the fallback without requiring a script path or changing the process directory.
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after the epoch")
        .as_nanos();
    let file_name = format!("frits-classic-{}-{unique}.js", std::process::id());
    let path = std::env::current_dir()
        .expect("the test process has a working directory")
        .join(&file_name);
    std::fs::write(&path, "export const value = 'filesystem';").expect("write the fallback module");
    let source = format!("import(\"{file_name}\").then((module) => console.log(module.value));");
    let mut runtime = opened();
    let outcome = runtime.run(&source, &page());
    std::fs::remove_file(&path).expect("remove the fallback module");
    assert_eq!(outcome.error, None, "{outcome:?}");
    assert!(
        outcome.effects.iter().any(|effect| matches!(
            effect,
            Effect::Console {
                level: ConsoleLevel::Log,
                text,
            } if text == "filesystem"
        )),
        "{outcome:?}"
    );
}

#[test]
fn a_static_json_import_uses_its_supplied_answer() {
    let mut runtime = opened();
    let root = ModuleSource::new(
        "https://example.test/main.js",
        "import data from \"./data.json\" with { type: \"json\" }; console.log(data.value);",
        None,
    );
    let first = runtime.run_module(root.clone(), Vec::new(), &page());
    assert!(first.module_pending, "{first:?}");
    assert_eq!(first.error, None);
    assert_eq!(first.module_requests.len(), 1);
    let request = first.module_requests[0].clone();
    assert_eq!(request.referrer, "https://example.test/main.js");
    assert_eq!(request.specifier, "./data.json");
    assert_eq!(request.attributes, [("type".into(), "json".into())]);

    let second = runtime.run_module(
        root,
        vec![ModuleSource::new(
            "https://example.test/data.json",
            r#"{"value":"json-loaded"}"#,
            Some(request),
        )],
        &page(),
    );
    assert!(!second.module_pending, "{second:?}");
    assert_eq!(second.error, None, "{second:?}");
    assert!(second.effects.iter().any(|effect| matches!(
        effect,
        Effect::Console {
            level: ConsoleLevel::Log,
            text,
        } if text == "json-loaded"
    )));
}

#[test]
fn a_changed_dependency_answer_invalidates_the_cached_graph() {
    let mut runtime = opened();
    let root = ModuleSource::new(
        "https://example.test/main.js",
        "import { value } from './dep.js'; import { other } from './missing.js'; console.log(value + ':' + other);",
        None,
    );
    let request = ModuleRequest {
        referrer: "https://example.test/main.js".into(),
        specifier: "./dep.js".into(),
        attributes: Vec::new(),
    };
    let first = runtime.run_module(
        root.clone(),
        vec![ModuleSource::new(
            "https://example.test/dep.js",
            "export const value = 'old';",
            Some(request.clone()),
        )],
        &page(),
    );
    assert!(first.module_pending, "{first:?}");
    assert_eq!(first.error, None, "{first:?}");
    assert_eq!(first.module_requests.len(), 1, "{first:?}");
    let missing = first.module_requests[0].clone();

    let second = runtime.run_module(
        root,
        vec![
            ModuleSource::new(
                "https://example.test/dep.js",
                "export const value = 'new';",
                Some(request),
            ),
            ModuleSource::new(
                "https://example.test/missing.js",
                "export const other = 'ok';",
                Some(missing),
            ),
        ],
        &page(),
    );
    assert!(!second.module_pending, "{second:?}");
    assert_eq!(second.error, None, "{second:?}");
    assert!(
        second.effects.iter().any(|effect| matches!(
            effect,
            Effect::Console { text, .. } if text == "new:ok"
        )),
        "a changed dependency must not leave the old graph linked: {second:?}"
    );
}
