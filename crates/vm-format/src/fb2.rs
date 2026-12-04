use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine};
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use roxmltree::{Document, Node, ParsingOptions};
use vm_core::{ImportedChapter, ImportedText, TxtEncoding};

use crate::archive::{check_raster_signature, image_media_type, MAX_IMAGE_BYTES};
use crate::txt::title_author_from_filename;
use crate::FormatError;

const FB2_NAMESPACE: &str = "http://www.gribuser.ru/xml/fictionbook/2.0";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";
const MAX_FB2_BYTES: usize = 64 * 1024 * 1024;
// Leave room for line wrapping and glyph shaping in the reader.
const MAX_CHAPTER_CHARS: usize = 32_000;
const MAX_SECTION_TITLE_CHARS: usize = 256;

#[derive(Debug)]
pub struct ParsedFb2 {
    pub text: ImportedText,
    pub author: Option<String>,
    pub cover: Option<Vec<u8>>,
}

pub fn read_fb2(path: &Path) -> Result<ParsedFb2, FormatError> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_FB2_BYTES as u64 {
        return Err(FormatError::Fb2TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FB2_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    let file_name = path.file_name().map(|name| name.to_string_lossy());
    parse_fb2(&bytes, file_name.as_deref().unwrap_or_default())
}

pub fn parse_fb2(bytes: &[u8], file_name: &str) -> Result<ParsedFb2, FormatError> {
    if bytes.len() > MAX_FB2_BYTES {
        return Err(FormatError::Fb2TooLarge);
    }
    let xml = decode_xml(bytes)?;
    let doc = Document::parse_with_options(
        &xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 500_000,
        },
    )
    .map_err(FormatError::Fb2Xml)?;
    let root = doc.root_element();
    if !root.has_tag_name("FictionBook")
        || !matches!(root.tag_name().namespace(), None | Some(FB2_NAMESPACE))
    {
        return Err(FormatError::InvalidFb2("缺少 FictionBook 根元素"));
    }

    let (fallback_title, fallback_author) = title_author_from_filename(file_name);
    let title_info = child(root, "description").and_then(|node| child(node, "title-info"));
    let title = title_info
        .and_then(|node| child(node, "book-title"))
        .map(inline_text)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| fallback_title.to_owned());
    let authors: Vec<String> = title_info
        .into_iter()
        .flat_map(|node| node.children().filter(|node| node.has_tag_name("author")))
        .filter_map(author_name)
        .collect();
    let author = if authors.is_empty() {
        fallback_author.map(str::to_owned)
    } else {
        Some(authors.join(", "))
    };

    let mut chapters = Vec::new();
    for body in root.children().filter(|node| node.has_tag_name("body")) {
        collect_body(body, &mut chapters);
    }
    if chapters.is_empty() {
        return Err(FormatError::Empty);
    }
    Ok(ParsedFb2 {
        text: ImportedText {
            title,
            encoding: TxtEncoding::Utf8,
            chapters,
        },
        author,
        cover: title_info.and_then(|node| read_cover(root, node)),
    })
}

fn decode_xml(bytes: &[u8]) -> Result<Cow<'_, str>, FormatError> {
    let (encoding, skip) = Encoding::for_bom(bytes).unwrap_or_else(|| {
        let encoding = if bytes.starts_with(b"\x00<") {
            UTF_16BE
        } else if bytes.starts_with(b"<\x00") {
            UTF_16LE
        } else {
            UTF_8
        };
        (encoding, 0)
    });
    let encoding = if skip == 0 && encoding == UTF_8 {
        declared_encoding(bytes)?
    } else {
        encoding
    };
    encoding
        .decode_without_bom_handling_and_without_replacement(&bytes[skip..])
        .ok_or(FormatError::Fb2Encoding)
}

fn declared_encoding(bytes: &[u8]) -> Result<&'static Encoding, FormatError> {
    let Some(declaration) = bytes
        .strip_prefix(b"<?xml")
        .filter(|rest| rest.first().is_some_and(u8::is_ascii_whitespace))
    else {
        return Ok(UTF_8);
    };
    let end = declaration
        .windows(2)
        .position(|pair| pair == b"?>")
        .ok_or(FormatError::Fb2Encoding)?;
    let declaration =
        std::str::from_utf8(&declaration[..end]).map_err(|_| FormatError::Fb2Encoding)?;
    let Some((_, attribute)) = declaration.split_once("encoding") else {
        return Ok(UTF_8);
    };
    let value = attribute
        .trim_start()
        .strip_prefix('=')
        .ok_or(FormatError::Fb2Encoding)?
        .trim_start();
    let quote = value
        .chars()
        .next()
        .filter(|quote| matches!(quote, '"' | '\''))
        .ok_or(FormatError::Fb2Encoding)?;
    let (label, _) = value[1..]
        .split_once(quote)
        .ok_or(FormatError::Fb2Encoding)?;
    Encoding::for_label_no_replacement(label.as_bytes()).ok_or(FormatError::Fb2Encoding)
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|node| node.has_tag_name(name))
}

fn author_name(author: Node<'_, '_>) -> Option<String> {
    let name = ["first-name", "middle-name", "last-name"]
        .iter()
        .filter_map(|field| child(author, field).map(inline_text))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty() {
        child(author, "nickname")
            .map(inline_text)
            .filter(|name| !name.is_empty())
    } else {
        Some(name)
    }
}

fn inline_text(node: Node<'_, '_>) -> String {
    let mut text = String::new();
    let mut space = false;
    for ch in node
        .descendants()
        .filter(|node| node.is_text())
        .filter_map(|node| node.text())
        .flat_map(str::chars)
    {
        if ch.is_whitespace() {
            space = !text.is_empty();
        } else {
            if space {
                text.push(' ');
                space = false;
            }
            text.push(ch);
        }
    }
    text
}

fn collect_body(body: Node<'_, '_>, chapters: &mut Vec<ImportedChapter>) {
    // Keep section ordering and flush the parent text before opening a child section.
    let mut sections = vec![Section::new(body)];
    while let Some(section) = sections.last_mut() {
        let Some(node) = section.children.next() else {
            section.flush(chapters);
            sections.pop();
            continue;
        };
        match node.tag_name().name() {
            "section" => {
                section.flush(chapters);
                sections.push(Section::new(node));
            }
            "p" | "subtitle" | "v" | "text-author" | "date" | "th" | "td" => {
                section.push(inline_text(node), chapters);
            }
            "epigraph" | "poem" | "cite" | "table" => {
                section.push_container(node, chapters);
            }
            _ => {}
        }
    }
}

struct Section<'a, 'input> {
    children: roxmltree::Children<'a, 'input>,
    title: String,
    paragraphs: Vec<String>,
    chars: usize,
}

impl<'a, 'input> Section<'a, 'input> {
    fn new(node: Node<'a, 'input>) -> Self {
        let mut title = child(node, "title")
            .map(|title| {
                title
                    .children()
                    .filter(|node| node.has_tag_name("p"))
                    .map(inline_text)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        if let Some((index, _)) = title.char_indices().nth(MAX_SECTION_TITLE_CHARS) {
            title.truncate(index);
        }
        Self {
            children: node.children(),
            title,
            paragraphs: Vec::new(),
            chars: 0,
        }
    }

    fn push_container(&mut self, node: Node<'a, 'input>, chapters: &mut Vec<ImportedChapter>) {
        let mut stack = vec![node.children()];
        while let Some(children) = stack.last_mut() {
            let Some(child) = children.next() else {
                stack.pop();
                continue;
            };
            match child.tag_name().name() {
                "p" | "subtitle" | "v" | "text-author" | "date" | "th" | "td" => {
                    self.push(inline_text(child), chapters);
                }
                "epigraph" | "poem" | "cite" | "table" | "stanza" | "title" | "tr" => {
                    stack.push(child.children());
                }
                _ => {}
            }
        }
    }

    fn push(&mut self, paragraph: String, chapters: &mut Vec<ImportedChapter>) {
        let mut text = paragraph.as_str();
        while !text.is_empty() {
            let remaining = MAX_CHAPTER_CHARS - self.chars;
            let end = text.char_indices().nth(remaining);
            if let Some((index, _)) = end {
                if self.chars == 0 {
                    self.paragraphs.push(text[..index].to_owned());
                    text = &text[index..];
                }
                self.flush(chapters);
            } else {
                self.paragraphs.push(text.to_owned());
                self.chars += text.chars().count();
                break;
            }
        }
    }

    fn flush(&mut self, chapters: &mut Vec<ImportedChapter>) {
        if self.paragraphs.is_empty() {
            return;
        }
        let title = if self.title.is_empty() {
            format!("第{}部分", chapters.len() + 1)
        } else {
            self.title.clone()
        };
        chapters.push(ImportedChapter {
            title,
            paragraphs: std::mem::take(&mut self.paragraphs),
        });
        self.chars = 0;
    }
}

fn read_cover(root: Node<'_, '_>, title_info: Node<'_, '_>) -> Option<Vec<u8>> {
    let cover = child(title_info, "coverpage")?;
    let mut binaries: HashMap<_, _> = root
        .children()
        .filter(|node| node.has_tag_name("binary"))
        .filter_map(|node| Some((node.attribute("id")?, node)))
        .collect();
    cover
        .children()
        .filter(|node| node.has_tag_name("image"))
        .filter_map(|node| {
            node.attribute((XLINK_NAMESPACE, "href"))
                .or_else(|| node.attribute("href"))?
                .strip_prefix('#')
                .filter(|id| !id.is_empty())
        })
        .find_map(|id| {
            let binary = binaries.remove(id)?;
            let media_type = match binary.attribute("content-type") {
                Some(media @ ("image/jpeg" | "image/png" | "image/gif" | "image/webp")) => media,
                _ => image_media_type(id)?,
            };
            let max_encoded = (MAX_IMAGE_BYTES as usize).div_ceil(3) * 4;
            let encoded = binary
                .children()
                .filter(|node| node.is_text())
                .filter_map(|node| node.text())
                .flat_map(str::bytes)
                .filter(|byte| !byte.is_ascii_whitespace())
                .take(max_encoded + 1)
                .collect::<Vec<_>>();
            if encoded.len() > max_encoded {
                return None;
            }
            let bytes = STANDARD.decode(encoded).ok()?;
            if bytes.len() as u64 > MAX_IMAGE_BYTES {
                return None;
            }
            check_raster_signature(&bytes, media_type).ok()?;
            Some(bytes)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::WINDOWS_1251;

    #[test]
    fn reads_metadata_nested_chapters_poems_and_a_referenced_cover() {
        let parsed = parse_fb2(
            br##"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"
                          xmlns:l="http://www.w3.org/1999/xlink">
                <description><title-info>
                    <author><first-name>Ada</first-name><last-name>Lovelace</last-name></author>
                    <author><nickname>Anonymous</nickname></author>
                    <book-title>The <emphasis>Station</emphasis></book-title>
                    <coverpage><image l:href="https://example.invalid/cover.png"/>
                        <image l:href="#cover.png"/></coverpage>
                </title-info></description>
                <body><section><title><p>Arrival</p><p>Part one</p></title>
                    <p>A <strong>train</strong> stops &amp; waits.</p>
                    <section><title><p>Departure</p></title>
                        <poem><stanza><v>First verse</v><v>Second verse</v></stanza></poem>
                    </section>
                    <p>Silence returns.</p>
                </section></body>
                <body name="notes"><section><p>A footnote.</p></section></body>
                <binary id="cover.png" content-type="image/png">iVBORw0K Ggo=</binary>
            </FictionBook>"##,
            "fallback.fb2",
        )
        .unwrap();
        assert_eq!(parsed.text.title, "The Station");
        assert_eq!(parsed.author.as_deref(), Some("Ada Lovelace, Anonymous"));
        assert_eq!(parsed.text.chapters[0].title, "Arrival Part one");
        assert_eq!(
            parsed.text.chapters[0].paragraphs,
            ["A train stops & waits."]
        );
        assert_eq!(parsed.text.chapters[1].title, "Departure");
        assert_eq!(
            parsed.text.chapters[1].paragraphs,
            ["First verse", "Second verse"]
        );
        assert_eq!(parsed.text.chapters[2].paragraphs, ["Silence returns."]);
        assert_eq!(parsed.text.chapters[3].paragraphs, ["A footnote."]);
        assert_eq!(
            parsed.cover.as_deref(),
            Some(b"\x89PNG\r\n\x1a\n".as_slice())
        );
    }

    #[test]
    fn honors_xml_encodings_and_falls_back_to_the_filename() {
        let xml = "<?xml version='1.0' encoding = 'windows-1251'?>\
                   <FictionBook><body><p>Привет!</p></body></FictionBook>";
        let bytes = WINDOWS_1251.encode(xml).0;
        let parsed = parse_fb2(&bytes, "Fallback - Author.fb2").unwrap();
        assert_eq!(parsed.text.title, "Fallback");
        assert_eq!(parsed.author.as_deref(), Some("Author"));
        assert_eq!(parsed.text.chapters[0].paragraphs, ["Привет!"]);

        let xml = "<FictionBook><body><p>雨の駅</p></body></FictionBook>";
        let bytes: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let parsed = parse_fb2(&bytes, "Station.fb2").unwrap();
        assert_eq!(parsed.text.chapters[0].paragraphs, ["雨の駅"]);
    }

    #[test]
    fn splits_large_paragraphs_without_breaking_unicode() {
        let long = "雨".repeat(MAX_CHAPTER_CHARS + 1);
        let xml = format!("<FictionBook><body><p>{long}</p><p>Last</p></body></FictionBook>");
        let parsed = parse_fb2(xml.as_bytes(), "Station.fb2").unwrap();
        assert_eq!(parsed.text.chapters.len(), 2);
        assert_eq!(
            parsed.text.chapters[0].paragraphs[0].chars().count(),
            MAX_CHAPTER_CHARS
        );
        assert_eq!(parsed.text.chapters[1].paragraphs, ["雨", "Last"]);
    }

    #[test]
    fn rejects_non_books_dtds_and_empty_books() {
        assert!(matches!(
            parse_fb2(b"<html/>", "test.fb2"),
            Err(FormatError::InvalidFb2(_))
        ));
        assert!(matches!(
            parse_fb2(
                b"<!DOCTYPE FictionBook [<!ENTITY foo 'bar'>]><FictionBook/>",
                "test.fb2"
            ),
            Err(FormatError::Fb2Xml(_))
        ));
        assert!(matches!(
            parse_fb2(
                b"<FictionBook><body><p> </p></body></FictionBook>",
                "test.fb2"
            ),
            Err(FormatError::Empty)
        ));
    }
}
