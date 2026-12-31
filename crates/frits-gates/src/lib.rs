//! The pages that stand between, and the way past them.
//!
//! A consent gate is a page that is not the page: it holds the callback the site would have been
//! handed once a reader has agreed, and the panel that would normally be clicked is drawn by a
//! script this engine does not run. Both shells want the page behind the gate rather than the gate —
//! the window in `frits-browser` and the command line in `frits-cli` — so which gates exist, and where
//! each of them leads, is written down here once rather than once per shell and drifting apart.
//!
//! What is *done* about a gate is each shell's own: the command line asks for the callback and
//! prints what it landed on, the window navigates there and repaints. Only the reading of a gate is
//! shared, because reading it two ways is the part that would go wrong.

use frits_core::dom::{Document, NodeId};
use frits_net::Url;

/// The gate `url` is standing on, by name, when it is one frits knows how to walk through.
///
/// Recognised by host rather than by what the page says about itself, because the page's own wording
/// is written by a script from another domain and a reader should not have to know that to get a
/// straight answer. Every name here is a consent platform rather than a publisher: the publishers
/// change, the platforms the publishers rent are the stable part.
pub fn gate_of(url: &str) -> Option<&'static str> {
    let host = Url::parse(url).ok()?.host_str().to_ascii_lowercase();
    match host.as_str() {
        "myprivacy.dpgmedia.nl" | "myprivacy.dpgmedia.com" | "myprivacy.dpgmedia.net" => {
            Some("the DPG Media privacy gate")
        }
        _ => None,
    }
}

/// The address the gate standing at `url` hands back to, read out of the document `doc`.
///
/// Both places it can be are looked at, because the two are the same address: a link the panel drew,
/// or the callback the gate's own script was handed and would have been sent there. The script form
/// is the one that survives a gate whose panel never got drawn, which is the usual case here.
pub fn callback_to(doc: &Document, url: &Url) -> Option<String> {
    let root = doc.html_root().unwrap_or(NodeId::ROOT);
    let href = doc.lookup("href");
    for id in doc.descendants(root) {
        if tag_of(doc, id) != "a" {
            continue;
        }
        let Some(raw) = href.and_then(|name| doc.attr(id, name)) else {
            continue;
        };
        let Some(target) = callback_target(raw, url) else {
            continue;
        };
        return Some(target.serialize());
    }
    for id in doc.descendants(root) {
        if tag_of(doc, id) != "script" {
            continue;
        }
        let Some(found) = encoded_call(&doc.text_content(id)) else {
            continue;
        };
        if callback_target(&found, url).is_some() {
            return Some(found);
        }
    }
    None
}

/// The address inside the first `decodeURIComponent('…')` in `text`, decoded.
///
/// Read a callback only when it names one of the addresses a privacy gate actually uses.
/// Checking the parsed path, rather than searching the whole string, keeps a lookalike such as
/// `/privacy-gate/acceptance` or a callback mentioned in an unrelated query from being walked.
fn callback_target(raw: &str, base: &Url) -> Option<Url> {
    let target = Url::parse_relative(raw, Some(base)).ok()?;
    if target.user.is_some()
        || target.password.is_some()
        || !matches!(target.scheme.as_str(), "http" | "https" | "file")
    {
        return None;
    }
    let path = target.path.as_str();
    (path == "/privacy-gate/accept"
        || path == "/privacy-gate/store/"
        || path.contains("privacygate-confirm"))
    .then_some(target)
}

/// A gate hands its callback over percent-encoded and lets the page decode it, which is how the
/// address is written down rather than how it is meant to be read.
fn encoded_call(text: &str) -> Option<String> {
    let open = text.find("decodeURIComponent('")? + "decodeURIComponent('".len();
    let close = text[open..].find("')")? + open;
    Some(percent_decode(&text[open..close]))
}

/// `%3A` back to `:`, which is all a percent-encoded address needs to come back.
///
/// Bytes that are not a `%` escape are copied through as they stand, so a document that wrote one
/// literally still gets the address it meant.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit();
        if escape {
            if let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The tag name, as the source wrote it.
fn tag_of(doc: &Document, node: NodeId) -> &str {
    doc.tag_of(node).map_or("", |atom| doc.atom(atom))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gate that got as far as drawing its panel: the callback is the `href` the panel's own
    /// button would have asked for, and the address it carries is the reader's destination.
    const PANEL: &str = r#"<!doctype html><title>Privacygate</title>
<body><a href="privacygate-confirm.html?redirectUri=%2Fnieuws">Akkoord</a>"#;

    /// The same gate with the panel never drawn — the usual case here, since the panel is drawn by
    /// a script this engine does not run. The callback survives as the argument the gate's own
    /// script was handed, whole and percent-encoded.
    const SCRIPTED: &str = r#"<!doctype html><title>Privacygate</title>
<body><script>var r = decodeURIComponent('%2Fprivacygate-confirm%3FredirectUri%3D%2Fnieuws%2F255744');</script>"#;

    /// A gate standing in front of nothing it can hand back: no panel's link and no script's
    /// callback, so there is no address to ask for.
    const BARE: &str = "<!doctype html><title>Privacygate</title><body><p>een moment</p>";

    /// Where a gate stands, and what the callbacks in these fixtures are written relative to — the
    /// way a real gate's are. Read through the engine's own parser, so what these tests find is what
    /// a gate finds rather than a second reading of the same markup kept in step with it.
    const HERE: &str = "https://myprivacy.dpgmedia.net/privacygate";

    fn at_gate(html: &str) -> Option<String> {
        let url = Url::parse(HERE).expect("a gate stands at an address");
        callback_to(&frits_html::parse(html).doc, &url)
    }

    /// A site behind the DPG Media gate is named by the host that runs it, and the list is a
    /// property of this engine rather than of any one page — which is what lets the check run before
    /// a single byte of the gate arrives, and lets a site nobody listed keep the gate it asked for.
    #[test]
    fn a_gate_is_recognised_by_the_host_that_runs_it() {
        const GATE: &str = "the DPG Media privacy gate";
        for host in [
            "https://myprivacy.dpgmedia.net/privacygate",
            "https://myprivacy.dpgmedia.nl/privacygate",
            "https://myprivacy.dpgmedia.com/privacygate",
        ] {
            assert_eq!(gate_of(host), Some(GATE), "{host} is a gate");
        }
        // The publisher is not the platform: a page on the site itself is never a gate, whoever it
        // belongs to, and an address that is not one is left exactly as it was handed over.
        assert_eq!(gate_of("https://www.tweakers.net/nieuws"), None);
        assert_eq!(gate_of("https://example.com/privacygate"), None);
        assert_eq!(gate_of("not a url at all"), None);
        assert_eq!(gate_of(""), None);
        // A host that only looks like the gate is not the gate: the whole host has to be the one
        // named, not a label of it. A site parked one label further out, or wearing the gate's name
        // as a userinfo in front of an `@`, would otherwise have its own callback walked through by
        // an engine that meant to serve the platform — and the page it landed on would be the
        // attacker's choosing rather than the site's.
        assert_eq!(gate_of("https://myprivacy.dpgmedia.nl.evil.test/"), None);
        assert_eq!(
            gate_of("https://myprivacy.dpgmedia.nl.attacker.test/x"),
            None
        );
        assert_eq!(gate_of("https://notmyprivacy.dpgmedia.nl/"), None);
        assert_eq!(gate_of("https://myprivacy.dpgmedia.nl@evil.test/"), None);
        // A host is case-insensitive, so a gate spelled in any case is still the gate.
        assert_eq!(
            gate_of("https://MYPRIVACY.dpgmedia.NL/privacygate"),
            Some(GATE)
        );
    }

    /// The address inside the first `decodeURIComponent('…')`, decoded — the form a gate uses when the
    /// panel never got drawn and the callback only exists as an argument to a script that will not run.
    #[test]
    fn a_callback_handed_to_a_script_is_read_out_of_it() {
        assert_eq!(
            encoded_call(
                "location='/privacygate-confirm?redirectUri=' + decodeURIComponent('%2Fnieuws');"
            ),
            Some("/nieuws".into())
        );
        assert_eq!(encoded_call("nothing here"), None);
        // A call with nothing to decode still yields the empty address rather than a guess.
        assert_eq!(encoded_call("decodeURIComponent('')"), Some(String::new()));
    }

    /// `%2F` back to `/`, which is all a percent-encoded address needs to come back. Bytes that are
    /// not an escape are copied through as they stand, so a document that wrote one literally still
    /// gets the address it meant.
    #[test]
    fn a_percent_encoded_address_is_read_back_as_the_address_it_was() {
        assert_eq!(percent_decode("%2F"), "/");
        assert_eq!(percent_decode("%2Fnieuws%2F255744"), "/nieuws/255744");
        assert_eq!(percent_decode("%3A%2F%2F"), "://");
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("trailing%"), "trailing%");
        assert_eq!(percent_decode(""), "");
    }

    /// The link the panel drew, resolved the way a click would resolve it. A gate that got as far as
    /// drawing its panel leaves the callback as an `href`, and that is the address handed back.
    #[test]
    fn a_gate_that_drew_its_panel_hands_back_the_link_it_made() {
        let found = at_gate(PANEL).expect("the panel's link is the callback");
        assert!(
            found.ends_with("/privacygate-confirm.html?redirectUri=%2Fnieuws"),
            "resolved against the gate rather than read raw: {found}"
        );
    }

    /// The callback a script was handed, which is the form that survives a panel that never got
    /// drawn — the usual case, and the one the link alone cannot answer for.
    #[test]
    fn a_gate_whose_panel_never_got_drawn_hands_its_callback_to_a_script() {
        assert_eq!(
            at_gate(SCRIPTED).as_deref(),
            Some("/privacygate-confirm?redirectUri=/nieuws/255744"),
            "decoded out of the call the script was handed"
        );
    }

    /// A gate with no callback in it cannot be walked through, and the page it is standing in front
    /// of is the honest answer: the gate is what there is.
    #[test]
    fn a_gate_with_no_callback_in_it_is_left_standing() {
        assert_eq!(at_gate(BARE), None);
    }
    /// NU.nl's current gate does not use the old `privacygate-confirm` spelling. Its script
    /// decodes an absolute callback and keeps the receiver's encoded query as part of the URL.
    #[test]
    fn nu_gate_callback_is_read_with_its_query() {
        const NU: &str = r#"<!doctype html><title>Privacygate</title>
            <script>const callbackUrl = new URL(decodeURIComponent('https%3A%2F%2Fwww.nu.nl%2Fprivacy-gate%2Faccept%3FredirectUri%3D%252F%26authId%3D1b1bc1b3-1ac1-4e41-97f5-b43b55bad70c'))</script>"#;
        assert_eq!(
            at_gate(NU).as_deref(),
            Some("https://www.nu.nl/privacy-gate/accept?redirectUri=%2F&authId=1b1bc1b3-1ac1-4e41-97f5-b43b55bad70c")
        );
    }

    /// Tweakers' current gate uses the same script form, but stores consent at a new endpoint.
    #[test]
    fn tweakers_gate_store_callback_is_read_with_its_query() {
        const GATE: &str = r#"<!doctype html><title>Privacygate</title>
            <script>const callbackUrl = new URL(decodeURIComponent('https%3A%2F%2Ftweakers.net%2Fprivacy-gate%2Fstore%2F%3FreturnUrl%3Dabc%257Chttps%253A%252F%252Ftweakers.net%252F%26authId%3Dtest'))</script>"#;
        assert_eq!(
            at_gate(GATE).as_deref(),
            Some("https://tweakers.net/privacy-gate/store/?returnUrl=abc%7Chttps%3A%2F%2Ftweakers.net%2F&authId=test")
        );
    }

    /// The endpoint match is deliberately exact for the new spelling. A longer path, a non-HTTP
    /// scheme, or credentials in the URL is not a callback that should be followed automatically.
    #[test]
    fn callback_lookalikes_and_malformed_targets_are_not_followed() {
        for raw in [
            "https://www.nu.nl/privacy-gate/acceptance?authId=x",
            "https://www.nu.nl/privacy-gate/accept.evil?authId=x",
            "https://www.nu.nl/privacy-gate/store/acceptance?authId=x",
            "https://www.nu.nl/privacy-gate/store.evil?authId=x",
            "https://user@www.nu.nl/privacy-gate/accept?authId=x",
            "javascript:https://www.nu.nl/privacy-gate/accept?authId=x",
        ] {
            let encoded = raw
                .bytes()
                .map(|byte| format!("%{byte:02X}"))
                .collect::<String>();
            let html = format!("<!doctype html><script>decodeURIComponent('{encoded}')</script>");
            assert_eq!(at_gate(&html), None, "{raw} must not be followed");
        }
    }
}
