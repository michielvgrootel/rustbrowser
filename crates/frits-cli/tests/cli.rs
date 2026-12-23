//! `frits-cli` from the outside: the binary, the arguments a person types, the fixtures on disk.
//!
//! Nothing here reaches into a library. Every test starts a process, hands it a `file:` address
//! and reads what comes back over stdout, stderr and the exit code — which is the point. The
//! shell and the CLI ask an engine the same questions through the same
//! [`frits_core::engine::EngineBackend`], so a contract that holds here holds in a window: a page
//! that arrives, a title that is the page's, links that were resolved, a PNG with words in it,
//! and an exit code a script can branch on.
//!
//! The fixtures are files rather than a server because `frits_net` reads `file:` off the disk:
//! same URL resolution, same decoding, same pipeline, no socket to be flaky about.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Two pages and a stylesheet, so a load is more than one exchange and a link has somewhere to
/// point. The stylesheet is fetched over the same path a real one would take.
const FIRST: &str = r#"<!doctype html>
<html>
  <head>
    <title>  Frits fixture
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

/// A page that edits its own tab while it loads. `document.title` is what a script writes reaching
/// the shell, and the `console.log` is the same for the event trail — both asked of the binary, so
/// the realm is tested through the pipe a window would use rather than a library call.
const SPOKEN: &str = "<!doctype html><title>Written by the fixture</title><p>read me</p>\n<script>console.log('twice ' + (21 * 2)); document.title = 'Renamed by the page';</script>\n";

const SHEET: &str = "body { background: rgb(240, 240, 240) }\n";

/// A page forty blocks of a hundred pixels tall: taller than any viewport, so a scroll has
/// somewhere to go and two frames of it cannot be the same picture.
fn tall() -> String {
    let mut html = String::from(
        "<title>Tall fixture</title><style>div{height:100px;margin:0;background:rgb(200,40,40)}\
         .b{background:rgb(40,40,200)}</style>",
    );
    for row in 0..40 {
        html.push_str(if row % 2 == 0 {
            "<div>&nbsp;</div>"
        } else {
            "<div class=b>&nbsp;</div>"
        });
    }
    html
}

/// Write the fixtures to a directory of their own and hand back the canonical path — on macOS
/// the temp directory is a symlink, and a page resolves its links against the address it was
/// reached by. A name may carry directories (`css/sheet.css`), because where a fixture sits is
/// the thing a stylesheet's relative `url()`s are resolved against.
fn workspace(files: &[(&str, &str)]) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let slot = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("frits-cli-{}-{slot}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("somewhere to write the fixtures");
    for (name, body) in files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("a directory for the fixture");
        }
        std::fs::write(path, body).expect("a fixture written");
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

fn frits(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_frits-cli"))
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
    let dir = workspace(&[
        ("one.html", FIRST),
        ("two.html", SECOND),
        ("sheet.css", SHEET),
    ]);
    let page = frits(&dir, &["load", &address(&dir, "one.html")]);
    let text = out(&page);
    assert!(
        page.status.success(),
        "a page that loaded exits 0: {text}{}",
        err(&page)
    );
    // The title is the page's, with the newline inside `<title>` collapsed to a space and the
    // ends of it trimmed — the same string a tab label would show.
    assert!(text.contains("Frits fixture"), "{text}");
    assert!(text.contains(&address(&dir, "one.html")), "{text}");
    // Two exchanges: the document and the stylesheet it named.
    assert!(text.contains("2 requests"), "{text}");
    assert!(text.contains("finished"), "the event trail: {text}");
    assert!(text.contains("network"), "the stage timings: {text}");
    // The words of the page reached the display list as glyphs, which is what a shell paints.
    assert!(text.contains("glyphs"), "{text}");
    assert!(
        !text.contains(" 0 glyphs"),
        "a page with sentences in it has glyphs: {text}"
    );
}

#[test]
fn a_script_that_speaks_is_heard_by_the_report() {
    let dir = workspace(&[("spoken.html", SPOKEN)]);
    let page = frits(&dir, &["load", &address(&dir, "spoken.html")]);
    let text = out(&page);
    assert!(
        page.status.success(),
        "a page that runs a script still exits 0: {text}{}",
        err(&page)
    );

    // The title the script wrote overtook the one the markup carried, which is the effect a tab
    // most visibly shows.
    assert!(
        text.contains("Renamed by the page"),
        "a script's title is the tab's title: {text}"
    );
    assert!(
        !text.contains("Written by the fixture"),
        "and the title it replaced is gone: {text}"
    );

    let events = text
        .lines()
        .find(|line| line.trim().starts_with("events"))
        .unwrap_or_default();
    assert!(
        events.contains("console"),
        "the script's own words are in the trail: {text}"
    );

    let timed = text.lines().any(|line| line.trim().starts_with("script "));
    assert!(
        timed,
        "the time the scripts took is reported, measured rather than invented: {text}"
    );
}

#[test]
fn text_is_the_page_and_not_the_markup() {
    let dir = workspace(&[
        ("one.html", FIRST),
        ("two.html", SECOND),
        ("sheet.css", SHEET),
    ]);
    let page = frits(&dir, &["text", &address(&dir, "one.html")]);
    let text = out(&page);
    assert!(page.status.success(), "{}", err(&page));
    assert!(text.contains("Heading one"), "{text}");
    assert!(
        text.contains("A paragraph of text that has to reach the picture as ink."),
        "{text}"
    );
    // A block per line: the two list items each get their own, marked as what they are.
    assert!(text.contains("- first\n- second\n"), "{text}");
    // What a reader is not: the markup, the script, the CSS, or the title element's own text.
    assert!(!text.contains("<p>"), "the tags are not the page: {text}");
    assert!(
        !text.contains("invisible"),
        "a script is not the page: {text}"
    );
    assert!(
        !text.contains("rgb(9, 9, 9)"),
        "a style rule is not the page: {text}"
    );
    assert!(
        !text.contains("Frits fixture"),
        "the title belongs to the tab, not the page: {text}"
    );
}

#[test]
fn links_are_the_addresses_the_engine_would_sail_to() {
    let dir = workspace(&[
        ("one.html", FIRST),
        ("two.html", SECOND),
        ("sheet.css", SHEET),
    ]);
    let page = frits(&dir, &["links", &address(&dir, "one.html")]);
    let text = out(&page);
    assert!(page.status.success(), "{}", err(&page));
    // A root-relative href is listed as the address, not the attribute: the same resolution a
    // click and the status bubble use.
    assert!(text.contains(&address(&dir, "two.html")), "{text}");
    assert!(
        text.contains("https://example.com/deep/path?q=1#frag"),
        "{text}"
    );
    assert!(
        text.contains("to the second"),
        "a link is worth its text too: {text}"
    );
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
    let dir = workspace(&[
        ("one.html", FIRST),
        ("two.html", SECOND),
        ("sheet.css", SHEET),
    ]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "one.html"), "-o", "one.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let file = dir.join("one.png");
    assert!(
        file.is_file(),
        "`-o one.png` was asked for in the working directory"
    );
    let picture = image::open(&file).expect("a PNG").to_rgba8();
    assert_eq!(
        picture.dimensions(),
        (640, 400),
        "the viewport, whatever the scale"
    );
    // Most of the picture is the fixture's grey background; the rest is a heading, a paragraph
    // and a list — which is the whole point of the run: words that were measured and laid out
    // end up as ink the reader can see.
    assert!(
        inked(&picture) > 800,
        "a page of text is not a blank rectangle"
    );
    // And a page with no canvas background still opens as a picture, not as a hole.
    assert_eq!(
        picture.get_pixel(0, 0).0,
        [240, 240, 240, 255],
        "the page's own background"
    );
}

/// A page that ships no CSS at all: the user-agent sheet is the only stylesheet it has, and the
/// cascade has to run for it the same way. These pages used to come out the canvas colour,
/// because a document arriving with the same sheet set as the one before it — empty, both times —
/// was reported to the engine as nothing having changed.
#[test]
fn a_page_with_no_stylesheet_still_paints() {
    const BARE: &str = "<!doctype html><title>Bare fixture</title><h1>Heading one</h1>\\\n    \
                        <p>A paragraph of text that has to reach the picture as ink.</p>\\\n    \
                        <ul><li>first</li><li>second</li></ul>";
    let dir = workspace(&[("bare.html", BARE)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "bare.html"), "-o", "bare.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("bare.png")).expect("a PNG").to_rgba8();
    assert!(
        inked(&picture) > 800,
        "a page of text with no stylesheet is not a blank rectangle"
    );
    assert_eq!(
        picture.get_pixel(0, 0).0,
        [255, 255, 255, 255],
        "on a canvas nobody coloured"
    );
}

/// A page whose words all live inside a table, which is how a large part of the web is still built —
/// the front page of Hacker News among them, wrapped in a `<center>` since 2007. The row group the
/// parser writes around the rows of every table had no `display` in the user-agent sheet to be computed
/// from, so it came out `inline` and the box tree swallowed the table whole: this fixture used to paint
/// the white of a canvas nobody coloured, and a whole real site came out blank.
#[test]
fn a_page_built_out_of_tables_still_paints_its_words() {
    const TABLED: &str = "<!doctype html><title>Tabled fixture</title><center><table><tr><td>first cell</td><td>second cell</td></tr><tr><td>third cell</td></tr></table></center>";
    let dir = workspace(&[("tabled.html", TABLED)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "tabled.html"), "-o", "tabled.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("tabled.png"))
        .expect("a PNG")
        .to_rgba8();
    assert!(
        inked(&picture) > 400,
        "three table cells are not a blank rectangle: {} px of ink",
        inked(&picture)
    );
    // And the words are readable off the box tree they were laid into, not only visible in it.
    let words = frits(&dir, &["text", &address(&dir, "tabled.html")]);
    let said = out(&words);
    assert!(
        said.contains("first cell") && said.contains("second cell") && said.contains("third cell"),
        "{said}"
    );
}

/// A control shows what it holds. A page whose only words are inside a field used to render as an
/// empty rectangle, because a form control counted as a box whose content came from outside the
/// document and so laid out nothing at all — no value in the field, no label on the button.
#[test]
fn a_field_paints_what_it_holds() {
    const FIELD: &str =
        "<!doctype html><title>Field fixture</title><input value=\"orbit browser\">";
    let dir = workspace(&[("field.html", FIELD)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "field.html"), "-o", "field.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("field.png"))
        .expect("a PNG")
        .to_rgba8();
    // The border of the box is the grey the user-agent sheet gives it; only the value is written in
    // the black of the text colour, so counting dark pixels asks whether the field has words in it
    // rather than merely having edges.
    let letters = (0..picture.width())
        .flat_map(|x| (0..picture.height()).map(move |y| (x, y)))
        .filter(|&(x, y)| {
            let p = picture.get_pixel(x, y).0;
            p[0] < 60 && p[1] < 60 && p[2] < 60
        })
        .count();
    assert!(
        letters > 100,
        "a field's value reaches the picture as ink: {letters} dark pixels"
    );
}

/// The one background that is not a box: `background-clip: text` puts the colour on the ink and
/// leaves nothing in the room between the letters — which is the trick pages write the property for,
/// and the reason it cannot be answered by painting the box and hoping. Three paragraphs of the same
/// word: the first with its red background cut to letters and its own colour transparent, the second
/// with the same background left to its box's edges, the third with no background at all and its
/// letters inked in black. What the cut leaves of its red is the black of the third paragraph's
/// letters, and what it leaves is not the second paragraph's bar (§CSS-BG-3 §2.7).
#[test]
fn a_background_cut_to_letters_paints_the_letters_and_not_the_box() {
    const CUT: &str = "\
        <title>Cut fixture</title>\
        <style>html,body{margin:0;padding:0;background:#fff}\
        p{margin:0;width:200px;height:28px;color:transparent;background:rgb(255,0,0);\
        font-family:sans-serif;font-size:24px;line-height:28px}\
        .cut{background-clip:text}.ink{color:rgb(0,0,0);background:none}</style>\
        <p class=cut>illness</p><p>illness</p><p class=ink>illness</p>";
    let dir = workspace(&[("cut.html", CUT)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "cut.html"), "-o", "cut.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("cut.png")).expect("a PNG").to_rgba8();
    // Both counts ask the same question of a pixel — three quarters covered or more — so that the
    // two are the same measurement made twice, once of a background and once of an ink.
    let red = |x: u32, y: u32| {
        let p = picture.get_pixel(x, y).0;
        p[0] > 200 && p[1] < 60 && p[2] < 60 && p[3] == 255
    };
    let black = |x: u32, y: u32| {
        let p = picture.get_pixel(x, y).0;
        p[0] < 60 && p[1] < 60 && p[2] < 60 && p[3] == 255
    };
    // How much of a paragraph's own band of rows each of the two inks covers.
    let band = |top: u32, hit: &dyn Fn(u32, u32) -> bool| -> usize {
        (0..28)
            .map(|y| (0..200).filter(|&x| hit(x, top + y)).count())
            .sum()
    };
    let (cut, box_red, ink) = (band(0, &red), band(28, &red), band(56, &black));
    assert!(
        box_red > 5000,
        "uncut, the background fills the box it was given: {box_red}"
    );
    assert!(cut > 0, "cut, it still reaches the letters: {cut}");
    assert!(
        cut * 4 < box_red,
        "and keeps a letter's worth of it, not a box's: {cut} of {box_red}"
    );
    let difference = cut.abs_diff(ink);
    assert!(
        difference * 4 < ink,
        "what the cut leaves is the ink of the same word, pixel for pixel: {cut} against the \
         letters' own {ink}"
    );
}

/// A background is cut to the words a page shows, and not to the words it hides. The same cut box
/// twice, each twenty-eight rows tall: the first holds its word inside a scroll port fourteen rows
/// deep, which rolls the lower half of every letter out of sight, and the second lets the word run
/// the box's whole height. The port's clip opens and closes *inside* the stretch of list the cut is
/// read from while the background goes down over all of it, so unless the letters carry that clip with
/// them the first box shows red where the page has cut its own ink away (§CSS-BG-3 §3.2, §4.1).
#[test]
fn a_background_cut_to_letters_is_cut_to_the_letters_a_page_shows() {
    const CUT: &str = "\
        <title>Clipped cut fixture</title>\
        <style>html,body{margin:0;padding:0;background:#fff}\
        div{margin:0;width:200px;font-family:sans-serif;font-size:24px;line-height:28px}\
        .cut,.plain{height:28px;color:transparent;background:rgb(255,0,0);background-clip:text}\
        .port{overflow:hidden;height:14px}</style>\
        <div class=cut><div class=port>illness</div></div><div class=plain>illness</div>";
    let dir = workspace(&[("clipped.html", CUT)]);
    let page = frits(
        &dir,
        &[
            "render",
            &address(&dir, "clipped.html"),
            "-o",
            "clipped.png",
        ],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("clipped.png"))
        .expect("a PNG")
        .to_rgba8();
    let red = |x: u32, y: u32| {
        let p = picture.get_pixel(x, y).0;
        p[0] > 200 && p[1] < 60 && p[2] < 60 && p[3] == 255
    };
    // How much of a band of rows the cut's red covers.
    let band = |top: u32, rows: u32| -> usize {
        (0..rows)
            .map(|y| (0..200).filter(|&x| red(x, top + y)).count())
            .sum()
    };
    let (above, behind, shown) = (band(0, 14), band(14, 14), band(42, 14));
    assert!(
        above > 20,
        "the part of the word inside the port keeps its background: {above}"
    );
    assert_eq!(
        behind, 0,
        "and the half the port rolled away lends its shape to nothing: {behind}"
    );
    assert!(
        shown > 20 && shown > behind * 4,
        "the same word with nothing rolled out of sight keeps its own lower half: {shown}, against \
         the {behind} the port left"
    );
}

/// A word's shadow is the word, moved: the same letters blitted at the offset the page wrote, in the
/// shadow's own colour, under ink that need not be there at all. The fixture writes one word twice —
/// the first with `color: transparent` and a red shadow six pixels along, the second inked black with
/// nothing cast — and asks whether the red is the black, six pixels on, column for column
/// (§CSS-TEXT-DECOR-3 §4).
#[test]
fn a_word_casts_its_shadow_across_the_page() {
    const CAST: &str = "\
        <title>Shadow fixture</title>\
        <style>html,body{margin:0;padding:0;background:#fff}\
        p{margin:0;width:200px;height:28px;font-family:sans-serif;font-size:24px;line-height:28px}\
        .cast{color:transparent;text-shadow:6px 0 0 rgb(255,0,0)}\
        .ink{color:rgb(0,0,0)}</style>\
        <p class=cast>illness</p><p class=ink>illness</p>";
    let dir = workspace(&[("shadow.html", CAST)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "shadow.html"), "-o", "shadow.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("shadow.png"))
        .expect("a PNG")
        .to_rgba8();
    // A column counts as inked when some row of the band leaves the page's own white.
    let columns = |top: u32| -> Vec<u32> {
        (0..200)
            .filter(|&x| {
                (0..28).any(|y| {
                    let p = picture.get_pixel(x, top + y).0;
                    !(p[0] > 240 && p[1] > 240 && p[2] > 240)
                })
            })
            .collect()
    };
    let (cast, ink) = (columns(0), columns(28));
    assert!(!ink.is_empty(), "the inked word leaves its mark: {ink:?}");
    assert!(
        !cast.is_empty(),
        "and a word with no ink of its own still casts the shadow it was writ in: {cast:?}"
    );
    assert_eq!(
        cast,
        ink.iter().map(|x| x + 6).collect::<Vec<u32>>(),
        "the shadow is the very word, six pixels along, column for column"
    );
    // What colour each paragraph leaves: the shadow's own throughout the first, the words' throughout
    // the second. Antialiased edges are counted with the ink they belong to.
    let foreign = |top: u32, warm: bool| -> usize {
        (0..200)
            .filter(|&x| {
                (0..28).any(|y| {
                    let p = picture.get_pixel(x, top + y).0;
                    let inked = !(p[0] > 240 && p[1] > 240 && p[2] > 240);
                    inked && (warm != (p[0] > p[1] && p[0] > p[2]))
                })
            })
            .count()
    };
    assert_eq!(
        foreign(0, true),
        0,
        "the first paragraph is all of it the shadow's red"
    );
    assert_eq!(
        foreign(28, false),
        0,
        "and the second is the black the page inked it in"
    );
}

/// A page of seven lines, none of them wrapped by accident: a paragraph forty pixels
/// wide, which gives each of its three words a line and an underline of its own; a
/// `pre` whose three lines come from newlines in the markup; and a `<br>` that makes the
/// last paragraph two. Asked for with and without the `<u>`, the two pictures hold the
/// same words and only one of them holds rules.
fn lines_page(underlined: bool) -> String {
    let (open, close) = if underlined {
        ("<u>", "</u>")
    } else {
        ("", "")
    };
    format!(
        "<title>Lines fixture</title>\
         <style>html,body{{margin:0;padding:0;background:#fff}}\
         p,pre{{margin:0;color:#000;font-family:sans-serif;font-size:20px;line-height:24px}}\
         .n{{width:40px}}</style>\
         <p class=n>{open}alphabetical beta gamma{close}</p>\
         <pre>one\ntwo\nthree</pre>\
         <p>short<br>also short</p>"
    )
}

/// The longest unbroken run of ink in every row, top to bottom. Ink is what is not the
/// white these fixtures paint their words on.
fn ink_runs(picture: &image::RgbaImage) -> Vec<u32> {
    (0..picture.height())
        .map(|y| {
            let (mut best, mut run) = (0u32, 0u32);
            for x in 0..picture.width() {
                if picture.get_pixel(x, y).0[0] < 128 {
                    run += 1;
                    best = best.max(run);
                } else {
                    run = 0;
                }
            }
            best
        })
        .collect()
}

/// The decoration rules a picture carries, top to bottom, each one as the row it sits on
/// and how far it reaches: a row of ink unbroken for `span` pixels is a rule, because no
/// letter at the size these fixtures are set in puts down a stroke that wide. The rows of
/// one antialiased rule are reported once, at its widest.
fn rules(picture: &image::RgbaImage, span: u32) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    let mut run: Option<(u32, u32)> = None;
    for (y, best) in ink_runs(picture).into_iter().enumerate() {
        if best >= span {
            run = Some(match run {
                Some((top, wide)) => (top, wide.max(best)),
                None => (y as u32, best),
            });
        } else if let Some(rule) = run.take() {
            out.push(rule);
        }
    }
    if let Some(rule) = run {
        out.push(rule);
    }
    out
}

/// The bands a line of words covers: inked rows run together, and only those with real
/// height survive, so a rule under a line does not count as another line above it.
fn text_bands(picture: &image::RgbaImage) -> Vec<(u32, u32)> {
    let runs = ink_runs(picture);
    let mut out = Vec::new();
    let mut band: Option<(u32, u32)> = None;
    for y in 0..=runs.len() {
        match runs.get(y).copied().filter(|best| *best > 0) {
            Some(_) => {
                band = Some(match band {
                    Some((top, _)) => (top, y as u32),
                    None => (y as u32, y as u32),
                })
            }
            None => {
                if let Some((top, bottom)) = band.take() {
                    if bottom > top + 2 {
                        out.push((top, bottom));
                    }
                }
            }
        }
    }
    out
}

/// The words one band of ink holds, left to right. The letters of a word sit closer to
/// each other than a space does, so a gap of more than `space` pixels is what tells one
/// word from the next; each word comes back as where its ink starts and where it stops.
///
/// Two words written flush together come back as one, which is not a fault of this
/// reader's: a table's widest cell decides its column, so in the row that cell was
/// written in there is nothing left between it and its neighbour to find.
fn words_in_band(picture: &image::RgbaImage, band: (u32, u32), space: u32) -> Vec<(u32, u32)> {
    let (top, bottom) = band;
    let inked = |x: u32| (top..=bottom).any(|y| picture.get_pixel(x, y).0[0] < 128);
    let mut words: Vec<(u32, u32)> = Vec::new();
    let mut x = 0;
    while x < picture.width() {
        if !inked(x) {
            x += 1;
            continue;
        }
        let start = x;
        while x < picture.width() && inked(x) {
            x += 1;
        }
        // Still the same word if the last one ended less than a space ago.
        match words.last_mut() {
            Some(last) if start - last.1 <= space => last.1 = x,
            _ => words.push((start, x)),
        }
    }
    words
}

#[test]
fn every_line_of_a_page_is_drawn_and_a_decoration_follows_each_fragment() {
    let words = lines_page(true);
    let bare = lines_page(false);
    let dir = workspace(&[
        ("lines.html", words.as_str()),
        ("plain.html", bare.as_str()),
    ]);
    let decorated = frits(
        &dir,
        &["render", &address(&dir, "lines.html"), "-o", "lines.png"],
    );
    assert!(decorated.status.success(), "{}", err(&decorated));
    assert!(frits(
        &dir,
        &["render", &address(&dir, "plain.html"), "-o", "plain.png"]
    )
    .status
    .success());
    let drawn = image::open(dir.join("lines.png"))
        .expect("a PNG")
        .to_rgba8();
    let undecorated = image::open(dir.join("plain.png"))
        .expect("a PNG")
        .to_rgba8();

    // Eight lines: the three words that each took a line of the forty-pixel box, the
    // three the newlines in the `pre` made, and the two the `<br>` left. A walk that
    // stopped at the first line of a block — or a run placed on one baseline whatever the
    // markup said — would leave five of them out of the picture.
    assert_eq!(
        text_bands(&drawn).len(),
        8,
        "bands of the decorated page: {:?}",
        text_bands(&drawn)
    );
    assert_eq!(
        text_bands(&undecorated).len(),
        8,
        "the same words, no decoration on them"
    );

    // One rule for each fragment the underline broke into — three fragments, three rules,
    // and not one for the page as a whole.
    let lines = rules(&drawn, 24);
    assert_eq!(
        lines.len(),
        3,
        "one rule per fragment, top to bottom: {lines:?}"
    );
    assert!(
        rules(&undecorated, 24).is_empty(),
        "a page with no decoration draws no rule"
    );

    // Each rule rides the line it belongs to, a line-height apart, and is as wide as the
    // word under it rather than as wide as the line box: `alphabetical` reaches over
    // `beta` by the difference between them, which no font draws the same.
    for pair in lines.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(
            (20..=28).contains(&gap),
            "a rule per line, not per box: {lines:?}"
        );
    }
    assert!(
        lines[0].1 > lines[1].1 + 20,
        "the long word keeps the long rule: {lines:?}"
    );
    assert!(
        inked(&drawn) > inked(&undecorated),
        "the rules put down ink the plain page has not got"
    );
}

/// A `<table>` written in the markup with nothing else to say what one is: the parser
/// puts the rows inside a `<tbody>` no page wrote, the user-agent sheet supplies the
/// three display types, and the formatter is left holding the whole job — the cells of a
/// row beside each other, and every column as wide as the widest cell written in it, in
/// whichever row that cell happens to be.
#[test]
fn a_table_in_the_markup_is_read_across_and_measured_down() {
    const TABLE: &str = "<!doctype html><title>Table fixture</title>\
                         <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
                         table,td{color:rgb(0,0,0);font-family:sans-serif;font-size:20px}\
                         </style>\
                         <table><tr><td>one</td><td>two</td></tr>\
                         <tr><td>thirteen</td><td>four</td></tr></table>";
    let dir = workspace(&[("table.html", TABLE)]);
    let page = frits(&dir, &["text", &address(&dir, "table.html")]);
    let text = out(&page);
    assert!(page.status.success(), "{}", err(&page));
    // Read across the row and down: the four words are the page, in the order the table
    // was written. A cell the formatter lost, or turned into a block of its own and left
    // for later, would put these out of their order or off the page.
    let at = |word: &str| {
        text.find(word)
            .unwrap_or_else(|| panic!("`{word}` is not in the page: {text}"))
    };
    assert!(
        at("one") < at("two") && at("two") < at("thirteen") && at("thirteen") < at("four"),
        "{text}"
    );

    let page = frits(
        &dir,
        &["render", &address(&dir, "table.html"), "-o", "table.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("table.png"))
        .expect("a PNG")
        .to_rgba8();
    // Two bands, not four: the two cells of a row are inked on one line of the page,
    // which is the whole difference between a table and a stack of blocks.
    let bands = text_bands(&picture);
    assert_eq!(bands.len(), 2, "one band to a row: {bands:?}");
    let first = words_in_band(&picture, bands[0], 8);
    assert_eq!(first.len(), 2, "`one` and `two` on one line: {first:?}");
    // `one` is a short word in a column measured against `thirteen` a row below it, so
    // it rides a column far wider than itself and its neighbour starts well past it —
    // where a column measured one row at a time would have put them a space apart.
    assert!(
        first[1].0 > first[0].1 + 12,
        "the column is as wide as its widest cell, in any row: {first:?}"
    );
    // And both rows begin at the same place, the left edge of the same first column.
    let second = words_in_band(&picture, bands[1], 8);
    assert!(
        first[0].0.abs_diff(second[0].0) <= 2,
        "the rows share their columns: {first:?} {second:?}"
    );
}

/// The first and last row of ink inside one column's width — where the words a column holds
/// stand in the picture, which is what a cell's `vertical-align` is written to move.
fn column_ink(picture: &image::RgbaImage, from: u32, to: u32) -> (u32, u32) {
    let rows: Vec<u32> = (0..picture.height())
        .filter(|&y| (from..to).any(|x| picture.get_pixel(x, y).0[0] < 128))
        .collect();
    (
        *rows
            .first()
            .unwrap_or_else(|| panic!("nothing inked between {from} and {to}")),
        *rows.last().expect("the same column has a last row"),
    )
}

/// One row of five cells, four of them asking for their words at a different height of it and
/// the fifth left alone, and the picture that comes of it. The row is as tall as the tallest
/// cell and every cell fills it (§17.5.2.2), so the five words are the same size in the same
/// width of column and only their height in the row can differ — which is the one thing a walk
/// over stacked blocks cannot produce and §17.6.2 asks a row for.
///
/// The cell left alone is part of the point. HTML §15.3.8 gives a table row `vertical-align:
/// middle` rather than CSS's `baseline`, so a page that says nothing about alignment gets its
/// cells centred — which is what the `valign` attribute was invented to undo, and what makes
/// "the fifth column lands where the third one did" a fact about HTML rather than about CSS.
#[test]
fn a_cell_puts_its_words_where_it_asks_in_the_row() {
    const ROW: &str = "<!doctype html><title>Aligned fixture</title>\
                       <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
                       table,td{color:rgb(0,0,0);font-family:sans-serif;font-size:20px}\
                       table{border-spacing:0}td{width:120px}\
                       .tall{height:120px;vertical-align:baseline}\
                       .base{vertical-align:baseline}.mid{vertical-align:middle}\
                       .low{vertical-align:bottom}</style>\
                       <table><tr><td class=tall>tall</td><td class=base>base</td>\
                       <td class=mid>middle</td><td class=low>bottom</td><td>default</td></tr></table>";
    let dir = workspace(&[("row.html", ROW)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "row.html"), "-o", "row.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("row.png")).expect("a PNG").to_rgba8();

    // Three bands, not one: the five words are in one row of the page, and stand at three
    // different heights in it. A cell that stayed where a stack of blocks would have left it
    // would give one band and nothing else.
    let bands = text_bands(&picture);
    assert_eq!(
        bands.len(),
        3,
        "the row's words stand at three heights: {bands:?}"
    );

    // Each column is 120 wide, its words 20 pixels tall: what differs is how far down the
    // row that ink sits.
    let ink = |col: u32| column_ink(&picture, col * 120 + 2, (col + 1) * 120 - 2);
    let (tall, base) = (ink(0), ink(1));
    let (mid, low) = (ink(2), ink(3));
    let quiet = ink(4);
    for (what, band) in [
        ("tall", tall),
        ("base", base),
        ("mid", mid),
        ("low", low),
        ("default", quiet),
    ] {
        assert!(
            band.1 - band.0 > 10 && band.1 - band.0 < 40,
            "`{what}` is one line of words, not a smear: {band:?}"
        );
    }
    assert!(
        tall.0.abs_diff(base.0) <= 2,
        "two cells of one size told to stand on the baseline share it: {tall:?} {base:?}"
    );
    assert!(
        mid.0.abs_diff(quiet.0) <= 2,
        "the cell nobody told takes its row's middle, which is HTML's default and not CSS's: \
         {mid:?} {quiet:?}"
    );
    assert!(
        mid.0 > base.0 + 20,
        "the middle of the room is a good way below the top of it: {base:?} {mid:?}"
    );
    assert!(
        low.0 > mid.0 + 20,
        "and the bottom below the middle: {mid:?} {low:?}"
    );
    assert!(
        (low.0 - mid.0).abs_diff(mid.0 - base.0) <= 4,
        "the middle sits between the two, in the room the row left and not the words: \
         {base:?} {mid:?} {low:?}"
    );
    // The row is the tall cell's 120 pixels of height, and the bottom cell's ink ends at the
    // bottom of it — the descent a line leaves under its letters being all that is between.
    assert!(
        low.1 > 96 && low.1 <= 121,
        "the bottom word reaches the bottom of the 120 pixels of row: {low:?} {bands:?}"
    );
}

/// The same three heights, asked for in markup alone: no `vertical-align` anywhere, only the
/// attributes HTML has carried since before there was CSS. §15.3.8 makes them declarations, and
/// the picture is the proof that they arrived as such — the words stand at three heights, a
/// `width` on a cell is a column the measure of 150, and a legacy `bgcolor` that left its `#`
/// behind paints the whole of the row the cell's box fills.
#[test]
fn markup_alone_puts_its_words_where_it_asks() {
    const ROW: &str = "<!doctype html><title>Attribute fixture</title>\
                       <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
                       table,td{color:rgb(0,0,0);font-family:sans-serif;font-size:20px}</style>\
                       <table cellspacing=0 cellpadding=0><tr>\
                       <td width=150 height=120>tall</td>\
                       <td width=150 valign=top bgcolor=ffff00>top</td>\
                       <td width=150>middle</td>\
                       <td width=150 valign=bottom>bottom</td></tr></table>";
    let dir = workspace(&[("attrs.html", ROW)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "attrs.html"), "-o", "attrs.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("attrs.png"))
        .expect("a PNG")
        .to_rgba8();

    let bands = text_bands(&picture);
    assert_eq!(
        bands.len(),
        3,
        "three heights in one row, with nothing but attributes saying so: {bands:?}"
    );
    // Four columns of exactly 150: what `width=150` on each cell asks for, and what it would not
    // get were the cell's own padding still the user-agent sheet's pixel — `cellpadding=0` is
    // itself a hint, and it is what makes these column edges land where they do.
    let ink = |col: u32| column_ink(&picture, col * 150 + 2, (col + 1) * 150 - 2);
    let (tall, top) = (ink(0), ink(1));
    let (mid, low) = (ink(2), ink(3));
    assert!(
        top.0 + 20 < mid.0,
        "`valign=top` is the top of the row and well above the middle: {top:?} {mid:?}"
    );
    assert!(
        mid.0 + 20 < low.0,
        "and `valign=bottom` is the bottom of it: {mid:?} {low:?}"
    );
    assert!(
        tall.0.abs_diff(mid.0) <= 2,
        "both cells left alone take HTML's middle — the one whose `height=120` divides its own box \
         and the one stretched to the row divides the row's: {tall:?} {mid:?}"
    );
    assert!(
        low.1 > 96 && low.1 <= 121,
        "the row is the 120 pixels the tall cell asked for, and the bottom word reaches it: {low:?}"
    );

    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;
    assert_eq!(
        at(160, 110),
        [255, 255, 0, 255],
        "the legacy `bgcolor=ffff00` paints the whole row the cell's box fills, not just its words"
    );
    assert_eq!(
        at(310, 110),
        [255, 255, 255, 255],
        "and none of it leaks into the column beside it"
    );
}

/// The same four words, ruled four ways and once not at all, and once more at a distance of the
/// page's own. A rule takes no room in the page, so nothing about the words moves between these
/// pictures: the only difference in them is the ink of the rules themselves, which is what makes the
/// counts below mean something.
fn ruled(cls: &str) -> String {
    "<title>Ruled fixture</title>\
     <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
     p{margin:0;color:rgb(0,0,0);font-family:sans-serif;font-size:24px;line-height:40px}\
     .plain{text-decoration:none}\
     .solid{text-decoration:underline 3px solid}\
     .dashed{text-decoration:underline 3px dashed}\
     .double{text-decoration:underline 3px double}\
     .raised{text-decoration:underline 3px solid;text-underline-offset:14px}\
     .tinted{text-decoration:underline 3px solid rgb(0,0,255)}</style>\
     <p class=%s>ruled words</p>"
        .replace("%s", cls)
}

/// A decoration's colour, weight and shape, read off a picture of a page. The four rules are the
/// same three pixels thick under the same word, so what separates these pictures is only how that
/// ink is laid down and in what colour — and, since none of these classes writes a
/// `text-underline-offset`, none of these numbers knows where the rule's own font puts it.
#[test]
fn a_decoration_is_drawn_in_the_colour_weight_and_shape_the_page_asked_for() {
    let (plain, solid, dashed, double, tinted) = (
        ruled("plain"),
        ruled("solid"),
        ruled("dashed"),
        ruled("double"),
        ruled("tinted"),
    );
    let dir = workspace(&[
        ("plain.html", plain.as_str()),
        ("solid.html", solid.as_str()),
        ("dashed.html", dashed.as_str()),
        ("double.html", double.as_str()),
        ("tinted.html", tinted.as_str()),
    ]);
    let picture = |name: &str| -> image::RgbaImage {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", "ruled.png"]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join("ruled.png"))
            .expect("a PNG")
            .to_rgba8()
    };
    let (plain, solid, dashed, double, tinted) = (
        picture("plain.html"),
        picture("solid.html"),
        picture("dashed.html"),
        picture("double.html"),
        picture("tinted.html"),
    );
    let rule_ink = |p: &image::RgbaImage, undecorated: &image::RgbaImage| {
        inked(p).saturating_sub(inked(undecorated))
    };

    // A rule the page asked for is drawn, and is drawn in addition to the word under it.
    let solid_ink = rule_ink(&solid, &plain);
    assert!(
        solid_ink > 200,
        "a ruled page has ink the unruled one has not: {solid_ink}"
    );
    // Solid: unbroken the whole width of the word, which at this size no letter is — the rules a
    // forty-pixel span filters for are rules and nothing else.
    assert_eq!(
        rules(&solid, 40).len(),
        1,
        "one unbroken rule: {:?}",
        rules(&solid, 40)
    );
    assert!(
        rules(&plain, 40).is_empty(),
        "and no such rule where the page asked for none"
    );

    // Dashed: three widths of dash and one of gap, so the same rule arrives in pieces. Nothing
    // about it runs forty pixels, and a quarter of its ink is the page's own colour showing back
    // through.
    assert!(
        rules(&dashed, 40).is_empty(),
        "a dashed rule is never unbroken: {:?}",
        rules(&dashed, 40)
    );
    let dashed_ink = rule_ink(&dashed, &plain);
    assert!(
        dashed_ink > solid_ink / 2 && dashed_ink < solid_ink * 95 / 100,
        "three of every four widths inked: {dashed_ink} of {solid_ink}"
    );

    // Double: two rules where the solid one was, its own width apart, so near enough twice the ink.
    let double_ink = rule_ink(&double, &plain);
    assert!(
        double_ink > solid_ink * 3 / 2 && double_ink < solid_ink * 5 / 2,
        "a double is two rules, not one: {double_ink} against {solid_ink}"
    );

    // And the colour is the rule's own: the same rule in blue puts down exactly as much ink as the
    // black one, none of it black and none of it the letters' colour.
    let blues = |p: &image::RgbaImage| -> usize {
        p.pixels()
            .filter(|px| px.0[2] > 128 && px.0[0] < 128 && px.0[1] < 128)
            .count()
    };
    assert_eq!(
        blues(&solid),
        0,
        "nothing blue on a page that asked for no colour"
    );
    assert!(
        blues(&tinted) > solid_ink / 2,
        "the rule painted in the colour it was given"
    );
    let difference = inked(&tinted).abs_diff(inked(&solid));
    assert!(
        difference <= 2,
        "the same rule in another colour covers the same pixels: {difference}"
    );
}

/// The distance a rule keeps from its letters is the page's to write, and a picture shows it: the
/// same rule, at the same weight and over the same word, landed fourteen rows lower down. Nothing
/// else in the page moved, because a rule has never taken room in it — which is what makes the
/// counts below, all but identical, the proof rather than the rows alone.
#[test]
fn an_underline_stands_the_distance_off_its_letters_the_page_asked_for() {
    let (solid, raised_page) = (ruled("solid"), ruled("raised"));
    let dir = workspace(&[
        ("solid.html", solid.as_str()),
        ("raised.html", raised_page.as_str()),
    ]);
    let picture = |name: &str| -> image::RgbaImage {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", "off.png"]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join("off.png")).expect("a PNG").to_rgba8()
    };
    let (solid, raised) = (picture("solid.html"), picture("raised.html"));
    let (plain, moved) = (rules(&solid, 40), rules(&raised, 40));
    assert_eq!(plain.len(), 1, "one rule under the word: {plain:?}");
    assert_eq!(
        moved.len(),
        1,
        "one rule under the same word, lower down: {moved:?}"
    );
    // The fixture asks for fourteen pixels of stand-off. Where a rule lands is settled at the
    // device's own precision, so the two rows are that far apart give or take a pixel of rounding
    // — and with nothing written, which is what every other class here did, they would have been
    // the same row.
    let dropped = plain[0].0.abs_diff(moved[0].0);
    assert!(
        (13..=15).contains(&dropped),
        "fourteen rows down, not {dropped}: {plain:?} vs {moved:?}"
    );
    assert_eq!(
        plain[0].1, moved[0].1,
        "as wide a rule as it was, in the same place across"
    );
    assert!(
        inked(&solid).abs_diff(inked(&raised)) <= 4,
        "the same ink, on another row"
    );
    assert_eq!(
        text_bands(&solid),
        text_bands(&raised),
        "and the words did not move for it"
    );
}

/// The same sentence, twice over and full of the letters that hang below the line: once ruled with
/// a rule that gives way to their ink, which is what a page gets for asking nothing, and once ruled
/// with a rule that runs on through them. The words are identical in the two pictures, and so is
/// where every one of them lands — the only difference in them is where the rule is not.
fn skipped(cls: &str) -> String {
    "<title>Skipped fixture</title>\
     <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
     p{margin:0;color:rgb(0,0,0);font-family:sans-serif;font-size:24px;line-height:40px}\
     .plain{text-decoration:none}\
     .giving{text-decoration:underline 5px solid}\
     .through{text-decoration:underline 5px solid;text-decoration-skip-ink:none}</style>\
     <p class=%s>typography today</p>"
        .replace("%s", cls)
}

/// Where a rule gives way to the ink above it is visible in a picture: the same five-pixel rule over
/// the same words, drawn end to end at `text-decoration-skip-ink: none` and interrupted at every
/// letter that hangs down into it at the `auto` it gets for asking nothing. The gaps are where the
/// letters are, which is checked against a third picture with no rule on it at all; nothing else in
/// the page moved, because a rule has never taken room in it.
#[test]
fn a_rule_gives_way_to_the_letters_hanging_down_into_it() {
    let (bare, giving, through) = (skipped("plain"), skipped("giving"), skipped("through"));
    let dir = workspace(&[
        ("plain.html", bare.as_str()),
        ("giving.html", giving.as_str()),
        ("through.html", through.as_str()),
    ]);
    let picture = |name: &str| -> image::RgbaImage {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", "skip.png"]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join("skip.png")).expect("a PNG").to_rgba8()
    };
    let (bare, giving, through) = (
        picture("plain.html"),
        picture("giving.html"),
        picture("through.html"),
    );
    let lit = |p: &image::RgbaImage, x: u32, y: u32| p.get_pixel(x, y).0[0] < 128;

    // One rule's worth of rows in each picture, on the same row: the rule did not move, it only
    // lost the pieces of it the letters were standing in.
    let (broken, whole) = (rules(&giving, 20), rules(&through, 20));
    assert_eq!(broken.len(), 1, "one broken rule, and no more: {broken:?}");
    assert_eq!(whole.len(), 1, "one unbroken rule: {whole:?}");
    assert_eq!(
        broken[0].0, whole[0].0,
        "the same rule on the same row: {broken:?} vs {whole:?}"
    );
    assert!(
        whole[0].1 > broken[0].1 + 8,
        "no piece of a broken rule is as wide as the whole of one: {whole:?} vs {broken:?}"
    );
    assert_eq!(
        text_bands(&giving),
        text_bands(&through),
        "and the words did not move for it"
    );

    // Every stretch the giving-way rule left empty is a stretch where the unruled page has ink
    // coming down towards the row the rule sits on: a descender, and nothing else, is why the rule
    // is not there. And the other way round — nowhere a letter hangs, the two rules agree.
    let row = whole[0].0 + 2;
    let mut gaps = Vec::new();
    let mut x = 0;
    while x < giving.width() {
        if lit(&through, x, row) && !lit(&giving, x, row) {
            let from = x;
            while x < giving.width() && lit(&through, x, row) && !lit(&giving, x, row) {
                x += 1;
            }
            gaps.push((from, x));
        } else {
            x += 1;
        }
    }
    assert!(
        gaps.len() > 4,
        "a sentence of descenders, and hardly a gap in the rule: {gaps:?}"
    );
    // A column counts as standing under a letter when the unruled page inks it — or inks the room
    // beside it, which is how far a cut reaches out from the ink that caused it — anywhere on the
    // way down to the row the rule sits on.
    let under_a_letter = |c: u32| {
        (c.saturating_sub(6)..=c + 6)
            .any(|x| (row.saturating_sub(10)..=row).any(|r| lit(&bare, x, r)))
    };
    let (mut gave_way, mut unexplained) = (0, 0);
    for x in 0..giving.width() {
        if lit(&giving, x, row) == lit(&through, x, row) {
            continue; // both pages drew a rule here, or neither did: not this property's doing
        }
        if !lit(&giving, x, row) && under_a_letter(x) {
            gave_way += 1;
        } else {
            unexplained += 1;
        }
    }
    assert!(
        gave_way > 20,
        "the rule barely gave way at all: {gave_way} columns: {gaps:?}"
    );
    assert_eq!(
        unexplained, 0,
        "a rule missing with no letter above it, or drawn over one: {gaps:?}"
    );

    // The ink the two rules put down differs by about the room the gaps take: the letters are the
    // same ink in both pictures, so that difference is all rule.
    let added = |p: &image::RgbaImage| inked(p).saturating_sub(inked(&bare));
    let (some, all) = (added(&giving), added(&through));
    assert!(some > 200, "a rule was drawn all the same: {some} pixels");
    assert!(
        all > some + 20,
        "the rule that ran through the letters inked more than the one that gave way: {all} vs {some}"
    );
}

#[test]
fn an_outline_draws_outside_the_box_it_belongs_to() {
    // A ring of four pixels standing six clear of a box forty by twenty-four, and a second
    // box under it. No fonts involved: the picture is checked at the coordinates the
    // numbers above put every band of colour, which is what makes it a test of geometry
    // rather than of typography.
    const RING: &str = "\
        <title>Ring fixture</title>\
        <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
        div{margin:10px;width:40px;height:24px;background:rgb(0,0,255)}\
        .a{outline:4px solid rgb(255,0,0);outline-offset:6px}\
        .b{background:rgb(0,255,0)}</style>\
        <div class=a></div><div class=b></div>";
    let dir = workspace(&[("ring.html", RING)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "ring.html"), "-o", "ring.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("ring.png")).expect("a PNG").to_rgba8();
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;

    // The box did not move for the ring: it is where its margins put it, and the ring went
    // out from there — ten pixels of ring and gap, of which the outer four are ink.
    assert_eq!(at(30, 20), [0, 0, 255, 255], "the box itself");
    assert_eq!(at(30, 2), [255, 0, 0, 255], "the ring above it");
    assert_eq!(
        at(30, 6),
        [255, 255, 255, 255],
        "and the gap the stand-off asked for"
    );
    assert_eq!(at(58, 20), [255, 0, 0, 255], "the ring beside it");
    assert_eq!(at(61, 20), [255, 255, 255, 255], "nothing past the ring");
    assert_eq!(
        at(2, 42),
        [255, 0, 0, 255],
        "the corner of the ring is its own"
    );

    // Below the box: gap, then the ring's lower edge, and the next box exactly where the
    // twenty-four pixels of this one put it. A ring that took room would have pushed it
    // ten pixels down, and the page's own height with it.
    assert_eq!(at(30, 37), [255, 255, 255, 255], "the gap below the box");
    assert_eq!(at(30, 42), [255, 0, 0, 255], "the ring below it");
    assert_eq!(at(30, 46), [0, 255, 0, 255], "the next box, unpushed");
}

#[test]
fn a_ring_is_drawn_over_the_content_written_after_it() {
    // A box with a ring and a child that leaves the box and stands on the ring's right band. The
    // child is painted after its parent's own paint, so it is the ring — drawn at the end of the
    // layer, as §CSS21 Appendix E.2 step 10 has it — that the pixel ends up wearing. Coordinates
    // are the fixture's own: no font is asked for, and every box is `display: block`-sized.
    const OVER: &str = "\
        <title>Ring over content</title>\
        <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
        #p{position:relative;margin:10px;width:20px;height:20px;background:rgb(255,255,0);\
        outline:4px solid rgb(255,0,0)}\
        #c{position:absolute;left:16px;top:0;width:20px;height:20px;background:rgb(0,255,0)}</style>\
        <div id=p><div id=c></div></div>";
    let dir = workspace(&[("over.html", OVER)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "over.html"), "-o", "over.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("over.png")).expect("a PNG").to_rgba8();
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;

    // The box stands ten pixels in, twenty wide, and the ring four wide drawn out from there:
    // bands at six to ten and thirty to thirty-four. The child starts sixteen in and runs to
    // forty-six, so it lies over the ring's right band and past the box it sits in besides.
    assert_eq!(
        at(20, 20),
        [255, 255, 0, 255],
        "the parent's own ground, where the child left it"
    );
    assert_eq!(
        at(36, 20),
        [0, 255, 0, 255],
        "the child, past the box it was written inside"
    );
    // Where the two meet the ring is what the pixel wears; a ring drawn with its own box would be
    // under the child here, and this green would run over it.
    assert_eq!(
        at(31, 20),
        [255, 0, 0, 255],
        "the ring over the child that overflowed into it"
    );
    assert_eq!(
        at(7, 20),
        [255, 0, 0, 255],
        "the band on the side nobody crossed"
    );
    assert_eq!(
        at(2, 20),
        [255, 255, 255, 255],
        "and nothing outside the ring"
    );
}

#[test]
fn a_ring_is_cut_by_the_port_it_sticks_out_of() {
    // The same box twice: once in a port that hides nothing, once in one that does. The outline
    // pass runs at the end of the page's layer, long after a port's clip has closed, so the ring
    // has to bring the clips it was seen through with it — or the half a port hides would come
    // back on the far side of the page.
    const PORTS: &str = "\
        <title>Ring and port</title>\
        <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
        .port{position:relative;width:60px;height:40px}\
        .clip{overflow:hidden}\
        .kid{position:absolute;left:40px;top:10px;width:30px;height:20px;\
        background:rgb(0,0,255);outline:4px solid rgb(255,0,0)}</style>\
        <div class=port><div class=\"kid clip\"></div></div>\
        <div class=\"port clip\"><div class=kid></div></div>";
    let dir = workspace(&[("ports.html", PORTS)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "ports.html"), "-o", "ports.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("ports.png"))
        .expect("a PNG")
        .to_rgba8();
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;

    // First port, unclipped: the box's own `overflow: hidden` is nobody's business but its
    // contents', so the ring that stands outside the box is drawn whole.
    assert_eq!(at(50, 20), [0, 0, 255, 255], "the box");
    assert_eq!(
        at(71, 20),
        [255, 0, 0, 255],
        "its ring, past the port's own edge"
    );

    // Second port, forty pixels of the page further down and clipped: the ring is cut where the
    // port is, and what lies past the cut stays the page's own colour.
    assert_eq!(
        at(37, 60),
        [255, 0, 0, 255],
        "the band the port leaves room for"
    );
    assert_eq!(
        at(50, 60),
        [0, 0, 255, 255],
        "the box, twelve pixels inside the cut"
    );
    assert_eq!(at(61, 60), [255, 255, 255, 255], "the cut itself");
    assert_eq!(
        at(71, 60),
        [255, 255, 255, 255],
        "and no ring come back past it"
    );
}

#[test]
fn an_image_is_fetched_sized_from_itself_and_painted() {
    // A picture six wide and four tall, half red and half green, and a page that puts it
    // on a white canvas at the origin. Asked for twice: once at the size the PNG carries,
    // once at a width the page fixes so the height has to come from the picture's ratio.
    // No fonts anywhere in it — every assertion below is a coordinate the fixture's own
    // numbers put there, and `display: block` keeps a line box's ascent out of the y.
    let dir = workspace(&[("half.html", PIC), ("wide.html", WIDE)]);
    let mut pixels = Vec::new();
    for _y in 0..4u32 {
        for x in 0..6u32 {
            pixels.extend(if x < 3 {
                [255u8, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            });
        }
    }
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&pixels, 6, 4, image::ColorType::Rgba8.into())
            .expect("encoding the pixels this test made");
    }
    std::fs::write(dir.join("half.png"), png).expect("a png on the disk");

    let page = frits(
        &dir,
        &["render", &address(&dir, "half.html"), "-o", "shot-half.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let picture = image::open(dir.join("shot-half.png"))
        .expect("a PNG")
        .to_rgba8();
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;

    // The box is the picture's own 6×4: fetched, decoded, and sized out of what the
    // decoder found. An `<img>` that was never measured would be a hole in the page.
    assert_eq!(
        at(0, 0),
        [255, 0, 0, 255],
        "the first texel of the left half"
    );
    assert_eq!(
        at(2, 3),
        [255, 0, 0, 255],
        "still red at the bottom of the third column"
    );
    assert_eq!(
        at(3, 0),
        [0, 255, 0, 255],
        "green from the fourth column on"
    );
    assert_eq!(at(5, 3), [0, 255, 0, 255], "the last texel of the last row");
    assert_eq!(
        at(6, 0),
        [255, 255, 255, 255],
        "nothing past the picture's own width"
    );
    assert_eq!(at(0, 4), [255, 255, 255, 255], "or past its height");

    // The same picture four times as wide: the height follows from the 3:2 ratio the PNG
    // carries, so a box twenty-four wide is sixteen tall — the page's own height, since
    // nothing else is on it.
    let page = frits(
        &dir,
        &["render", &address(&dir, "wide.html"), "-o", "shot-wide.png"],
    );
    assert!(page.status.success(), "{}", err(&page));
    let wide = image::open(dir.join("shot-wide.png"))
        .expect("a PNG")
        .to_rgba8();
    let at = |x: u32, y: u32| wide.get_pixel(x, y).0;
    assert_eq!(at(0, 0), [255, 0, 0, 255], "the left half, upscaled");
    assert_eq!(
        at(12, 0),
        [0, 255, 0, 255],
        "and the right half, upscaled with it"
    );
    assert_eq!(
        at(23, 15),
        [0, 255, 0, 255],
        "sixteen rows down, the height the ratio asked for"
    );
    assert_eq!(
        at(24, 0),
        [255, 255, 255, 255],
        "nothing past the twenty-four the page fixed"
    );
    assert_eq!(
        at(0, 16),
        [255, 255, 255, 255],
        "or past the height it did not fix"
    );
}

/// The two pages of [`an_image_is_fetched_sized_from_itself_and_painted`]: the picture at
/// the size it came, and the same picture at a width the page fixed.
const PIC: &str = "\
    <title>Half fixture</title>\
    <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
    img{display:block}</style>\
    <img src=half.png>";

const WIDE: &str = "\
    <title>Wide fixture</title>\
    <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
    img{display:block;width:24px}</style>\
    <img src=half.png>";

/// The same picture in the same box — three across, four down — fitted one way. The
/// picture's ratio is three to two and the box's three to four, so a fit has to give
/// either the box's room or the picture's columns up.
fn fitted(fit: &str) -> String {
    format!(
        "<title>Fit fixture</title>\
         <style>html,body{{margin:0;padding:0;background:rgb(255,255,255)}}\
         img{{display:block;width:3px;height:4px{fit}}}</style>\
         <img src=cols.png>"
    )
}

#[test]
fn a_fitted_picture_keeps_its_shape_or_loses_its_edges() {
    // One picture, six columns of six colours, in a box that cannot hold its shape at
    // all. `fill` — what a page that says nothing gets — pulls the picture into the
    // box; `contain` hands the room the picture cannot cover back to the page; `cover`
    // keeps the box filled and gives up the picture's outer column. Every assertion is
    // a coordinate the fixture's own numbers put where it is, and the columns being six
    // distinct colours is what tells a crop from a stretch.
    let (fill, contain, cover) = (
        fitted(""),
        fitted(";object-fit:contain"),
        fitted(";object-fit:cover"),
    );
    // The two pages that take the room `contain` leaves and ask where it goes: the same
    // two rows of picture, at the top of the box and at the bottom of it.
    let (top, bottom) = (
        fitted(";object-fit:contain;object-position:top"),
        fitted(";object-fit:contain;object-position:bottom"),
    );
    let dir = workspace(&[
        ("fill.html", fill.as_str()),
        ("contain.html", contain.as_str()),
        ("cover.html", cover.as_str()),
        ("top.html", top.as_str()),
        ("bottom.html", bottom.as_str()),
    ]);
    let (red, green, blue, white) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 255, 255],
    );
    let mut pixels = Vec::new();
    for _y in 0..4u32 {
        for x in 0..6u32 {
            pixels.extend(match x % 3 {
                0 => red,
                1 => green,
                _ => blue,
            });
        }
    }
    {
        use image::ImageEncoder as _;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&pixels, 6, 4, image::ColorType::Rgba8.into())
            .expect("encoding the pixels this test made");
        std::fs::write(dir.join("cols.png"), png).expect("a png on the disk");
    }
    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };

    // Stretched: the box is the picture's whole width squeezed into three pixels, so the
    // sample in the first one is the second column. All four rows are picture, because
    // nothing of the box was left uncovered.
    let filled = shot("fill.html", "fill.png");
    let at = |x: u32, y: u32| filled.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        green,
        "the middle of the first column, which is all three pixels of six can show"
    );
    assert_eq!(at(1, 0), red, "the fourth column");
    assert_eq!(at(2, 0), blue, "the last one");
    assert_eq!(
        at(0, 3),
        green,
        "the bottom row too: nothing of the box is bare"
    );

    // Contained: the picture keeps its ratio, which in this box costs it the top and
    // bottom rows — and gives them back to the page rather than to the picture.
    let kept = shot("contain.html", "contain.png");
    let at = |x: u32, y: u32| kept.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        white,
        "the room the picture would not cover is the page's own"
    );
    assert_eq!(at(0, 3), white, "and the same room below it");
    assert_eq!(at(0, 1), green, "the picture, in the two rows it was left");
    assert_eq!(
        at(1, 1),
        red,
        "uncropped: the first column is still where it was"
    );
    assert_eq!(at(2, 1), blue, "and the last one is too");

    // Covered: every pixel of the box is picture, and the price is the picture's own
    // edge — the sample in the first pixel is now the third column, not the first.
    let over = shot("cover.html", "cover.png");
    let at = |x: u32, y: u32| over.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        blue,
        "the box full, and the first column cut away from it"
    );
    assert_eq!(at(1, 0), red, "the middle of what is left");
    assert_eq!(at(2, 0), green, "cut from this end as well");
    assert_eq!(at(0, 3), blue, "and no bare row anywhere in it");

    // And the room `contain` leaves is not tied to the middle of the box: pinned to the
    // top edge, the two rows are the first two of the box and the bare ones below them;
    // pinned to the bottom, the other way round. Same picture, same fit, same room — the
    // position only says which of the box's rows it costs.
    let up = shot("top.html", "top.png");
    let at = |x: u32, y: u32| up.get_pixel(x, y).0;
    assert_eq!(at(0, 0), green, "the picture up against the top edge");
    assert_eq!(at(0, 1), green, "its two rows");
    assert_eq!(at(0, 2), white, "and the room it left, all of it below");
    assert_eq!(at(0, 3), white, "to the bottom of the box");
    let down = shot("bottom.html", "bottom.png");
    let at = |x: u32, y: u32| down.get_pixel(x, y).0;
    assert_eq!(at(0, 0), white, "the room moved above it instead");
    assert_eq!(at(0, 1), white, "both rows of it");
    assert_eq!(at(0, 2), green, "and the picture down at the bottom edge");
    assert_eq!(at(0, 3), green, "the last row of the box included");
}

/// The same solid picture in the same box, the box's corner rounded or not.
fn squared(radius: &str) -> String {
    format!(
        "<title>Square fixture</title>\
         <style>html,body{{margin:0;padding:0;background:rgb(255,255,255)}}\
         img{{display:block;width:12px;height:12px{}}}</style>\
         <img src=red.png>",
        radius
    )
}

#[test]
fn a_rounded_picture_loses_the_corner_its_box_was_rounded_off() {
    // Twelve pixels of solid red in a twelve-by-twelve box, once with square corners and
    // once with a 6px radius — which on a box that size is a circle through the middle of
    // every edge. The corner of the box is further from the middle than the radius is, so
    // the curve passes inside it and the page shows through where the picture used to be;
    // a pixel in from that corner is well inside the curve and keeps its red. What the
    // picture is cut by is the corner the box was given, not anything the picture asked.
    let (square, round) = (squared(""), squared(";border-radius:6px"));
    let dir = workspace(&[
        ("square.html", square.as_str()),
        ("round.html", round.as_str()),
    ]);
    let mut pixels = Vec::new();
    for _ in 0..12 * 12 {
        pixels.extend([255u8, 0, 0, 255]);
    }
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&pixels, 12, 12, image::ColorType::Rgba8.into())
            .expect("encoding the pixels this test made");
    }
    std::fs::write(dir.join("red.png"), png).expect("a png on the disk");
    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };

    let (red, white) = ([255, 0, 0, 255], [255, 255, 255, 255]);
    let plain = shot("square.html", "square.png");
    let at = |x: u32, y: u32| plain.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "square corners: the picture owns the corner it stands under"
    );
    assert_eq!(at(11, 11), red, "and the far one too");

    let round = shot("round.html", "round.png");
    let at = |x: u32, y: u32| round.get_pixel(x, y).0;
    assert_eq!(at(6, 6), red, "the middle of the box is under the picture");
    assert_eq!(at(2, 2), red, "so is a corner pixel the curve runs wide of");
    for corner in [(0, 0), (11, 0), (0, 11), (11, 11)] {
        assert_eq!(
            at(corner.0, corner.1),
            white,
            "the picture is cut back from {corner:?}"
        );
    }
    assert!(
        at(6, 0)[0] > 200,
        "the arc runs through the middle of an edge, not inside it"
    );
    assert!(
        (100..144).contains(&inked(&round)),
        "a rounded picture is the box's minus its four corners: {} of the plain page's {}",
        inked(&round),
        inked(&plain)
    );
}

#[test]
fn a_broken_image_costs_the_picture_and_not_the_page() {
    // The `src` names a file that is not there. The page still arrives, still paints what
    // surrounds the hole, and the run still exits 0: a missing picture is a hole in the
    // page, not a failed navigation. The block under it sits at the origin because the
    // empty image box took no room it could not have had.
    const BROKEN: &str = "\
        <title>Broken fixture</title>\
        <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
        img{display:block}p{margin:0;width:40px;height:20px;background:rgb(0,0,255)}</style>\
        <img src=gone.png><p></p>";
    let dir = workspace(&[("broken.html", BROKEN)]);
    let page = frits(
        &dir,
        &["render", &address(&dir, "broken.html"), "-o", "broken.png"],
    );
    assert!(
        page.status.success(),
        "a page with a broken image still loads: {}",
        err(&page)
    );
    let picture = image::open(dir.join("broken.png"))
        .expect("a PNG")
        .to_rgba8();
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        [0, 0, 255, 255],
        "the box below the hole, at the top of the page"
    );
    assert_eq!(at(39, 19), [0, 0, 255, 255], "the whole of it");
    assert_eq!(at(0, 20), [255, 255, 255, 255], "and nothing under it");
    assert_eq!(
        inked(&picture),
        800,
        "the blue block is the only ink: no placeholder, no icon"
    );
}

/// A wallpaper named by a stylesheet that lives somewhere else: `../img/cells.png` written in
/// `css/sheet.css` is the picture beside the page, not one beside the sheet, and pixels are
/// the proof the sheet's own address was the one joined to. Two cells wide in a box six wide,
/// so the same four colours have to come back three times across and three down — a picture
/// fetched but never tiled, or stretched instead of tiled, cannot produce this grid.
#[test]
fn a_background_picture_tiles_the_box_and_comes_from_where_the_sheet_lives() {
    let dir = workspace(&[
        ("wall.html", WALL),
        (
            "css/sheet.css",
            "#w{width:6px;height:6px;background-image:url(../img/cells.png)}",
        ),
    ]);
    // Red and green across the top row, blue and yellow across the bottom: four corners no
    // single stretched copy could imitate.
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    std::fs::create_dir_all(dir.join("img")).expect("a directory for the picture");
    std::fs::write(dir.join("img/cells.png"), png).expect("a png on the disk");

    let page = frits(
        &dir,
        &["render", &address(&dir, "wall.html"), "-o", "wall.png"],
    );
    assert!(
        page.status.success(),
        "a page with a wallpaper still loads: {}",
        err(&page)
    );
    let picture = image::open(dir.join("wall.png")).expect("a PNG").to_rgba8();
    let at = |x: u32, y: u32| picture.get_pixel(x, y).0;

    assert_eq!(
        at(0, 0),
        [255, 0, 0, 255],
        "the first copy, from its own corner"
    );
    assert_eq!(at(1, 0), [0, 255, 0, 255]);
    assert_eq!(at(0, 1), [0, 0, 255, 255]);
    assert_eq!(at(1, 1), [255, 255, 0, 255]);
    assert_eq!(
        at(2, 0),
        [255, 0, 0, 255],
        "the second copy starts where the first ended"
    );
    assert_eq!(
        at(3, 1),
        [255, 255, 0, 255],
        "and carries the whole picture with it"
    );
    assert_eq!(
        at(4, 4),
        [255, 0, 0, 255],
        "the third row of copies starts over too"
    );
    assert_eq!(
        at(5, 5),
        [255, 255, 0, 255],
        "the last cell of the last copy"
    );
    assert_eq!(
        at(6, 0),
        [255, 255, 255, 255],
        "nothing past the six pixels the page fixed"
    );
    assert_eq!(at(0, 6), [255, 255, 255, 255], "or past their height");
    // Nine copies of four cells, and nothing else on the page.
    assert_eq!(
        inked(&picture),
        36,
        "the wallpaper is the only ink: {:?}",
        at(0, 0)
    );
}

/// [`a_background_picture_tiles_the_box_and_comes_from_where_the_sheet_lives`]'s page: the
/// stylesheet it links is in a directory of its own, and the picture is in another.
const WALL: &str = concat!(
    "<title>Wall fixture</title>",
    "<style>html,body{margin:0;padding:0;background:rgb(255,255,255)}</style>",
    "<link rel=stylesheet href=css/sheet.css>",
    "<div id=w></div>",
);

/// The same wallpaper and the same box, positioned: once with no tiling and a corner to sit in,
/// once shifted along by one pixel so the pattern's own phase moves with it. The first is the
/// plain proof that a position reaches the pixels — four cells in the far corner of a thirty-six
/// pixel box, and nothing anywhere else. The second is the subtler one: a picture one pixel
/// along a tiling does not leave a bare column at the left edge, it starts mid-picture, because
/// the copies run off a grid anchored where the page put the first.
#[test]
fn a_positioned_wallpaper_goes_where_its_rule_says() {
    let dir = workspace(&[
        (
            "corner.html",
            "<title>Corner fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:6px;background:url(cells.png) no-repeat right bottom}</style>\
             <div id=w></div>",
        ),
        (
            "shift.html",
            "<title>Shift fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:6px;background:url(cells.png) 1px 0}</style>\
             <div id=w></div>",
        ),
    ]);
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };

    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );
    let corner = shot("corner.html", "corner.png");
    let at = |x: u32, y: u32| corner.get_pixel(x, y).0;
    assert_eq!(
        at(4, 4),
        red,
        "the one copy the page asked for, in the far corner"
    );
    assert_eq!(at(5, 4), green);
    assert_eq!(at(4, 5), blue);
    assert_eq!(at(5, 5), yellow);
    assert_eq!(
        at(0, 0),
        [255, 255, 255, 255],
        "and no tiling behind it to fill the rest"
    );
    assert_eq!(
        at(3, 3),
        [255, 255, 255, 255],
        "not even where a copy would have started"
    );
    assert_eq!(
        inked(&corner),
        4,
        "four cells, and the page's own white: {:?}",
        at(0, 0)
    );

    let shift = shot("shift.html", "shift.png");
    let at = |x: u32, y: u32| shift.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        green,
        "the copy that began a pixel before the box, cut to it"
    );
    assert_eq!(
        at(0, 1),
        yellow,
        "which is the picture's right-hand column, both rows"
    );
    assert_eq!(
        at(1, 0),
        red,
        "and the stride carries on from where the position put it"
    );
    assert_eq!(at(2, 0), green);
    assert_eq!(
        at(3, 1),
        blue,
        "so the phase is the shifted one all the way across"
    );
    assert_eq!(
        inked(&shift),
        36,
        "the box is still covered wall to wall: {:?}",
        at(0, 0)
    );
}

/// The same wallpaper again, sized. Three pages, three ways a copy stops being the file's own
/// pixels: an explicit size, which also moves the tiling's stride along with it; `cover`, which
/// scales the picture over the box so its four cells land three pixels wide apiece; and
/// `contain`, which scales it the other way and leaves the room the copy did not reach the box's
/// own. A page that only stretched its wallpaper, or only tiled it, could not produce all three.
#[test]
fn a_sized_wallpaper_is_drawn_at_the_size_its_rule_asks_for() {
    let dir = workspace(&[
        (
            "size.html",
            "<title>Size fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:6px;background:url(cells.png);background-size:4px 4px}</style>\
             <div id=w></div>",
        ),
        (
            "cover.html",
            "<title>Cover fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:6px;background:url(cells.png) no-repeat center / cover}</style>\
             <div id=w></div>",
        ),
        (
            "contain.html",
            "<title>Contain fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:4px;background:url(cells.png) no-repeat;\
             background-size:contain}</style>\
             <div id=w></div>",
        ),
    ]);
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };

    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );
    let bare = [255, 255, 255, 255];

    // A copy four pixels wide is the whole 2 × 2 picture twice over in each direction, and the
    // grid steps four along, so the second copy begins at the fourth pixel and not the third.
    let sized = shot("size.html", "size.png");
    let at = |x: u32, y: u32| sized.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "one texel of the picture over each two pixels"
    );
    assert_eq!(at(1, 1), red);
    assert_eq!(
        at(2, 0),
        green,
        "and the next texel at the half of the copy, not the end of it"
    );
    assert_eq!(at(3, 1), green);
    assert_eq!(at(0, 2), blue);
    assert_eq!(at(1, 3), blue);
    assert_eq!(
        at(2, 2),
        yellow,
        "the far corner of the copy is the far cell of the picture"
    );
    assert_eq!(at(3, 3), yellow);
    assert_eq!(
        at(4, 0),
        red,
        "the next copy begins four pixels along, at its own corner"
    );
    assert_eq!(
        at(5, 3),
        blue,
        "and is cut by the box's edge without losing its own place"
    );
    assert_eq!(
        at(2, 4),
        green,
        "the row below starts over as the row above did"
    );
    assert_eq!(at(5, 5), red, "and so does the copy in the far corner");
    assert_eq!(
        inked(&sized),
        36,
        "copies four apart cover the box wall to wall: {:?}",
        at(0, 0)
    );

    // `cover` scales the picture until it is over the whole box — the same four cells, three
    // pixels apiece, and one copy because a copy that big needs no neighbours.
    let cover = shot("cover.html", "cover.png");
    let at = |x: u32, y: u32| cover.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "the picture grown over a box three times its size"
    );
    assert_eq!(
        at(2, 0),
        red,
        "each cell three pixels wide, so the seam is at the third"
    );
    assert_eq!(at(3, 0), green);
    assert_eq!(at(5, 1), green);
    assert_eq!(at(0, 3), blue);
    assert_eq!(at(2, 5), blue);
    assert_eq!(at(3, 3), yellow);
    assert_eq!(
        at(5, 5),
        yellow,
        "and the last pixel of the box is still inside the copy"
    );
    assert_eq!(
        inked(&cover),
        36,
        "one scaled copy is the whole wallpaper: {:?}",
        at(0, 0)
    );

    // `contain` scales it the other way: a copy four pixels square in a box six wide, and the two
    // pixels it did not reach are the box's own colour, not a stretched remainder.
    let contain = shot("contain.html", "contain.png");
    let at = |x: u32, y: u32| contain.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "the picture kept inside a box taller and wider than it"
    );
    assert_eq!(at(1, 1), red);
    assert_eq!(
        at(2, 0),
        green,
        "two pixels to a texel, as the smaller scale says"
    );
    assert_eq!(at(3, 3), yellow);
    assert_eq!(
        at(4, 0),
        bare,
        "and the room the copy left is the box's, not more picture"
    );
    assert_eq!(at(5, 3), bare);
    assert_eq!(
        inked(&contain),
        16,
        "four pixels square of copy, and nothing beyond it"
    );
}

/// The same wallpaper and box again, this time with the axes told apart. Three pages: a tiling
/// that runs along one axis only, one that spaces its copies out with the room between them left
/// the box's own colour, and one that scales the copies it fits until they fill the box exactly.
/// A page that reads `background-repeat` as a yes-or-no — the tiling either running both ways or
/// stopping at one copy — could produce none of the three.
#[test]
fn a_repeated_wallpaper_runs_as_far_as_its_rule_asks() {
    let dir = workspace(&[
        (
            "along.html",
            "<title>Along fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:6px;background:url(cells.png) repeat-x}</style>\
             <div id=w></div>",
        ),
        (
            "spaced.html",
            "<title>Spaced fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:5px;height:2px;background:url(cells.png) space no-repeat}</style>\
             <div id=w></div>",
        ),
        (
            "rounded.html",
            "<title>Rounded fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:6px;height:4px;background:url(cells.png) round no-repeat;\
             background-size:4px 4px}</style>\
             <div id=w></div>",
        ),
    ]);
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };

    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );
    let bare = [255, 255, 255, 255];

    // `repeat-x` is `repeat no-repeat`: the copies run the box's whole width and the pattern is
    // one row deep, so four of the six pixels are the box's own colour.
    let along = shot("along.html", "along.png");
    let at = |x: u32, y: u32| along.get_pixel(x, y).0;
    assert_eq!(at(0, 0), red, "the first copy, at the box's own corner");
    assert_eq!(
        at(2, 0),
        red,
        "the second copy starts where the first ended"
    );
    assert_eq!(
        at(5, 1),
        yellow,
        "and the third carries the whole picture with it"
    );
    assert_eq!(at(0, 2), bare, "the row under it is not a copy of anything");
    assert_eq!(at(5, 5), bare, "nor is the box's far corner");
    assert_eq!(
        inked(&along),
        12,
        "one row of three copies, and nothing under it: {:?}",
        at(0, 0)
    );

    // `space` fits two whole copies in five pixels and shares the pixel left over between the
    // box's own edges, so the first copy is against the near edge, the last against the far one,
    // and the pixel between them is the page showing through.
    let spaced = shot("spaced.html", "spaced.png");
    let at = |x: u32, y: u32| spaced.get_pixel(x, y).0;
    assert_eq!(at(0, 0), red, "the first copy pinned to the near edge");
    assert_eq!(at(1, 1), yellow);
    assert_eq!(
        at(2, 0),
        bare,
        "the room the copies left is shared out between them"
    );
    assert_eq!(
        at(3, 0),
        red,
        "and the second copy ends on the box's own edge"
    );
    assert_eq!(at(4, 1), yellow);
    assert_eq!(
        inked(&spaced),
        8,
        "two copies of four cells and a bare column: {:?}",
        at(0, 0)
    );

    // Two four-pixel copies do not fit a six-pixel box whole — three of them do not either — so
    // `round` draws two of three pixels apiece: the box filled wall to wall, and the picture's
    // own right-hand cell arriving at the second pixel rather than the fourth. The height, which
    // the page asked for and the box has room for, is left exactly as it was.
    let rounded = shot("rounded.html", "rounded.png");
    let at = |x: u32, y: u32| rounded.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "the first copy, a pixel narrower than it was asked"
    );
    assert_eq!(
        at(1, 0),
        green,
        "its second cell arriving at the second pixel, not the fourth"
    );
    assert_eq!(at(2, 0), green);
    assert_eq!(at(3, 0), red, "where the second copy starts over");
    assert_eq!(at(5, 0), green, "and fills the box to its own edge");
    assert_eq!(
        at(0, 2),
        blue,
        "the height was rounded to the one copy the box holds"
    );
    assert_eq!(
        at(3, 3),
        blue,
        "and the second copy carries the same picture down"
    );
    assert_eq!(at(5, 3), yellow, "ending on the box's own far corner");
    assert_eq!(
        inked(&rounded),
        24,
        "rounded copies leave no gap and cut nothing: {:?}",
        at(0, 0)
    );
}

/// The same wallpaper, and rules that take parts of it back. A `background` writes a whole layer,
/// so every part its value does not name goes back to where CSS starts a layer, and these two pages
/// are the two parts a page is most likely to lose that way. The first paints a colour and then a
/// shorthand that names none: the blue is gone, and what shows round the one copy is the page's own
/// white. The second sizes the wallpaper, then writes a shorthand that names no size: the copy is
/// the file's own two pixels again, and the box's other twelve are nobody's.
#[test]
fn a_shorthand_takes_back_the_parts_its_value_leaves_out() {
    let dir = workspace(&[
        (
            "colour.html",
            "<title>Colour fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:4px;height:2px;background-color:rgb(0,0,255);\
             background:url(cells.png) no-repeat}</style>\
             <div id=w></div>",
        ),
        (
            "sized.html",
            "<title>Sized fixture</title>\
             <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
             #w{width:4px;height:4px;background-size:4px 4px;\
             background:url(cells.png) no-repeat}</style>\
             <div id=w></div>",
        ),
    ]);
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };

    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );
    let bare = [255, 255, 255, 255];

    // The colour arrived first and the shorthand after it named none, so there is no blue left to
    // paint: the four cells of one copy, and the page's own white where a blue box had been.
    let colour = shot("colour.html", "colour.png");
    let at = |x: u32, y: u32| colour.get_pixel(x, y).0;
    assert_eq!(at(0, 0), red, "the copy the shorthand did ask for");
    assert_eq!(at(1, 0), green);
    assert_eq!(at(1, 1), yellow);
    assert_eq!(
        at(2, 0),
        bare,
        "and no colour of its own left beside the copy"
    );
    assert_eq!(
        at(3, 1),
        bare,
        "not even at the far edge of the box it was painted on"
    );
    assert_eq!(
        inked(&colour),
        4,
        "one copy, and nothing else on the page: {:?}",
        at(0, 0)
    );

    // The size went the same way: four pixels wide from a longhand the shorthand came behind, and
    // drawn at the two the file is — one texel to a pixel, and the box's own room left to itself.
    let sized = shot("sized.html", "sized.png");
    let at = |x: u32, y: u32| sized.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "the copy at the size nobody asked it to be stretched to"
    );
    assert_eq!(at(1, 0), green);
    assert_eq!(at(0, 1), blue);
    assert_eq!(at(1, 1), yellow);
    assert_eq!(
        at(2, 2),
        bare,
        "a copy of two pixels, and twelve of them left unpainted"
    );
    assert_eq!(
        inked(&sized),
        4,
        "one copy, at the size the reset left it: {:?}",
        at(0, 0)
    );
}

/// §CSS-BG-3 §2.11, at the size of a frame. Two pages, both with the UA's own `body` margin left
/// in. The first tiles a `body` wallpaper: a browser paints that on the *canvas*, so the copies
/// start at the frame's own corner rather than at the box's, run on past where the box ends, and
/// leave no bare pixel anywhere. The second gives the root a picture of its own — a background as
/// much as a colour is, so it wins the canvas and the `body`'s colour stays on its own box — every
/// pixel outside that box is one the page never painted.
#[test]
fn a_canvas_background_covers_the_frame_and_not_the_box_that_named_it() {
    let dir = workspace(&[
        (
            "canvas.html",
            "<title>Canvas fixture</title>\
             <style>body{background:url(cells.png)}</style>",
        ),
        (
            "root.html",
            "<title>Root fixture</title>\
             <style>html{background:url(cells.png) no-repeat}body{background:rgb(0,0,255)}\
             p{margin:0;height:20px}</style>\
             <p></p>",
        ),
    ]);
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };
    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );

    // The frame's own corner is the first cell of the first copy, and the stride keeps the frame's
    // phase rather than the box's: the grid is anchored where the canvas starts, eight pixels of
    // margin and all.
    let wall = shot("canvas.html", "canvas.png");
    let at = |x: u32, y: u32| wall.get_pixel(x, y).0;
    assert_eq!(
        at(0, 0),
        red,
        "the canvas's first copy, at the canvas's own corner"
    );
    assert_eq!(at(1, 0), green);
    assert_eq!(at(0, 1), blue);
    assert_eq!(at(1, 1), yellow);
    assert_eq!(
        at(2, 2),
        red,
        "and the copies run on from there at the picture's own stride"
    );
    assert_eq!(
        at(639, 399),
        yellow,
        "to the far corner of the frame, past any box on the page"
    );
    assert_eq!(
        inked(&wall),
        192_000,
        "the whole frame is wallpaper: {:?}",
        at(0, 0)
    );

    // The root's picture took the canvas, so the `body`'s blue paints over it on the body's own
    // box and nothing at all is painted outside it: what the frame shows there is the empty canvas,
    // the white the CLI flattens its pictures onto left to show through.
    let root = shot("root.html", "root.png");
    let at = |x: u32, y: u32| root.get_pixel(x, y).0;
    assert_eq!(at(0, 0), red, "one copy, at the canvas's corner");
    assert_eq!(at(1, 1), yellow);
    assert_eq!(at(300, 9), blue, "the body's colour, on the body's box");
    assert_eq!(
        at(300, 300),
        [255, 255, 255, 255],
        "and a canvas below the body's box with nothing painted on it"
    );
}

/// §CSS-BG-3 §2.11, on a frame that moved. Two pages, each a tall block on a `body` wallpaper: one
/// anchored to the page it covers, the other to the frame it is seen through. At the top of the two
/// the frames are one picture; three pixels down the first has slid a cell of its pattern under the
/// frame and the second has not moved a pixel, which is all a page means when it writes `fixed`.
#[test]
fn a_fixed_wallpaper_stays_put_while_the_page_moves_under_it() {
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    let page = |name: &str, attachment: &str| {
        format!(
            "<title>{name} fixture</title>\
             <style>body{{margin:0;background:url(cells.png){attachment}}}\
             div{{height:900px}}</style>\
             <div></div>"
        )
    };
    let (moving, standing) = (page("Moving", ""), page("Standing", " fixed"));
    let dir = workspace(&[("moving.html", &moving), ("standing.html", &standing)]);
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str, scroll: &str| {
        let frame = frits(
            &dir,
            &[
                "render",
                &address(&dir, name),
                "-o",
                out,
                "--scroll",
                scroll,
            ],
        );
        assert!(frame.status.success(), "{}", err(&frame));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };
    let (red, yellow, blue) = ([255, 0, 0, 255], [255, 255, 0, 255], [0, 0, 255, 255]);

    // At the top of the page the two are one picture: the grid of either starts at the frame's own
    // corner, because at the top of a page that is where both the frame and the page are.
    let moving_top = shot("moving.html", "moving-top.png", "0");
    let standing_top = shot("standing.html", "standing-top.png", "0");
    assert_eq!(
        moving_top.get_pixel(0, 0).0,
        red,
        "the first cell at the frame's own corner"
    );
    assert_eq!(
        moving_top.get_pixel(1, 1).0,
        yellow,
        "and the copies at the picture's own stride"
    );
    assert_eq!(
        standing_top.as_raw(),
        moving_top.as_raw(),
        "the same frame at the top of either page"
    );

    // Three pixels down, and an odd three is enough: a copy is two pixels across, so a frame that
    // moved shows a different part of the pattern than the one it started on.
    let moving_low = shot("moving.html", "moving-low.png", "3");
    assert_eq!(
        moving_low.get_pixel(0, 0).0,
        blue,
        "the page's own wallpaper went down with the page, so the frame sits a cell into it"
    );
    assert_ne!(
        moving_low.as_raw(),
        moving_top.as_raw(),
        "`scroll` moves with the page it belongs to"
    );

    // The fixed one did not move, and did not need to: the grid is anchored to the frame, and the
    // frame is the only thing the picture was ever measured against.
    let standing_low = shot("standing.html", "standing-low.png", "3");
    assert_eq!(
        standing_low.get_pixel(0, 0).0,
        red,
        "the grid came down with the frame"
    );
    assert_eq!(standing_low.get_pixel(1, 1).0, yellow);
    assert_eq!(
        standing_low.as_raw(),
        standing_top.as_raw(),
        "one picture of the same wallpaper at either end of the page"
    );
    assert_eq!(
        inked(&standing_low),
        192_000,
        "and the frame is all wallpaper still: {:?}",
        standing_low.get_pixel(0, 0).0
    );
}

/// `background-clip` says how far a background is painted before it is cut back, and
/// `background-origin` says which of a box's three areas a picture's copies are counted in — the
/// same nested boxes, asked two questions, and a background starts the pair apart. The clip is
/// measured here by where a solid colour stops: the box's 2px border is a transparent one, so it
/// keeps its room in the layout and lets the colour behind it through, which leaves the three areas
/// three different rectangles of ink. The origin is measured by the one copy the page put in a far
/// corner, which moves to the far corner of whichever area was counted from while the colour behind
/// it goes on filling the box the clip named. Pointed at different areas the two disagree in the
/// plainest way of all: a copy the origin sets outside the painted area is not painted at all
/// (§CSS-BG-3 §2.7, §2.8).
#[test]
fn a_background_is_cut_to_and_counted_from_the_box_the_page_named() {
    // 16 × 12 all told: 2px of border, 2px of padding, and the box's own 8 × 4 inside them. The
    // three areas are therefore 0,0 16×12, 2,2 12×8 and 4,4 8×4, each one inside the last.
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let mut png = Vec::new();
    {
        use image::ImageEncoder as _;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&cells, 2, 2, image::ColorType::Rgba8.into())
            .expect("encoding the cells this test made");
    }
    let sheet = |name: &str, paper: &str, extra: &str| {
        format!(
            "<title>{name} fixture</title>\
             <style>html,body{{margin:0;padding:0;background:rgb(255,255,255)}}\
             #w{{width:8px;height:4px;padding:2px;border:2px solid rgb(0,0,0,0);\
             background:{paper};{extra}}}</style>\
             <div id=w></div>"
        )
    };
    let coloured = |name: &str, extra: &str| sheet(name, "rgb(255,0,255)", extra);
    let papered = |name: &str, extra: &str| {
        sheet(
            name,
            "rgb(255,0,255) url(cells.png) no-repeat right bottom",
            extra,
        )
    };
    let (cut_out, cut_in, cut_content) = (
        coloured("Cut out", "background-clip:border-box"),
        coloured("Cut in", "background-clip:padding-box"),
        coloured("Cut content", "background-clip:content-box"),
    );
    let dir = workspace(&[
        ("cut-out.html", &cut_out),
        ("cut-in.html", &cut_in),
        ("cut-content.html", &cut_content),
    ]);
    std::fs::write(dir.join("cells.png"), png).expect("a png on the disk");

    let shot = |name: &str, out: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", out]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join(out)).expect("a PNG").to_rgba8()
    };
    let at = |p: &image::RgbaImage, x: u32, y: u32| p.get_pixel(x, y).0;
    let (white, magenta) = ([255, 255, 255, 255], [255, 0, 255, 255]);
    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );

    // Where the colour stops is where the clip told it to: all 192 pixels of the box, then 96 with
    // the border's 2px off every side, then the 32 the content holds.
    let cut = shot("cut-out.html", "cut-out.png");
    assert_eq!(
        at(&cut, 0, 0),
        magenta,
        "as far as the border goes, transparent though it is"
    );
    assert_eq!(at(&cut, 15, 11), magenta, "to the box's own far corner");
    assert_eq!(
        at(&cut, 16, 11),
        white,
        "and one pixel past it the page is the page's own"
    );
    assert_eq!(
        inked(&cut),
        16 * 12,
        "all of the border box: {:?}",
        at(&cut, 0, 0)
    );

    let cut = shot("cut-in.html", "cut-in.png");
    assert_eq!(
        at(&cut, 1, 1),
        white,
        "the border's 2px are left to the page now"
    );
    assert_eq!(at(&cut, 2, 2), magenta, "and the colour begins inside them");
    assert_eq!(at(&cut, 13, 9), magenta, "the padding box's far corner");
    assert_eq!(at(&cut, 14, 9), white);
    assert_eq!(inked(&cut), 12 * 8);

    let cut = shot("cut-content.html", "cut-content.png");
    assert_eq!(at(&cut, 3, 3), white, "border and padding both stop it now");
    assert_eq!(at(&cut, 4, 4), magenta, "where the content stands");
    assert_eq!(at(&cut, 11, 7), magenta);
    assert_eq!(at(&cut, 12, 7), white);
    assert_eq!(
        inked(&cut),
        8 * 4,
        "and 160 of them gone: {:?}",
        at(&cut, 0, 0)
    );

    // One copy in a far corner, written into the same directory so the picture it asks for is the
    // one already lying beside the pages. The corner it lands on is the far corner of the area the
    // page counted from — inside the border to start with — over a colour that covers all 192
    // pixels either way, because how far the colour goes is no business of the origin's.
    for (name, extra) in [
        ("counted-out", "background-origin:border-box"),
        ("counted-in", "background-origin:padding-box"),
        ("counted-content", "background-origin:content-box"),
        (
            "apart",
            "background-origin:border-box;background-clip:content-box",
        ),
    ] {
        std::fs::write(dir.join(format!("{name}.html")), papered(name, extra))
            .expect("a page written");
    }

    let copy = shot("counted-in.html", "counted-in.png");
    assert_eq!(
        at(&copy, 12, 8),
        red,
        "the padding box's corner, where a copy starts out"
    );
    assert_eq!(at(&copy, 13, 8), green);
    assert_eq!(at(&copy, 12, 9), blue);
    assert_eq!(at(&copy, 13, 9), yellow);
    assert_eq!(
        at(&copy, 14, 10),
        magenta,
        "the border's own corner painted and bare of a copy"
    );
    assert_eq!(
        inked(&copy),
        16 * 12,
        "the colour goes as far as the clip, not as far as the copy"
    );

    let copy = shot("counted-out.html", "counted-out.png");
    assert_eq!(
        at(&copy, 14, 10),
        red,
        "counted from all of the box, so under the border"
    );
    assert_eq!(at(&copy, 15, 11), yellow);
    assert_eq!(
        at(&copy, 12, 8),
        magenta,
        "and the padding box's corner is colour only"
    );

    let copy = shot("counted-content.html", "counted-content.png");
    assert_eq!(
        at(&copy, 10, 6),
        red,
        "counted from the content, six pixels further in"
    );
    assert_eq!(at(&copy, 11, 7), yellow);
    assert_eq!(
        at(&copy, 13, 9),
        magenta,
        "and the paint ran past it for all that"
    );
    assert_eq!(inked(&copy), 16 * 12);

    // The two boxes pointed apart at once: the copy the origin set down in the border's corner
    // stands outside the area the clip paints, so none of it reaches the picture.
    let apart = shot("apart.html", "apart.png");
    assert_eq!(
        at(&apart, 14, 10),
        white,
        "no copy out where the origin put it"
    );
    assert_eq!(at(&apart, 15, 11), white);
    assert_eq!(
        at(&apart, 4, 4),
        magenta,
        "and the colour cut to the content the page wrote"
    );
    assert_eq!(at(&apart, 11, 7), magenta);
    assert_eq!(inked(&apart), 8 * 4, "a copy painted, and cut to nothing");
}

/// A `background` with commas in it is a stack of layers, and the raster is where a stack shows:
/// the layer listed last goes down first and the ones listed over it go over that, each cut back to
/// the area *its own* `background-clip` names and counted from the area its own
/// `background-origin` names. The two layers are two files in the same directory — one a solid
/// colour that tiles seamlessly, one a 2 × 2 of four colours whose corners a test can point at — so
/// a single pixel says which layer painted it (§CSS-BG-3 §2.1, §4.1, §4.2).
#[test]
fn a_background_paints_one_layer_over_another() {
    // The box of the test above: 16 × 12 all told, a 2px transparent border, 2px of padding and the
    // box's own 8 × 4 inside them — border box 0,0 16×12, padding box 2,2 12×8, content 4,4 8×4.
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let solid: [u8; 16] = [
        0, 128, 128, 255, 0, 128, 128, 255, //
        0, 128, 128, 255, 0, 128, 128, 255,
    ];
    let encode = |pixels: &[u8]| {
        let mut png = Vec::new();
        {
            use image::ImageEncoder as _;
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(pixels, 2, 2, image::ColorType::Rgba8.into())
                .expect("encoding the cells this test made");
        }
        png
    };
    let page = |name: &str, stack: &str| {
        format!(
            "<title>{name} fixture</title>\
             <style>html,body{{margin:0;padding:0;background:rgb(255,255,255)}}\
             #w{{width:8px;height:4px;padding:2px;border:2px solid rgb(0,0,0,0);\
             background:{stack}}}</style>\
             <div id=w></div>"
        )
    };
    let stacked = page(
        "Stacked",
        "url(top.png) no-repeat right bottom content-box, url(bottom.png)",
    );
    let apart = page(
        "Apart",
        "url(top.png) no-repeat right bottom border-box, url(bottom.png) content-box",
    );
    let gapped = page(
        "Gapped",
        "url(top.png) no-repeat right bottom, none, url(bottom.png)",
    );
    let dir = workspace(&[
        ("stacked.html", stacked.as_str()),
        ("apart.html", apart.as_str()),
        ("gapped.html", gapped.as_str()),
    ]);
    std::fs::write(dir.join("top.png"), encode(&cells)).expect("the top layer's picture");
    std::fs::write(dir.join("bottom.png"), encode(&solid)).expect("the bottom layer's picture");
    let shot = |name: &str| {
        let page = frits(&dir, &["render", &address(&dir, name), "-o", "shot.png"]);
        assert!(page.status.success(), "{}", err(&page));
        image::open(dir.join("shot.png")).expect("a PNG").to_rgba8()
    };
    let at = |p: &image::RgbaImage, x: u32, y: u32| p.get_pixel(x, y).0;
    let (white, teal) = ([255, 255, 255, 255], [0, 128, 128, 255]);
    let (red, green, blue, yellow) = (
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    );

    // A copy of the top layer in the content box's far corner — 10,6, where a 2 × 2 copy spends
    // the 8 × 4 the content holds — over a bottom layer tiled across the whole border box.
    let over = shot("stacked.html");
    assert_eq!(
        at(&over, 10, 6),
        red,
        "the top layer's copy, in the content box's corner"
    );
    assert_eq!(at(&over, 11, 6), green);
    assert_eq!(at(&over, 10, 7), blue);
    assert_eq!(at(&over, 11, 7), yellow);
    assert_eq!(
        at(&over, 0, 0),
        teal,
        "and the layer under it, filling all of its own area"
    );
    assert_eq!(
        at(&over, 15, 11),
        teal,
        "the border box's own far corner, border and all"
    );
    assert_eq!(
        at(&over, 16, 11),
        white,
        "one pixel past the box is the page"
    );
    assert_eq!(
        inked(&over),
        16 * 12,
        "no colour in either layer, and the box is still full"
    );

    // The two layers cut to different areas: the top one painted as far as the border goes and the
    // one under it stopped at the content, which no part of a stack can do to its neighbour.
    let apart = shot("apart.html");
    assert_eq!(
        at(&apart, 0, 0),
        white,
        "the bottom layer never reaches the border's band"
    );
    assert_eq!(at(&apart, 4, 4), teal, "it begins where its own clip says");
    assert_eq!(at(&apart, 11, 7), teal);
    assert_eq!(
        at(&apart, 12, 7),
        white,
        "and stops there, whatever the layer over it does"
    );
    assert_eq!(
        at(&apart, 14, 10),
        red,
        "the top layer's copy stands at the border box's corner"
    );
    assert_eq!(at(&apart, 15, 11), yellow);
    assert_eq!(
        inked(&apart),
        8 * 4 + 4,
        "32 pixels of one layer and the 4 of the other"
    );

    // A layer that names no picture paints nothing and leaves the layers under it showing, so three
    // layers can be two pictures and a gap — and the copy is still counted from the padding box,
    // which is the area the top layer was written with and no other layer's.
    let gapped = shot("gapped.html");
    assert_eq!(
        at(&gapped, 12, 8),
        red,
        "the padding box's corner, the top layer's own area"
    );
    assert_eq!(at(&gapped, 13, 9), yellow);
    assert_eq!(
        at(&gapped, 0, 0),
        teal,
        "the empty layer painted nothing over the tiled one"
    );
    assert_eq!(inked(&gapped), 16 * 12);
}

/// A layer pinned to the window is measured from the frame and cut back to the box it came from,
/// which are two different places the moment the page has moved: the copy keeps the corner of the
/// frame it was counted from, while the box it may show it through travels on without it. The layer
/// under the pinned one goes the other way, with its box, since that is what leaving it alone means
/// (§CSS-BG-3 §2.11).
#[test]
fn a_pinned_layer_of_a_stack_is_cut_to_the_box_it_came_from() {
    let cells: [u8; 16] = [
        255, 0, 0, 255, 0, 255, 0, 255, //
        0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let solid: [u8; 16] = [
        0, 128, 128, 255, 0, 128, 128, 255, //
        0, 128, 128, 255, 0, 128, 128, 255,
    ];
    let encode = |pixels: &[u8]| {
        let mut png = Vec::new();
        {
            use image::ImageEncoder as _;
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(pixels, 2, 2, image::ColorType::Rgba8.into())
                .expect("encoding the cells this test made");
        }
        png
    };
    // A 16 × 12 box set 20px down a page that goes on for another 900, with one pinned copy of the
    // cells at the frame's own 0,25 — a corner the box holds at the top of the page and walks out
    // of as it scrolls — over the page's own colour filling all of the box.
    let page = "\
        <title>Pinned fixture</title>\
        <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
        .pad{height:20px}.tall{height:900px}\
        #w{width:16px;height:12px;background:url(top.png) no-repeat 0px 25px fixed,url(bottom.png)}\
        </style>\
        <div class=pad></div><div id=w></div><div class=tall></div>";
    let dir = workspace(&[("pinned.html", page)]);
    std::fs::write(dir.join("top.png"), encode(&cells)).expect("the pinned layer's picture");
    std::fs::write(dir.join("bottom.png"), encode(&solid)).expect("the layer under it");
    let shot = |scroll: &str| {
        let frame = frits(
            &dir,
            &[
                "render",
                &address(&dir, "pinned.html"),
                "-o",
                "shot.png",
                "--scroll",
                scroll,
            ],
        );
        assert!(frame.status.success(), "{}", err(&frame));
        image::open(dir.join("shot.png")).expect("a PNG").to_rgba8()
    };
    let at = |p: &image::RgbaImage, x: u32, y: u32| p.get_pixel(x, y).0;
    let (white, teal) = ([255, 255, 255, 255], [0, 128, 128, 255]);

    // At the top of the page the two grounds are one ground, and there is nothing to tell them
    // apart with: the box stands at 0,20, the copy the window was counted for lands inside it, and
    // the layer under it fills the rest of the box.
    let top = shot("0");
    assert_eq!(
        at(&top, 0, 20),
        teal,
        "the box's own layer, at the corner of its box"
    );
    assert_eq!(
        at(&top, 0, 25),
        [255, 0, 0, 255],
        "the pinned copy, still inside the box it came from"
    );
    assert_eq!(at(&top, 1, 26), [255, 255, 0, 255]);
    assert_eq!(
        inked(&top),
        16 * 12,
        "192 pixels of box, whichever layer put them there"
    );

    // Twelve pixels up, and the box has walked out of its own pinned layer: the copy holds the
    // frame's 0,25 as it always did, and now stands on the bare page, because the box that was
    // allowed to show it is twelve higher and none the worse for it.
    let moved = shot("12");
    assert_eq!(
        at(&moved, 0, 10),
        teal,
        "the box came up the frame and its own layer came with it"
    );
    assert_eq!(
        at(&moved, 0, 19),
        teal,
        "every row of the box's own layer, wherever the box got to"
    );
    assert_eq!(at(&moved, 0, 21), white, "past the box, the page");
    assert_eq!(
        at(&moved, 0, 25),
        white,
        "the copy kept the frame's corner, and its box did not"
    );
    assert_eq!(
        inked(&moved),
        16 * 12,
        "the same 192 pixels of box, twelve higher up"
    );
}

/// The same word in a box too narrow for it, twice: once left to itself, once with the page asking
/// for it to be cut. What the asking changes is *where the ink lands* — off the right edge of the
/// box, or onto the lines below it — so this counts the letters' pixels in those two places rather
/// than asking which glyph was drawn where.
#[test]
fn a_word_cut_in_two_paints_its_pieces_where_the_line_ends() {
    let page = |cls: &str| {
        "<title>Cut word fixture</title>\
         <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
         p{margin:0;width:60px;color:rgb(0,0,0);font-family:sans-serif;font-size:24px;\
         line-height:40px}\
         .cut{overflow-wrap:break-word}</style>\
         <p class=%s>extralargeword</p>"
            .replace("%s", cls)
    };
    let (cut, whole) = (page("cut"), page("none"));
    let dir = workspace(&[("cut.html", cut.as_str()), ("whole.html", whole.as_str())]);
    let picture = |name: &str| -> image::RgbaImage {
        let shot = frits(
            &dir,
            &["render", &address(&dir, name), "-o", "cut-word.png"],
        );
        assert!(shot.status.success(), "{}", err(&shot));
        image::open(dir.join("cut-word.png"))
            .expect("a PNG")
            .to_rgba8()
    };
    let (cut, whole) = (picture("cut.html"), picture("whole.html"));

    // Ink is any pixel the black letters left on the white page, counted either inside the sixty
    // pixels the paragraph was given or past them, and one line of rows at a time.
    let ink = |p: &image::RgbaImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| -> u32 {
        ys.flat_map(|y| xs.clone().map(move |x| p.get_pixel(x, y).0[0] < 128))
            .filter(|dark| *dark)
            .count() as u32
    };
    let (first, second) = (0..40, 40..80);
    let (boxed, past) = (0..60, 60..200);

    // Left to itself the word rides over the edge of the box and leaves the line below it empty —
    // what `overflow-wrap: normal` asks for, and all the breaker could do before the property.
    assert!(
        ink(&whole, past.clone(), first.clone()) > 40,
        "the word overflowed its box"
    );
    assert_eq!(
        ink(&whole, 0..200, second.clone()),
        0,
        "and nothing came to the next line"
    );

    // Told to cut it, the same letters stay inside the box and go down instead of across.
    assert!(
        ink(&cut, boxed.clone(), first.clone()) > 40,
        "the head of the word, in the box"
    );
    assert!(
        ink(&cut, boxed.clone(), second.clone()) > 40,
        "the rest of it on the line below"
    );
    assert!(
        ink(&cut, past.clone(), 0..160) * 4 < ink(&whole, past.clone(), first.clone()),
        "barely any letter left the box once the word was cut"
    );

    // Every letter was drawn in both pictures: cutting moved the ink about, it did not lose any.
    let (cut_all, whole_all) = (ink(&cut, 0..200, 0..240), ink(&whole, 0..200, 0..240));
    assert!(
        cut_all > whole_all * 7 / 10 && whole_all > cut_all * 7 / 10,
        "the same word cut or not: {cut_all} vs {whole_all}"
    );
}

/// The same word in the same box, once left to itself and once with `word-break: break-all`
/// asking for it to be cut between any two characters. The asking changes where the ink lands —
/// off the right edge of the box, or onto the lines below it — so this counts the letters' pixels
/// in those two places rather than asking which glyph was drawn where.
#[test]
fn a_word_broken_between_any_two_characters_keeps_its_ink_inside_its_box() {
    let page = |cls: &str| {
        "<title>Break-all fixture</title>\
         <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
         p{margin:0;width:60px;color:rgb(0,0,0);font-family:sans-serif;font-size:24px;\
         line-height:40px}\
         .cut{word-break:break-all}</style>\
         <p class=%s>extralargeword</p>"
            .replace("%s", cls)
    };
    let (cut, whole) = (page("cut"), page("none"));
    let dir = workspace(&[("cut.html", cut.as_str()), ("whole.html", whole.as_str())]);
    let picture = |name: &str| -> image::RgbaImage {
        let shot = frits(
            &dir,
            &["render", &address(&dir, name), "-o", "cut-word.png"],
        );
        assert!(shot.status.success(), "{}", err(&shot));
        image::open(dir.join("cut-word.png"))
            .expect("a PNG")
            .to_rgba8()
    };
    let (cut, whole) = (picture("cut.html"), picture("whole.html"));

    // Ink is any pixel the black letters left on the white page, counted either inside the sixty
    // pixels the paragraph was given or past them, and one line of rows at a time.
    let ink = |p: &image::RgbaImage, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| -> u32 {
        ys.flat_map(|y| xs.clone().map(move |x| p.get_pixel(x, y).0[0] < 128))
            .filter(|dark| *dark)
            .count() as u32
    };
    let (first, second) = (0..40, 40..80);
    let (boxed, past) = (0..60, 60..200);

    // Left to itself the word rides over the edge of the box and leaves the line below it empty —
    // what `word-break: normal` asks for, and all the breaker could do before the property.
    assert!(
        ink(&whole, past.clone(), first.clone()) > 40,
        "the word overflowed its box"
    );
    assert_eq!(
        ink(&whole, 0..200, second.clone()),
        0,
        "and nothing came to the next line"
    );

    // Told to cut it between any two characters, the same letters stay inside the box and go down
    // instead of across.
    assert!(
        ink(&cut, boxed.clone(), first.clone()) > 40,
        "the head of the word, in the box"
    );
    assert!(
        ink(&cut, boxed.clone(), second.clone()) > 40,
        "the rest of it on the line below"
    );
    assert!(
        ink(&cut, past.clone(), 0..160) * 4 < ink(&whole, past.clone(), first.clone()),
        "barely any letter left the box once the word was cut"
    );

    // Every letter was drawn in both pictures: cutting moved the ink about, it did not lose any.
    let (cut_all, whole_all) = (ink(&cut, 0..200, 0..240), ink(&whole, 0..200, 0..240));
    assert!(
        cut_all > whole_all * 7 / 10 && whole_all > cut_all * 7 / 10,
        "the same word cut or not: {cut_all} vs {whole_all}"
    );
}

#[test]
fn a_word_spacing_widens_the_gap_and_rides_the_ink_with_it() {
    let page = |cls: &str| {
        "<title>Word-spacing fixture</title>\
         <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
         p{margin:0;width:300px;color:rgb(0,0,0);font-family:sans-serif;font-size:24px;\
         line-height:40px}\
         .loose{word-spacing:40px}</style>\
         <p class=%s>aa bb</p>"
            .replace("%s", cls)
    };
    let (loose, tight) = (page("loose"), page("none"));
    let dir = workspace(&[
        ("loose.html", loose.as_str()),
        ("tight.html", tight.as_str()),
    ]);
    let picture = |name: &str| -> image::RgbaImage {
        let shot = frits(
            &dir,
            &["render", &address(&dir, name), "-o", "word-gap.png"],
        );
        assert!(shot.status.success(), "{}", err(&shot));
        image::open(dir.join("word-gap.png"))
            .expect("a PNG")
            .to_rgba8()
    };
    let (loose, tight) = (picture("loose.html"), picture("tight.html"));

    // Ink is any pixel the black letters left on the white page, counted whole and by how far right
    // the rightmost of them reaches.
    let ink = |p: &image::RgbaImage| -> (u32, u32) {
        let mut count = 0u32;
        let mut rightmost = 0u32;
        for (x, _, px) in p.enumerate_pixels() {
            if px.0[0] < 128 {
                count += 1;
                rightmost = rightmost.max(x);
            }
        }
        (count, rightmost)
    };
    let (loose_ink, loose_right) = ink(&loose);
    let (tight_ink, tight_right) = ink(&tight);

    // The same two words in both pictures — the spacing moved the ink about, it did not lose any —
    // and the forty pixels `word-spacing` asked for are the distance the second word's ink moved
    // right with the gap that widened.
    assert!(
        loose_ink > tight_ink * 7 / 10 && tight_ink > loose_ink * 7 / 10,
        "the same letters, spaced or not: {tight_ink} vs {loose_ink}"
    );
    assert!(
        loose_right >= tight_right + 30,
        "forty pixels of extra spacing between the words: {tight_right} → {loose_right}"
    );
}

#[test]
fn hyphens_manual_broke_the_word_at_its_soft_hyphen_and_drew_the_hyphen() {
    let page = |val: &str| {
        "<title>Hyphenation fixture</title>\
         <style>html,body{margin:0;padding:0;background:rgb(255,255,255)}\
         p{margin:0;width:60px;color:rgb(0,0,0);font-family:sans-serif;font-size:24px;\
         line-height:40px;hyphens:%s}</style>\
         <p>ex&shy;ample</p>"
            .replace("%s", val)
    };
    let (manual, none) = (page("manual"), page("none"));
    let dir = workspace(&[
        ("manual.html", manual.as_str()),
        ("none.html", none.as_str()),
    ]);
    let picture = |name: &str| -> image::RgbaImage {
        let shot = frits(&dir, &["render", &address(&dir, name), "-o", "hyphen.png"]);
        assert!(shot.status.success(), "{}", err(&shot));
        image::open(dir.join("hyphen.png"))
            .expect("a PNG")
            .to_rgba8()
    };
    let (manual, none) = (picture("manual.html"), picture("none.html"));

    // Ink is any pixel the black letters left on the white page, counted whole, by how much
    // of it starts on the line below the first, and by how far right the rightmost of it
    // reaches.
    let ink = |p: &image::RgbaImage| -> (u32, u32, u32) {
        let mut count = 0u32;
        let mut below = 0u32;
        let mut rightmost = 0u32;
        for (x, y, px) in p.enumerate_pixels() {
            if px.0[0] < 128 {
                count += 1;
                if y >= 40 {
                    below += 1;
                }
                rightmost = rightmost.max(x);
            }
        }
        (count, below, rightmost)
    };
    let (manual_ink, manual_below, manual_right) = ink(&manual);
    let (none_ink, none_below, none_right) = ink(&none);

    // The same word in both pictures, told `manual` and told `none`: the soft hyphen is
    // never ink, so neither picture shows it — but the manual one broke at it, and the
    // hyphen the break was marked with is ink the none one does not carry.
    assert!(
        manual_ink > none_ink,
        "the break drew the hyphen: {none_ink} vs {manual_ink}"
    );
    assert!(
        manual_ink < none_ink + none_ink / 2,
        "and the break lost no letters to the word: {none_ink} vs {manual_ink}"
    );
    // The tail went down to the line below, which the unbroken word never reaches — and the
    // unbroken word rides further past the right edge of the sixty pixels it was given.
    assert!(
        manual_below > 0,
        "the tail opened the line below: {manual_below} pixels of it"
    );
    assert_eq!(none_below, 0, "`none` left the word on one line");
    assert!(
        none_right > manual_right + 20,
        "the unbroken word rode further past the box: {manual_right} vs {none_right}"
    );
}

#[test]
fn scrolling_moves_the_page_under_the_window() {
    let tall = tall();
    let dir = workspace(&[("tall.html", tall.as_str())]);
    let top = frits(
        &dir,
        &["render", &address(&dir, "tall.html"), "-o", "top.png"],
    );
    assert!(top.status.success(), "{}", err(&top));
    let low = frits(
        &dir,
        &[
            "render",
            &address(&dir, "tall.html"),
            "-o",
            "low.png",
            "--scroll",
            "900",
        ],
    );
    assert!(low.status.success(), "{}", err(&low));
    // The report says where it painted, because a scroll that silently did nothing would look
    // exactly like a scroll that worked.
    let said = out(&low);
    assert!(said.contains("scrolled 900 of"), "{said}");
    let before = std::fs::read(dir.join("top.png")).expect("the first frame");
    let after = std::fs::read(dir.join("low.png")).expect("the second frame");
    assert_ne!(
        before, after,
        "nine hundred pixels down is not the same picture"
    );
    let picture = image::open(dir.join("low.png")).expect("a PNG").to_rgba8();
    assert!(
        inked(&picture) > 640 * 400 / 4,
        "the page still fills the frame: it is forty blocks"
    );
}

#[test]
fn an_address_that_is_not_a_page_is_refused() {
    let dir = workspace(&[]);
    let page = frits(&dir, &["load", "mailto:someone@example.com"]);
    assert_eq!(page.status.code(), Some(1), "a mailto is not a page");
    assert!(err(&page).contains("mailto"), "{}", err(&page));
}

#[test]
fn a_page_that_never_arrived_says_which_one() {
    let dir = workspace(&[]);
    let gone = address(&dir, "gone.html");
    let page = frits(&dir, &["load", &gone]);
    assert_eq!(page.status.code(), Some(1));
    // The address printed is the one that was asked for, not the empty tab left behind.
    let report = out(&page);
    assert!(report.contains(&gone), "{report}");
    let said = err(&page);
    assert!(said.contains("No such file"), "{said}");
    assert_eq!(
        said.matches(gone.as_str()).count(),
        1,
        "the address once, not twice: {said}"
    );
    // The commands that print a page refuse to print the absence of one.
    let also = frits(&dir, &["text", &gone]);
    assert_eq!(also.status.code(), Some(1));
    assert!(
        out(&also).is_empty(),
        "nothing of a page that is not there: {}",
        out(&also)
    );
}

#[test]
fn caps_says_what_this_build_cannot_do() {
    let dir = workspace(&[]);
    let report = frits(&dir, &["caps"]);
    assert!(report.status.success(), "{}", err(&report));
    let text = out(&report);
    assert!(
        text.contains("HTML5 parser") && text.contains("yes"),
        "{text}"
    );
    // Scripts genuinely run now, and so does everything a page leans on a script for: a click reaches
    // the element it landed on, `preventDefault()` is obeyed, and a page can build its own document
    // out of nothing. Saying `no` about any of it would be a lie; the rows are only honest next to a
    // note that says what is still missing, which is the fragment parser `innerHTML` would need and
    // the mouse and key states a real browser reports around the two it reports here.
    assert!(
        text.contains("yes  JavaScript"),
        "scripts run, so the report has to say so: {text}"
    );
    assert!(
        text.contains("yes  DOM events"),
        "and a page is told when something happens to it: {text}"
    );
    assert!(
        text.contains("note:") && text.contains("can write its own document"),
        "and has to say that a page can build its own document: {text}"
    );
    assert!(
        text.contains("innerHTML"),
        "while what is still missing is named rather than left implied: {text}"
    );
}

/// A page that reports what it was asked for with: the name on the request and the cookies the tab
/// holds. Both are answers a fixture cannot invent for itself, which is the point — they come from the
/// reader's side of the exchange, which is what the three identity flags are for.
const STANDING: &str = "<!doctype html><title>untouched</title><p>read me</p>\n\
<script>document.title = navigator.userAgent + ' | ' + (document.cookie || '(no cookies)');</script>\n";

/// A page that leaves something behind: a cookie with an expiry on it, which is the shape a consent
/// decision takes and the only kind a jar file survives.
const AGREED: &str = "<!doctype html><title>untouched</title><p>read me</p>\n\
<script>document.cookie = 'consent=yes; Path=/; Max-Age=600';\ndocument.title = 'agreed';</script>\n";

/// The title `load` prints, which is where these three answers surface: a script writes what the tab
/// was handed into the tab's own name.
fn title_of(output: &Output) -> String {
    out(output).lines().next().unwrap_or_default().to_string()
}

#[test]
fn a_page_can_be_asked_for_under_another_name() {
    let dir = workspace(&[("standing.html", STANDING)]);
    let plain = frits(&dir, &["load", &address(&dir, "standing.html")]);
    assert!(plain.status.success(), "{}", err(&plain));
    // The honest name is the one this build reports, and it reports it to the page as well as to the
    // site — a script that branches on the user agent sees the string that went on the wire.
    assert!(
        title_of(&plain).starts_with("Mozilla/5.0 (Macintosh"),
        "{}",
        title_of(&plain)
    );
    assert!(
        title_of(&plain).contains("Frits/0.1"),
        "the build names itself: {}",
        title_of(&plain)
    );

    let disguised = frits(
        &dir,
        &[
            "load",
            &address(&dir, "standing.html"),
            "--user-agent",
            "Reader/2.0 (test)",
        ],
    );
    assert!(disguised.status.success(), "{}", err(&disguised));
    assert!(
        title_of(&disguised).starts_with("Reader/2.0 (test)"),
        "the name asked for is the name the page is answered with: {}",
        title_of(&disguised)
    );
    assert!(
        !title_of(&disguised).contains("Frits/0.1"),
        "and the true one is not in it: {}",
        title_of(&disguised)
    );
}

#[test]
fn a_cookie_planted_before_the_load_is_one_the_page_can_read() {
    let dir = workspace(&[("standing.html", STANDING)]);
    let planted = frits(
        &dir,
        &[
            "load",
            &address(&dir, "standing.html"),
            "--cookie",
            "sid=planted; Path=/",
            "--cookie",
            "theme=dark; Path=/",
        ],
    );
    assert!(planted.status.success(), "{}", err(&planted));
    let title = title_of(&planted);
    assert!(
        title.contains("sid=planted") && title.contains("theme=dark"),
        "both cookies are the page's to read: {title}"
    );
    assert!(!title.contains("(no cookies)"), "{title}");

    // A cookie belongs to a site, and this one does not: the jar refuses it for the same reason it would
    // refuse it arriving over the wire, and says so rather than loading the page as a stranger.
    let strangers = frits(
        &dir,
        &[
            "load",
            &address(&dir, "standing.html"),
            "--cookie",
            "stolen=1; domain=example.com; Path=/",
        ],
    );
    assert!(
        strangers.status.success(),
        "a page still arrives: {}",
        err(&strangers)
    );
    assert!(
        !title_of(&strangers).contains("stolen"),
        "but not with somebody else's cookie: {}",
        title_of(&strangers)
    );
    assert!(
        err(&strangers).contains("the jar took 0 of the 1 cookie"),
        "{}",
        err(&strangers)
    );
}

/// A profile a person keeps across sites, read by a run pointed at one of them. The lines that belong
/// to the other sites are refused — that is what makes the file a profile rather than a costume — and
/// the run has to say plainly how many of what it read it took, rather than counting every cookie in the
/// jar against every line in the file and calling the difference a refusal.
#[test]
fn a_jar_written_for_several_sites_says_which_of_its_lines_it_took() {
    let dir = workspace(&[("standing.html", STANDING)]);
    std::fs::write(
        dir.join("many.txt"),
        "consent=yes; Path=/\nelsewhere=1; domain=other.test; Path=/\n",
    )
    .expect("a jar of two sites");
    let run = frits(
        &dir,
        &[
            "load",
            &address(&dir, "standing.html"),
            "--cookie-jar",
            "many.txt",
        ],
    );
    assert!(run.status.success(), "{}", err(&run));
    let title = title_of(&run);
    assert!(
        title.contains("consent=yes"),
        "the line that belongs to this site is planted: {title}"
    );
    assert!(
        !title.contains("elsewhere"),
        "and the one that does not is refused: {title}"
    );
    let said = err(&run);
    assert!(
        said.contains("the jar took 1 of the 2 cookies"),
        "the count is of the lines read: {said}"
    );
    assert!(
        said.contains("another site"),
        "and why the other was left out is said: {said}"
    );
}

#[test]
fn a_cookie_jar_carries_a_page_from_one_run_to_the_next() {
    let dir = workspace(&[("agreed.html", AGREED), ("standing.html", STANDING)]);
    let jar = dir.join("jar.txt");
    let first = frits(
        &dir,
        &[
            "load",
            &address(&dir, "agreed.html"),
            "--cookie-jar",
            "jar.txt",
        ],
    );
    assert!(first.status.success(), "{}", err(&first));
    assert!(title_of(&first).contains("agreed"), "{}", title_of(&first));
    assert!(
        err(&first).contains("1 cookie kept in"),
        "the run says what it kept: {}",
        err(&first)
    );
    let saved = std::fs::read_to_string(&jar).expect("the jar the run promised to write");
    assert!(
        saved.contains("consent=yes"),
        "the page's own cookie is in it: {saved}"
    );
    // Written as a `Set-Cookie` line, which is the shape the flag reads and a person can edit.
    assert!(saved.contains("Path=/"), "{saved}");

    let second = frits(
        &dir,
        &[
            "load",
            &address(&dir, "standing.html"),
            "--cookie-jar",
            "jar.txt",
        ],
    );
    assert!(second.status.success(), "{}", err(&second));
    assert!(
        title_of(&second).contains("consent=yes"),
        "the next run starts where this one ended: {}",
        title_of(&second)
    );

    // A jar that has never been written is a first run rather than a failure, and the file it did not
    // read is written at the end of it.
    let fresh = dir.join("nothing-here-yet.txt");
    let first_of_all = frits(
        &dir,
        &[
            "load",
            &address(&dir, "standing.html"),
            "--cookie-jar",
            "nothing-here-yet.txt",
        ],
    );
    assert!(
        first_of_all.status.success(),
        "an unread jar does not stop the page: {}",
        err(&first_of_all)
    );
    assert!(
        title_of(&first_of_all).contains("(no cookies)"),
        "{}",
        title_of(&first_of_all)
    );
    assert!(fresh.exists(), "and the jar is there for the next one");
}

/// The gate walk-through is keyed on the host a page arrived from, so a page that is not one of the
/// consent platforms is answered exactly as it was before the walk-through existed. `--stop-at-gates`
/// is the way to ask for the gate itself rather than the page behind it; on a page that is not a gate
/// there is nothing to stop at, and both runs say the same thing.
#[test]
fn a_page_that_is_not_behind_a_gate_is_answered_the_same_way_either_way() {
    let dir = workspace(&[
        ("one.html", FIRST),
        ("two.html", SECOND),
        ("sheet.css", SHEET),
    ]);
    let plain = frits(&dir, &["load", &address(&dir, "one.html")]);
    let held = frits(
        &dir,
        &["load", &address(&dir, "one.html"), "--stop-at-gates"],
    );

    assert!(plain.status.success(), "{}", err(&plain));
    assert!(held.status.success(), "{}", err(&held));
    assert_eq!(
        title_of(&held),
        title_of(&plain),
        "the same page either way it was asked for"
    );
    assert!(
        !err(&held).contains("gate"),
        "and nothing is said about a gate that was never there: {}",
        err(&held)
    );
}

/// A finished page can own a timer without being a page that is still loading. A distant
/// one-shot is left for the shell instead of consuming the CLI's whole pump budget.
#[test]
fn a_distant_timer_does_not_exhaust_the_cli_settling_budget() {
    const PAGE: &str = r#"<!doctype html><title>before</title><p>ready</p>
        <script>setTimeout(function () { document.title = 'too late'; }, 120000);</script>"#;
    let dir = workspace(&[("timer.html", PAGE)]);
    let page = frits(
        &dir,
        &["load", &address(&dir, "timer.html"), "--pumps", "200"],
    );

    assert!(page.status.success(), "{}", err(&page));
    assert!(
        out(&page).contains("finished"),
        "the document still reached its finished event: {}",
        out(&page)
    );
    assert!(
        !err(&page).contains("still working"),
        "a timer beyond the run's budget is not load work: {}",
        err(&page)
    );
    assert_eq!(
        title_of(&page),
        "before",
        "the distant callback was not run early or late by the CLI"
    );
}

/// The budget is deadline-aware rather than “ignore every timer”: a callback that is due inside
/// the wait still gets its chance to change the page.
#[test]
fn a_timer_inside_the_cli_settling_budget_still_runs() {
    const PAGE: &str = r#"<!doctype html><title>before</title><p>ready</p>
        <script>setTimeout(function () { document.title = 'timer ran'; }, 5);</script>"#;
    let dir = workspace(&[("timer.html", PAGE)]);
    let page = frits(
        &dir,
        &["load", &address(&dir, "timer.html"), "--pumps", "200"],
    );

    assert!(page.status.success(), "{}", err(&page));
    assert_eq!(title_of(&page), "timer ran", "{}", out(&page));
    assert!(!err(&page).contains("still working"), "{}", err(&page));
}

/// A live interval is different from a distant one-shot: it remains pending even when its next
/// deadline is beyond the budget, so the CLI still reports that the page has not come to rest.
#[test]
fn a_repeating_timer_still_reports_the_pump_limit() {
    const PAGE: &str = r#"<!doctype html><title>live</title><p>ready</p>
        <script>setInterval(function () {}, 1);</script>"#;
    let dir = workspace(&[("timer.html", PAGE)]);
    let page = frits(
        &dir,
        &["load", &address(&dir, "timer.html"), "--pumps", "200"],
    );

    assert!(page.status.success(), "{}", err(&page));
    assert!(
        err(&page).contains("still working after 200 pumps"),
        "a repeating timer must not be mistaken for a settled page: {}",
        err(&page)
    );
}
