//! Development helper: parse every line of a case file and print the
//! serialised `<body>` so the output can be diffed against a reference
//! implementation. `cargo run -p frits-html --example dump -- cases.txt`.

use frits_html::{parse, serialize_fragment};

fn main() {
    let path = std::env::args().nth(1).expect("usage: dump <cases-file>");
    let src = std::fs::read_to_string(path).expect("read cases file");
    for line in src.lines() {
        if line.is_empty() {
            continue;
        }
        let r = parse(line);
        let body = r.body().expect("a body is always implied");
        println!("{line}\t{}", serialize_fragment(&r.doc, body));
    }
}
