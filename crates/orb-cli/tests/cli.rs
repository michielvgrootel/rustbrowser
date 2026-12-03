//! `orb-cli` from the outside: the binary, the arguments a person types, the fixtures on disk.
//!
//! Nothing here reaches into a library. Every test starts a process, hands it a `file:` address
//! and reads what comes back over stdout, stderr and the exit code — which is the point. The
//! shell and the CLI ask an engine the same questions through the same
//! [`orb_core::engine::EngineBackend`], so a contract that holds here holds in a window: a page
//! that arrives, a title that is the page's, links that were resolved, a PNG with words in it,
//! and an exit code a script can branch on.
//!
//! The fixtures are files rather than a server because `orb_net` reads `file:` off the disk:
//! same URL resolution, same decoding, same pipeline, no socket to be flaky about.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Two pages and a stylesheet, so a load is more than one exchange and a link has somewhere to
/// point. The stylesheet is fetched over the same path a real one would take.
const FIRST: &str = r#"<!doctype html>
<html>
  <head>
    <title>  Orb fixture
    </title>
    <link rel="stylesheet" href="sheet.css">
    <style>p { color: rgb(9, 9, 9) }</style>
  </head>
  <body>
    <h1>Heading one</h1>
    <p>A paragraph of text that has to reach the picture as ink.</p>
    <ul><li>first</li><li>second</li></ul>
    <script>var notThePage = "invisible";</script>
    <a href="two.html">to the second</a>
    <a href="https://example.com/deep/path?q=1#frag">offsite</a>
  </body>
</html>
"#;

const SECOND: &str = "<!doctype html><title>Second fixture</title><p>the one behind the first</p>";

const SHEET: &str = "body { background: rgb(240, 240, 240) }\n";

/// A page forty blocks of a hundred pixels tall: taller than any viewport, so a scroll has
/// somewhere to go and two frames of it cannot be the same picture.
fn tall() -> String {
    let mut html = String::from(
        "<title>Tall fixture</title><style>div{height:100px;margin:0;background:rgb(200,40,40)}\
         .b{background:rgb(40,40,200)}</style>",
    );
    for row in 0..40 {
        html.push_str(if row % 2 == 0 { "<div>&nbsp;</div>" } else { "<div class=b>&nbsp;</div>" });
    }
    html
}

/// Write the fixtures to a directory of their own and hand back the canonical path — on macOS
/// the temp directory is a symlink, and a page resolves its links against the address it was
/// reached by.
fn workspace(files: &[(&str, &str)]) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let slot = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("orb-cli-{}-{slot}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("somewhere to write the fixtures");
    for (name, body) in files {
        std::fs::write(dir.join(name), body).expect("a fixture written");
    }
    std::fs::canonicalize(&dir).expect("the fixtures are where they were written")
}

fn address(dir: &Path, name: &str) -> String {
    format!("file://{}", dir.join(name).display())
}

/// The viewport every test uses: small enough that a frame costs nothing, big enough that a
/// paragraph is not broken across lines. Handed to every run, because the address of a page and
/// the picture of it are both answers to "at what size".
const VIEW: [&str; 6] = ["--width", "640", "--height", "400", "--scale", "1"];

fn orb(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_orb-cli"))
        .args(args)
        .args(VIEW)
        .current_dir(dir)
        .output()
        .expect("the binary this test built is where cargo says it is")
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

#[test]
fn load_reports_the_page_that_arrived() {
    let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
    let page = orb(&dir, &["load", &address(&dir, "one.html")]);
    let text = out(&page);
    assert!(page.status.success(), "a page that loaded exits 0: {text}{}", err(&page));
    // The title is the page's, with the newline inside `<title>` collapsed to a space and the
    // ends of it trimmed — the same string a tab label would show.
    assert!(text.contains("Orb fixture"), "{text}");
    assert!(text.contains(&address(&dir, "one.html")), "{text}");
    // Two exchanges: the document and the stylesheet it named.
    assert!(text.contains("2 requests"), "{text}");
    assert!(text.contains("finished"), "the event trail: {text}");
    assert!(text.contains("network"), "the stage timings: {text}");
    // The words of the page reached the display list as glyphs, which is what a shell paints.
    assert!(text.contains("glyphs"), "{text}");
    assert!(!text.contains(" 0 glyphs"), "a page with sentences in it has glyphs: {text}");
}

#[test]
fn text_is_the_page_and_not_the_markup() {
    let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
    let page = orb(&dir, &["text", &address(&dir, "one.html")]);
    let text = out(&page);
    assert!(page.status.success(), "{}", err(&page));
    assert!(text.contains("Heading one"), "{text}");
    assert!(text.contains("A paragraph of text that has to reach the picture as ink."), "{text}");
    // A block per line: the two list items each get their own, marked as what they are.
    assert!(text.contains("- first\n- second\n"), "{text}");
    // What a reader is not: the markup, the script, the CSS, or the title element's own text.
    assert!(!text.contains("<p>"), "the tags are not the page: {text}");
    assert!(!text.contains("invisible"), "a script is not the page: {text}");
    assert!(!text.contains("rgb(9, 9, 9)"), "a style rule is not the page: {text}");
    assert!(!text.contains("Orb fixture"), "the title belongs to the tab, not the page: {text}");
}

#[test]
fn links_are_the_addresses_the_engine_would_sail_to() {
    let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
    let page = orb(&dir, &["links", &address(&dir, "one.html")]);
    let text = out(&page);
    assert!(page.status.success(), "{}", err(&page));
    // A root-relative href is listed as the address, not the attribute: the same resolution a
    // click and the status bubble use.
    assert!(text.contains(&address(&dir, "two.html")), "{text}");
    assert!(text.contains("https://example.com/deep/path?q=1#frag"), "{text}");
    assert!(text.contains("to the second"), "a link is worth its text too: {text}");
    assert!(err(&page).contains("2 links"), "{}", err(&page));
}


/// Pixels that are not the picture's own background — the question `PixelVec::non_blank_ratio`
/// asks of a frame, asked of the file the CLI wrote.
fn inked(image: &image::RgbaImage) -> usize {
    let mut hist: std::collections::HashMap<[u8; 4], usize> = Default::default();
    for pixel in image.pixels() {
        *hist.entry(pixel.0).or_insert(0) += 1;
    }
    let total = (image.width() * image.height()) as usize;
    let mode = hist.values().max().copied().unwrap_or(total);
    total - mode
}

#[test]
fn render_writes_a_picture_with_the_words_in_it() {
    let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
    let page = orb(&dir, &["render", &address(&dir, "one.html"), "-o", "one.png"]);
    assert!(page.status.success(), "{}", err(&page));
    let file = dir.join("one.png");
    assert!(file.is_file(), "`-o one.png` was asked for in the working directory");
    let picture = image::open(&file).expect("a PNG").to_rgba8();
    assert_eq!(picture.dimensions(), (640, 400), "the viewport, whatever the scale");
    // Most of the picture is the fixture's grey background; the rest is a heading, a paragraph
    // and a list — which is the whole point of the run: words that were measured and laid out
    // end up as ink the reader can see.
    assert!(inked(&picture) > 800, "a page of text is not a blank rectangle");
    // And a page with no canvas background still opens as a picture, not as a hole.
    assert_eq!(picture.get_pixel(0, 0).0, [240, 240, 240, 255], "the page's own background");
}

#[test]
fn scrolling_moves_the_page_under_the_window() {
    let tall = tall();
    let dir = workspace(&[("tall.html", tall.as_str())]);
    let top = orb(&dir, &["render", &address(&dir, "tall.html"), "-o", "top.png"]);
    assert!(top.status.success(), "{}", err(&top));
    let low = orb(
        &dir,
        &["render", &address(&dir, "tall.html"), "-o", "low.png", "--scroll", "900"],
    );
    assert!(low.status.success(), "{}", err(&low));
    // The report says where it painted, because a scroll that silently did nothing would look
    // exactly like a scroll that worked.
    let said = out(&low);
    assert!(said.contains("scrolled 900 of"), "{said}");
    let before = std::fs::read(dir.join("top.png")).expect("the first frame");
    let after = std::fs::read(dir.join("low.png")).expect("the second frame");
    assert_ne!(before, after, "nine hundred pixels down is not the same picture");
    let picture = image::open(dir.join("low.png")).expect("a PNG").to_rgba8();
    assert!(inked(&picture) > 640 * 400 / 4, "the page still fills the frame: it is forty blocks");
}

#[test]
fn an_address_that_is_not_a_page_is_refused() {
    let dir = workspace(&[]);
    let page = orb(&dir, &["load", "mailto:someone@example.com"]);
    assert_eq!(page.status.code(), Some(1), "a mailto is not a page");
    assert!(err(&page).contains("mailto"), "{}", err(&page));
}

#[test]
fn a_page_that_never_arrived_says_which_one() {
    let dir = workspace(&[]);
    let gone = address(&dir, "gone.html");
    let page = orb(&dir, &["load", &gone]);
    assert_eq!(page.status.code(), Some(1));
    // The address printed is the one that was asked for, not the empty tab left behind.
    let report = out(&page);
    assert!(report.contains(&gone), "{report}");
    let said = err(&page);
    assert!(said.contains("No such file"), "{said}");
    assert_eq!(said.matches(gone.as_str()).count(), 1, "the address once, not twice: {said}");
    // The commands that print a page refuse to print the absence of one.
    let also = orb(&dir, &["text", &gone]);
    assert_eq!(also.status.code(), Some(1));
    assert!(out(&also).is_empty(), "nothing of a page that is not there: {}", out(&also));
}

#[test]
fn caps_says_what_this_build_cannot_do() {
    let dir = workspace(&[]);
    let report = orb(&dir, &["caps"]);
    assert!(report.status.success(), "{}", err(&report));
    let text = out(&report);
    assert!(text.contains("HTML5 parser") && text.contains("yes"), "{text}");
    assert!(text.contains("no  JavaScript"), "the engine must not claim a script engine: {text}");
    assert!(text.contains("note:"), "and has to say why: {text}");
}
