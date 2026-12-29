//! Bounded XML request parsing and the multistatus/error output helpers.
use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use quick_xml::{NsReader, events::Event, name::ResolveResult};

pub(crate) const DAV_NS: &str = "DAV:";
pub(crate) const CARD_NS: &str = "urn:ietf:params:xml:ns:carddav";
pub(crate) const BODY_LIMIT: usize = 256 * 1024;
const DEPTH: usize = 15;
/// `part` bounds the elements held at once below one child of the root, when the children are handed over one by one.
struct Limits { body: usize, elements: usize, part: usize, attributes: usize, text: usize, hrefs: usize, namespaces: usize }
const REQUEST: Limits = Limits { body: BODY_LIMIT, elements: 4000, part: 4000, attributes: 2000, text: 1024, hrefs: 1000,
    namespaces: 32 };
/// Replies of an approved remote address book hold whole cards and up to one listing of a large book.
pub(crate) const REPLY_LIMIT: usize = 4 * 1024 * 1024;
const REPLY: Limits = Limits { body: REPLY_LIMIT, elements: 150_000, part: 1000, attributes: 150_000, text: 256 * 1024,
    hrefs: 12_000,
    // Some servers declare their namespaces again on every response or property.
    namespaces: 150_000 };
const ATTRIBUTES: usize = 8;
/// Everything in one start tag, with namespace declarations and prefixed attributes. The reader compares each one with
/// all before it, so this bound keeps the work proportional to the size of the document.
const DECLARED: usize = 16;
const ATTRIBUTE_BYTES: usize = 256;

/// One element of a request body: namespace, local name, unqualified attributes, children and text.
#[derive(Debug, Default)]
pub(crate) struct Element {
    pub(crate) ns: String,
    pub(crate) name: String,
    pub(crate) attrs: Vec<(String, String)>,
    pub(crate) children: Vec<Element>,
    pub(crate) text: String,
}

impl Element {
    pub(crate) fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }
    pub(crate) fn child(&self, ns: &str, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.is(ns, name))
    }
    pub(crate) fn all<'a>(
        &'a self,
        ns: &'a str,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |child| child.is(ns, name))
    }
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
    /// The (namespace, name) pairs of this element's children, as in a DAV:prop request.
    pub(crate) fn names(&self) -> Vec<(String, String)> {
        self.children
            .iter()
            .map(|child| (child.ns.clone(), child.name.clone()))
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum XmlError {
    TooLarge,
    Invalid,
}

fn name_ok(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn text(bytes: &[u8]) -> Result<&str, XmlError> {
    std::str::from_utf8(bytes).map_err(|_| XmlError::Invalid)
}

/// Parse a request body into one element tree. An empty body is `None`. Document type declarations, processing
/// instructions, undefined entities, unknown prefixes and anything beyond the fixed limits are refused.
pub(crate) fn parse(bytes: &[u8]) -> Result<Option<Element>, XmlError> {
    parse_within(bytes, &REQUEST, None)
}

/// The same strict parser for a multistatus reply received as a client. Each child of the root goes to `each` as soon
/// as it is complete and is not kept, so a reply never becomes one large tree. The returned root has no children. Until
/// it is returned, the rest of the reply can still turn out to be invalid.
pub(crate) fn parse_reply(bytes: &[u8], each: &mut dyn FnMut(Element)) -> Result<Option<Element>, XmlError> {
    parse_within(bytes, &REPLY, Some(each))
}

fn parse_within(bytes: &[u8], limits: &Limits, mut each: Option<&mut dyn FnMut(Element)>) -> Result<Option<Element>, XmlError> {
    use XmlError::Invalid;
    if bytes.len() > limits.body {
        return Err(XmlError::TooLarge);
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let mut reader = NsReader::from_reader(bytes);
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let (mut elements, mut part, mut attributes, mut hrefs, mut namespaces) = (0, 0, 0, 0, 0);
    let mut place = |mut element: Element, stack: &mut Vec<Element>, root: &mut Option<Element>, part: &mut usize| {
        // A tree of many small elements would otherwise hold several times its size in spare capacity.
        element.children.shrink_to_fit();
        element.attrs.shrink_to_fit();
        let below_root = stack.len() == 1;
        match (stack.last_mut(), &mut each) {
            (Some(_), Some(each)) if below_root => {
                each(element);
                *part = 0;
            }
            (Some(parent), _) => parent.children.push(element),
            (None, _) => *root = Some(element),
        }
    };
    fn append(stack: &mut [Element], value: &str, limit: usize) -> Result<(), XmlError> {
        match stack.last_mut() {
            None if value.trim().is_empty() => Ok(()),
            None => Err(Invalid),
            Some(top) if top.text.is_empty() && value.trim().is_empty() => Ok(()),
            Some(top) => {
                top.text.push_str(value);
                if top.text.len() > limit {
                    Err(Invalid)
                } else {
                    Ok(())
                }
            }
        }
    }
    loop {
        let (namespace, event) = reader.read_resolved_event().map_err(|_| Invalid)?;
        let namespace = match namespace {
            ResolveResult::Bound(value) => Some(text(value.as_ref())?.to_owned()),
            ResolveResult::Unbound => Some(String::new()),
            ResolveResult::Unknown(_) => None,
        };
        match event {
            Event::Start(ref node) | Event::Empty(ref node) => {
                elements += 1;
                part += 1;
                if root.is_some() || elements > limits.elements || part > limits.part || stack.len() >= DEPTH {
                    return Err(Invalid);
                }
                let name = text(node.local_name().into_inner())?.to_owned();
                if !name_ok(&name) {
                    return Err(Invalid);
                }
                let mut attrs = Vec::new();
                for (index, attribute) in node.attributes().enumerate() {
                    if index >= DECLARED {
                        return Err(Invalid);
                    }
                    let attribute = attribute.map_err(|_| Invalid)?;
                    if attribute.value.len() > ATTRIBUTE_BYTES {
                        return Err(Invalid);
                    }
                    if attribute.key.as_namespace_binding().is_some() {
                        namespaces += 1;
                        if namespaces > limits.namespaces {
                            return Err(Invalid);
                        }
                        continue;
                    }
                    let value = attribute
                        .unescape_value()
                        .map_err(|_| Invalid)?
                        .into_owned();
                    if attribute.key.prefix().is_none() {
                        attributes += 1;
                        attrs.push((
                            text(attribute.key.local_name().into_inner())?.to_owned(),
                            value,
                        ));
                    }
                    if attrs.len() > ATTRIBUTES || attributes > limits.attributes {
                        return Err(Invalid);
                    }
                }
                let element = Element {
                    ns: namespace.ok_or(Invalid)?,
                    name,
                    attrs,
                    ..Element::default()
                };
                if element.is(DAV_NS, "href") {
                    hrefs += 1;
                    if hrefs > limits.hrefs {
                        return Err(Invalid);
                    }
                }
                if matches!(event, Event::Empty(_)) {
                    place(element, &mut stack, &mut root, &mut part);
                } else {
                    stack.push(element);
                }
            }
            Event::End(_) => {
                let element = stack.pop().ok_or(Invalid)?;
                place(element, &mut stack, &mut root, &mut part);
            }
            Event::Text(value) => append(&mut stack, &value.decode().map_err(|_| Invalid)?, limits.text)?,
            Event::CData(value) => append(&mut stack, &value.decode().map_err(|_| Invalid)?, limits.text)?,
            Event::GeneralRef(value) => {
                let resolved = if value.is_char_ref() {
                    value
                        .resolve_char_ref()
                        .map_err(|_| Invalid)?
                        .ok_or(Invalid)?
                } else {
                    match value.decode().map_err(|_| Invalid)?.as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "apos" => '\'',
                        "quot" => '"',
                        _ => return Err(Invalid),
                    }
                };
                append(&mut stack, resolved.encode_utf8(&mut [0; 4]), limits.text)?;
            }
            Event::Decl(_) | Event::Comment(_) => {}
            Event::PI(_) | Event::DocType(_) => return Err(Invalid),
            Event::Eof => break,
        }
    }
    if !stack.is_empty() {
        return Err(Invalid);
    }
    root.map(Some).ok_or(Invalid)
}

pub(crate) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub(crate) fn href(path: &str) -> String {
    format!("<D:href>{}</D:href>", escape(path))
}

/// An element for any requested property name. DAV: and CardDAV names use the document prefixes; others declare
/// their namespace locally.
pub(crate) fn element(ns: &str, name: &str, content: &str) -> String {
    let (open, close) = match ns {
        DAV_NS => (format!("D:{name}"), format!("D:{name}")),
        CARD_NS => (format!("C:{name}"), format!("C:{name}")),
        "" => (format!("{name} xmlns=\"\""), name.to_owned()),
        _ => (
            format!("X:{name} xmlns:X=\"{}\"", escape(ns)),
            format!("X:{name}"),
        ),
    };
    if content.is_empty() {
        format!("<{open}/>")
    } else {
        format!("<{open}>{content}</{close}>")
    }
}

pub(crate) fn status_line(status: StatusCode) -> String {
    format!(
        "<D:status>HTTP/1.1 {} {}</D:status>",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    )
}

pub(crate) fn status_response(path: &str, status: StatusCode, error: Option<&str>) -> String {
    let error = error
        .map(|value| format!("<D:error>{value}</D:error>"))
        .unwrap_or_default();
    format!(
        "<D:response>{}{}{error}</D:response>",
        href(path),
        status_line(status)
    )
}

const XML: &str = "application/xml; charset=utf-8";
const NAMESPACES_DECLARED: &str = "xmlns:D=\"DAV:\" xmlns:C=\"urn:ietf:params:xml:ns:carddav\"";

pub(crate) fn multistatus(contents: &str) -> Response {
    (
        StatusCode::MULTI_STATUS,
        [(header::CONTENT_TYPE, XML)],
        format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus {NAMESPACES_DECLARED}>{contents}</D:multistatus>"),
    )
        .into_response()
}

/// Like multistatus, but the answer is streamed and its place in the memory budget is held until it has been sent.
pub(crate) fn multistatus_held(contents: String, slot: crate::capacity::Slot) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus {NAMESPACES_DECLARED}>{contents}</D:multistatus>"
    );
    (
        StatusCode::MULTI_STATUS,
        [(header::CONTENT_TYPE, XML)],
        crate::capacity::send(body.into_bytes(), slot),
    )
        .into_response()
}

/// A DAV:error body naming one precondition or postcondition.
pub(crate) fn error(status: StatusCode, condition: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, XML)],
        format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:error {NAMESPACES_DECLARED}>{condition}</D:error>"),
    )
        .into_response()
}

pub(crate) fn need_privileges(path: &str, privilege: &str) -> String {
    format!(
        "<D:need-privileges><D:resource>{}<D:privilege><D:{privilege}/></D:privilege></D:resource></D:need-privileges>",
        href(path)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invalid(body: &str) -> bool {
        parse(body.as_bytes()) == Err(XmlError::Invalid)
    }

    impl PartialEq for Element {
        fn eq(&self, other: &Self) -> bool {
            self.ns == other.ns && self.name == other.name
        }
    }

    #[test]
    fn xml_reply_may_declare_namespaces_on_every_response() {
        let one = "<response xmlns=\"DAV:\"><propstat><prop xmlns:C=\"urn:ietf:params:xml:ns:carddav\"><C:address-data/></prop></propstat></response>";
        let many = format!("<D:multistatus xmlns:D=\"DAV:\">{}</D:multistatus>", one.repeat(2000));
        let mut count = 0;
        let root = parse_reply(many.as_bytes(), &mut |part| if part.is(DAV_NS, "response") { count += 1 }).unwrap().unwrap();
        assert!(root.is(DAV_NS, "multistatus") && root.children.is_empty());
        assert_eq!(count, 2000);
        // A request keeps its small bound.
        assert!(invalid(&format!("<D:multistatus xmlns:D=\"DAV:\">{}</D:multistatus>", one.repeat(20))));
    }

    #[test]
    fn xml_reply_holds_one_bounded_response_at_a_time() {
        let read = |body: String| {
            let mut seen = 0;
            parse_reply(body.as_bytes(), &mut |_| seen += 1).map(|_| seen)
        };
        let response = |count: usize| format!("<response>{}</response>", "<a/>".repeat(count));
        assert_eq!(read(format!("<x>{}</x>", response(900).repeat(100))), Ok(100));
        assert_eq!(read(format!("<x>{}{}</x>", response(900), response(1000))), Err(XmlError::Invalid));
        // Many small nested elements cost far more memory than bytes.
        let nested = format!("{}{}", "<a>".repeat(12), "</a>".repeat(12)).repeat(6600);
        assert_eq!(read(format!("<x><response>{nested}</response></x>")), Err(XmlError::Invalid));
    }

    #[test]
    fn xml_bounds_the_attributes_of_a_request() {
        let body = |count: usize| format!("<x>{}</x>", "<y a='' b='' c='' d=''/>".repeat(count));
        assert!(parse(body(500).as_bytes()).is_ok());
        assert!(invalid(&body(501)));
    }

    #[test]
    fn xml_bounds_what_one_element_declares() {
        let element = |count: usize, one: fn(usize) -> String| format!("<x {}/>", (0..count).map(one).collect::<Vec<_>>().join(" "));
        let declared = |i| format!("xmlns:n{i}=\"u\"");
        assert!(parse_reply(element(DECLARED, declared).as_bytes(), &mut |_| {}).is_ok());
        // Attributes with a prefix are not kept, but they count.
        for one in [declared as fn(usize) -> String, |i| format!("xml:a{i}=\"v\"")] {
            for count in [DECLARED + 1, 60_000] {
                assert_eq!(parse_reply(element(count, one).as_bytes(), &mut |_| {}), Err(XmlError::Invalid));
            }
        }
    }

    #[test]
    fn xml_entities_and_cdata_are_text() {
        let tree = parse(b"<C:text-match xmlns:C=\"urn:ietf:params:xml:ns:carddav\">a &amp; b<![CDATA[ <c>]]>&#33;</C:text-match>")
            .unwrap()
            .unwrap();
        assert!(tree.is(CARD_NS, "text-match"));
        assert_eq!(tree.text, "a & b <c>!");
    }

    #[test]
    fn xml_names_keep_namespaces() {
        let tree = parse(b"<propfind xmlns=\"DAV:\" xmlns:A=\"urn:a\"><prop><A:getetag/><getetag/><x xmlns=\"\"/></prop></propfind>")
            .unwrap()
            .unwrap();
        let names = tree.child(DAV_NS, "prop").unwrap().names();
        assert_eq!(
            names,
            [
                ("urn:a".into(), "getetag".into()),
                ("DAV:".into(), "getetag".into()),
                ("".into(), "x".into())
            ]
        );
    }

    #[test]
    fn xml_refuses_hostile_documents() {
        assert!(invalid(
            "<!DOCTYPE x [<!ENTITY a \"aaaa\"><!ENTITY b \"&a;&a;\">]><x>&b;</x>"
        ));
        assert!(invalid(
            "<!DOCTYPE x [<!ENTITY a SYSTEM \"file:///etc/passwd\">]><x>&a;</x>"
        ));
        assert!(invalid("<x>&undefined;</x>"));
        assert!(invalid("<?pi data?><x/>"));
        assert!(invalid("<x/><y/>"));
        assert!(invalid("<x><y></x>"));
        assert!(invalid("<p:x/>"));
        assert!(invalid("text<x/>"));
        assert!(invalid(&format!("<x a=\"{}\"/>", "v".repeat(257))));
        assert!(invalid(&format!(
            "<x {}/>",
            (0..9)
                .map(|i| format!("a{i}=\"v\""))
                .collect::<Vec<_>>()
                .join(" ")
        )));
        assert!(invalid(&format!("<x>{}</x>", "t".repeat(1025))));
        assert!(parse(format!("<x>{}</x>", "t".repeat(1024)).as_bytes()).is_ok());
        assert!(invalid(&format!(
            "{}{}",
            "<x>".repeat(16),
            "</x>".repeat(16)
        )));
        assert!(parse(format!("{}{}", "<x>".repeat(15), "</x>".repeat(15)).as_bytes()).is_ok());
        assert!(invalid(&format!("<x>{}</x>", "<y/>".repeat(4000))));
        assert!(invalid(&format!(
            "<x xmlns=\"DAV:\">{}</x>",
            "<href>a</href>".repeat(1001)
        )));
        assert_eq!(parse(&vec![b' '; BODY_LIMIT + 1]), Err(XmlError::TooLarge));
        assert!(parse(b"").unwrap().is_none());
    }

    #[test]
    fn xml_whitespace_between_children_is_not_text() {
        let body = format!("<x xmlns=\"DAV:\">{}</x>", "\n  <href>a</href>".repeat(900));
        assert_eq!(parse(body.as_bytes()).unwrap().unwrap().children.len(), 900);
    }
}
