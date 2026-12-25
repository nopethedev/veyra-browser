//! DOM, CSSOM and window bindings exposed to Veyra's JavaScript engine.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use veyra_common::Point;
use veyra_dom::{Document, NodeId, NodeType};
use veyra_js::{Interp, JsError, ObjRef, Value};
use veyra_js::value::{array_values, define, define_accessor, define_with, new_object, own_prop, ObjKind, Prop};

use crate::dom_api;
use crate::event_api;
use crate::state::{DomState, Observer};
use crate::style_api;

pub fn install(it: &mut Interp, state: Rc<RefCell<DomState>>) {
    let root = state.borrow().doc.root;
    let document = wrap(it, &state, root);
    it.set_global("document", document.clone());
    crate::worker::install(it, state.clone());

    // Window named properties: `<div id=nav>` is `window.nav` and the bare
    // global `nav` when no script defined that name (HTML §7.2.2.3; old pages
    // and many inline handlers use it). `name` counts on a, embed, form,
    // frame, iframe, img and object. The index is rebuilt only after the DOM
    // changed, because feature checks like `window.jQuery` miss often.
    let st = state.clone();
    let index: Rc<RefCell<(u64, HashMap<String, NodeId>)>> = Rc::new(RefCell::new((u64::MAX, HashMap::new())));
    it.named_global = Some(Rc::new(move |it: &mut Interp, name: &str| {
        if name.is_empty() {
            return None;
        }
        let node = {
            let s = st.borrow();
            let mut idx = index.borrow_mut();
            if idx.0 != s.mutation_seq {
                let mut map: HashMap<String, NodeId> = HashMap::new();
                for n in s.doc.elements_in_document_order() {
                    if let Some(id) = s.doc.attr(n, "id").filter(|v| !v.is_empty()) {
                        map.entry(id.to_string()).or_insert(n);
                    }
                    if matches!(s.doc.tag_name(n), "a" | "embed" | "form" | "frame" | "iframe" | "img" | "object") {
                        if let Some(nm) = s.doc.attr(n, "name").filter(|v| !v.is_empty()) {
                            map.entry(nm.to_string()).or_insert(n);
                        }
                    }
                }
                *idx = (s.mutation_seq, map);
            }
            idx.1.get(name).copied()
        }?;
        Some(wrap(it, &st, node))
    }));

    let st = state.clone();
    it.set_global(
        "__veyraUnhandledRejection",
        it.native("__veyraUnhandledRejection", 1, move |it, _, args| {
            let event = it.object();
            if let Some(e) = event.as_object() {
                define(e, "type", Value::string("unhandledrejection"));
                define(e, "reason", arg(&args, 0));
                define(e, "promise", Value::Null);
                define(e, "cancelable", Value::Bool(true));
                define(e, "bubbles", Value::Bool(false));
            }
            let _ = event_api::dispatch_event_object(
                it,
                &st,
                crate::state::WINDOW,
                "unhandledrejection",
                Some(event),
            );
            Ok(Value::Undefined)
        }),
    );

    // Constructable stylesheets: the text lives in a shared cell so repeated
    // `replace`/`replaceSync` calls overwrite the previous value in place.
    let st_sheet = state.clone();
    it.set_global(
        "CSSStyleSheet",
        it.native("CSSStyleSheet", 0, move |it, _, _| {
            let sheet = it.object();
            if let Some(obj) = sheet.as_object().cloned() {
                let text = Rc::new(RefCell::new(String::new()));
                let slots: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
                for name in ["replace", "replaceSync"] {
                    let cell = text.clone();
                    let slots = slots.clone();
                    let st = st_sheet.clone();
                    define(
                        &obj,
                        name,
                        it.native(name, 1, move |it, _, args| {
                            let css = args
                                .first()
                                .map(|v| it.to_string(v))
                                .transpose()?
                                .unwrap_or_default();
                            *cell.borrow_mut() = css.clone();
                            let mut s = st.borrow_mut();
                            for idx in slots.borrow().iter() {
                                if let Some(entry) = s.adopted_sheets.get_mut(*idx) {
                                    entry.1 = css.clone();
                                }
                            }
                            s.mark_dirty();
                            Ok(Value::Undefined)
                        }),
                    );
                }
                let cell = text.clone();
                define_accessor(
                    &obj,
                    "text",
                    Some(it.native("get text", 0, move |_, _, _| {
                        Ok(Value::string(cell.borrow().clone()))
                    })),
                    None,
                    false,
                );
                let clear = slots.clone();
                define(
                    &obj,
                    "__veyraReset",
                    it.native("__veyraReset", 0, move |_, _, _| {
                        clear.borrow_mut().clear();
                        Ok(Value::Undefined)
                    }),
                );
                // CSSOM rule editing. React's style injection (`<style>` with a
                // constructable sheet) calls `insertRule` before the first
                // render commits, so a missing method stops hydration with
                // "t.insertRule is not a function".
                for (name, return_index) in [("insertRule", true), ("addRule", false)] {
                    let cell = text.clone();
                    let slots = slots.clone();
                    let st = st_sheet.clone();
                    define(
                        &obj,
                        name,
                        it.native(name, 2, move |it, _, args| {
                            let rule = args
                                .first()
                                .map(|v| it.to_string(v))
                                .transpose()?
                                .unwrap_or_default();
                            let mut rules = split_css_rules(&cell.borrow());
                            let index = match args.get(1).map(|v| v.to_number()) {
                                Some(n) if n >= 0.0 && (n as usize) <= rules.len() => n as usize,
                                _ => rules.len(),
                            };
                            rules.insert(index, rule.trim().to_string());
                            let css = rules.join("\n");
                            *cell.borrow_mut() = css.clone();
                            let mut s = st.borrow_mut();
                            for idx in slots.borrow().iter() {
                                if let Some(entry) = s.adopted_sheets.get_mut(*idx) {
                                    entry.1 = css.clone();
                                }
                            }
                            s.mark_dirty();
                            Ok(Value::Number(if return_index { index as f64 } else { 0.0 }))
                        }),
                    );
                }
                let cell = text.clone();
                let delete_slots = slots.clone();
                let st = st_sheet.clone();
                define(
                    &obj,
                    "deleteRule",
                    it.native("deleteRule", 1, move |_it, _, args| {
                        let mut rules = split_css_rules(&cell.borrow());
                        let index = arg(&args, 0).to_number() as usize;
                        if index < rules.len() {
                            rules.remove(index);
                        }
                        let css = rules.join("\n");
                        *cell.borrow_mut() = css.clone();
                        let mut s = st.borrow_mut();
                        for idx in delete_slots.borrow().iter() {
                            if let Some(entry) = s.adopted_sheets.get_mut(*idx) {
                                entry.1 = css.clone();
                            }
                        }
                        s.mark_dirty();
                        Ok(Value::Undefined)
                    }),
                );
                let cell = text.clone();
                define_accessor(
                    &obj,
                    "cssRules",
                    Some(it.native("get cssRules", 0, move |it, _, _| {
                        let rules: Vec<Value> = split_css_rules(&cell.borrow())
                            .into_iter()
                            .map(|css_text| {
                                let rule = it.object();
                                if let Some(o) = rule.as_object() {
                                    define(o, "cssText", Value::string(css_text));
                                }
                                rule
                            })
                            .collect();
                        Ok(it.array_from(rules))
                    })),
                    None,
                    false,
                );
                let add = slots.clone();
                define(
                    &obj,
                    "__veyraAdopt",
                    it.native("__veyraAdopt", 1, move |_, _, args| {
                        if let Some(Value::Number(n)) = args.first() {
                            add.borrow_mut().push(*n as usize);
                        }
                        Ok(Value::Undefined)
                    }),
                );
            }
            Ok(sheet)
        }),
    );

    // `new Image()` is how scripts preload images and beacons.
    let st = state.clone();
    // Blob is used for feature detection and for measuring serialised bodies;
    // pages only need its size/type surface in this engine.
    install_blob(it);
    // Shared blob: URL registry: pages and dedicated workers read the same
    // bytes, and revoke removes them for both sides.
    it.set_global("__veyraBlobUrlPut", it.native("__veyraBlobUrlPut", 3, |it, _, args| {
        let url = it.to_string(&arg(&args, 0)).unwrap_or_default();
        let bytes = veyra_js::typed::buffer_source_bytes(&arg(&args, 1)).unwrap_or_default();
        let mime = if args.len() > 2 { it.to_string(&arg(&args, 2)).unwrap_or_default() } else { String::new() };
        Ok(Value::Bool(it.host.blob_url_put(&url, &bytes, &mime)))
    }));
    it.set_global("__veyraBlobUrlGet", it.native("__veyraBlobUrlGet", 1, |it, _, args| {
        let url = it.to_string(&arg(&args, 0)).unwrap_or_default();
        Ok(match it.host.blob_url_get(&url) {
            Some((bytes, _)) => veyra_js::typed::uint8_array(it, bytes),
            None => Value::Undefined,
        })
    }));
    it.set_global("__veyraBlobUrlType", it.native("__veyraBlobUrlType", 1, |it, _, args| {
        let url = it.to_string(&arg(&args, 0)).unwrap_or_default();
        Ok(match it.host.blob_url_get(&url) {
            Some((_, mime)) => Value::string(mime),
            None => Value::Undefined,
        })
    }));
    it.set_global("__veyraBlobUrlRevoke", it.native("__veyraBlobUrlRevoke", 1, |it, _, args| {
        let url = it.to_string(&arg(&args, 0)).unwrap_or_default();
        it.host.blob_url_revoke(&url);
        Ok(Value::Undefined)
    }));
    crate::ws_api::install(it);
    crate::es_api::install(it);
    it.set_global(
        "Image",
        it.native("Image", 2, move |it, _, args| {
            let node = { st.borrow_mut().doc.create_element("img") };
            if let Some(w) = args.first().filter(|v| !v.is_undefined()) {
                let w = it.to_string(w)?;
                set_attribute(&st, node, "width", &w);
            }
            if let Some(h) = args.get(1).filter(|v| !v.is_undefined()) {
                let h = it.to_string(h)?;
                set_attribute(&st, node, "height", &h);
            }
            Ok(wrap(it, &st, node))
        }),
    );
    // CSSOM utility namespace used by framework event/class helpers.
    let css = it.object();
    if let Some(css_obj) = css.as_object().cloned() {
        define(
            &css_obj,
            "escape",
            it.native("escape", 1, |it, _, args| {
                let raw = it.to_string(&arg(&args, 0))?;
                let mut out = String::new();
                for (i, ch) in raw.chars().enumerate() {
                    match ch {
                        '\0' => out.push('\u{FFFD}'),
                        c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                            out.push_str(&format!("\\{:x} ", c as u32));
                        }
                        c if i == 0 && c.is_ascii_digit() => {
                            out.push_str(&format!("\\{:x} ", c as u32));
                        }
                        c if i == 1
                            && c.is_ascii_digit()
                            && raw.chars().next().map(|f| f == '-').unwrap_or(false) =>
                        {
                            out.push_str(&format!("\\{:x} ", c as u32));
                        }
                        c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => out.push(c),
                        c if (c as u32) >= 0x80 => out.push(c),
                        c => {
                            out.push('\\');
                            out.push(c);
                        }
                    }
                }
                Ok(Value::string(out))
            }),
        );
        // Answering `true` to everything made feature detection useless: a
        // page took a modern path Veyra could not render (such as `subgrid`).
        // `supports` reports what the style engine actually implements.
        define(
            &css_obj,
            "supports",
            it.native("supports", 2, |it, _, args| {
                let first = it.to_string(&arg(&args, 0))?;
                if args.len() >= 2 {
                    let value = it.to_string(&arg(&args, 1))?;
                    // `CSS.supports("selector", "&:hover")` asks about the
                    // selector engine, not a declaration.
                    if first.trim().eq_ignore_ascii_case("selector") {
                        return Ok(Value::Bool(css_supports_selector(&value)));
                    }
                    return Ok(Value::Bool(veyra_css::parser::supports_declaration(
                        &first, &value,
                    )));
                }
                let text = first.trim();
                if let Some(rest) = text.strip_prefix("selector(") {
                    return Ok(Value::Bool(css_supports_selector(
                        rest.trim_end_matches(')'),
                    )));
                }
                Ok(Value::Bool(veyra_css::parser::supports_condition(text)))
            }),
        );
    }
    it.set_global("CSS", css);

    let xhr_ctor = it.native("XMLHttpRequest", 0, |it, _, _| Ok(make_xhr(it)));
    if let Some(o) = xhr_ctor.as_object() {
        define(o, "prototype", it.object());
    }
    it.set_global("XMLHttpRequest", xhr_ctor);
    // The transport under the prelude's XMLHttpRequest: one blocking HTTP
    // exchange. `headers` is an array of [name, value] pairs; the result has
    // status, final URL, raw header lines, the text and the raw bytes. A
    // network failure throws.
    let http = it.native("__veyraHttp", 5, |it, _, args| {
        let method = it.to_string(&arg(&args, 0))?.to_string();
        let url = it.to_string(&arg(&args, 1))?.to_string();
        let mut headers = Vec::new();
        for pair in array_values(&arg(&args, 2)).unwrap_or_default() {
            let kv = array_values(&pair).unwrap_or_default();
            if kv.len() == 2 {
                headers.push((it.to_string(&kv[0])?.to_string(), it.to_string(&kv[1])?.to_string()));
            }
        }
        let body = match args.get(3).filter(|v| !v.is_nullish()) {
            Some(v) => Some(it.request_body_bytes(v)?),
            None => None,
        };
        let credentials = if args.get(4).map(|v| v.truthy()).unwrap_or(false) {
            "include"
        } else {
            "same-origin"
        };
        let resp = it
            .host
            .fetch(&method, &url, &headers, body.as_deref(), "follow", "cors", credentials)
            .map_err(JsError::type_error)?;
        let mut header_text = String::new();
        for (k, v) in &resp.headers {
            header_text.push_str(k);
            header_text.push_str(": ");
            header_text.push_str(v);
            header_text.push_str("\r\n");
        }
        let bytes = veyra_js::typed::uint8_array(it, resp.bytes.as_ref().clone());
        let out = it.object();
        if let Some(o) = out.as_object() {
            define(o, "status", Value::Number(resp.status as f64));
            define(o, "url", Value::string(if resp.url.is_empty() { url } else { resp.url.clone() }));
            define(o, "headers", Value::string(header_text));
            define(o, "text", Value::string(resp.body));
            define(o, "bytes", bytes);
        }
        Ok(out)
    });
    define_with(&it.global.clone(), "__veyraHttp", http, true, false, true);
    // Profile-backed IndexedDB records. The JS side serialises a database and
    // these read/write one file per origin+database; a host without a profile
    // directory returns null and IndexedDB stays session-only.
    let idb_load = it.native("__veyraIdbLoad", 1, |it, _, args| {
        let key = it.to_string(&arg(&args, 0))?.to_string();
        Ok(match it.host.storage_load(&key) {
            Some(value) => Value::string(value),
            None => Value::Null,
        })
    });
    define_with(&it.global.clone(), "__veyraIdbLoad", idb_load, true, false, true);
    let idb_save = it.native("__veyraIdbSave", 2, |it, _, args| {
        let key = it.to_string(&arg(&args, 0))?.to_string();
        let value = it.to_string(&arg(&args, 1))?.to_string();
        it.host.storage_save(&key, &value);
        Ok(Value::Undefined)
    });
    define_with(&it.global.clone(), "__veyraIdbSave", idb_save, true, false, true);
    let idb_delete = it.native("__veyraIdbDelete", 1, |it, _, args| {
        let key = it.to_string(&arg(&args, 0))?.to_string();
        it.host.storage_delete(&key);
        Ok(Value::Undefined)
    });
    define_with(&it.global.clone(), "__veyraIdbDelete", idb_delete, true, false, true);

    // Element/HTML* constructors. Pages feature-detect these and older
    // polyfills patch their prototypes, so the names must exist even though
    // layout objects are plain wrappers rather than class instances.
    for (name, tag) in [
        ("Element", "div"),
        ("HTMLElement", "div"),
        ("HTMLDivElement", "div"),
        ("HTMLSpanElement", "span"),
        ("HTMLParagraphElement", "p"),
        ("HTMLHeadingElement", "h1"),
        ("HTMLAnchorElement", "a"),
        ("HTMLImageElement", "img"),
        ("HTMLInputElement", "input"),
        ("HTMLFormElement", "form"),
        ("HTMLButtonElement", "button"),
        ("HTMLCanvasElement", "canvas"),
        ("HTMLBodyElement", "body"),
        ("HTMLHeadElement", "head"),
        ("HTMLHtmlElement", "html"),
        ("HTMLScriptElement", "script"),
        ("HTMLStyleElement", "style"),
        ("HTMLTemplateElement", "template"),
        ("HTMLTextAreaElement", "textarea"),
        ("HTMLSelectElement", "select"),
        ("HTMLOptionElement", "option"),
        ("HTMLOptGroupElement", "optgroup"),
        ("HTMLDataListElement", "datalist"),
        ("HTMLLabelElement", "label"),
        ("HTMLFieldSetElement", "fieldset"),
        ("HTMLLegendElement", "legend"),
        ("HTMLOutputElement", "output"),
        ("HTMLProgressElement", "progress"),
        ("HTMLMeterElement", "meter"),
        ("HTMLUListElement", "ul"),
        ("HTMLOListElement", "ol"),
        ("HTMLLIElement", "li"),
        ("HTMLDListElement", "dl"),
        ("HTMLMenuElement", "menu"),
        ("HTMLQuoteElement", "blockquote"),
        ("HTMLPreElement", "pre"),
        ("HTMLBRElement", "br"),
        ("HTMLHRElement", "hr"),
        ("HTMLTableElement", "table"),
        ("HTMLTableCaptionElement", "caption"),
        ("HTMLTableColElement", "col"),
        ("HTMLTableSectionElement", "tbody"),
        ("HTMLTableRowElement", "tr"),
        ("HTMLTableCellElement", "td"),
        ("HTMLMediaElement", "video"),
        ("HTMLVideoElement", "video"),
        ("HTMLAudioElement", "audio"),
        ("HTMLSourceElement", "source"),
        ("HTMLTrackElement", "track"),
        ("HTMLPictureElement", "picture"),
        ("HTMLIFrameElement", "iframe"),
        ("HTMLObjectElement", "object"),
        ("HTMLParamElement", "param"),
        ("HTMLEmbedElement", "embed"),
        ("HTMLMapElement", "map"),
        ("HTMLAreaElement", "area"),
        ("HTMLMetaElement", "meta"),
        ("HTMLLinkElement", "link"),
        ("HTMLTitleElement", "title"),
        ("HTMLBaseElement", "base"),
        ("HTMLDialogElement", "dialog"),
        ("HTMLDetailsElement", "details"),
        ("HTMLSlotElement", "slot"),
        ("HTMLModElement", "ins"),
        ("HTMLTimeElement", "time"),
        ("HTMLDataElement", "data"),
        ("HTMLFrameSetElement", "frameset"),
        ("HTMLFrameElement", "frame"),
        ("HTMLDirectoryElement", "dir"),
        ("HTMLFontElement", "font"),
        ("HTMLMarqueeElement", "marquee"),
        ("SVGElement", "svg"),
        ("HTMLUnknownElement", "div"),
    ] {
        let proto = it.object();
        let st = state.clone();
        let ctor = it.native(name, 0, move |it, this, _| {
            // `super()` in a custom element constructor must initialize the
            // element that is already being upgraded, not manufacture a second
            // detached element. Polyfills sometimes insert their own
            // `HTMLElement` subclass in the chain, so the receiver the engine
            // sees here may be a wrapper the polyfill rebuilt rather than the
            // element itself; the in-progress upgrade is the authority.
            if let Some(constructing) = st.borrow().constructing_element.clone() {
                return Ok(constructing);
            }
            if let Some(obj) = this.as_object() {
                if obj.borrow().props.contains_key("__node") {
                    return Ok(this);
                }
            }
            let node = { st.borrow_mut().doc.create_element(tag) };
            Ok(wrap(it, &st, node))
        });
        if let Some(o) = ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        {
            let mut s = state.borrow_mut();
            s.interface_protos.insert(name.to_string(), proto.clone());
            // Prefer the specific HTML*Element prototype for each tag; generic
            // Element/HTMLElement entries above must not win this lookup.
            if name.starts_with("HTML") && name != "HTMLUnknownElement" && name != "HTMLElement" {
                s.element_protos.entry(tag.to_string()).or_insert(proto.clone());
            }
        }
        it.set_global(name, ctor);
    }
    // Several tags share one interface; each tag still needs that interface's
    // prototype so `instanceof` and prototype patches apply to every variant.
    for (tag, interface) in [
        ("h2", "HTMLHeadingElement"),
        ("h3", "HTMLHeadingElement"),
        ("h4", "HTMLHeadingElement"),
        ("h5", "HTMLHeadingElement"),
        ("h6", "HTMLHeadingElement"),
        ("thead", "HTMLTableSectionElement"),
        ("tfoot", "HTMLTableSectionElement"),
        ("colgroup", "HTMLTableColElement"),
        ("th", "HTMLTableCellElement"),
        ("listing", "HTMLPreElement"),
        ("xmp", "HTMLPreElement"),
        ("del", "HTMLModElement"),
        ("q", "HTMLQuoteElement"),
    ] {
        let proto = state.borrow().interface_protos.get(interface).cloned();
        if let Some(proto) = proto {
            state
                .borrow_mut()
                .element_protos
                .entry(tag.to_string())
                .or_insert(proto);
        }
    }
    // Interface constructors that feature-detection code reads from before
    // any instance exists. They need a prototype object just like V8's DOM
    // bindings; the instance methods themselves live on each node wrapper.
    let mut window_proto = None;
    for name in [
        "EventTarget",
        "CharacterData",
        "CDATASection",
        "ProcessingInstruction",
        "DocumentType",
        "HTMLSlotElement",
        "ShadowRoot",
        "Window",
        "Range",
        "Selection",
    ] {
        let proto = it.object();
        // A base constructor initializes the receiver that `new`/`super()`
        // allocated; returning a fresh object here would drop `new.target`'s
        // prototype, so `class X extends EventTarget {}` produced instances
        // without X.prototype and without its methods.
        let ctor = it.native(name, 0, |it, this, _| {
            if this.as_object().is_some() {
                Ok(this)
            } else {
                Ok(it.object())
            }
        });
        if let Some(o) = ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        if name == "Window" {
            window_proto = proto.as_object().cloned();
        }
        {
            // The feature-detection constructor replaces the prototype object
            // created earlier. Keep the tag -> prototype table pointing at the
            // linked interface, or dynamically created elements (notably
            // <slot>) fall back to Object.prototype and miss all Node APIs.
            let mut s = state.borrow_mut();
            if name == "HTMLSlotElement" {
                s.element_protos.insert("slot".into(), proto.clone());
            }
            s.interface_protos.insert(name.to_string(), proto.clone());
        }
        it.set_global(name, ctor);
    }
    {
        let st = state.clone();
        let text_ctor = it.native("Text", 1, move |it, _, args| {
            let text = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let node = st.borrow_mut().doc.alloc(NodeType::Text(text));
            Ok(wrap(it, &st, node))
        });
        let proto = it.object();
        if let Some(o) = text_ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        state.borrow_mut().interface_protos.insert("Text".into(), proto);
        it.set_global("Text", text_ctor);
        let st = state.clone();
        let comment_ctor = it.native("Comment", 1, move |it, _, args| {
            let text = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let node = st.borrow_mut().doc.alloc(NodeType::Comment(text));
            Ok(wrap(it, &st, node))
        });
        let proto = it.object();
        if let Some(o) = comment_ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        state.borrow_mut().interface_protos.insert("Comment".into(), proto);
        it.set_global("Comment", comment_ctor);
        let st = state.clone();
        let fragment_ctor = it.native("DocumentFragment", 0, move |it, _, _| {
            let node = st.borrow_mut().doc.create_element("fragment");
            Ok(wrap(it, &st, node))
        });
        let proto = it.object();
        if let Some(o) = fragment_ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        state.borrow_mut().interface_protos.insert("DocumentFragment".into(), proto);
        it.set_global("DocumentFragment", fragment_ctor);
        let st = state.clone();
        let doc_ctor = it.native("Document", 0, move |it, _, _| {
            let root = st.borrow().doc.root;
            Ok(wrap(it, &st, root))
        });
        let proto = it.object();
        if let Some(o) = doc_ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        state.borrow_mut().interface_protos.insert("Document".into(), proto);
        it.set_global("Document", doc_ctor);
        let st2 = state.clone();
        let html_doc_ctor = it.native("HTMLDocument", 0, move |it, _, _| {
            let root = st2.borrow().doc.root;
            Ok(wrap(it, &st2, root))
        });
        let proto = it.object();
        if let Some(o) = html_doc_ctor.as_object() {
            define(o, "prototype", proto.clone());
        }
        state.borrow_mut().interface_protos.insert("HTMLDocument".into(), proto);
        it.set_global("HTMLDocument", html_doc_ctor);
    }

    install_dom_prototypes(it, &state);
    dom_api::install_prototype_methods(it, &state);
    crate::waapi_api::install(it, &state);
    crate::media_js::install(it, &state);
    refresh_wrapper_protos(it, &state);

    // DOM events. Dispatch only reads `type`, but page code constructs events
    // (and reads `detail`, `key`, coordinates) before dispatching them.
    for (name, extra) in [
        ("Event", ""),
        ("CustomEvent", "detail"),
        ("MouseEvent", "clientX,clientY,screenX,screenY,button,buttons"),
        ("KeyboardEvent", "key,code,keyCode,which,ctrlKey,shiftKey,altKey,metaKey,repeat"),
        ("FocusEvent", "relatedTarget"),
        ("InputEvent", "data,dataTransfer"),
        ("PointerEvent", "pointerId,pointerType,clientX,clientY"),
        ("UIEvent", "detail,view"),
        ("AnimationEvent", "animationName,elapsedTime,pseudoElement"),
        ("TransitionEvent", "propertyName,elapsedTime,pseudoElement"),
        ("ClipboardEvent", "clipboardData"),
        ("DragEvent", "dataTransfer"),
        ("WheelEvent", "deltaX,deltaY,deltaZ,deltaMode,clientX,clientY"),
        ("CompositionEvent", "data,locale"),
        ("TouchEvent", "touches,targetTouches,changedTouches,altKey,ctrlKey,metaKey,shiftKey"),
        ("ErrorEvent", "message,filename,lineno,colno,error"),
        ("MessageEvent", "data,origin,lastEventId,source,ports"),
        ("CloseEvent", "code,reason,wasClean"),
        ("ProgressEvent", "lengthComputable,loaded,total"),
        ("PopStateEvent", "state"),
        ("HashChangeEvent", "oldURL,newURL"),
        ("StorageEvent", "key,oldValue,newValue,url,storageArea"),
        ("PageTransitionEvent", "persisted"),
        ("BeforeUnloadEvent", "returnValue"),
        ("SubmitEvent", "submitter"),
        ("FormDataEvent", "formData"),
        ("PromiseRejectionEvent", "promise,reason"),
        ("MediaQueryListEvent", "matches,media"),
        ("SecurityPolicyViolationEvent", "blockedURI,violatedDirective,effectiveDirective"),
        ("WebGLContextEvent", "statusMessage"),
    ] {
        let kind = name.to_string();
        let extra_fields: Vec<&str> = if extra.is_empty() { Vec::new() } else { extra.split(',').collect() };
        let ctor = it.native(name, 1, move |it, this, args| {
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            let event_type = match args.first() {
                Some(v) if !v.is_undefined() => it.to_string(v)?,
                _ => String::new(),
            };
            let mut bubbles = false;
            let mut cancelable = false;
            let mut composed = false;
            if let Some(init) = args.get(1).and_then(|v| v.as_object()) {
                let iv = Value::Object(init.clone());
                bubbles = it.get_member(iv.clone(), "bubbles").map(|v| v.truthy()).unwrap_or(false);
                cancelable = it.get_member(iv.clone(), "cancelable").map(|v| v.truthy()).unwrap_or(false);
                composed = it.get_member(iv.clone(), "composed").map(|v| v.truthy()).unwrap_or(false);
                if let Some(o) = obj.as_object() {
                    for field in &extra_fields {
                        if let Ok(v) = it.get_member(iv.clone(), field) {
                            if !v.is_undefined() {
                                define(o, field, v);
                            }
                        }
                    }
                }
            }
            if let Some(o) = obj.as_object() {
                define(o, "type", Value::string(event_type));
                define(o, "bubbles", Value::Bool(bubbles));
                define(o, "cancelable", Value::Bool(cancelable));
                define(o, "composed", Value::Bool(composed));
                define(o, "defaultPrevented", Value::Bool(false));
                define(o, "isTrusted", Value::Bool(true));
                define(o, "target", Value::Null);
                define(o, "currentTarget", Value::Null);
                define(o, "timeStamp", Value::Number(0.0));
                define(o, "preventDefault", it.native("preventDefault", 0, |it, this, _| {
                    it.set_member(this, "defaultPrevented", Value::Bool(true))?;
                    Ok(Value::Undefined)
                }));
                define(o, "stopPropagation", it.native("stopPropagation", 0, |_, _, _| Ok(Value::Undefined)));
                define(o, "stopImmediatePropagation", it.native("stopImmediatePropagation", 0, |_, _, _| Ok(Value::Undefined)));
                define(o, "composedPath", it.native("composedPath", 0, |it, _, _| Ok(it.array_from(vec![]))));
            }
            let _ = &kind;
            Ok(obj)
        });
        if let Some(o) = ctor.as_object() {
            define(o, "prototype", it.object());
        }
        it.set_global(name, ctor);
    }

    // AbortController/AbortSignal: fetch, streams and app boot code use these
    // to cancel work and to feature-detect modern browser APIs.
    let make_signal = |it: &mut Interp, aborted: bool| -> (Value, Rc<RefCell<Vec<Value>>>) {
        let signal = it.object();
        let listeners: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
        if let Some(o) = signal.as_object().cloned() {
            define(&o, "aborted", Value::Bool(aborted));
            define(&o, "reason", Value::Undefined);
            define(&o, "onabort", Value::Null);
            let ls = listeners.clone();
            define(&o, "addEventListener", it.native("addEventListener", 2, move |_, _, args| {
                if let Some(cb) = args.get(1) {
                    ls.borrow_mut().push(cb.clone());
                }
                Ok(Value::Undefined)
            }));
            let ls = listeners.clone();
            define(&o, "removeEventListener", it.native("removeEventListener", 2, move |_, _, args| {
                if let Some(cb) = args.get(1) {
                    ls.borrow_mut().retain(|c| !strict(c, cb));
                }
                Ok(Value::Undefined)
            }));
            let ls = listeners.clone();
            define(&o, "dispatchEvent", it.native("dispatchEvent", 1, move |it, _, _| {
                let cbs = ls.borrow().clone();
                for cb in cbs {
                    let _ = it.call_value(&cb, Value::Undefined, vec![Value::Undefined]);
                }
                Ok(Value::Bool(true))
            }));
            define(&o, "throwIfAborted", it.native("throwIfAborted", 0, |it, this, _| {
                if it.get_member(this.clone(), "aborted").map(|v| v.truthy()).unwrap_or(false) {
                    let reason = it.get_member(this, "reason").ok()
                        .filter(|v| !v.is_undefined())
                        .unwrap_or_else(|| it.make_error("AbortError", "The operation was aborted."));
                    return Err(JsError::throw(reason));
                }
                Ok(Value::Undefined)
            }));
        }
        (signal, listeners)
    };
    {
        let (signal, listeners) = make_signal(it, false);
        let signal_for_abort = signal.clone();
        let controller = it.object();
        if let Some(co) = controller.as_object() {
            define(co, "signal", signal.clone());
            let ls = listeners.clone();
            define(co, "abort", it.native("abort", 1, move |it, _, args| {
                if let Some(so) = signal_for_abort.as_object() {
                    define(so, "aborted", Value::Bool(true));
                    let reason = args.first().cloned()
                        .unwrap_or_else(|| it.make_error("AbortError", "The operation was aborted."));
                    define(so, "reason", reason);
                    if let Ok(onabort) = it.get_member(signal_for_abort.clone(), "onabort") {
                        if onabort.is_callable() {
                            let _ = it.call_value(&onabort, signal_for_abort.clone(), vec![Value::Undefined]);
                        }
                    }
                }
                let cbs = ls.borrow().clone();
                for cb in cbs {
                    let _ = it.call_value(&cb, Value::Undefined, vec![Value::Undefined]);
                }
                Ok(Value::Undefined)
            }));
        }
        it.set_global("AbortController", it.native("AbortController", 0, {
            let controller = controller.clone();
            move |_, _, _| Ok(controller.clone())
        }));
        let signal_ctor = it.native("AbortSignal", 0, move |it, _, _| {
            let (signal, _) = make_signal(it, false);
            Ok(signal)
        });
        if let Some(so) = signal_ctor.as_object() {
            let proto = it.object();
            if let Some(po) = proto.as_object() {
                define(po, "throwIfAborted", it.native("throwIfAborted", 0, |it, this, _| {
                    let aborted = it.get_member(this.clone(), "aborted").map(|v| v.truthy()).unwrap_or(false);
                    if aborted {
                        let reason = it.get_member(this, "reason").ok()
                            .filter(|v| !v.is_undefined())
                            .unwrap_or_else(|| it.make_error("AbortError", "The operation was aborted."));
                        return Err(JsError::throw(reason));
                    }
                    Ok(Value::Undefined)
                }));
                define(po, "aborted", Value::Bool(false));
                define(po, "reason", Value::Undefined);
            }
            define(so, "prototype", proto);
            define(so, "abort", it.native("abort", 1, move |it, _, args| {
                let (signal, _) = make_signal(it, true);
                if let Some(o) = signal.as_object() {
                    let reason = args.first().cloned()
                        .unwrap_or_else(|| it.make_error("AbortError", "The operation was aborted."));
                    define(o, "reason", reason);
                }
                Ok(signal)
            }));
            define(so, "timeout", it.native("timeout", 1, move |it, _, _| {
                let (signal, _) = make_signal(it, false);
                Ok(signal)
            }));
            define(so, "any", it.native("any", 1, move |it, _, _| {
                let (signal, _) = make_signal(it, false);
                Ok(signal)
            }));
        }
        it.set_global("AbortSignal", signal_ctor);
    }

    // TreeWalker / NodeFilter are used by DOM polyfills and libraries for
    // traversal. Constants must match the DOM specification bit values.
    let node_filter = it.object();
    if let Some(nf) = node_filter.as_object() {
        for (name, value) in [
            ("FILTER_ACCEPT", 1.0),
            ("FILTER_REJECT", 2.0),
            ("FILTER_SKIP", 3.0),
            ("SHOW_ALL", 4294967295.0),
            ("SHOW_ELEMENT", 1.0),
            ("SHOW_ATTRIBUTE", 2.0),
            ("SHOW_TEXT", 4.0),
            ("SHOW_CDATA_SECTION", 8.0),
            ("SHOW_ENTITY_REFERENCE", 16.0),
            ("SHOW_ENTITY", 32.0),
            ("SHOW_PROCESSING_INSTRUCTION", 64.0),
            ("SHOW_COMMENT", 128.0),
            ("SHOW_DOCUMENT", 256.0),
            ("SHOW_DOCUMENT_TYPE", 512.0),
            ("SHOW_DOCUMENT_FRAGMENT", 1024.0),
            ("SHOW_NOTATION", 2048.0),
        ] {
            define(nf, name, Value::Number(value));
        }
    }
    it.set_global("NodeFilter", node_filter);

    let window = Value::Object(it.global.clone());
    it.set_global("window", window.clone());
    it.set_global("self", window.clone());

    let g = it.global.clone();
    let st = state.clone();
    let add = it.native("addEventListener", 2, move |it, _, args| {
        event_api::add_listener(it, &st, crate::state::WINDOW, &args)
    });
    define(&g, "addEventListener", add.clone());
    let st = state.clone();
    let remove = it.native("removeEventListener", 2, move |it, _, args| {
        event_api::remove_listener(it, &st, crate::state::WINDOW, &args)
    });
    define(&g, "removeEventListener", remove.clone());
    let st = state.clone();
    let dispatch = it.native("dispatchEvent", 1, move |it, _, args| {
        // The page's own event object: listeners read its `detail`.
        let prevented =
            event_api::dispatch_event_object(it, &st, crate::state::WINDOW, "event", Some(arg(&args, 0)))?;
        Ok(Value::Bool(!prevented))
    });
    define(&g, "dispatchEvent", dispatch.clone());
    // window.postMessage: the message event is queued as a task and must not
    // reach listeners during the call itself.
    let st = state.clone();
    let win = window.clone();
    let post = it.native("postMessage", 2, move |it, _, args| {
        let data = arg(&args, 0);
        let origin = {
            let s = st.borrow();
            match s.doc.url.origin() {
                Some(o) => {
                    let default_port = (o.scheme == "http" && o.port == 80)
                        || (o.scheme == "https" && o.port == 443);
                    if default_port {
                        format!("{}://{}", o.scheme, o.host)
                    } else {
                        format!("{}://{}:{}", o.scheme, o.host, o.port)
                    }
                }
                None => "null".to_string(),
            }
        };
        let ev = it.object();
        if let Some(o) = ev.as_object() {
            let proto = st
                .borrow()
                .interface_protos
                .get("MessageEvent")
                .and_then(|v| v.as_object().cloned());
            if let Some(proto) = proto {
                o.borrow_mut().proto = Some(proto);
            }
            define(o, "type", Value::string("message"));
            define(o, "data", data);
            define(o, "origin", Value::string(origin));
            define(o, "source", win.clone());
            define(o, "lastEventId", Value::string(""));
            define(o, "bubbles", Value::Bool(false));
            define(o, "cancelable", Value::Bool(false));
        }
        let st2 = st.clone();
        let ev2 = ev.clone();
        it.add_timer(
            it.native("__postMessage", 0, move |it, _, _| {
                let _ = event_api::dispatch_event_object(it, &st2, crate::state::WINDOW, "message", Some(ev2.clone()));
                Ok(Value::Undefined)
            }),
            0.0,
            false,
            vec![],
        );
        Ok(Value::Undefined)
    });
    define(&g, "postMessage", post.clone());
    if let Some(wp) = window_proto.clone() {
        define(&wp, "addEventListener", add);
        define(&wp, "removeEventListener", remove);
        define(&wp, "dispatchEvent", dispatch);
        define(&wp, "postMessage", post);
        // The global object is an instance of Window: its prototype chain
        // must expose Window.prototype, as it does in V8.
        it.global.borrow_mut().proto = Some(wp);
    }

    // Element/HTML constructor block is installed above; getComputedStyle is
    // installed later together with the selection helper.

    let st = state.clone();
    define(&g, "matchMedia", it.native("matchMedia", 1, move |it, _, args| {
        let q = it.to_string(&arg(&args, 0))?;
        let (vp, dark) = {
            let s = st.borrow();
            (s.viewport, s.media_dark)
        };
        let m = style_api::media_matches(&q, vp, dark);
        let obj = it.object();
        if let Some(o) = obj.as_object() {
            define(o, "matches", Value::Bool(m));
            define(o, "media", Value::string(q));
            define(o, "onchange", Value::Null);
            for name in ["addListener", "removeListener", "addEventListener", "removeEventListener"] {
                define(o, name, it.native(name, 1, |_, _, _| Ok(Value::Undefined)));
            }
        }
        Ok(obj)
    }));
    // `set_global`, not `define`: a global function must be the same value
    // through the identifier and through `window`, and only `set_global`
    // updates the global environment's binding too.
    it.set_global("requestAnimationFrame", it.native("requestAnimationFrame", 1, |it, _, args| {
        let cb = arg(&args, 0);
        let now = it.now_ms();
        Ok(Value::Number(it.add_timer(cb, 16.0, false, vec![Value::Number(now + 16.0)])))
    }));
    it.set_global("cancelAnimationFrame", it.native("cancelAnimationFrame", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));
    // `requestIdleCallback` hands the callback an IdleDeadline. Wikipedia's
    // reader scripts read `deadline.timeRemaining()` and threw on every idle
    // callback when the argument was missing.
    it.set_global("requestIdleCallback", it.native("requestIdleCallback", 1, |it, _, args| {
        let cb = arg(&args, 0);
        let started = it.now_ms();
        let deadline = it.object();
        if let Some(o) = deadline.as_object() {
            define(o, "didTimeout", Value::Bool(false));
            define(
                o,
                "timeRemaining",
                it.native("timeRemaining", 0, move |it, _, _| {
                    Ok(Value::Number((50.0 - (it.now_ms() - started)).max(0.0)))
                }),
            );
        }
        Ok(Value::Number(it.add_timer(cb, 1.0, false, vec![deadline])))
    }));
    it.set_global("cancelIdleCallback", it.native("cancelIdleCallback", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));
    define(&g, "setInterval", it.native("setInterval", 2, |it, _, args| {
        let cb = arg(&args, 0);
        let delay = arg(&args, 1).to_number();
        Ok(Value::Number(it.add_timer(cb, delay, true, args.iter().skip(2).cloned().collect())))
    }));
    define(&g, "clearInterval", it.native("clearInterval", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));
    define(&g, "clearTimeout", it.native("clearTimeout", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));

    let st = state.clone();
    let width = it.native("innerWidth", 0, move |_, _, _| Ok(Value::Number(st.borrow().viewport.w as f64)));
    let st = state.clone();
    let height = it.native("innerHeight", 0, move |_, _, _| Ok(Value::Number(st.borrow().viewport.h as f64)));
    define_accessor(&g, "innerWidth", Some(width), None, false);
    define_accessor(&g, "innerHeight", Some(height), None, false);
    let st = state.clone();
    define(&g, "outerWidth", it.native("outerWidth", 0, move |_, _, _| Ok(Value::Number(st.borrow().viewport.w as f64))));
    let st = state.clone();
    define(&g, "outerHeight", it.native("outerHeight", 0, move |_, _, _| Ok(Value::Number(st.borrow().viewport.h as f64))));
    {
        let st = state.clone();
        let dpr = it.native("devicePixelRatio", 0, move |_, _, _| {
            Ok(Value::Number(st.borrow().dpr.clamp(0.5, crate::page::MAX_DPR) as f64))
        });
        define_accessor(&g, "devicePixelRatio", Some(dpr), None, false);
    }
    // `window.name` is the empty string in a fresh browsing context, not
    // undefined: pages read it and call string methods on it.
    define(&g, "name", Value::string(""));
    let st = state.clone();
    let sx = it.native("scrollX", 0, move |_, _, _| Ok(Value::Number(st.borrow().scroll.x as f64)));
    let st = state.clone();
    let sy = it.native("scrollY", 0, move |_, _, _| Ok(Value::Number(st.borrow().scroll.y as f64)));
    define_accessor(&g, "scrollX", Some(sx), None, false);
    define_accessor(&g, "scrollY", Some(sy), None, false);
    let st = state.clone();
    define(&g, "scrollTo", it.native("scrollTo", 2, move |it, _, args| {
        let x = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0);
        let y = it.to_number_value(&arg(&args, 1)).unwrap_or(0.0);
        let mut s = st.borrow_mut();
        let p = Point::new(x as f32, y as f32);
        s.set_scroll_offset(p);
        s.notify_timeline_scroll(Some(p), None);
        Ok(Value::Undefined)
    }));
    let st = state.clone();
    define(&g, "scrollBy", it.native("scrollBy", 2, move |it, _, args| {
        let x = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as f32;
        let y = it.to_number_value(&arg(&args, 1)).unwrap_or(0.0) as f32;
        let mut s = st.borrow_mut();
        let p = Point::new(s.scroll.x + x, s.scroll.y + y);
        s.set_scroll_offset(p);
        s.notify_timeline_scroll(Some(p), None);
        Ok(Value::Undefined)
    }));
    define(&g, "alert", it.native("alert", 1, |it, _, args| {
        let msg = it.to_string(&arg(&args, 0))?;
        it.output.push(format!("alert: {msg}"));
        Ok(Value::Undefined)
    }));
    define(&g, "confirm", it.native("confirm", 1, |_, _, _| Ok(Value::Bool(true))));
    define(&g, "prompt", it.native("prompt", 1, |_, _, _| Ok(Value::Null)));

    let location = make_location(it, &state);
    it.set_global("location", location.clone());
    define(&g, "location", location);
    for name in ["top", "parent"] {
        define(&g, name, Value::Object(g.clone()));
    }

    let history = it.object();
    if let Some(h) = history.as_object() {
        // Session history for the current document: pushState/replaceState
        // change the document URL (same origin only) and the state object,
        // and `length` counts pushed entries.
        let hist_state = Rc::new(RefCell::new(Value::Null));
        let hist_len = Rc::new(std::cell::Cell::new(1.0f64));
        for (name, push) in [("pushState", true), ("replaceState", false)] {
            let st = state.clone();
            let hs = hist_state.clone();
            let hl = hist_len.clone();
            define(h, name, it.native(name, 2, move |it, _, args| {
                let url_arg = arg(&args, 2);
                if !matches!(url_arg, Value::Undefined | Value::Null) {
                    let s = it.to_string(&url_arg)?;
                    let target = st.borrow().resolve(&s);
                    let current = st.borrow().base.clone();
                    let same = target.scheme == current.scheme
                        && target.host == current.host
                        && target.port == current.port;
                    if !same {
                        let e = it.make_error("Error", &format!("{name}: cannot change the URL to another origin"));
                        if let Some(o) = e.as_object() {
                            define(o, "name", Value::string("SecurityError"));
                        }
                        return Err(JsError::throw(e));
                    }
                    st.borrow_mut().base = target;
                }
                *hs.borrow_mut() = arg(&args, 0);
                if push {
                    hl.set(hl.get() + 1.0);
                }
                Ok(Value::Undefined)
            }));
        }
        let hs = hist_state.clone();
        let get_state = it.native("state", 0, move |_, _, _| Ok(hs.borrow().clone()));
        define_accessor(h, "state", Some(get_state), None, true);
        let hl = hist_len.clone();
        let get_len = it.native("length", 0, move |_, _, _| Ok(Value::Number(hl.get())));
        define_accessor(h, "length", Some(get_len), None, true);
        define(h, "back", it.native("back", 0, |_, _, _| Ok(Value::Undefined)));
        define(h, "forward", it.native("forward", 0, |_, _, _| Ok(Value::Undefined)));
        define(h, "go", it.native("go", 1, |_, _, _| Ok(Value::Undefined)));
    }
    it.set_global("history", history);

    let nav = it.object();
    if let Some(n) = nav.as_object() {
        // Clipboard, permissions and service workers are exposed with honest
        // no-op behaviour so feature detection succeeds instead of throwing.
        let clipboard = it.object();
        if let Some(c) = clipboard.as_object() {
            define(c, "readText", it.native("readText", 0, |it, _, _| {
                let (p, d) = it.new_promise();
                it.resolve_promise(&d, Value::string(""));
                Ok(p)
            }));
            define(c, "writeText", it.native("writeText", 1, |it, _, _| {
                let (p, d) = it.new_promise();
                it.resolve_promise(&d, Value::Undefined);
                Ok(p)
            }));
        }
        define(n, "clipboard", clipboard);
        let permissions = it.object();
        if let Some(p) = permissions.as_object() {
            define(p, "query", it.native("query", 1, |it, _, _| {
                let state = it.object();
                if let Some(o) = state.as_object() {
                    define(o, "state", Value::string("granted"));
                    define(o, "onchange", Value::Null);
                }
                let (promise, d) = it.new_promise();
                it.resolve_promise(&d, state);
                Ok(promise)
            }));
        }
        define(n, "permissions", permissions);
        define(n, "userAgent", Value::string(veyra_common::USER_AGENT));
        define(
            n,
            "appVersion",
            Value::string(
                veyra_common::USER_AGENT
                    .strip_prefix("Mozilla/")
                    .unwrap_or(veyra_common::USER_AGENT),
            ),
        );
        define(n, "vendor", Value::string("Google Inc."));
        define(n, "language", Value::string("en-US"));
        define(n, "languages", it.array_from(vec![Value::string("en-US"), Value::string("en")]));
        define(n, "platform", Value::string("Linux x86_64"));
        define(n, "onLine", Value::Bool(true));
        define(n, "cookieEnabled", Value::Bool(true));
        define(n, "hardwareConcurrency", Value::Number(8.0));
        define(n, "maxTouchPoints", Value::Number(0.0));
        define(n, "webdriver", Value::Bool(false));
        // Bundles sniff `navigator.plugins.length` / `mimeTypes.length` for
        // feature detection; without the properties the read throws on
        // `undefined` and the whole module fails to evaluate.
        for name in ["plugins", "mimeTypes"] {
            let list = it.array_from(Vec::new());
            if let Some(o) = list.as_object() {
                define(o, "item", it.native("item", 1, |_, _, _| Ok(Value::Null)));
                define(o, "namedItem", it.native("namedItem", 1, |_, _, _| Ok(Value::Null)));
                define(o, "refresh", it.native("refresh", 0, |_, _, _| Ok(Value::Null)));
            }
            define(n, name, list);
        }
        let connection = it.object();
        if let Some(c) = connection.as_object() {
            define(c, "effectiveType", Value::string("4g"));
            define(c, "type", Value::string("wifi"));
            define(c, "saveData", Value::Bool(false));
            define(c, "rtt", Value::Number(50.0));
            define(c, "downlink", Value::Number(10.0));
            define(c, "addEventListener", it.native("addEventListener", 1, |_, _, _| Ok(Value::Null)));
            define(c, "removeEventListener", it.native("removeEventListener", 1, |_, _, _| Ok(Value::Null)));
        }
        define(n, "connection", connection);
        let ua_data = it.object();
        if let Some(u) = ua_data.as_object() {
            define(u, "brands", it.array_from(vec![]));
            define(u, "mobile", Value::Bool(false));
            define(u, "platform", Value::string("Linux"));
            define(u, "getHighEntropyValues", it.native("getHighEntropyValues", 1, |it, _, _| {
                let (p, d) = it.new_promise();
                it.resolve_promise(&d, it.object());
                Ok(p)
            }));
        }
        define(n, "userAgentData", ua_data);
        let ua = it.object();
        if let Some(u) = ua.as_object() {
            let st_act = state.clone();
            let is_active = it.native("isActive", 0, move |_, _, _| {
                Ok(Value::Bool(st_act.borrow().media.autoplay_allowed))
            });
            define_accessor(u, "isActive", Some(is_active), None, true);
            let st_has = state.clone();
            let has_been = it.native("hasBeenActive", 0, move |_, _, _| {
                Ok(Value::Bool(st_has.borrow().media.autoplay_allowed))
            });
            define_accessor(u, "hasBeenActive", Some(has_been), None, true);
        }
        define(n, "userActivation", ua);
    }
    it.set_global("navigator", nav);
    crate::service_worker::install_page(it, state.clone());
    crate::file_system::install(it, &state);

    for (name, session) in [("localStorage", false), ("sessionStorage", true)] {
        let storage = make_storage(it, &state, session);
        it.set_global(name, storage);
    }

    let perf = it.object();
    if let Some(p) = perf.as_object() {
        define(p, "now", it.native("now", 0, |it, _, _| Ok(Value::Number(it.now_ms()))));
        define(p, "timeOrigin", Value::Number(0.0));
        // User Timing: pages time their own code with marks and measures, and
        // read them back through `getEntries*` (GitHub's React root does).
        #[derive(Clone)]
        struct Entry {
            entry_type: &'static str,
            name: String,
            start: f64,
            duration: f64,
        }
        let entries: Rc<RefCell<Vec<Entry>>> = Rc::new(RefCell::new(Vec::new()));
        let make_entry = |it: &mut Interp, e: &Entry| {
            let obj = it.object();
            if let Some(o) = obj.as_object() {
                define(o, "name", Value::string(e.name.clone()));
                define(o, "entryType", Value::string(e.entry_type));
                define(o, "startTime", Value::Number(e.start));
                define(o, "duration", Value::Number(e.duration));
            }
            obj
        };
        {
            let store = entries.clone();
            define(p, "mark", it.native("mark", 1, move |it, _, args| {
                let name = it.to_string(&arg(&args, 0)).unwrap_or_default();
                let start = it.now_ms();
                let mut list = store.borrow_mut();
                // A repeated mark name replaces the previous one, like browsers.
                list.retain(|e| !(e.entry_type == "mark" && e.name == name));
                list.push(Entry { entry_type: "mark", name, start, duration: 0.0 });
                Ok(Value::Undefined)
            }));
        }
        {
            let store = entries.clone();
            define(p, "measure", it.native("measure", 1, move |it, _, _| {
                let mut list = store.borrow_mut();
                let now = it.now_ms();
                let start = list
                    .last()
                    .filter(|e| e.entry_type == "mark")
                    .map(|e| e.start)
                    .unwrap_or(0.0);
                list.push(Entry {
                    entry_type: "measure",
                    name: String::new(),
                    start,
                    duration: (now - start).max(0.0),
                });
                Ok(Value::Undefined)
            }));
        }
        for name in ["clearMarks", "clearMeasures"] {
            let store = entries.clone();
            let is_mark = name == "clearMarks";
            define(p, name, it.native(name, 1, move |_, _, _| {
                store
                    .borrow_mut()
                    .retain(|e| (e.entry_type == "mark") != is_mark);
                Ok(Value::Undefined)
            }));
        }
        {
            let store = entries.clone();
            let mk = make_entry.clone();
            define(p, "getEntries", it.native("getEntries", 0, move |it, _, _| {
                let list: Vec<Entry> = store.borrow().clone();
                let values: Vec<Value> = list.iter().map(|e| mk(it, e)).collect();
                Ok(it.array_from(values))
            }));
        }
        {
            let store = entries.clone();
            let mk = make_entry.clone();
            define(p, "getEntriesByType", it.native("getEntriesByType", 1, move |it, _, args| {
                let want = it.to_string(&arg(&args, 0)).unwrap_or_default();
                let list: Vec<Entry> = store
                    .borrow()
                    .iter()
                    .filter(|e| e.entry_type == want)
                    .cloned()
                    .collect();
                let values: Vec<Value> = list.iter().map(|e| mk(it, e)).collect();
                Ok(it.array_from(values))
            }));
        }
        {
            let store = entries.clone();
            let mk = make_entry;
            define(p, "getEntriesByName", it.native("getEntriesByName", 1, move |it, _, args| {
                let want = it.to_string(&arg(&args, 0)).unwrap_or_default();
                let list: Vec<Entry> = store
                    .borrow()
                    .iter()
                    .filter(|e| e.name == want)
                    .cloned()
                    .collect();
                let values: Vec<Value> = list.iter().map(|e| mk(it, e)).collect();
                Ok(it.array_from(values))
            }));
        }
        let timing = it.object();
        if let Some(t) = timing.as_object() {
            for (name, value) in [
                ("navigationStart", 0.0),
                ("fetchStart", 0.0),
                ("domainLookupStart", 0.0),
                ("domainLookupEnd", 0.0),
                ("connectStart", 0.0),
                ("connectEnd", 0.0),
                ("requestStart", 0.0),
                ("responseStart", 1.0),
                ("responseEnd", 2.0),
                ("domLoading", 2.0),
                ("domInteractive", 3.0),
                ("domContentLoadedEventStart", 3.0),
                ("domContentLoadedEventEnd", 4.0),
                ("domComplete", 5.0),
                ("loadEventStart", 5.0),
                ("loadEventEnd", 6.0),
            ] {
                define(t, name, Value::Number(value));
            }
        }
        define(p, "timing", timing);
        let navigation = it.object();
        if let Some(nv) = navigation.as_object() {
            define(nv, "type", Value::Number(0.0));
            define(nv, "redirectCount", Value::Number(0.0));
        }
        define(p, "navigation", navigation);
    }
    it.set_global("performance", perf);
    // PerformanceObserver is used by monitoring code that runs at module scope.
    // It never receives entries here, but the constructor and its methods must
    // exist so that initialisation does not abort half way.
    let observer = it.native("PerformanceObserver", 0, |it, this, _args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        if let Some(o) = obj.as_object().cloned() {
            define(&o, "observe", it.native("observe", 1, |_, _, _| Ok(Value::Undefined)));
            define(&o, "disconnect", it.native("disconnect", 0, |_, _, _| Ok(Value::Undefined)));
            define(&o, "takeRecords", it.native("takeRecords", 0, |it, _, _| {
                let empty = it.array_from(vec![]);
                Ok(empty)
            }));
        }
        Ok(obj)
    });
    if let Some(observer_obj) = observer.as_object().cloned() {
        let types = it.array_from(vec![
            Value::string("navigation"),
            Value::string("resource"),
            Value::string("mark"),
            Value::string("measure"),
            Value::string("element"),
            Value::string("event"),
        ]);
        define(&observer_obj, "supportedEntryTypes", types);
    }
    define(&g, "PerformanceObserver", observer);
    define(&g, "isSecureContext", Value::Bool(true));
    define(&g, "crossOriginIsolated", Value::Bool(false));
    define(&g, "getSelection", it.native("getSelection", 0, |it, _, _| Ok(make_selection(it))));
    define(&g, "getComputedStyle", {
        let st = state.clone();
        it.native("getComputedStyle", 1, move |it, _, args| {
            let node = node_of(it, &arg(&args, 0)).unwrap_or(st.borrow().doc.root);
            // The optional second argument names a generated pseudo element
            // (`'::before'`, `'::after'`, `'::marker'`, ...): page code reads
            // generated icon styles through it.
            let pseudo = arg(&args, 1)
                .as_str()
                .map(|s| s.trim().trim_start_matches(':'))
                .and_then(veyra_css::PseudoElement::parse);
            Ok(style_api::make_computed_style(it, &st, node, pseudo))
        })
    });

    let screen = it.object();
    if let Some(s) = screen.as_object() {
        let st = state.borrow();
        define(s, "width", Value::Number(st.viewport.w as f64));
        define(s, "height", Value::Number(st.viewport.h as f64));
        define(s, "availWidth", Value::Number(st.viewport.w as f64));
        define(s, "availHeight", Value::Number(st.viewport.h as f64));
    }
    it.set_global("screen", screen);

    let st = state.clone();
    let mo = it.native("MutationObserver", 1, move |it, _, args| {
        let callback = arg(&args, 0);
        let obj = it.object();
        let Some(o) = obj.as_object().cloned() else { return Ok(obj) };
        let id = {
            let mut s = st.borrow_mut();
            let id = s.next_observer;
            s.next_observer += 1;
            id
        };
        define(&o, "__observer", Value::Number(id as f64));
        let st2 = st.clone();
        let cb = callback.clone();
        let owner = Some(obj.clone());
        define(&o, "observe", it.native("observe", 1, move |it, _, args| {
            let target = node_of(it, &arg(&args, 0))?;
            let opts = arg(&args, 1);
            let get = |it: &mut Interp, name: &str| -> Value {
                if opts.is_object() {
                    it.get_member(opts.clone(), name).unwrap_or(Value::Undefined)
                } else {
                    Value::Undefined
                }
            };
            let subtree = get(it, "subtree").truthy();
            let child_list = get(it, "childList").truthy();
            let filter_value = get(it, "attributeFilter");
            let attribute_filter = match array_values(&filter_value) {
                Some(list) => Some(list.iter().map(|v| it.to_string(v).map(|s| s.to_string())).collect::<Result<Vec<_>, _>>()?),
                None => None,
            };
            let attribute_old_value = get(it, "attributeOldValue").truthy();
            let character_data_old_value = get(it, "characterDataOldValue").truthy();
            // `attributes`/`characterData` default to true when an option
            // that only makes sense with them is given.
            let attributes = match get(it, "attributes") {
                Value::Undefined => attribute_filter.is_some() || attribute_old_value,
                v => v.truthy(),
            };
            let character_data = match get(it, "characterData") {
                Value::Undefined => character_data_old_value,
                v => v.truthy(),
            };
            if !child_list && !attributes && !character_data {
                return Err(JsError::type_error(
                    "Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.",
                ));
            }
            let mut s = st2.borrow_mut();
            // Observing the same node again replaces the options.
            s.observers.retain(|x| !(x.id == id && x.target == target));
            s.observers.push(Observer {
                id,
                target,
                callback: cb.clone(),
                owner: owner.clone(),
                subtree,
                child_list,
                attributes,
                character_data,
                attribute_filter,
                attribute_old_value,
                character_data_old_value,
            });
            Ok(Value::Undefined)
        }));
        let st3 = st.clone();
        define(&o, "disconnect", it.native("disconnect", 0, move |_, _, _| {
            let mut s = st3.borrow_mut();
            s.observers.retain(|x| x.id != id);
            s.observer_queues.remove(&id);
            Ok(Value::Undefined)
        }));
        let st4 = st.clone();
        define(&o, "takeRecords", it.native("takeRecords", 0, move |it, _, _| {
            let records = st4.borrow_mut().observer_queues.remove(&id).unwrap_or_default();
            Ok(event_api::records_to_array(it, &st4, &records))
        }));
        Ok(obj)
    });
    it.set_global("MutationObserver", mo);

    let st = state.clone();
    let io = it.native("IntersectionObserver", 1, move |it, _, args| {
        let cb = arg(&args, 0);
        let options = arg(&args, 1);
        let obj = it.object();
        let Some(o) = obj.as_object().cloned() else { return Ok(obj) };
        let read = |it: &mut Interp, name: &str| -> Result<Value, JsError> {
            match options.as_object() {
                Some(opts) => it.get_member(Value::Object(opts.clone()), name),
                None => Ok(Value::Undefined),
            }
        };
        let root_value = read(it, "root")?;
        let root = if matches!(root_value, Value::Undefined | Value::Null) {
            None
        } else {
            node_of(it, &root_value).ok().filter(|n| st.borrow().doc.is_element(*n))
        };
        let margin_text = match read(it, "rootMargin")? {
            Value::Undefined | Value::Null => "0px".to_string(),
            v => it.to_string(&v)?,
        };
        let margin = parse_root_margin(&margin_text);
        let mut thresholds: Vec<f64> = match read(it, "threshold")? {
            Value::Undefined | Value::Null => vec![0.0],
            v => {
                let list = if veyra_js::value::is_array(&v) {
                    let length = it.get_member(v.clone(), "length")?;
                    let len = it.to_number_value(&length)? as usize;
                    let mut out = Vec::with_capacity(len);
                    for i in 0..len {
                        let item = it.get_member_index(&v, i)?;
                        out.push(it.to_number_value(&item)?);
                    }
                    out
                } else {
                    vec![it.to_number_value(&v)?]
                };
                if list.iter().any(|t| !t.is_finite() || *t < 0.0 || *t > 1.0) {
                    return Err(JsError::range_error("Threshold values must be numbers between 0 and 1"));
                }
                list
            }
        };
        if thresholds.is_empty() {
            thresholds.push(0.0);
        }
        thresholds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let id = {
            let mut s = st.borrow_mut();
            s.next_observer += 1;
            s.next_observer
        };
        define(&o, "root", if root.is_some() { root_value.clone() } else { Value::Null });
        define(&o, "rootMargin", Value::string(format_root_margin(&margin)));
        let threshold_values: Vec<Value> = thresholds.iter().map(|t| Value::Number(*t)).collect();
        let threshold_array = it.array_from(threshold_values);
        define(&o, "thresholds", threshold_array);
        let observer = Value::Object(o.clone());
        let st_observe = st.clone();
        let observer_for_observe = observer.clone();
        define(&o, "observe", it.native("observe", 1, move |it, _, args| {
            let target = arg(&args, 0);
            let Ok(node) = node_of(it, &target) else {
                return Err(JsError::type_error("IntersectionObserver.observe: argument is not an Element"));
            };
            let mut s = st_observe.borrow_mut();
            if s.intersection_targets.iter().any(|t| t.observer == id && t.node == node) {
                return Ok(Value::Undefined);
            }
            s.intersection_targets.push(crate::state::IntersectionTarget {
                observer: id,
                node,
                target,
                callback: cb.clone(),
                owner: observer_for_observe.clone(),
                thresholds: thresholds.clone(),
                margin,
                root,
                last: None,
            });
            Ok(Value::Undefined)
        }));
        let st_unobserve = st.clone();
        define(&o, "unobserve", it.native("unobserve", 1, move |it, _, args| {
            if let Ok(node) = node_of(it, &arg(&args, 0)) {
                st_unobserve.borrow_mut().intersection_targets.retain(|t| !(t.observer == id && t.node == node));
            }
            Ok(Value::Undefined)
        }));
        let st_disconnect = st.clone();
        define(&o, "disconnect", it.native("disconnect", 0, move |_, _, _| {
            st_disconnect.borrow_mut().intersection_targets.retain(|t| t.observer != id);
            Ok(Value::Undefined)
        }));
        define(&o, "takeRecords", it.native("takeRecords", 0, |it, _, _| Ok(it.array_from(vec![]))));
        Ok(obj)
    });
    it.set_global("IntersectionObserver", io);
    // WebGL context constructors must exist for feature detection: UI code
    // checks `typeof WebGLRenderingContext !== "undefined"` and otherwise
    // throws a ReferenceError.
    for name in ["WebGLRenderingContext", "WebGL2RenderingContext"] {
        let ctor = it.native(name, 0, |it, this, _| {
            Ok(match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            })
        });
        // Every function has a `prototype` object in JavaScript; feature
        // detection does `x instanceof WebGLRenderingContext`.
        if let Some(c) = ctor.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "constructor", ctor.clone());
            }
            define(&c, "prototype", proto);
        }
        it.set_global(name, ctor);
    }


    let custom_elements = it.object();
    if let Some(ce) = custom_elements.as_object().cloned() {
        let st = state.clone();
        define(&ce, "define", it.native("define", 2, move |it, _, args| {
            let name = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
            let ctor = arg(&args, 1);
            if std::env::var_os("VEYRA_DEBUG_THROWS").is_some() {
                eprintln!("[cede] {name} callable={} stack={:?}", ctor.is_callable(), it.stack.iter().rev().take(3).collect::<Vec<_>>());
            }
            if !ctor.is_callable() {
                return Err(JsError::type_error("custom element constructor is not a constructor"));
            }
            if st.borrow().custom_elements.contains_key(&name) {
                let msg = format!("custom element <{name}> is already defined");
                return Err(JsError::throw(it.make_error("NotSupportedError", &msg)));
            }
            st.borrow_mut().custom_elements.insert(name.clone(), ctor.clone());
            st.borrow_mut().lifecycle_dirty = true;
            // `whenDefined` promises created before this call settle now, with
            // the constructor as their value (spec: resolve, never early).
            let waiters = st.borrow_mut().custom_element_waiters.remove(&name).unwrap_or_default();
            for waiter in waiters {
                it.resolve_promise(&waiter, ctor.clone());
            }
            // Upgrade elements already in the tree, including shadow trees.
            let nodes = collect_elements(&st.borrow().doc);
            for n in nodes {
                if st.borrow().doc.tag_name(n) == name {
                    upgrade_element(it, &st, n);
                }
            }
            Ok(Value::Undefined)
        }));
        let st = state.clone();
        define(&ce, "get", it.native("get", 1, move |it, _, args| {
            let name = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
            Ok(st.borrow().custom_elements.get(&name).cloned().unwrap_or(Value::Undefined))
        }));
        let st = state.clone();
        define(&ce, "whenDefined", it.native("whenDefined", 1, move |it, _, args| {
            let name = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
            let (p, d) = it.new_promise();
            let existing = st.borrow().custom_elements.get(&name).cloned();
            match existing {
                Some(ctor) => it.resolve_promise(&d, ctor),
                None => st
                    .borrow_mut()
                    .custom_element_waiters
                    .entry(name)
                    .or_default()
                    .push(d),
            }
            Ok(p)
        }));
        let st = state.clone();
        define(&ce, "upgrade", it.native("upgrade", 1, move |it, _, args| {
            if let Ok(node) = node_of(it, &arg(&args, 0)) {
                st.borrow_mut().lifecycle_dirty = true;
                upgrade_element(it, &st, node);
            }
            Ok(Value::Undefined)
        }));
        let st = state.clone();
        define(&ce, "getName", it.native("getName", 1, move |_it, _, args| {
            let ctor = arg(&args, 0);
            let name = st.borrow().custom_elements.iter().find(|(_, v)| strict(v, &ctor)).map(|(k, _)| k.clone());
            Ok(name.map(Value::string).unwrap_or(Value::Null))
        }));
    }
    it.set_global("customElements", custom_elements);

    let st = state.clone();
    it.set_global("ResizeObserver", it.native("ResizeObserver", 1, move |it, _, args| {
        let cb = arg(&args, 0);
        if !matches!(cb, Value::Object(_)) {
            return Err(JsError::type_error("ResizeObserver: callback is not a function"));
        }
        let obj = it.object();
        let Some(o) = obj.as_object().cloned() else { return Ok(obj) };
        let id = {
            let mut s = st.borrow_mut();
            s.next_observer += 1;
            s.next_observer
        };
        let observer = Value::Object(o.clone());
        let st_observe = st.clone();
        define(&o, "observe", it.native("observe", 2, move |it, _, args| {
            let target = arg(&args, 0);
            let Ok(node) = node_of(it, &target) else {
                return Err(JsError::type_error("ResizeObserver.observe: argument is not an Element"));
            };
            let options = arg(&args, 1);
            let border_box = if matches!(options, Value::Object(_)) {
                let b = it.get_member(options.clone(), "box")?;
                !matches!(b, Value::Undefined) && it.to_string(&b)? == "border-box"
            } else {
                false
            };
            let mut s = st_observe.borrow_mut();
            // Observing again replaces the registration (and its box option).
            s.resize_targets.retain(|t| !(t.observer == id && t.node == node));
            s.resize_targets.push(crate::state::ResizeTarget {
                observer: id,
                node,
                target,
                callback: cb.clone(),
                owner: observer.clone(),
                border_box,
                last: None,
            });
            Ok(Value::Undefined)
        }));
        let st_unobserve = st.clone();
        define(&o, "unobserve", it.native("unobserve", 1, move |it, _, args| {
            if let Ok(node) = node_of(it, &arg(&args, 0)) {
                st_unobserve.borrow_mut().resize_targets.retain(|t| !(t.observer == id && t.node == node));
            }
            Ok(Value::Undefined)
        }));
        let st_disconnect = st.clone();
        define(&o, "disconnect", it.native("disconnect", 0, move |_, _, _| {
            st_disconnect.borrow_mut().resize_targets.retain(|t| t.observer != id);
            Ok(Value::Undefined)
        }));
        Ok(obj)
    }));

    let _ = document;
}

fn make_storage(it: &mut Interp, state: &Rc<RefCell<DomState>>, session: bool) -> Value {
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    let st = state.clone();
    let self_obj = obj.clone();
    define(&o, "getItem", it.native("getItem", 1, move |it, _, args| {
        let key = it.to_string(&arg(&args, 0))?;
        let s = st.borrow();
        let map = if session { &s.session_storage } else { &s.storage };
        if let Some(v) = map.get(&key) {
            return Ok(Value::string(v.clone()));
        }
        drop(s);
        // `sessionStorage.k = 'v'` is a plain property write. Web Storage
        // exposes entries as named properties, so a key set that way is still
        // readable through getItem even though it is not in the map.
        if let Ok(v) = it.get_member(self_obj.clone(), key.as_str()) {
            if v.as_str().is_some() {
                return Ok(v);
            }
        }
        Ok(Value::Null)
    }));
    let st = state.clone();
    define(&o, "setItem", it.native("setItem", 2, move |it, _, args| {
        let key = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        let mut s = st.borrow_mut();
        let map = if session { &mut s.session_storage } else { &mut s.storage };
        map.insert(key, value);
        Ok(Value::Undefined)
    }));
    let st = state.clone();
    define(&o, "removeItem", it.native("removeItem", 1, move |it, _, args| {
        let key = it.to_string(&arg(&args, 0))?;
        let mut s = st.borrow_mut();
        let map = if session { &mut s.session_storage } else { &mut s.storage };
        map.remove(&key);
        Ok(Value::Undefined)
    }));
    let st = state.clone();
    define(&o, "clear", it.native("clear", 0, move |_, _, _| {
        let mut s = st.borrow_mut();
        let map = if session { &mut s.session_storage } else { &mut s.storage };
        map.clear();
        Ok(Value::Undefined)
    }));
    let st = state.clone();
    define(&o, "key", it.native("key", 1, move |_it, _, args| {
        let i = arg(&args, 0).to_index();
        let s = st.borrow();
        let map = if session { &s.session_storage } else { &s.storage };
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        Ok(keys.get(i).map(|k| Value::string((*k).clone())).unwrap_or(Value::Null))
    }));
    let st = state.clone();
    let len = it.native("length", 0, move |_, _, _| {
        let s = st.borrow();
        let map = if session { &s.session_storage } else { &s.storage };
        Ok(Value::Number(map.len() as f64))
    });
    define_accessor(&o, "length", Some(len), None, false);
    obj
}

// ----------------------------------------------------------------------
fn blob_part_size(it: &mut Interp, value: &Value) -> usize {
    match value {
        Value::String(s) => s.len(),
        Value::Object(_) => {
            if let Ok(size) = it.get_member(value.clone(), "size") {
                if matches!(size, Value::Number(_)) {
                    return size.to_number().max(0.0) as usize;
                }
            }
            if let Ok(len) = it.get_member(value.clone(), "byteLength") {
                if matches!(len, Value::Number(_)) {
                    return len.to_number().max(0.0) as usize;
                }
            }
            if let Ok(items) = it.iterate(value) {
                return items.iter().map(|item| blob_part_size(it, item)).sum();
            }
            0
        }
        _ => 0,
    }
}

/// Minimal Blob surface. Pages use it for feature detection and body sizing;
/// full byte storage is intentionally not retained by this engine.
fn install_blob(it: &mut Interp) {
    let ctor = it.native("Blob", 2, |it, this, args| {
        let parts = args.first().cloned().unwrap_or(Value::Undefined);
        let mut size = 0usize;
        if !parts.is_nullish() {
            match it.iterate(&parts) {
                Ok(items) => size = items.iter().map(|item| blob_part_size(it, item)).sum(),
                Err(_) => size = blob_part_size(it, &parts),
            }
        }
        let ty = args
            .get(1)
            .filter(|v| v.is_object())
            .and_then(|opts| it.get_member(opts.clone(), "type").ok())
            .map(|v| it.to_string(&v).unwrap_or_default().to_ascii_lowercase())
            .unwrap_or_default();
        if let Value::Object(obj) = &this {
            define(obj, "size", Value::Number(size as f64));
            define(obj, "type", Value::string(ty));
        }
        Ok(this)
    });
    let proto = it.object();
    if let (Some(func), Some(proto_obj)) = (ctor.as_object(), proto.as_object()) {
        define(func, "prototype", Value::Object(proto_obj.clone()));
        define(proto_obj, "constructor", ctor.clone());
        let slice = it.native("slice", 2, |it, this, args| {
            let size = it
                .get_member(this.clone(), "size")
                .map(|v| v.to_number())
                .unwrap_or(0.0);
            let start = args.first().map(|v| v.to_number()).unwrap_or(0.0).max(0.0);
            let end = args.get(1).filter(|v| !v.is_undefined()).map(|v| v.to_number());
            let end = end.unwrap_or(size).min(size).max(start);
            let out = new_object(None);
            define(&out, "size", Value::Number((end - start).max(0.0)));
            let ty = it
                .get_member(this, "type")
                .ok()
                .and_then(|v| it.to_string(&v).ok())
                .unwrap_or_default();
            define(&out, "type", Value::string(ty));
            Ok(Value::Object(out))
        });
        define(proto_obj, "slice", slice);
    }
    it.set_global("Blob", ctor);
}

// Wrappers
// ----------------------------------------------------------------------

/// Links the interface prototype objects into the inheritance chain browsers
/// expose: HTML*Element -> HTMLElement -> Element -> Node -> EventTarget.
/// Listener store for `EventTarget`s that are not DOM nodes. The map lives in
/// a hidden own property so subclass instances keep their own prototype chain.
fn et_listeners(it: &mut Interp, target: &Value) -> Option<ObjRef> {
    let obj = target.as_object()?.clone();
    if let Some(Prop { value: Value::Object(store), .. }) =
        obj.borrow().props.get("__veyra_listeners").cloned()
    {
        return Some(store);
    }
    let store = it.object().as_object()?.clone();
    veyra_js::value::define_with(
        &obj,
        "__veyra_listeners",
        Value::Object(store.clone()),
        true,
        false,
        true,
    );
    Some(store)
}

fn install_dom_prototypes(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    if let Some(ctor) = it.get_global("Node") {
        if let Ok(proto) = it.get_member(ctor, "prototype") {
            if proto.as_object().is_some() {
                state.borrow_mut().interface_protos.insert("Node".into(), proto);
            }
        }
    }
    let links = [
        ("Node", "EventTarget"),
        ("Element", "Node"),
        ("HTMLElement", "Element"),
        ("SVGElement", "Element"),
        ("HTMLUnknownElement", "HTMLElement"),
        ("Document", "Node"),
        ("HTMLDocument", "Document"),
        ("DocumentFragment", "Node"),
        ("ShadowRoot", "DocumentFragment"),
        ("CharacterData", "Node"),
        ("Text", "CharacterData"),
        ("Comment", "CharacterData"),
        ("CDATASection", "Text"),
        ("ProcessingInstruction", "CharacterData"),
        ("DocumentType", "Node"),
    ];
    for (child, parent) in links {
        let (child, parent) = {
            let s = state.borrow();
            (s.interface_protos.get(child).cloned(), s.interface_protos.get(parent).cloned())
        };
        if let (Some(Value::Object(c)), Some(Value::Object(p))) = (child, parent) {
            c.borrow_mut().proto = Some(p);
        }
    }
    // Every concrete HTML interface inherits from HTMLElement.
    let html_protos: Vec<Value> = {
        let s = state.borrow();
        s.interface_protos
            .iter()
            .filter(|(name, _)| name.starts_with("HTML") && name.as_str() != "HTMLDocument")
            .map(|(_, v)| v.clone())
            .collect()
    };
    let html_element = state.borrow().interface_protos.get("HTMLElement").cloned();
    if let Some(Value::Object(parent)) = html_element {
        for value in html_protos {
            if let Value::Object(child) = value {
                if !Rc::ptr_eq(&child, &parent) {
                    child.borrow_mut().proto = Some(parent.clone());
                }
            }
        }
    }
    // Interfaces with an intermediate HTML parent (applied after the
    // HTMLElement pass above, which would otherwise flatten them).
    for (child, parent) in [("HTMLVideoElement", "HTMLMediaElement"), ("HTMLAudioElement", "HTMLMediaElement")] {
        let (child, parent) = {
            let s = state.borrow();
            (s.interface_protos.get(child).cloned(), s.interface_protos.get(parent).cloned())
        };
        if let (Some(Value::Object(c)), Some(Value::Object(p))) = (child, parent) {
            c.borrow_mut().proto = Some(p);
        }
    }
    install_svg_interfaces(it, &state);
    let forward = |it: &mut Interp, name: &'static str, proto: Option<Value>| {
        if let Some(Value::Object(proto)) = proto {
            // If the wrapper has no method of its own, member lookup finds this
            // stub itself. Calling it then would recurse forever, so compare
            // against the value being defined and fail as a missing method.
            let slot: Rc<RefCell<Value>> = Rc::new(RefCell::new(Value::Undefined));
            let self_slot = Rc::clone(&slot);
            let f = it.native(name, 0, move |it, this, args| {
                let f = it.get_member(this.clone(), name)?;
                let resolves_to_stub = match (&f, &*self_slot.borrow()) {
                    (Value::Object(a), Value::Object(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                };
                if resolves_to_stub {
                    return Err(JsError::type_error(format!("{name} is not implemented")));
                }
                if f.is_callable() {
                    it.call_value(&f, this, args)
                } else {
                    Ok(Value::Undefined)
                }
            });
            *slot.borrow_mut() = f.clone();
            if let Some(obj) = f.as_object() {
                define(obj, "__veyra_forward", Value::Bool(true));
            }
            define(&proto, name, f);
        }
    };
    let s = state.borrow();
    let element = s.interface_protos.get("Element").cloned();
    let node = s.interface_protos.get("Node").cloned();
    let document = s.interface_protos.get("Document").cloned();
    let fragment = s.interface_protos.get("DocumentFragment").cloned();
    let event_target = s.interface_protos.get("EventTarget").cloned();
    drop(s);
    forward(it, "attachShadow", element.clone());
    forward(it, "getRootNode", node.clone());
    // `EventTarget` subclasses that are not DOM nodes (GitHub's router store:
    // `class o extends EventTarget`) need working listener methods; the
    // forwarding stubs only look for an own method on a node wrapper.
    if let Some(Value::Object(proto)) = event_target.clone() {
        // These prototype methods serve non-node EventTarget subclasses.
        // DOM node wrappers carry their own methods backed by the document
        // event store; do not let ShadyDOM syncing copy this non-node store
        // over them.
        let mark_non_node = |it: &mut Interp, f: &Value| {
            if let Some(o) = f.as_object() {
                define(o, "__veyra_non_node_event_target", Value::Bool(true));
            }
            let _ = it;
        };
        let add = it.native("addEventListener", 2, |it, this, args| {
            let key = it.to_string(&arg(&args, 0))?.to_string();
            let cb = arg(&args, 1);
            if !cb.is_callable() {
                return Ok(Value::Undefined);
            }
            let Some(store) = et_listeners(it, &this) else {
                return Ok(Value::Undefined);
            };
            let mut list = it.get_member(Value::Object(store.clone()), &key)?;
            if !list.is_object() {
                list = it.array_from(Vec::new());
                it.set_member(Value::Object(store), &key, list.clone())?;
            }
            let push = it.get_member(list.clone(), "push")?;
            it.call_value(&push, list, vec![cb])?;
            Ok(Value::Undefined)
        });
        let remove = it.native("removeEventListener", 2, |it, this, args| {
            let key = it.to_string(&arg(&args, 0))?.to_string();
            let cb = arg(&args, 1);
            let Some(store) = et_listeners(it, &this) else {
                return Ok(Value::Undefined);
            };
            let list = it.get_member(Value::Object(store), &key)?;
            if !list.is_object() {
                return Ok(Value::Undefined);
            }
            let len = it.get_member(list.clone(), "length")?.to_number() as usize;
            for i in 0..len {
                let item = it.get_member(list.clone(), &i.to_string())?;
                if item.same_value_zero(&cb) {
                    let splice = it.get_member(list.clone(), "splice")?;
                    it.call_value(&splice, list, vec![Value::Number(i as f64), Value::Number(1.0)])?;
                    break;
                }
            }
            Ok(Value::Undefined)
        });
        let dispatch = it.native("dispatchEvent", 1, |it, this, args| {
            let event = arg(&args, 0);
            let Some(store) = et_listeners(it, &this) else {
                return Ok(Value::Bool(true));
            };
            let key = it
                .get_member(event.clone(), "type")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default();
            let _ = it.set_member(event.clone(), "target", this.clone());
            let _ = it.set_member(event.clone(), "currentTarget", this.clone());
            let list = it.get_member(Value::Object(store), &key)?;
            if list.is_object() {
                let len = it.get_member(list.clone(), "length")?.to_number() as usize;
                for i in 0..len {
                    let cb = it.get_member(list.clone(), &i.to_string())?;
                    if cb.is_callable() {
                        it.call_value(&cb, this.clone(), vec![event.clone()])?;
                    }
                }
            }
            let prevented = it
                .get_member(event, "defaultPrevented")
                .map(|v| v.truthy())
                .unwrap_or(false);
            Ok(Value::Bool(!prevented))
        });
        let _ = proto;
        mark_non_node(it, &add);
        mark_non_node(it, &remove);
        mark_non_node(it, &dispatch);
        let target_proto = event_target.clone();
        if let Some(Value::Object(p)) = target_proto {
            define(&p, "addEventListener", add);
            define(&p, "removeEventListener", remove);
            define(&p, "dispatchEvent", dispatch);
        }
    }
    // Standard Node/Element methods belong on their interfaces, not only on
    // individual wrapper objects. Polyfills (notably ShadyDOM's noPatch mode)
    // capture and call these prototype methods directly.
    for name in [
        "appendChild", "insertBefore", "removeChild", "replaceChild",
        "contains", "hasChildNodes", "cloneNode", "isSameNode",
        "isEqualNode", "compareDocumentPosition", "normalize",
    ] {
        forward(it, name, node.clone());
    }
    for name in [
        "querySelector", "querySelectorAll", "closest", "matches",
        "getAttribute", "setAttribute", "removeAttribute", "hasAttribute",
        "toggleAttribute", "getAttributeNames", "getElementsByTagName",
        "getElementsByClassName", "insertAdjacentHTML",
        "insertAdjacentElement", "insertAdjacentText", "remove",
        "getAnimations",
    ] {
        forward(it, name, element.clone());
    }
    for name in [
        "querySelector", "querySelectorAll", "getElementById",
        "getElementsByTagName", "getElementsByClassName",
        "getElementsByName", "createElement", "createElementNS",
        "createTextNode", "createComment", "createDocumentFragment",
        "importNode", "adoptNode", "createRange", "createTreeWalker",
    ] {
        forward(it, name, document.clone());
    }
    // Tree mutation methods stay on Node.prototype so a polyfill patch there
    // also reaches DocumentFragment and ShadyDOM's swapped ShadowRoot nodes.
    for name in [
        "querySelector", "querySelectorAll", "getElementById",
        "getElementsByTagName", "getElementsByClassName",
    ] {
        forward(it, name, fragment.clone());
    }
}

/// Picks the standard prototype for a node wrapper based on its DOM type.
/// The SVG element interfaces, each inheriting from its spec parent, with
/// the local names whose elements use them. Elements of the SVG namespace
/// get these prototypes (`path instanceof SVGPathElement`, and not
/// `instanceof HTMLElement`); calling one throws "Illegal constructor".
fn install_svg_interfaces(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    const SVG: &[(&str, &str, &[&str])] = &[
        ("SVGGraphicsElement", "SVGElement", &[]),
        ("SVGGeometryElement", "SVGGraphicsElement", &[]),
        ("SVGTextContentElement", "SVGGraphicsElement", &[]),
        ("SVGTextPositioningElement", "SVGTextContentElement", &[]),
        ("SVGGradientElement", "SVGElement", &[]),
        ("SVGSVGElement", "SVGGraphicsElement", &["svg"]),
        ("SVGGElement", "SVGGraphicsElement", &["g"]),
        ("SVGDefsElement", "SVGGraphicsElement", &["defs"]),
        ("SVGUseElement", "SVGGraphicsElement", &["use"]),
        ("SVGImageElement", "SVGGraphicsElement", &["image"]),
        ("SVGAElement", "SVGGraphicsElement", &["a"]),
        ("SVGSwitchElement", "SVGGraphicsElement", &["switch"]),
        ("SVGForeignObjectElement", "SVGGraphicsElement", &["foreignobject"]),
        ("SVGPathElement", "SVGGeometryElement", &["path"]),
        ("SVGRectElement", "SVGGeometryElement", &["rect"]),
        ("SVGCircleElement", "SVGGeometryElement", &["circle"]),
        ("SVGEllipseElement", "SVGGeometryElement", &["ellipse"]),
        ("SVGLineElement", "SVGGeometryElement", &["line"]),
        ("SVGPolylineElement", "SVGGeometryElement", &["polyline"]),
        ("SVGPolygonElement", "SVGGeometryElement", &["polygon"]),
        ("SVGTextElement", "SVGTextPositioningElement", &["text"]),
        ("SVGTSpanElement", "SVGTextPositioningElement", &["tspan"]),
        ("SVGTextPathElement", "SVGTextContentElement", &["textpath"]),
        ("SVGSymbolElement", "SVGElement", &["symbol"]),
        ("SVGClipPathElement", "SVGElement", &["clippath"]),
        ("SVGMaskElement", "SVGElement", &["mask"]),
        ("SVGPatternElement", "SVGElement", &["pattern"]),
        ("SVGMarkerElement", "SVGElement", &["marker"]),
        ("SVGLinearGradientElement", "SVGGradientElement", &["lineargradient"]),
        ("SVGRadialGradientElement", "SVGGradientElement", &["radialgradient"]),
        ("SVGStopElement", "SVGElement", &["stop"]),
        ("SVGFilterElement", "SVGElement", &["filter"]),
        ("SVGTitleElement", "SVGElement", &["title"]),
        ("SVGDescElement", "SVGElement", &["desc"]),
        ("SVGMetadataElement", "SVGElement", &["metadata"]),
        ("SVGStyleElement", "SVGElement", &["style"]),
        ("SVGScriptElement", "SVGElement", &["script"]),
        ("SVGViewElement", "SVGElement", &["view"]),
        ("SVGAnimateElement", "SVGElement", &["animate"]),
        ("SVGAnimateTransformElement", "SVGElement", &["animatetransform"]),
        ("SVGAnimateMotionElement", "SVGElement", &["animatemotion"]),
        ("SVGSetElement", "SVGElement", &["set"]),
    ];
    let svg_element = state.borrow().interface_protos.get("SVGElement").cloned();
    if svg_element.is_none() {
        return;
    }
    for (name, parent, tags) in SVG {
        let parent_proto = state.borrow().interface_protos.get(*parent).cloned();
        let proto = it.object();
        if let (Some(p), Some(Value::Object(parent_proto))) = (proto.as_object(), parent_proto) {
            p.borrow_mut().proto = Some(parent_proto);
        }
        let ctor = it.native(name, 0, |_, _, _| Err(JsError::type_error("Illegal constructor")));
        if let (Some(c), Some(p)) = (ctor.as_object(), proto.as_object()) {
            define(c, "prototype", proto.clone());
            define(p, "constructor", ctor.clone());
            define(p, "@@symbol:Symbol.toStringTag", Value::string(*name));
        }
        {
            let mut s = state.borrow_mut();
            s.interface_protos.insert(name.to_string(), proto.clone());
            for tag in *tags {
                s.svg_element_protos.insert(tag.to_string(), proto.clone());
            }
        }
        it.set_global(name, ctor);
    }
    // `svg` elements were mapped to SVGElement by the HTML table.
    let svg_svg = state.borrow().interface_protos.get("SVGSVGElement").cloned();
    if let Some(p) = svg_svg {
        state.borrow_mut().element_protos.insert("svg".into(), p);
    }
}

/// Whether an element is in the SVG namespace: an `<svg>`, a descendant of
/// one (not inside `<foreignObject>`), or made by `createElementNS`.
pub(crate) fn in_svg_namespace(s: &DomState, node: NodeId) -> bool {
    if s.svg_nodes.contains(&node) {
        return true;
    }
    if s.doc.tag_name(node).eq_ignore_ascii_case("svg") {
        return true;
    }
    let mut cur = s.doc.parent(node);
    while let Some(p) = cur {
        let t = s.doc.tag_name(p);
        if t.eq_ignore_ascii_case("foreignobject") {
            return false;
        }
        if t.eq_ignore_ascii_case("svg") {
            return true;
        }
        cur = s.doc.parent(p);
    }
    false
}

fn wrapper_proto(state: &Rc<RefCell<DomState>>, node: NodeId) -> Option<Value> {
    let s = state.borrow();
    if s.doc.is_shadow_root(node) {
        return s.interface_protos.get("ShadowRoot").cloned();
    }
    let n = s.doc.node(node)?;
    let key = match &n.node_type {
        NodeType::Document => "HTMLDocument",
        NodeType::Doctype(_) => "DocumentType",
        NodeType::Text(_) => "Text",
        NodeType::Comment(_) => "Comment",
        NodeType::Element(tag) => {
            let tag = tag.to_ascii_lowercase();
            if tag == "#shadow-root" {
                "ShadowRoot"
            } else if tag == "fragment" {
                "DocumentFragment"
            } else {
                if in_svg_namespace(&s, node) {
                    if let Some(p) = s.svg_element_protos.get(&tag).or_else(|| s.interface_protos.get("SVGElement")) {
                        return Some(p.clone());
                    }
                }
                return s
                    .element_protos
                    .get(&tag)
                    .cloned()
                    .or_else(|| s.interface_protos.get("HTMLElement").cloned());
            }
        }
    };
    s.interface_protos.get(key).cloned()
}

/// Re-applies the prototype after the interface table was populated. The
/// document wrapper exists before install() has built the constructors.
fn refresh_wrapper_protos(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let entries: Vec<(NodeId, Value)> = state.borrow().wrappers.iter().map(|(k, v)| (*k, v.clone())).collect();
    for (node, value) in entries {
        let proto = wrapper_proto(state, node).and_then(|p| p.as_object().cloned());
        if let (Some(obj), Some(proto)) = (value.as_object().cloned(), proto) {
            set_wrapper_class(it, state, &obj, node, proto);
        }
    }
}

/// Gives an existing wrapper a new class prototype (interface install,
/// custom-element upgrade) while keeping the shared node API between them.
pub(crate) fn set_wrapper_class(it: &mut Interp, state: &Rc<RefCell<DomState>>, obj: &ObjRef, node: NodeId, class: ObjRef) {
    let shared = obj.borrow().proto.as_ref().is_some_and(is_dom_api_object);
    if shared {
        let api = dom_api_object(it, state, node, Some(class));
        obj.borrow_mut().proto = Some(api);
    } else {
        obj.borrow_mut().proto = Some(class);
    }
}

pub(crate) fn is_dom_api_object(o: &ObjRef) -> bool {
    o.borrow().props.contains_key("__veyra_dom_api")
}

/// The shared node API for `node`'s kind under `class`. Everything
/// `define_node_api` decides at definition time depends only on the node
/// type, the tag and whether it is a shadow root, so those plus the class
/// prototype key the cache.
fn dom_api_object(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId, class: Option<ObjRef>) -> ObjRef {
    let kind = {
        let s = state.borrow();
        let base = match s.doc.node(node).map(|n| &n.node_type) {
            Some(NodeType::Element(tag)) => format!("e:{tag}"),
            Some(NodeType::Text(_)) => "#text".to_string(),
            Some(NodeType::Comment(_)) => "#comment".to_string(),
            Some(NodeType::Doctype(_)) => "#doctype".to_string(),
            Some(NodeType::Document) => "#document".to_string(),
            None => "#none".to_string(),
        };
        if s.doc.is_shadow_root(node) { format!("{base}|shadow") } else { base }
    };
    let key = (kind, class.as_ref().map(|c| Rc::as_ptr(c) as usize).unwrap_or(0));
    if let Some(api) = state.borrow().dom_api_objects.get(&key) {
        return api.clone();
    }
    let api = new_object(Some(class.unwrap_or_else(|| it.intrinsics.object_proto.clone())));
    define_with(&api, "__veyra_dom_api", Value::Bool(true), false, false, false);
    let was = SHARED_API.with(|c| c.replace(true));
    dom_api::define_node_api(it, &api, state, node);
    SHARED_API.with(|c| c.set(was));
    state.borrow_mut().dom_api_objects.insert(key, api.clone());
    api
}

/// Names ShadyDOM replaces on the DOM interface prototypes. A node wrapper's
/// own methods/accessors otherwise shadow the polyfill's logical-tree layers.
const SHADY_METHODS: &[&str] = &[
    "appendChild", "insertBefore", "removeChild", "replaceChild",
    "cloneNode", "contains", "getRootNode", "attachShadow",
    "addEventListener", "removeEventListener", "dispatchEvent",
    "append", "prepend", "before", "after", "replaceWith",
    "insertAdjacentElement",
];

const SHADY_ACCESSORS: &[&str] = &[
    "parentNode", "parentElement", "firstChild", "lastChild",
    "nextSibling", "previousSibling", "childNodes", "children",
    "firstElementChild", "lastElementChild", "childElementCount",
    "nextElementSibling", "previousElementSibling", "shadowRoot",
    "textContent", "innerHTML", "className",
];

pub(crate) fn shady_active(it: &mut Interp) -> bool {
    match it.get_global("ShadyDOM") {
        Some(v) => it.get_member(v, "inUse").map(|x| x.truthy()).unwrap_or(false),
        None => false,
    }
}

fn nearest_proto_prop(obj: &ObjRef, name: &str) -> Option<Prop> {
    let mut proto = obj.borrow().proto.clone();
    while let Some(p) = proto {
        // The shared node API stands in for the wrapper's own properties.
        if is_dom_api_object(&p) {
            proto = p.borrow().proto.clone();
            continue;
        }
        if let Some(prop) = own_prop(&p, name) {
            return Some(prop);
        }
        proto = p.borrow().proto.clone();
    }
    None
}

fn same_function(a: &Option<Value>, b: &Option<Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Value::Object(x)), Some(Value::Object(y))) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

/// A property of the wrapper itself or of its shared node API, which
/// stands in for what used to be the wrapper's own properties.
fn wrapper_prop(obj: &ObjRef, name: &str) -> Option<Prop> {
    if let Some(p) = own_prop(obj, name) {
        return Some(p);
    }
    let proto = obj.borrow().proto.clone()?;
    if is_dom_api_object(&proto) { own_prop(&proto, name) } else { None }
}

fn copy_shady_props(it: &mut Interp, obj: &ObjRef) {
    if !shady_active(it) || obj.borrow().props.contains_key("__veyra_shady_synced") {
        return;
    }
    for name in SHADY_METHODS {
        let Some(proto_prop) = nearest_proto_prop(obj, name) else { continue };
        let Some(value) = proto_prop.value.as_object() else { continue };
        if own_prop(&value, "__veyra_forward").is_some()
            || own_prop(&value, "__veyra_non_node_event_target").is_some()
        {
            continue;
        }
        // Resolve the prototype method on each call. Polyfills and page code
        // (ShadyDOM, then YouTube's delayed Polymer lifecycle patch) replace
        // these prototype methods after wrappers already exist; a one-time
        // copy would hide later patches from existing elements.
        let fallback = wrapper_prop(obj, name).map(|p| p.value);
        let method_name: &'static str = name;
        let trampoline = it.native(name, 0, move |it, this, args| {
            if let Some(this_obj) = this.as_object().cloned() {
                if let Some(prop) = nearest_proto_prop(&this_obj, method_name) {
                    let forward = prop
                        .value
                        .as_object()
                        .map(|o| {
                            own_prop(o, "__veyra_forward").is_some()
                                || own_prop(o, "__veyra_non_node_event_target").is_some()
                        })
                        .unwrap_or(false);
                    if !forward && prop.value.is_callable() {
                        return it.call_value(&prop.value, this.clone(), args);
                    }
                }
            }
            if let Some(f) = fallback.clone() {
                if f.is_callable() {
                    return it.call_value(&f, this.clone(), args);
                }
            }
            Ok(Value::Undefined)
        });
        define_with(obj, name, trampoline, true, false, true);
    }
    for name in SHADY_ACCESSORS {
        // ShadyDOM's logical getters fall back to `__shady_native_*` when a
        // node has no logical entry yet. Native browser interfaces provide
        // those aliases from their own accessor descriptors; our wrappers
        // carry the accessors themselves, so preserve them here.
        if let Some(own) = wrapper_prop(obj, name) {
            let alias = format!("__shady_native_{name}");
            if wrapper_prop(obj, &alias).is_none() && own.get.is_some() {
                define_accessor(obj, &alias, own.get.clone(), own.set.clone(), false);
            }
        }
        let Some(proto_prop) = nearest_proto_prop(obj, name) else { continue };
        if proto_prop.get.is_none() {
            continue;
        }
        let own = wrapper_prop(obj, name);
        if let Some(own) = own {
            if same_function(&own.get, &proto_prop.get) && same_function(&own.set, &proto_prop.set) {
                continue;
            }
        }
        define_accessor(obj, name, proto_prop.get, proto_prop.set, false);
    }
    // ShadyDOM's own attachShadow runs: it builds a ShadyRoot and composes
    // the host's light children into its slots. A shortcut that made the
    // root an alias of the host left every component's light and shadow
    // children side by side, undistributed (YouTube's drawer covered the
    // whole page).
    define_with(obj, "__veyra_shady_synced", Value::Bool(true), true, false, true);
}

/// Re-applies ShadyDOM's patched tree layer to wrappers that already exist
/// when the polyfill finishes installing itself.
pub fn sync_shady_wrappers(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    if !shady_active(it) {
        return;
    }
    let wrappers: Vec<ObjRef> = state
        .borrow()
        .wrappers
        .values()
        .filter_map(|v| v.as_object().cloned())
        .collect();
    for obj in wrappers {
        copy_shady_props(it, &obj);
    }
}

pub fn wrap(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId) -> Value {
    if node == crate::state::WINDOW {
        return Value::Object(it.global.clone());
    }
    if let Some(v) = state.borrow().wrappers.get(&node) {
        return v.clone();
    }
    let obj = it.object();
    let obj_ref = obj.as_object().unwrap().clone();
    define(&obj_ref, "__node", Value::Number(node.0 as f64));
    define(&obj_ref, "__shady", it.object());
    let is_doc = state
        .borrow()
        .doc
        .node(node)
        .map(|n| matches!(n.node_type, NodeType::Document))
        .unwrap_or(false);
    let class_proto = wrapper_proto(state, node).and_then(|p| p.as_object().cloned());
    if is_doc {
        // The one document keeps its own copy of the node API.
        if let Some(proto_ref) = class_proto {
            obj_ref.borrow_mut().proto = Some(proto_ref);
        }
        dom_api::define_node_api(it, &obj_ref, state, node);
    } else {
        let api = dom_api_object(it, state, node, class_proto);
        obj_ref.borrow_mut().proto = Some(api);
    }
    if is_doc {
        dom_api::define_document_api(it, &obj_ref, state, node);
        let st = state.clone();
        getter(it, &obj_ref, "currentScript", &st, node, |it, st, _| {
            let current = st.borrow().current_script;
            match current {
                Some(id) => Ok(wrap(it, st, id)),
                None => Ok(Value::Null),
            }
        });
    }
    let is_style = state.borrow().doc.tag_name(node) == "style";
    if is_style {
        let st = state.clone();
        let sheet = it.object();
        if let Some(sh) = sheet.as_object().cloned() {
            // Rules added through CSSOM, with the index each was inserted at
            // in the sheet's rule list. They render through `extra_css`;
            // `cssRules` merges them with the element's own rules.
            let inserted: Rc<RefCell<Vec<(usize, String)>>> = Rc::new(RefCell::new(Vec::new()));
            fn merged(st: &Rc<RefCell<DomState>>, node: NodeId, inserted: &[(usize, String)]) -> Vec<String> {
                let mut rules = split_css_rules(&st.borrow().doc.text_content(node));
                for (idx, rule) in inserted {
                    let at = (*idx).min(rules.len());
                    rules.insert(at, rule.clone());
                }
                rules
            }
            let st2 = st.clone();
            let ins = inserted.clone();
            define(&sh, "insertRule", it.native("insertRule", 1, move |it, _, args| {
                let rule = it.to_string(&arg(&args, 0))?.trim().to_string();
                let len = merged(&st2, node, &ins.borrow()).len();
                let index = match args.get(1) {
                    Some(v) if !v.is_undefined() => {
                        let n = it.to_number_value(v)?;
                        if !(n >= 0.0) || n as usize > len {
                            let e = it.make_error("Error", "insertRule: index is out of range");
                            if let Some(o) = e.as_object() {
                                define(o, "name", Value::string("IndexSizeError"));
                            }
                            return Err(JsError::throw(e));
                        }
                        n as usize
                    }
                    _ => 0,
                };
                ins.borrow_mut().push((index, rule.clone()));
                st2.borrow_mut().extra_css.push(rule);
                st2.borrow_mut().mark_rule_dirty();
                Ok(Value::Number(index as f64))
            }));
            let st2 = st.clone();
            let ins = inserted.clone();
            define(&sh, "deleteRule", it.native("deleteRule", 1, move |it, _, args| {
                let index = it.to_number_value(&arg(&args, 0))?;
                let rules = merged(&st2, node, &ins.borrow());
                let Some(text) = rules.get(index.max(0.0) as usize).cloned() else {
                    return Ok(Value::Undefined);
                };
                let mut list = ins.borrow_mut();
                if let Some(pos) = list.iter().position(|(_, r)| *r == text) {
                    list.remove(pos);
                    let mut s = st2.borrow_mut();
                    if let Some(p) = s.extra_css.iter().position(|r| *r == text) {
                        s.extra_css.remove(p);
                    }
                    s.mark_rule_dirty();
                }
                Ok(Value::Undefined)
            }));
            let st2 = st.clone();
            let ins = inserted.clone();
            let get_rules = it.native("cssRules", 0, move |it, _, _| {
                let rules: Vec<Value> = merged(&st2, node, &ins.borrow())
                    .into_iter()
                    .map(|css_text| {
                        let rule = it.object();
                        if let Some(o) = rule.as_object() {
                            if !css_text.starts_with('@') {
                                if let Some((sel, _)) = css_text.split_once('{') {
                                    define(o, "selectorText", Value::string(sel.trim()));
                                }
                                define(o, "type", Value::Number(1.0));
                            }
                            define(o, "cssText", Value::string(css_text));
                        }
                        rule
                    })
                    .collect();
                Ok(it.array_from(rules))
            });
            define_accessor(&sh, "cssRules", Some(get_rules.clone()), None, true);
            define_accessor(&sh, "rules", Some(get_rules), None, false);
            define(&sh, "disabled", Value::Bool(false));
            define(&sh, "ownerNode", obj.clone());
        }
        define(&obj_ref, "sheet", sheet);
    }
    copy_shady_props(it, &obj_ref);
    state.borrow_mut().wrappers.insert(node, obj.clone());
    obj
}

/// Builds a JavaScript array of node wrappers without overlapping borrows.
pub(crate) fn wrappers(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    nodes: impl IntoIterator<Item = NodeId>,
) -> Value {
    let mut values = Vec::new();
    for n in nodes {
        values.push(wrap(it, state, n));
    }
    it.array_from(values)
}

/// An iterator over `values` (an Array Iterator), for `[Symbol.iterator]`
/// and `values()` methods: callers step it with `next()`.
pub(crate) fn array_iterator(it: &mut Interp, values: Vec<Value>) -> Result<Value, JsError> {
    let array = it.array_from(values);
    let method = it.get_member(array.clone(), "@@symbol:Symbol.iterator")?;
    it.call_value(&method, array, Vec::new())
}

/// A static `NodeList`/`HTMLCollection`: an array of wrappers (so array
/// code keeps working) whose prototype is the named interface's, which adds
/// `item()`/`namedItem()` and makes `instanceof NodeList` true.
pub(crate) fn collection(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    nodes: impl IntoIterator<Item = NodeId>,
    interface: &str,
) -> Value {
    let list = wrappers(it, state, nodes);
    let ctor = it.get_member(Value::Object(it.global.clone()), interface).unwrap_or(Value::Undefined);
    if ctor.is_callable() {
        if let Ok(Value::Object(proto)) = it.get_member(ctor, "prototype") {
            if let Some(o) = list.as_object() {
                o.borrow_mut().proto = Some(proto);
            }
        }
    }
    list
}

/// A selector matching elements that carry every class in `names`
/// (`getElementsByClassName("a b")`), with each class escaped so Tailwind's
/// `md:flex` stays a class name. None when `names` lists no class.
pub(crate) fn class_selector(names: &str) -> Option<String> {
    let mut sel = String::new();
    for class in names.split_ascii_whitespace() {
        sel.push('.');
        for (i, c) in class.chars().enumerate() {
            if c.is_ascii_alphabetic() || c == '_' || c == '-' || !c.is_ascii() || (i > 0 && c.is_ascii_digit()) {
                sel.push(c);
            } else if c.is_ascii_digit() {
                sel.push_str(&format!("\\{:x} ", c as u32));
            } else {
                sel.push('\\');
                sel.push(c);
            }
        }
    }
    (!sel.is_empty()).then_some(sel)
}

/// Every element in the document, including shadow trees.
pub(crate) fn collect_elements(doc: &Document) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack: Vec<NodeId> = doc.children(doc.root).iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        if doc.node(n).map(|node| node.is_element()).unwrap_or(false) {
            out.push(n);
        }
        if let Some(root) = doc.shadow_root(n).or_else(|| doc.shady_root(n)) {
            stack.extend(doc.children(root).iter().rev().copied());
        }
        stack.extend(doc.children(n).iter().rev().copied());
    }
    out
}

/// Lifecycle callbacks may be `async`. Their rejections never reach the DOM
/// turn that invoked them, so a failing `connectedCallback` used to stall a
/// page silently. Browsers report these as unhandled rejections; do the same
/// so the failure lands in the console instead of vanishing.
fn report_async_failure(it: &mut Interp, value: Value) {
    // A synchronous lifecycle callback returns `undefined`; only a returned
    // object can be a thenable, and probing a primitive here used to raise a
    // TypeError that made ordinary elements look broken under debug logging.
    if !value.is_object() {
        return;
    }
    let is_thenable = it
        .get_member(value.clone(), "then")
        .map(|f| f.is_callable())
        .unwrap_or(false);
    if !is_thenable {
        return;
    }
    let Ok(catch) = it.get_member(value.clone(), "catch") else { return };
    if !catch.is_callable() {
        return;
    }
    let log = it.native("", 1, |it, _, args| {
        let error = args.first().cloned().unwrap_or(Value::Undefined);
        let mut text = it
            .to_string(&error)
            .unwrap_or_else(|_| "uncaught rejection".into());
        if let Ok(stack) = it.get_member(error, "stack") {
            if let Ok(stack) = it.to_string(&stack) {
                if !stack.is_empty() && stack != "undefined" && stack != "null" {
                    text.push('\n');
                    text.push_str(&stack);
                }
            }
        }
        it.host.log("error", &format!("Uncaught (in promise) {text}"));
        Ok(Value::Undefined)
    });
    let _ = it.call_value(&catch, value, vec![log]);
}

fn call_lifecycle(it: &mut Interp, target: &Value, name: &str, args: Vec<Value>) -> Result<(), JsError> {
    if std::env::var_os("VEYRA_DEBUG_LIFECYCLE").is_some() {
        let tag = it
            .get_member(target.clone(), "tagName")
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        eprintln!("[veyra] lifecycle {name} <{tag}>", tag = tag.to_ascii_lowercase());
    }
    let f = it.get_member(target.clone(), name)?;
    if f.is_callable() {
        match it.call_value(&f, target.clone(), args) {
            Ok(value) => report_async_failure(it, value),
            Err(e) => {
                if std::env::var_os("VEYRA_DEBUG_LIFECYCLE").is_some() {
                    eprintln!("[veyra] lifecycle {name} failed: {e}");
                }
            }
        }
        return Ok(());
    }
    // PolySi's sink elements register a mount wrapper without the standard
    // custom-element lifecycle methods on its prototype. Their controller
    // (`polymerController`) owns connectedCallback/disconnectedCallback and the
    // patched DOM path is what normally invokes it. Native DOM operations in
    // this engine bypass that patch, so forward the lifecycle to the
    // controller when the wrapper has no method of its own.
    let pc = it.get_member(target.clone(), "polymerController")?;
    if pc.is_object() {
        let f = it.get_member(pc.clone(), name)?;
        if f.is_callable() {
            let _ = it.call_value(&f, pc, args);
        }
    }
    Ok(())
}

/// Runs a custom element constructor against the existing DOM wrapper. This
/// keeps the wrapper identity stable while giving `this` the class prototype
/// and running field initializers and the constructor body.
pub(crate) fn upgrade_element(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId) {
    if state.borrow().upgraded_elements.contains(&node) {
        return;
    }
    let (tag, ctor) = {
        let s = state.borrow();
        let tag = s.doc.tag_name(node).to_string();
        let ctor = s.custom_elements.get(&tag).cloned();
        (tag, ctor)
    };
    let Some(ctor) = ctor else { return };
    let _ = tag;
    let proto = it
        .get_member(ctor.clone(), "prototype")
        .ok()
        .and_then(|v| v.as_object().cloned());
    let wrapper = wrap(it, state, node);
    // Polymer's property finalisation reads generated accessors from the
    // prototype while it is still being built. Those accessors read
    // `this.__data`, so the prototype needs its data store before any
    // constructor runs; JavaScript does not guard that read on its own.
    if let Some(proto_obj) = proto.as_ref() {
        if it
            .get_member(Value::Object(proto_obj.clone()), "__data")
            .map(|v| v.is_undefined())
            .unwrap_or(true)
        {
            define(proto_obj, "__data", Value::Object(new_object(None)));
        }
    }
    // A binding may have assigned properties before the element was upgraded
    // (for example Polymer template bindings on a custom element created in
    // inert template content). Own data properties would shadow the class
    // accessors installed during upgrade, so keep their values aside and
    // re-apply them through the upgraded wrapper after construction.
    let mut pre_props: Vec<(String, Value)> = Vec::new();
    if let Some(obj) = wrapper.as_object().cloned() {
        let mut o = obj.borrow_mut();
        let keys: Vec<String> = o
            .props
            .iter()
            .filter(|(k, p)| {
                !k.starts_with("__")
                    && p.get.is_none()
                    && p.set.is_none()
                    && !p.value.is_callable()
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            if let Some(p) = o.props.remove(&k) {
                pre_props.push((k, p.value));
            }
        }
    }
    if let (Some(obj), Some(proto)) = (wrapper.as_object().cloned(), proto) {
        set_wrapper_class(it, state, &obj, node, proto);
    }
    // Observed attributes are read once so attribute changes can be filtered.
    let observed = it
        .get_member(ctor.clone(), "observedAttributes")
        .ok()
        .and_then(|v| it.iterate(&v).ok())
        .map(|vals| {
            vals.into_iter()
                .filter_map(|v| it.to_string(&v).ok())
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    {
        let mut s = state.borrow_mut();
        s.upgraded_elements.insert(node);
        if !observed.is_empty() {
            s.observed_attributes.insert(node, observed.clone());
        }
    }
    // Calling a class constructor as a function is exactly what an upgrade
    // needs: `this` is already the wrapped element, so `super()` and all DOM
    // methods operate on the real node.
    let saved_constructing = state.borrow_mut().constructing_element.replace(wrapper.clone());
    it.allow_class_call = true;
    let construct_result = it.call_value(&ctor, wrapper.clone(), Vec::new());
    it.allow_class_call = false;
    state.borrow_mut().constructing_element = saved_constructing;
    for (name, value) in pre_props {
        let _ = it.set_member(wrapper.clone(), &name, value);
    }
    if let Err(err) = construct_result {
        // A constructor exception during upgrade is reported to the page's
        // error channel (as the HTML standard requires) rather than swallowed.
        it.host.log(
            "error",
            &format!(
                "custom element <{}> upgrade failed: {}: {} [line {}] [stack: {}]",
                tag,
                err.kind,
                err.message,
                err.line,
                err.stack.join("; ")
            ),
        );
    }
    // YouTube's PolySi wrapper class has no static observedAttributes; its
    // controller carries the list. Record it so later attribute changes reach
    // the controller (for example removing `disable-upgrade`).
    if let Ok(pc) = it.get_member(wrapper.clone(), "polymerController") {
        if pc.is_object() {
            if let Ok(list) = it.get_member(pc, "observedAttributes") {
                if let Ok(vals) = it.iterate(&list) {
                    let extra: Vec<String> = vals
                        .into_iter()
                        .filter_map(|v| it.to_string(&v).ok())
                        .collect();
                    if !extra.is_empty() {
                        let mut s = state.borrow_mut();
                        let entry = s.observed_attributes.entry(node).or_default();
                        for name in extra {
                            if !entry.contains(&name) {
                                entry.push(name);
                            }
                        }
                    }
                }
            }
        }
    }
    let attrs: Vec<(String, String)> = {
        let s = state.borrow();
        s.doc.attrs(node).iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    for (name, value) in attrs {
        if observed.iter().any(|a| a == &name) {
            let _ = call_lifecycle(
                it,
                &wrapper,
                "attributeChangedCallback",
                vec![Value::string(name), Value::Null, Value::string(value)],
            );
        }
    }
    if state.borrow().doc.is_in_document(node) {
        // The HTML standard reports a lifecycle exception to the error channel
        // instead of failing the upgrade; swallowing it entirely hides app
        // bugs, so surface it like the constructor path does.
        if let Err(err) = call_lifecycle(it, &wrapper, "connectedCallback", Vec::new()) {
            it.host.log(
                "error",
                &format!(
                    "custom element <{}> connectedCallback failed: {}: {} [line {}] [stack: {}]",
                    tag,
                    err.kind,
                    err.message,
                    err.line,
                    err.stack.join("; ")
                ),
            );
        }
        state.borrow_mut().connected_elements.insert(node);
    }
}

pub(crate) fn subtree_elements(doc: &Document, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if doc.is_element(n) {
            out.push(n);
        }
        if let Some(shadow) = doc.shadow_root(n).or_else(|| doc.shady_root(n)) {
            stack.extend(doc.children(shadow).iter().rev().copied());
        }
        stack.extend(doc.children(n).iter().rev().copied());
    }
    out
}

pub(crate) fn connect_subtree(it: &mut Interp, state: &Rc<RefCell<DomState>>, root: NodeId) {
    // Only defined custom elements have anything to upgrade or call. Pages
    // without any skipped the walk of every inserted subtree, which a table
    // script moving thousands of rows paid on each move.
    {
        let s = state.borrow();
        if s.custom_elements.is_empty() && s.upgraded_elements.is_empty() {
            return;
        }
    }
    if !state.borrow().doc.is_in_document(root) {
        return;
    }
    let nodes = subtree_elements(&state.borrow().doc, root);
    for node in nodes {
        let tag = state.borrow().doc.tag_name(node).to_string();
        if state.borrow().custom_elements.contains_key(&tag) {
            upgrade_element(it, state, node);
        }
        if state.borrow().upgraded_elements.contains(&node)
            && !state.borrow().connected_elements.contains(&node)
        {
            state.borrow_mut().connected_elements.insert(node);
            let wrapper = wrap(it, state, node);
            let _ = call_lifecycle(it, &wrapper, "connectedCallback", Vec::new());
        }
    }
}

pub(crate) fn disconnect_subtree(it: &mut Interp, state: &Rc<RefCell<DomState>>, root: NodeId) {
    // Only connected upgraded elements get a disconnectedCallback.
    if state.borrow().connected_elements.is_empty() {
        return;
    }
    let mut nodes = subtree_elements(&state.borrow().doc, root);
    nodes.reverse();
    for node in nodes {
        let was_connected = state.borrow_mut().connected_elements.remove(&node);
        if was_connected {
            let wrapper = wrap(it, state, node);
            let _ = call_lifecycle(it, &wrapper, "disconnectedCallback", Vec::new());
        }
    }
}

/// Runs queued attribute callbacks and connected/disconnected callbacks. Called
/// from the page pump after script turns so DOM changes settle in order.
pub(crate) fn run_custom_element_lifecycle(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    if state.borrow().custom_elements.is_empty() {
        state.borrow_mut().attribute_changes.clear();
        return;
    }
    let changes = std::mem::take(&mut state.borrow_mut().attribute_changes);
    for (node, name, old, new) in changes {
        if !state.borrow().upgraded_elements.contains(&node) {
            continue;
        }
        let wrapper = wrap(it, state, node);
        let args = vec![
            Value::string(name),
            old.map(Value::string).unwrap_or(Value::Null),
            new.map(Value::string).unwrap_or(Value::Null),
        ];
        let own = it
            .get_member(wrapper.clone(), "attributeChangedCallback")
            .unwrap_or(Value::Undefined);
        if own.is_callable() {
            let _ = call_lifecycle(it, &wrapper, "attributeChangedCallback", args);
        } else if let Ok(pc) = it.get_member(wrapper.clone(), "polymerController") {
            if pc.is_object() {
                if let Ok(f) = it.get_member(pc.clone(), "attributeChangedCallbackWrapper") {
                    if f.is_callable() {
                        let _ = it.call_value(&f, pc, args);
                    }
                }
            }
        }
    }
    let elements = collect_elements(&state.borrow().doc);
    for node in elements {
        let connected = state.borrow().doc.is_in_document(node);
        let active = state.borrow().connected_elements.contains(&node);
        if connected && !active {
            let wrapper = wrap(it, state, node);
            let own = it.get_member(wrapper.clone(), "connectedCallback").unwrap_or(Value::Undefined);
            let pc = it.get_member(wrapper.clone(), "polymerController").unwrap_or(Value::Undefined);
            let controller_lifecycle = pc.is_object()
                && it
                    .get_member(pc.clone(), "connectedCallback")
                    .map(|f| f.is_callable())
                    .unwrap_or(false);
            let upgraded = state.borrow().upgraded_elements.contains(&node);
            if upgraded || (!own.is_callable() && controller_lifecycle) {
                state.borrow_mut().connected_elements.insert(node);
                let _ = call_lifecycle(it, &wrapper, "connectedCallback", Vec::new());
            }
        } else if !connected && active {
            state.borrow_mut().connected_elements.remove(&node);
            let wrapper = wrap(it, state, node);
            let _ = call_lifecycle(it, &wrapper, "disconnectedCallback", Vec::new());
        }
    }
}

pub(crate) fn node_of(it: &mut Interp, v: &Value) -> Result<NodeId, JsError> {
    let n = it.get_member(v.clone(), "__node")?;
    match n {
        Value::Number(n) => Ok(NodeId(n as u32)),
        _ => Err(JsError::type_error("expected a DOM node")),
    }
}

pub(crate) fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

pub(crate) fn strict(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => Rc::ptr_eq(x, y),
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Null, Value::Null) | (Value::Undefined, Value::Undefined) => true,
        _ => false,
    }
}

/// Queues the MutationObserver microtask when a DOM call produced records
/// and none is queued yet, so observers run in microtask order: before a
/// promise reaction queued after the change, as in browsers.
pub(crate) fn queue_mutation_delivery(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let queue = {
        let mut s = state.borrow_mut();
        if s.mutation_delivery_pending && !s.mutation_microtask_queued {
            s.mutation_microtask_queued = true;
            true
        } else {
            false
        }
    };
    if queue {
        let st = state.clone();
        it.microtasks.push_back(Box::new(move |it: &mut Interp| {
            st.borrow_mut().mutation_microtask_queued = false;
            event_api::deliver_mutation_records(it, &st).map(|_| ())
        }));
    }
}

thread_local! {
    /// Set while `define_node_api` fills a shared API object: the helpers
    /// below then take their node from the receiver instead of capturing it.
    static SHARED_API: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The node a DOM method was called on. Methods on a shared API object read
/// it from the receiver's `__node`, so `Element.prototype.x.call(el)` and
/// `el.x()` both work; any other receiver is an illegal invocation, as in
/// Chromium. Methods defined for one node (the document's) keep that node.
fn receiver(this: &Value, captured: Option<NodeId>) -> Result<NodeId, JsError> {
    if let Some(n) = captured {
        return Ok(n);
    }
    if let Value::Object(o) = this {
        if let Some(p) = o.borrow().props.get("__node") {
            if let Value::Number(n) = p.value {
                return Ok(NodeId(n as u32));
            }
        }
    }
    Err(JsError::type_error("Illegal invocation"))
}

fn captured_node(node: NodeId) -> Option<NodeId> {
    if SHARED_API.with(|c| c.get()) { None } else { Some(node) }
}

pub(crate) fn getter<F>(it: &mut Interp, obj: &ObjRef, name: &str, state: &Rc<RefCell<DomState>>, node: NodeId, f: F)
where
    F: Fn(&mut Interp, &Rc<RefCell<DomState>>, NodeId) -> Result<Value, JsError> + 'static,
{
    let st = state.clone();
    let cap = captured_node(node);
    let fun = it.native(name, 0, move |it, this, _| f(it, &st, receiver(&this, cap)?));
    define_accessor(obj, name, Some(fun), None, false);
}

pub(crate) fn getset<F, S>(
    it: &mut Interp,
    obj: &ObjRef,
    name: &str,
    state: &Rc<RefCell<DomState>>,
    node: NodeId,
    get: F,
    set: S,
) where
    F: Fn(&mut Interp, &Rc<RefCell<DomState>>, NodeId) -> Result<Value, JsError> + 'static,
    S: Fn(&mut Interp, &Rc<RefCell<DomState>>, NodeId, Value) -> Result<(), JsError> + 'static,
{
    let st = state.clone();
    let cap = captured_node(node);
    let g = it.native(name, 0, move |it, this, _| get(it, &st, receiver(&this, cap)?));
    let st = state.clone();
    let s = it.native(name, 1, move |it, this, args| {
        let r = set(it, &st, receiver(&this, cap)?, arg(&args, 0)).map(|_| Value::Undefined);
        queue_mutation_delivery(it, &st);
        r
    });
    define_accessor(obj, name, Some(g), Some(s), false);
}

pub(crate) fn method<F>(
    it: &mut Interp,
    obj: &ObjRef,
    name: &str,
    len: usize,
    state: &Rc<RefCell<DomState>>,
    node: NodeId,
    f: F,
) where
    F: Fn(&mut Interp, &Rc<RefCell<DomState>>, NodeId, Vec<Value>) -> Result<Value, JsError> + 'static,
{
    let st = state.clone();
    let cap = captured_node(node);
    let fun = it.native(name, len, move |it, this, args| {
        let r = f(it, &st, receiver(&this, cap)?, args);
        queue_mutation_delivery(it, &st);
        r
    });
    define_with(obj, &format!("__shady_native_{name}"), fun.clone(), true, false, true);
    define(obj, name, fun);
}

/// A minimal synchronous `XMLHttpRequest` used by older page scripts and
/// analytics beacons. Supports open/send/setRequestHeader and the common
/// callback properties; it completes before `send` returns.
fn make_xhr(it: &mut Interp) -> Value {
    let obj = it.object();
    let o = obj.as_object().unwrap().clone();
    define(&o, "readyState", Value::Number(0.0));
    define(&o, "status", Value::Number(0.0));
    define(&o, "statusText", Value::string(""));
    define(&o, "responseText", Value::string(""));
    define(&o, "response", Value::string(""));
    define(&o, "onload", Value::Null);
    define(&o, "onerror", Value::Null);
    define(&o, "onreadystatechange", Value::Null);
    define(&o, "open", it.native("open", 2, |it, this, args| {
        let method = it.to_string(&arg(&args, 0))?.to_uppercase();
        let url = it.to_string(&arg(&args, 1))?;
        it.set_member(this.clone(), "__method", Value::string(method))?;
        it.set_member(this.clone(), "__url", Value::string(url))?;
        it.set_member(this.clone(), "readyState", Value::Number(1.0))?;
        Ok(Value::Undefined)
    }));
    define(&o, "setRequestHeader", it.native("setRequestHeader", 2, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        let current = it.get_member(this.clone(), "__headers").unwrap_or(Value::Undefined);
        let array = if current.is_object() {
            current
        } else {
            let a = it.array_from(vec![]);
            it.set_member(this.clone(), "__headers", a.clone())?;
            a
        };
        if let Some(a) = array.as_object() {
            if let ObjKind::Array(values) = &mut a.borrow_mut().kind {
                values.push(Value::string(format!("{name}\u{1}{value}")));
            }
        }
        Ok(Value::Undefined)
    }));
    define(&o, "getAllResponseHeaders", it.native("getAllResponseHeaders", 0, |it, this, _| {
        Ok(it
            .get_member(this, "__responseHeaders")
            .unwrap_or(Value::Undefined))
    }));
    define(&o, "send", it.native("send", 1, |it, this, args| {
        let method = it
            .get_member(this.clone(), "__method")
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "GET".into());
        let url = it
            .get_member(this.clone(), "__url")
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_default();
        let mut headers = Vec::new();
        if let Some(arr) = it
            .get_member(this.clone(), "__headers")
            .ok()
            .and_then(|v| v.as_object().cloned())
        {
            let entries = array_values(&Value::Object(arr)).unwrap_or_default();
            for entry in entries {
                if let Some(s) = entry.as_str() {
                    if let Some((k, v)) = s.split_once('\u{1}') {
                        headers.push((k.to_string(), v.to_string()));
                    }
                }
            }
        }
        let body = match args.first().filter(|v| !v.is_nullish()) {
            Some(v) => Some(it.request_body_bytes(v)?),
            None => None,
        };
        match it
            .host
            .fetch(&method, &url, &headers, body.as_deref(), "follow", "cors", "same-origin")
        {
            Ok(resp) => {
                if std::env::var_os("VEYRA_DEBUG_FETCH").is_some() {
                    eprintln!(
                        "  xhr {method} {} -> {} head={:?}",
                        &url.chars().take(70).collect::<String>(),
                        resp.status,
                        resp.body.chars().take(28).collect::<String>()
                    );
                }
                let text = resp.body;
                let mut header_text = String::new();
                for (k, v) in &resp.headers {
                    header_text.push_str(k);
                    header_text.push_str(": ");
                    header_text.push_str(v);
                    header_text.push_str("\r\n");
                }
                it.set_member(this.clone(), "status", Value::Number(resp.status as f64))?;
                it.set_member(this.clone(), "responseText", Value::string(text.clone()))?;
                it.set_member(this.clone(), "response", Value::string(text))?;
                it.set_member(this.clone(), "__responseHeaders", Value::string(header_text))?;
                it.set_member(this.clone(), "readyState", Value::Number(4.0))?;
                for name in ["onreadystatechange", "onload"] {
                    let cb = it.get_member(this.clone(), name)?;
                    if cb.is_callable() {
                        it.call_value(&cb, this.clone(), vec![])?;
                    }
                }
            }
            Err(msg) => {
                it.set_member(this.clone(), "readyState", Value::Number(4.0))?;
                let cb = it.get_member(this.clone(), "onerror")?;
                if cb.is_callable() {
                    it.call_value(&cb, this.clone(), vec![Value::string(msg)])?;
                }
            }
        }
        Ok(Value::Undefined)
    }));
    define(&o, "abort", it.native("abort", 0, |_, _, _| Ok(Value::Undefined)));
    obj
}

pub(crate) fn set_attribute(state: &Rc<RefCell<DomState>>, node: NodeId, name: &str, value: &str) {
    let mut s = state.borrow_mut();
    let old = s.doc.attr(node, name).map(|v| v.to_string());
    // Setting an attribute to the value it already has changes nothing: the
    // DOM spec's "change an attribute" returns before queueing a mutation
    // record or an attributeChangedCallback. Lit-based components reflect
    // their props with `setAttribute` on every render, and a MutationObserver
    // that reacts by re-rendering only settles if the same-value write is
    // silent (MDN's mdn-button looped 6,571 times in six seconds otherwise).
    if old.as_deref() == Some(value) {
        return;
    }
    if (name == "src" || name == "srcset") && s.doc.tag_name(node) == "img" {
        s.images_dirty = true;
        s.script_images.insert(node);
    }
    s.next_old_value = old.clone();
    s.doc.set_attr(node, name, value);
    if s
        .observed_attributes
        .get(&node)
        .map(|attrs| attrs.iter().any(|a| a == name))
        .unwrap_or(false)
    {
        s.attribute_changes.push((
            node,
            name.to_string(),
            old,
            Some(value.to_string()),
        ));
    }
    s.note_mutation(crate::state::Mutation {
        kind: "attributes",
        target: node,
        added: vec![],
        removed: vec![],
        attribute: Some(name.to_string()),
    });
}

pub(crate) fn make_selection(it: &mut Interp) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        for name in ["removeAllRanges", "addRange", "empty", "collapse", "setPosition", "selectAllChildren"] {
            define(o, name, it.native(name, 1, |_, _, _| Ok(Value::Undefined)));
        }
        define(o, "toString", it.native("toString", 0, |_, _, _| Ok(Value::string(""))));
        define(o, "rangeCount", Value::Number(0.0));
        define(o, "isCollapsed", Value::Bool(true));
    }
    obj
}

fn make_location(it: &mut Interp, state: &Rc<RefCell<DomState>>) -> Value {
    let obj = it.object();
    let url = state.borrow().base.clone();
    let _ = url;
    if let Some(o) = obj.as_object() {
        let st_href = state.clone();
        let get_href = it.native("href", 0, move |_, _, _| {
            Ok(Value::string(st_href.borrow().base.to_string()))
        });
        let st_href_set = state.clone();
        let set_href = it.native("href", 1, move |it, _, args| {
            let s = it.to_string(&arg(&args, 0))?;
            let u = st_href_set.borrow().resolve(&s);
            st_href_set.borrow_mut().navigation = Some(u);
            Ok(Value::Undefined)
        });
        define_accessor(o, "href", Some(get_href), Some(set_href), true);
        // The other fields are live views of the document URL, so
        // history.pushState / replaceState and fragment changes show up in
        // `location` the way they do in browsers.
        for name in ["protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin"] {
            let st = state.clone();
            let getter = it.native(name, 0, move |_, _, _| {
                Ok(Value::string(location_field(&st.borrow().base, name)))
            });
            define_accessor(o, name, Some(getter), None, true);
        }
        let st = state.clone();
        define(o, "assign", it.native("assign", 1, move |it, _, args| {
            let s = it.to_string(&arg(&args, 0))?;
            let u = st.borrow().resolve(&s);
            st.borrow_mut().navigation = Some(u);
            Ok(Value::Undefined)
        }));
        let st = state.clone();
        define(o, "replace", it.native("replace", 1, move |it, _, args| {
            let s = it.to_string(&arg(&args, 0))?;
            let u = st.borrow().resolve(&s);
            st.borrow_mut().navigation = Some(u);
            Ok(Value::Undefined)
        }));
        let st = state.clone();
        define(o, "reload", it.native("reload", 0, move |_, _, _| {
            st.borrow_mut().reload = true;
            Ok(Value::Undefined)
        }));
        let st = state.clone();
        define(o, "toString", it.native("toString", 0, move |_, _, _| {
            Ok(Value::string(st.borrow().base.to_string()))
        }));
    }
    obj
}

/// One component of a URL, serialized the way `Location` and `URL` expose it.
fn location_field(url: &veyra_common::Url, name: &str) -> String {
    let default_port = matches!(
        (url.scheme.as_str(), url.port),
        ("http", Some(80)) | ("https", Some(443)) | ("ws", Some(80)) | ("wss", Some(443))
    );
    let port = if default_port { None } else { url.port };
    match name {
        "protocol" => format!("{}:", url.scheme),
        "host" => match port {
            Some(p) => format!("{}:{p}", url.host),
            None => url.host.clone(),
        },
        "hostname" => url.host.clone(),
        "port" => port.map(|p| p.to_string()).unwrap_or_default(),
        "pathname" => url.path.clone(),
        "search" => url.query.as_ref().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default(),
        "hash" => url.fragment.as_ref().filter(|f| !f.is_empty()).map(|f| format!("#{f}")).unwrap_or_default(),
        "origin" => {
            if url.host.is_empty() {
                "null".to_string()
            } else {
                format!("{}://{}", url.scheme, location_field(url, "host"))
            }
        }
        _ => String::new(),
    }
}

/// Splits a stylesheet into its top-level rules so CSSOM edits can insert and
/// delete them by index instead of only replacing the whole sheet.
fn split_css_rules(css: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_string: Option<char> = None;
    let mut in_comment = false;
    let mut chars = css.chars().peekable();
    while let Some(c) = chars.next() {
        if in_comment {
            if c == '*' && chars.peek() == Some(&'/') {
                cur.push(c);
                cur.push('/');
                chars.next();
                in_comment = false;
            } else {
                cur.push(c);
            }
            continue;
        }
        if let Some(q) = in_string {
            cur.push(c);
            if c == q {
                in_string = None;
            }
            continue;
        }
        match c {
            '/' if chars.peek() == Some(&'*') => {
                cur.push(c);
                cur.push('*');
                chars.next();
                in_comment = true;
            }
            '"' | '\'' => {
                in_string = Some(c);
                cur.push(c);
            }
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
                if depth == 0 && !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                    cur.clear();
                }
            }
            ';' if depth == 0 => {
                cur.push(c);
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// The selector features the selector engine implements. CSS nesting's `&`
/// is expanded by the stylesheet parser; `::part()`, `::slotted()` and
/// `:state()` are still unsupported.
fn css_supports_selector(selector: &str) -> bool {
    let sel = selector.trim();
    !sel.is_empty()
        && !sel.contains("::part(")
        && !sel.contains("::slotted(")
        && !sel.contains(":state(")
}

/// `rootMargin`: one to four `px` or `%` lengths, CSS margin order.
fn parse_root_margin(text: &str) -> [(f32, bool); 4] {
    let parts: Vec<(f32, bool)> = text
        .split_ascii_whitespace()
        .filter_map(|p| {
            if let Some(v) = p.strip_suffix("px") {
                v.parse::<f32>().ok().map(|v| (v, false))
            } else if let Some(v) = p.strip_suffix('%') {
                v.parse::<f32>().ok().map(|v| (v, true))
            } else {
                p.parse::<f32>().ok().filter(|v| *v == 0.0).map(|v| (v, false))
            }
        })
        .collect();
    let zero = (0.0, false);
    match parts.as_slice() {
        [a] => [*a; 4],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d, ..] => [*a, *b, *c, *d],
        [] => [zero; 4],
    }
}

fn format_root_margin(m: &[(f32, bool); 4]) -> String {
    m.iter()
        .map(|(v, pct)| format!("{}{}", v, if *pct { "%" } else { "px" }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Delivers `IntersectionObserver` entries for every target whose
/// intersection with its root crossed a threshold since the last delivery
/// (the first observation always delivers). Runs after layout, so scrolling a
/// page re-evaluates its targets the way Chromium's per-frame update does:
/// scroll-reveal animations and lazy loaders depended on that and stayed
/// hidden when entries were only ever delivered once, at `observe()`.
pub fn deliver_intersections(it: &mut Interp, state: &Rc<RefCell<DomState>>) -> bool {
    use veyra_common::Rect;
    let batches: Vec<(Value, Value, Vec<(Value, Rect, Rect, Rect, bool, f64)>)> = {
        let mut s = state.borrow_mut();
        let mut targets = std::mem::take(&mut s.intersection_targets);
        if targets.is_empty() || s.layout_boxes().is_empty() {
            s.intersection_targets = targets;
            return false;
        }
        let scroll = s.scroll;
        let viewport = s.viewport;
        let mut out: Vec<(u64, Value, Value, Vec<(Value, Rect, Rect, Rect, bool, f64)>)> = Vec::new();
        for t in targets.iter_mut() {
            let boxes = s.layout_boxes();
            let doc = &s.doc;
            let root_rect = match t.root {
                Some(r) => boxes.get(&r).copied().map(|b| Rect::new(b.x - scroll.x, b.y - scroll.y, b.w, b.h)),
                None => Some(Rect::new(0.0, 0.0, viewport.w, viewport.h)),
            };
            let Some(root_rect) = root_rect else { continue };
            let px = |(v, pct): (f32, bool), basis: f32| if pct { v * basis / 100.0 } else { v };
            let root_rect = Rect::new(
                root_rect.x - px(t.margin[3], root_rect.w),
                root_rect.y - px(t.margin[0], root_rect.h),
                root_rect.w + px(t.margin[1], root_rect.w) + px(t.margin[3], root_rect.w),
                root_rect.h + px(t.margin[0], root_rect.h) + px(t.margin[2], root_rect.h),
            );
            let in_doc = doc.is_in_document(t.node);
            let target = boxes
                .get(&t.node)
                .copied()
                .filter(|_| in_doc)
                .map(|b| Rect::new(b.x - scroll.x, b.y - scroll.y, b.w, b.h));
            let (rect, inter, intersecting) = match target {
                Some(r) => {
                    // Edge-adjacent and zero-area targets still intersect
                    // (`Rect::new` clamps negative sizes, so compare edges).
                    let (x0, y0) = (r.x.max(root_rect.x), r.y.max(root_rect.y));
                    let (x1, y1) = ((r.x + r.w).min(root_rect.x + root_rect.w), (r.y + r.h).min(root_rect.y + root_rect.h));
                    let touching = x1 >= x0 && y1 >= y0;
                    (r, if touching { Rect::new(x0, y0, x1 - x0, y1 - y0) } else { Rect::new(0.0, 0.0, 0.0, 0.0) }, touching)
                }
                None => (Rect::new(0.0, 0.0, 0.0, 0.0), Rect::new(0.0, 0.0, 0.0, 0.0), false),
            };
            let area = rect.w as f64 * rect.h as f64;
            let ratio = if !intersecting {
                0.0
            } else if area > 0.0 {
                (inter.w as f64 * inter.h as f64 / area).min(1.0)
            } else {
                1.0
            };
            let crossed = if intersecting { t.thresholds.iter().filter(|th| ratio >= **th).count() } else { 0 };
            let now = (intersecting, crossed);
            if t.last == Some(now) {
                continue;
            }
            t.last = Some(now);
            let entry = (t.target.clone(), rect, inter, root_rect, intersecting, ratio);
            match out.iter_mut().find(|(id, ..)| *id == t.observer) {
                Some((.., list)) => list.push(entry),
                None => out.push((t.observer, t.callback.clone(), t.owner.clone(), vec![entry])),
            }
        }
        s.intersection_targets = targets;
        out.into_iter().map(|(_, cb, owner, list)| (cb, owner, list)).collect()
    };
    let ran = !batches.is_empty();
    let time = it.now_ms();
    for (callback, owner, list) in batches {
        let mut entries = Vec::with_capacity(list.len());
        for (target, rect, inter, root, intersecting, ratio) in list {
            let entry = it.object();
            if let Some(eo) = entry.as_object() {
                let make_rect = |it: &mut Interp, r: Rect| {
                    let v = it.object();
                    if let Some(ro) = v.as_object() {
                        for (k, n) in [
                            ("x", r.x), ("y", r.y), ("top", r.y), ("left", r.x),
                            ("right", r.x + r.w), ("bottom", r.y + r.h),
                            ("width", r.w), ("height", r.h),
                        ] {
                            define(ro, k, Value::Number(n as f64));
                        }
                    }
                    v
                };
                define(eo, "target", target);
                define(eo, "isIntersecting", Value::Bool(intersecting));
                define(eo, "isVisible", Value::Bool(false));
                define(eo, "intersectionRatio", Value::Number(ratio));
                define(eo, "time", Value::Number(time));
                let b = make_rect(it, rect);
                define(eo, "boundingClientRect", b);
                let i = make_rect(it, inter);
                define(eo, "intersectionRect", i);
                let r = make_rect(it, root);
                define(eo, "rootBounds", r);
            }
            entries.push(entry);
        }
        let array = it.array_from(entries);
        if let Err(e) = it.call_value(&callback, owner.clone(), vec![array, owner]) {
            let filename = state.borrow().doc.url.to_string();
            crate::event_api::report_exception(it, state, &e, &filename);
        }
    }
    ran
}

/// Delivers `ResizeObserver` entries: once after `observe()`, then whenever
/// the observed box (content box unless `box: 'border-box'`) changes size.
/// Carousels and virtual lists re-measure from these; delivering only the
/// first entry left them sized for the first layout.
pub fn deliver_resizes(it: &mut Interp, state: &Rc<RefCell<DomState>>) -> bool {
    type Sizes = (f32, f32, f32, f32, f32, f32);
    let batches: Vec<(Value, Value, Vec<(Value, Sizes)>)> = {
        let mut s = state.borrow_mut();
        let mut targets = std::mem::take(&mut s.resize_targets);
        if targets.is_empty() || s.layout_boxes().is_empty() {
            s.resize_targets = targets;
            return false;
        }
        let mut out: Vec<(u64, Value, Value, Vec<(Value, Sizes)>)> = Vec::new();
        for t in targets.iter_mut() {
            let boxes = s.layout_boxes();
            let metrics = s.layout_metrics();
            let styles = &s.styles;
            let doc = &s.doc;
            // (content w, content h, padding left, padding top, border-box w, border-box h)
            let sizes: Sizes = match (doc.is_in_document(t.node), boxes.get(&t.node), styles.styles.get(&t.node)) {
                (true, Some(b), Some(style)) => {
                    let basis = doc.parent(t.node).and_then(|p| boxes.get(&p)).map_or(b.w, |p| p.w);
                    let px = |l: &veyra_css::Length| l.resolve(basis).unwrap_or(0.0);
                    let (bl, br, bt, bb) = metrics
                        .get(&t.node)
                        .map_or((0.0, 0.0, 0.0, 0.0), |m| (m.border.left, m.border.right, m.border.top, m.border.bottom));
                    let (pl, pr, pt, pb) =
                        (px(&style.padding.left), px(&style.padding.right), px(&style.padding.top), px(&style.padding.bottom));
                    (
                        (b.w - bl - br - pl - pr).max(0.0),
                        (b.h - bt - bb - pt - pb).max(0.0),
                        pl,
                        pt,
                        b.w,
                        b.h,
                    )
                }
                _ => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            };
            let observed = if t.border_box { (sizes.4, sizes.5) } else { (sizes.0, sizes.1) };
            if t.last == Some(observed) {
                continue;
            }
            t.last = Some(observed);
            let entry = (t.target.clone(), sizes);
            match out.iter_mut().find(|(id, ..)| *id == t.observer) {
                Some((.., list)) => list.push(entry),
                None => out.push((t.observer, t.callback.clone(), t.owner.clone(), vec![entry])),
            }
        }
        s.resize_targets = targets;
        out.into_iter().map(|(_, cb, owner, list)| (cb, owner, list)).collect()
    };
    let ran = !batches.is_empty();
    let dpr = state.borrow().dpr;
    for (callback, owner, list) in batches {
        let mut entries = Vec::with_capacity(list.len());
        for (target, (w, h, x, y, bw, bh)) in list {
            let entry = it.object();
            if let Some(eo) = entry.as_object() {
                define(eo, "target", target);
                let rect = it.object();
                if let Some(ro) = rect.as_object() {
                    for (k, v) in [
                        ("x", x), ("y", y), ("left", x), ("top", y),
                        ("right", x + w), ("bottom", y + h), ("width", w), ("height", h),
                    ] {
                        define(ro, k, Value::Number(v as f64));
                    }
                }
                define(eo, "contentRect", rect);
                let size = |it: &mut Interp, inline: f32, block: f32| {
                    let o = it.object();
                    if let Some(oo) = o.as_object() {
                        define(oo, "inlineSize", Value::Number(inline as f64));
                        define(oo, "blockSize", Value::Number(block as f64));
                    }
                    it.array_from(vec![o])
                };
                let content = size(it, w, h);
                define(eo, "contentBoxSize", content);
                let border = size(it, bw, bh);
                define(eo, "borderBoxSize", border);
                let device = size(it, (w * dpr).round(), (h * dpr).round());
                define(eo, "devicePixelContentBoxSize", device);
            }
            entries.push(entry);
        }
        let array = it.array_from(entries);
        if let Err(e) = it.call_value(&callback, owner.clone(), vec![array, owner]) {
            let filename = state.borrow().doc.url.to_string();
            crate::event_api::report_exception(it, state, &e, &filename);
        }
    }
    ran
}
