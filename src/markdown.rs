use crate::config::Result;
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, html};
use resvg::{tiny_skia, usvg};

pub struct Document {
    pub storage: String,
    pub images: Vec<(String, Vec<u8>)>,
}

fn png(source: &str) -> Result<Vec<u8>> {
    if source.len() > 8192 || source.lines().count() > 150 {
        return Err("diagram exceeds 8 KiB or 150 lines");
    }
    let svg = mermaid_rs_renderer::render_strict(source, Default::default())
        .map_err(|_| "unsupported Mermaid syntax")?;
    let mut opt = usvg::Options::default();
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    opt.image_href_resolver.resolve_data = Box::new(|_, _, _| None);
    opt.fontdb_mut().load_system_fonts();
    let tree = usvg::Tree::from_str(&svg, &opt).map_err(|_| "invalid diagram")?;
    let size = tree.size().to_int_size();
    if size.width() > 4096 || size.height() > 4096 {
        return Err("diagram exceeds 4096 pixels");
    }
    let mut pixels = tiny_skia::Pixmap::new(size.width(), size.height()).ok_or("invalid size")?;
    pixels.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixels.as_mut(),
    );
    pixels.encode_png().map_err(|_| "PNG encoding failed")
}

pub fn convert(markdown: &str, id: &str) -> Result<Document> {
    let mut events = Vec::new();
    let mut images = Vec::new();
    let mut parser = Parser::new_ext(
        markdown,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    );
    while let Some(event) = parser.next() {
        match event {
            Event::Html(_) | Event::InlineHtml(_) | Event::Start(Tag::Image { .. }) => {
                return Err("raw HTML and external images are unsupported");
            }
            Event::Start(Tag::Link { ref dest_url, .. })
                if !dest_url.starts_with("https://") && !dest_url.starts_with('#') =>
            {
                return Err("only HTTPS and anchor links are allowed");
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang)))
                if lang.trim().eq_ignore_ascii_case("mermaid") =>
            {
                if images.len() >= 8 {
                    return Err("maximum eight diagrams per page");
                }
                let mut source = String::new();
                for e in parser.by_ref() {
                    match e {
                        Event::Text(t) => source.push_str(&t),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => return Err("malformed Mermaid block"),
                    }
                }
                let name = format!("{id}-{}.png", images.len() + 1);
                let bytes = png(&source)?;
                events.push(Event::Html(
                    format!(r#"<ac:image><ri:attachment ri:filename="{name}" /></ac:image>"#)
                        .into(),
                ));
                images.push((name, bytes));
            }
            e => events.push(e),
        }
    }
    let mut storage = String::new();
    html::push_html(&mut storage, events.into_iter());
    if storage.trim().is_empty() {
        return Err("empty page");
    }
    Ok(Document { storage, images })
}

#[test]
fn renders_png() {
    let doc = convert(
        "# Hola & adiós\n\n```mermaid\nflowchart LR\n A --> B\n```",
        "test",
    )
    .unwrap();
    assert!(doc.storage.contains("Hola &amp; adiós"));
    assert!(doc.storage.contains("test-1.png"));
    assert!(!doc.storage.contains("flowchart"));
    assert!(doc.images[0].1.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(convert("<script>bad()</script>", "x").is_err());
    assert!(convert("![x](file:///tmp/x)", "x").is_err());
}
