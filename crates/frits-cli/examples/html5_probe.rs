use std::time::{Duration, Instant};

use frits_core::engine::{EngineBackend, LoadRequest, NavEvent};
use frits_engine::Engine;
use frits_net::Client;

fn settle(engine: &mut Engine) {
    let deadline = Instant::now() + Duration::from_millis(10_000);
    for _ in 0..5000 {
        for event in engine.pump() {
            match event {
                NavEvent::Console { level, text } => {
                    println!("console {level:?}: {text}");
                }
                NavEvent::Failed(reason) => println!("failed: {reason}"),
                _ => {}
            }
        }
        if !engine.has_pending_work_until(deadline) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn serve_page(
    page: String,
    detect: String,
    assets: Vec<(String, String)>,
) -> std::io::Result<(String, std::thread::JoinHandle<std::io::Result<()>>)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = format!("http://{}/", listener.local_addr()?);
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0; 8192];
            let read = std::io::Read::read(&mut stream, &mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let path = request.split_whitespace().nth(1).unwrap_or("/");
            let path = path.split('?').next().unwrap_or(path);
            let asset = assets.iter().find(|(route, _)| route == path);
            let (status, body) = if path == "/" {
                ("200 OK", page.as_str())
            } else if path == "/assets/detect.html" {
                ("200 OK", detect.as_str())
            } else if let Some((_, body)) = asset {
                ("200 OK", body.as_str())
            } else {
                ("404 Not Found", "")
            };
            let content_type = if path.ends_with(".js") {
                "application/javascript; charset=utf-8"
            } else {
                "text/html; charset=utf-8"
            };
            let headers = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            std::io::Write::write_all(&mut stream, headers.as_bytes())?;
            std::io::Write::write_all(&mut stream, body.as_bytes())?;
        }
        Ok(())
    });
    Ok((address, server))
}

fn fresh_page(mut page: String, automatic: bool, offline: bool) -> String {
    if automatic {
        // Let the site's own runner finish, but retain its result for the probe.
        page = page.replacen(
            "new Test(function(r) {",
            "new Test(function(r) { globalThis.probeResults = r;",
            1,
        );
    } else {
        // Keep the browser-detection callback, but do not let the site start its own runner. The
        // instrumented runner must be the only one that can create image requests.
        page = page.replacen(
            "new Test(function(r) {",
            "if (false) new Test(function(r) {",
            1,
        );
    }
    if offline {
        page
    } else {
        page.replacen("<head>", "<head><base href=\"https://html5test.co/\">", 1)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let offline = std::env::args().any(|arg| arg == "offline");
    let client = Client::default_client()?;
    let get = |url: &str| -> Result<String, Box<dyn std::error::Error>> {
        if offline {
            let name = match url {
                "https://html5test.co/scripts/9/engine.js" => "engine.js",
                "https://html5test.co/scripts/9/data.js" => "data.js",
                "https://html5test.co/" => "page.html",
                "https://html5test.co/scripts/base.js" => "base.js",
                "https://html5test.co/assets/detect.html" => "detect.html",
                "https://html5test.co/assets/modules.js" => "modules.js",
                _ => return Err(format!("no cached source for {url}").into()),
            };
            let path = format!("/tmp/frits-html5-{name}");
            return Ok(std::fs::read_to_string(path)?);
        }
        Ok(client.get_blocking(url)?.body_text())
    };
    let engine_source = get("https://html5test.co/scripts/9/engine.js")?;
    let data_source = get("https://html5test.co/scripts/9/data.js")?;
    let page_source = get("https://html5test.co/")?;
    let base_source = get("https://html5test.co/scripts/base.js")?;
    let detect_source = get("https://html5test.co/assets/detect.html")?;
    let modules_source = get("https://html5test.co/assets/modules.js")?;
    std::fs::write("/tmp/frits-html5-engine.js", &engine_source)?;
    std::fs::write("/tmp/frits-html5-data.js", &data_source)?;
    std::fs::write("/tmp/frits-html5-page.html", &page_source)?;
    std::fs::write("/tmp/frits-html5-base.js", &base_source)?;
    std::fs::write("/tmp/frits-html5-detect.html", &detect_source)?;
    std::fs::write("/tmp/frits-html5-modules.js", &modules_source)?;

    // Use a new engine and a fresh HTTP document: running a second suite in the site's own page
    // would share its image cache and make the first runner's events answer the second one. A
    // data: URL would instead give storage an opaque origin and change the score.
    let automatic = std::env::args().any(|arg| arg == "automatic");
    let served_base_source = if offline {
        format!(
            "{base_source}\n\
             WhichBrowser = function() {{ this.isBrowser=function(){{return false;}}; this.isOs=function(){{return false;}}; this.isType=function(){{return false;}}; this.isDevice=function(){{return false;}}; this.isEngine=function(){{return false;}}; }};\n\
             loadWhichBrowser = function(callback) {{ callback(); }};"
        )
    } else {
        base_source.clone()
    };
    let assets = if offline {
        vec![
            ("/scripts/base.js".to_string(), served_base_source),
            ("/scripts/9/engine.js".to_string(), engine_source.clone()),
            ("/scripts/9/data.js".to_string(), data_source.clone()),
            ("/assets/modules.js".to_string(), modules_source.clone()),
        ]
    } else {
        Vec::new()
    };
    let (address, server) = serve_page(
        fresh_page(page_source, automatic, offline),
        detect_source,
        assets,
    )?;
    let mut engine = Engine::new();
    engine.load(&LoadRequest::new(address, 1280.0, 800.0))?;
    settle(&mut engine);
    drop(server);

    let evaluate = |engine: &mut Engine, source: &str| -> String {
        match engine.evaluate(source) {
            Ok(value) => value,
            Err(error) => format!("ERROR: {error}"),
        }
    };
    let args: Vec<String> = std::env::args().collect();
    if let Some(index) = args.iter().position(|arg| arg == "eval") {
        let source = args
            .get(index + 1)
            .ok_or("eval needs a JavaScript source argument")?;
        println!("eval: {}", evaluate(&mut engine, source));
        return Ok(());
    }
    if automatic {
        let results = evaluate(
            &mut engine,
            "globalThis.probeResults ? globalThis.probeResults.results : ''",
        );
        std::fs::write("/tmp/frits-html5-auto-results.txt", &results)?;
        println!("automatic-results: {results}");
        let score = evaluate(
            &mut engine,
            r#"
                var automaticMetadata = new Metadata(tests);
                var automaticCalculation = new Calculate(globalThis.probeResults, automaticMetadata.data);
                JSON.stringify({score: automaticCalculation.score, maximum: automaticCalculation.maximum, points: automaticCalculation.points});
            "#,
        );
        std::fs::write("/tmp/frits-html5-auto-score.txt", &score)?;
        println!("automatic-score: {score}");
        return Ok(());
    }

    println!("globals: {}", evaluate(&mut engine, "JSON.stringify({tests:typeof tests,Test9:typeof Test9,Runner:typeof Runner,keys:typeof Test9==='object'?Object.keys(Test9):[],same:typeof Runner==='function'&&Test9===Runner})"));
    println!("scripts: {}", evaluate(&mut engine, "JSON.stringify(Array.prototype.map.call(document.getElementsByTagName('script'), function(s){return s.src;}))"));

    let instrumented_source = engine_source.replace(
        "testsuite[s](this.list);",
        r#"globalThis.probeCurrent = s; var probeStart = this.list.items.length; try { testsuite[s](this.list); } catch (e) { globalThis.probeTestErrors.push({index:s, keys:this.list.items.slice(probeStart).map(function(item){return item.data.key;}), error:String(e)}); }"#,
    );
    let evaluated = evaluate(&mut engine, &instrumented_source);
    if evaluated.starts_with("ERROR:") {
        println!("instrumented-source: {evaluated}");
    }
    evaluate(
        &mut engine,
        r#"
        globalThis.probeCurrent = -1;
        globalThis.probeResults = null;
        globalThis.probeError = null;
        globalThis.probeTestErrors = [];
        globalThis.probeRunner = new Test9(
            function (result) { globalThis.probeResults = result; },
            function (error) {
                globalThis.probeError = String(error);
                console.log('instrumented runner error at test ' + globalThis.probeCurrent + ': ' + error);
            }
        );
    "#,
    );
    settle(&mut engine);
    for (name, source) in [
        (
            "instrumented-results",
            "globalThis.probeResults ? globalThis.probeResults.results : ''",
        ),
        (
            "instrumented-error",
            "globalThis.probeError === null ? 'none' :\n                String(globalThis.probeError) + ' at test ' + globalThis.probeCurrent",
        ),
        (
            "instrumented-test-errors",
            "JSON.stringify(globalThis.probeTestErrors)",
        ),
    ] {
        let value = evaluate(&mut engine, source);
        std::fs::write(format!("/tmp/frits-html5-{name}.txt"), &value)?;
        println!("{name}: {value}");
    }

    let has_results = evaluate(&mut engine, "!!globalThis.probeResults");
    let official_score = if has_results == "true" {
        evaluate(
            &mut engine,
            r#"
            var probeMetadata = new Metadata(tests);
            var probeCalculation = new Calculate(globalThis.probeResults, probeMetadata.data);
            JSON.stringify({score: probeCalculation.score, maximum: probeCalculation.maximum, points: probeCalculation.points, dataType: typeof tests, dataLength: tests.length});
        "#,
        )
    } else {
        "no instrumented result".to_string()
    };
    std::fs::write("/tmp/frits-html5-official-score.txt", &official_score)?;
    println!("official-score: {official_score}");

    println!("title: {}", evaluate(&mut engine, "document.title"));
    println!(
        "body: {}",
        evaluate(
            &mut engine,
            "document.body ? document.body.textContent.slice(0,2000) : ''"
        )
    );

    let data_json = evaluate(
        &mut engine,
        "typeof tests==='undefined' ? '' : JSON.stringify(tests)",
    );
    std::fs::write("/tmp/frits-html5-data.json", data_json)?;
    for (name, source) in [
        ("score-candidates", "JSON.stringify({Test9:typeof Test9==='object'?Test9:null, result:typeof result==='undefined'?null:result, results:typeof results==='undefined'?null:results})"),
        ("score-text", "document.body ? document.body.innerText : document.body.textContent"),
    ] {
        let value = evaluate(&mut engine, source);
        std::fs::write(format!("/tmp/frits-html5-{name}.txt"), value)?;
    }
    Ok(())
}
