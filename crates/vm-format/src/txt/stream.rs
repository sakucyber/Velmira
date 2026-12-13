//! Bounded TXT decoding and replay. A successful probe fixes the encoding and
//! chapter policy for the entire file, including errors near the very end.
use std::borrow::Cow;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use encoding_rs::{UTF_16BE, UTF_16LE};
use vm_core::{ImportedChapter, ImportedText, TxtEncoding};

use super::{
    decode_legacy_gb18030, extract_meta, heading, normalize, push_paragraph, python_whitespace,
    title_author_from_filename, trim, FormatError, ParsedTxt, FALLBACK_CHUNK_CHARS,
};

const BLOCK: usize = 64 * 1024;
const PART_CHARS: usize = 8_192;
const CHAPTER_CHARS: usize = 32_000;
const MAX_HEADINGS: u64 = 100_000;
const LEGACY_BYTES: u64 = 64 * 1024 * 1024;

/// Replayable, read-only source. Consumers can count, hash and insert chapters
/// without collecting the book or writing an uncompressed temporary copy.
pub struct TxtReader<R = File> {
    source: R,
    size: u64,
    digest: blake3::Hash,
    codec: Codec,
    probe: Probe,
    title: String,
    author: Option<String>,
}

#[derive(Clone, Copy)]
struct Codec {
    encoding: TxtEncoding,
    name: &'static str,
    lossy: bool,
}

impl TxtReader {
    /// Progress is in percent for this pass. Invalid encodings are retried
    /// from the beginning in the same order as the original TXT importer.
    pub fn open(path: &Path, progress: impl FnMut(u8)) -> Result<Self, FormatError> {
        let source = File::open(path)?;
        let size = source.metadata()?.len();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Self::new(source, size, &name, progress)
    }
}

impl<R: Read + Seek> TxtReader<R> {
    pub(super) fn new(
        mut source: R,
        size: u64,
        name: &str,
        mut progress: impl FnMut(u8),
    ) -> Result<Self, FormatError> {
        let mut prefix = [0; 3];
        source.read_exact(&mut prefix[..size.min(3) as usize])?;
        let first = match prefix {
            [0xff, 0xfe, _] => (TxtEncoding::Utf16Le, "utf-16-le"),
            [0xfe, 0xff, _] => (TxtEncoding::Utf16Be, "utf-16-be"),
            [0xef, 0xbb, 0xbf] => (TxtEncoding::Utf8, "utf-8-sig"),
            _ => (TxtEncoding::Utf8, "utf-8"),
        };
        for codec in [
            Codec {
                encoding: first.0,
                name: first.1,
                lossy: false,
            },
            Codec {
                encoding: TxtEncoding::Gb18030,
                name: "gb18030",
                lossy: false,
            },
            Codec {
                encoding: TxtEncoding::Utf8,
                name: "utf-8",
                lossy: true,
            },
        ] {
            let mut probe = Probe::default();
            let mut lines = Lines::default();
            let Some(digest) = scan(&mut source, size, codec, &mut progress, |block, last| {
                probe.total_chars += block.chars().count() as u64;
                probe.bytes += block.len() as u64;
                lines.feed(block, last, CHAPTER_CHARS, |line, whole| {
                    probe.observe(line, whole);
                    Ok::<_, FormatError>(())
                })
            })?
            else {
                continue;
            };
            if !probe.has_text {
                return Err(FormatError::Empty);
            }
            probe.fragmented |= lines.oversized;
            let (fallback, author) = title_author_from_filename(name);
            return Ok(Self {
                source,
                size,
                digest,
                codec,
                title: probe.title.take().unwrap_or_else(|| fallback.to_owned()),
                author: probe.author.take().or_else(|| author.map(str::to_owned)),
                probe,
            });
        }
        unreachable!("lossy UTF-8 accepts every byte sequence")
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn author(&self) -> Option<&str> {
        self.author.as_deref()
    }

    pub fn encoding(&self) -> TxtEncoding {
        self.codec.encoding
    }

    /// Use compressed chapter storage for large or exceptionally dense text.
    pub fn prefer_packed(&self) -> bool {
        self.probe.bytes >= 8 * 1024 * 1024 || self.probe.lines >= 60_000
    }

    /// A changed input fails the entire pass. The caller must commit any
    /// persistent writes only after this method returns successfully.
    pub fn chapters<E: From<FormatError>>(
        &mut self,
        progress: impl FnMut(u8),
        mut emit: impl FnMut(ImportedChapter) -> Result<(), E>,
    ) -> Result<(), E> {
        let named = self.probe.strong >= 2 && self.probe.headings <= MAX_HEADINGS;
        // Chunk boundaries (and therefore book IDs and annotations) must not
        // depend on whether the same text was supplied in UTF-8 or UTF-16.
        let large = self.probe.bytes > LEGACY_BYTES || self.probe.headings > MAX_HEADINGS;
        let mut fixed = Fixed::default();
        let mut sections = Sections::new(named, large);
        let mut lines = Lines::default();
        let digest = scan(
            &mut self.source,
            self.size,
            self.codec,
            progress,
            |block, last| {
                if !named && !large {
                    return fixed.feed(block, last, &mut emit);
                }
                lines.feed(block, last, sections.limit(), |line, whole| {
                    sections.push(line, whole, &mut emit)
                })?;
                if last {
                    sections.flush(&mut emit)?;
                }
                Ok(())
            },
        )?;
        if digest != Some(self.digest) {
            return Err(FormatError::TxtChanged.into());
        }
        Ok(())
    }

    /// For unheaded books the probe has already counted the exact parts.
    /// Very long lines and the legacy split policy use the general replay.
    pub fn numbered_parts(&self) -> Option<u32> {
        let p = &self.probe;
        if p.fragmented
            || (p.strong >= 2 && p.headings <= MAX_HEADINGS)
            || (p.bytes <= LEGACY_BYTES && p.headings <= MAX_HEADINGS)
        {
            return None;
        }
        u32::try_from(p.parts).ok().filter(|&n| n > 0)
    }

    /// Emit a contiguous UTF-8 body per part, avoiding an allocation per line.
    /// The iterator is transactional, like chapters(). The count must be known.
    pub fn numbered_bodies<E: From<FormatError>>(
        &mut self,
        progress: impl FnMut(u8),
        mut emit: impl FnMut(String, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        let expected = self.numbered_parts().ok_or(FormatError::TxtChanged)?;
        let mut lines = Lines::default();
        let mut chars = 0;
        let mut paragraphs = 0usize;
        let mut emitted = 0u64;
        let mut body = String::with_capacity(PART_CHARS * 3 + 1024);
        let digest = scan(
            &mut self.source,
            self.size,
            self.codec,
            progress,
            |block, last| {
                lines.feed(block, last, PART_CHARS, |line, whole| {
                    if !whole {
                        return Err(FormatError::TxtChanged.into());
                    }
                    if line.is_empty() {
                        return Ok(());
                    }
                    let n = line.chars().count();
                    if chars + n > PART_CHARS {
                        emit(
                            std::mem::replace(
                                &mut body,
                                String::with_capacity(PART_CHARS * 3 + 1024),
                            ),
                            paragraphs,
                        )?;
                        emitted += 1;
                        chars = 0;
                        paragraphs = 0;
                    }
                    if paragraphs != 0 {
                        body.push('\n');
                    }
                    body.push_str(line);
                    paragraphs += 1;
                    chars += n;
                    Ok::<_, E>(())
                })
            },
        )?;
        if digest != Some(self.digest) || emitted + 1 != u64::from(expected) || body.is_empty() {
            return Err(FormatError::TxtChanged.into());
        }
        emit(body, paragraphs)
    }

    pub(super) fn collect(mut self) -> Result<ParsedTxt, FormatError> {
        let mut chapters = Vec::new();
        let mut paragraph_count = 0;
        self.chapters(
            |_| {},
            |chapter| {
                paragraph_count += chapter.paragraphs.len();
                chapters.push(chapter);
                Ok::<_, FormatError>(())
            },
        )?;
        Ok(ParsedTxt {
            text: ImportedText {
                title: self.title,
                encoding: self.codec.encoding,
                chapters,
            },
            author: self.author,
            legacy_encoding: self.codec.name,
            encoding_degraded: self.codec.lossy,
            total_chars: self.probe.total_chars.try_into().unwrap_or(usize::MAX),
            paragraph_count,
        })
    }
}

// Preserve incomplete characters between reads. In strict encodings a valid
// prefix can end at most three bytes before the boundary (a four-byte scalar).
fn decode_block(bytes: &[u8], codec: Codec, last: bool) -> Option<(Cow<'_, str>, usize)> {
    if codec.lossy {
        let tail = if last {
            0
        } else {
            bytes.utf8_chunks().last().map_or(0, |chunk| {
                let suffix = chunk.invalid();
                if std::str::from_utf8(suffix).is_err_and(|e| e.error_len().is_none()) {
                    suffix.len()
                } else {
                    0
                }
            })
        };
        return Some((String::from_utf8_lossy(&bytes[..bytes.len() - tail]), tail));
    }
    let max_tail = if last { 0 } else { 3.min(bytes.len()) };
    for tail in 0..=max_tail {
        let body = &bytes[..bytes.len() - tail];
        let decoded = match codec.encoding {
            TxtEncoding::Utf8 => simdutf8::basic::from_utf8(body).ok().map(Cow::Borrowed),
            TxtEncoding::Utf16Le => {
                UTF_16LE.decode_without_bom_handling_and_without_replacement(body)
            }
            TxtEncoding::Utf16Be => {
                UTF_16BE.decode_without_bom_handling_and_without_replacement(body)
            }
            TxtEncoding::Gb18030 => decode_legacy_gb18030(body),
        };
        if let Some(text) = decoded {
            return Some((text, tail));
        }
    }
    None
}

fn scan<R: Read + Seek, E: From<FormatError>>(
    source: &mut R,
    size: u64,
    codec: Codec,
    mut progress: impl FnMut(u8),
    mut consume: impl FnMut(&str, bool) -> Result<(), E>,
) -> Result<Option<blake3::Hash>, E> {
    source.rewind().map_err(FormatError::from)?;
    let mut buffer = Vec::with_capacity(BLOCK + 4);
    let mut digest = blake3::Hasher::new();
    let mut read = 0u64;
    let mut cr = false;
    loop {
        let carry = buffer.len();
        let n = source
            .take(BLOCK as u64)
            .read_to_end(&mut buffer)
            .map_err(FormatError::from)?;
        read += n as u64;
        let last = n < BLOCK;
        if read > size || (last && read != size) {
            return Err(FormatError::TxtChanged.into());
        }
        digest.update(&buffer[carry..]);
        let Some((text, tail)) = decode_block(&buffer, codec, last) else {
            return Ok(None);
        };
        let block = if cr {
            text.strip_prefix('\n').unwrap_or(&text)
        } else {
            &text
        };
        cr = text.ends_with('\r');
        consume(&normalize(block), last)?;
        progress((u128::from(read) * 100 / u128::from(size.max(1))) as u8);
        if last {
            return Ok(Some(digest.finalize()));
        }
        let start = buffer.len() - tail;
        buffer.copy_within(start.., 0);
        buffer.truncate(tail);
    }
}

#[derive(Default)]
struct Probe {
    title: Option<String>,
    author: Option<String>,
    bytes: u64,
    total_chars: u64,
    lines: u64,
    headings: u64,
    strong: usize,
    has_text: bool,
    parts: u64,
    part_chars: usize,
    fragmented: bool,
}

impl Probe {
    fn observe(&mut self, line: &str, whole: bool) {
        self.fragmented |= !whole;
        if !line.is_empty() {
            let n = line.chars().count();
            if self.parts == 0 || self.part_chars + n > PART_CHARS {
                self.parts += 1;
                self.part_chars = 0;
            }
            self.part_chars += n;
            self.has_text |= whole || !trim(line).is_empty();
        }
        if whole {
            if self.lines < 40 && line.len() <= 4096 {
                let (title, author) = extract_meta(line);
                self.title = self.title.take().or_else(|| title.map(str::to_owned));
                self.author = self.author.take().or_else(|| author.map(str::to_owned));
            }
            if let Some(strong) = heading(line) {
                self.headings += 1;
                if self.headings <= 3 && strong {
                    self.strong += 1;
                }
            }
        }
        self.lines += 1;
    }
}

// A physical line may span the entire input. Only trim real line boundaries
// and never treat a continuation as a chapter title.
#[derive(Default)]
struct Lines {
    pending: String,
    chars: usize,
    continuation: bool,
    // The probe uses the named chapter limit. Numbered replay splits each
    // physical line at PART_CHARS *before* trimming boundary whitespace.
    oversized: bool,
}

impl Lines {
    fn feed<E>(
        &mut self,
        block: &str,
        last: bool,
        limit: usize,
        mut line: impl FnMut(&str, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        for part in block.split_inclusive('\n') {
            let mut rest = part.strip_suffix('\n').unwrap_or(part);
            if self.pending.is_empty()
                && !self.continuation
                && rest.len() <= limit
                && part.ends_with('\n')
            {
                if rest.len() > PART_CHARS && rest.chars().count() > PART_CHARS {
                    self.oversized = true;
                }
                line(trim(rest), true)?;
                continue;
            }
            while rest.len() > limit - self.chars {
                let Some((end, _)) = rest.char_indices().nth(limit - self.chars) else {
                    break;
                };
                self.pending.push_str(&rest[..end]);
                let fragment = if self.continuation {
                    &self.pending[..]
                } else {
                    self.pending.trim_start_matches(python_whitespace)
                };
                line(fragment, false)?;
                self.continuation = true;
                self.pending.clear();
                self.chars = 0;
                rest = &rest[end..];
            }
            self.pending.push_str(rest);
            self.chars += rest.chars().count();
            if part.ends_with('\n') {
                self.end(&mut line)?;
            }
        }
        if last && !self.pending.is_empty() {
            self.end(&mut line)?;
        }
        Ok(())
    }

    fn end<E>(&mut self, line: &mut impl FnMut(&str, bool) -> Result<(), E>) -> Result<(), E> {
        self.oversized |= self.chars > PART_CHARS;
        let text = if self.continuation {
            self.pending.trim_end_matches(python_whitespace)
        } else {
            trim(&self.pending)
        };
        line(text, !self.continuation)?;
        self.pending.clear();
        self.chars = 0;
        self.continuation = false;
        Ok(())
    }
}

type Emit<'a, E> = dyn FnMut(ImportedChapter) -> Result<(), E> + 'a;

// Keep the original 3,000-scalar split and newline carry for existing books.
// Reimport must preserve the original book ID and saved paragraph coordinates.
#[derive(Default)]
struct Fixed {
    pending: String,
    count: usize,
}

impl Fixed {
    fn feed<E>(&mut self, block: &str, last: bool, emit: &mut Emit<'_, E>) -> Result<(), E> {
        self.pending.push_str(block);
        let mut remaining = self.pending.as_str();
        while !remaining.is_empty() {
            let mut end = None;
            let mut newline = None;
            for (index, (byte, ch)) in remaining.char_indices().enumerate() {
                if index == FALLBACK_CHUNK_CHARS {
                    end = Some(newline.unwrap_or(byte));
                    break;
                }
                if index > FALLBACK_CHUNK_CHARS / 2 && ch == '\n' {
                    newline = Some(byte);
                }
            }
            if end.is_none() && !last {
                break;
            }
            let (chunk, rest) = remaining.split_at(end.unwrap_or(remaining.len()));
            remaining = rest;
            let mut chapter = ImportedChapter {
                title: String::new(),
                paragraphs: Vec::new(),
            };
            for line in chunk.split('\n').map(trim) {
                push_paragraph(&mut chapter, line);
            }
            if !chapter.paragraphs.is_empty() {
                self.count += 1;
                chapter.title = format!("第{}部分", self.count);
                emit(chapter)?;
            }
        }
        self.pending.drain(..self.pending.len() - remaining.len());
        Ok(())
    }
}

struct Sections {
    named: bool,
    large: bool,
    heading: Option<String>,
    part: u64,
    chars: usize,
    paragraphs: Vec<String>,
}

impl Sections {
    fn new(named: bool, large: bool) -> Self {
        Self {
            named,
            large,
            heading: None,
            part: 1,
            chars: 0,
            paragraphs: Vec::new(),
        }
    }

    fn limit(&self) -> usize {
        if self.named {
            CHAPTER_CHARS
        } else {
            PART_CHARS
        }
    }

    fn push<E>(&mut self, line: &str, whole: bool, emit: &mut Emit<'_, E>) -> Result<(), E> {
        if self.named && whole && heading(line).is_some() {
            self.flush(emit)?;
            self.heading = Some(line.to_owned());
            self.part = 1;
            return Ok(());
        }
        if line.is_empty() || (!self.large && self.heading.is_none()) {
            return Ok(());
        }
        if !self.large
            && self.part == 1
            && self.paragraphs.is_empty()
            && super::CHAPTER_PREAMBLE.is_match(line)
        {
            return Ok(());
        }
        let chars = line.chars().count();
        if self.chars + chars > self.limit() {
            self.flush(emit)?;
        }
        self.chars += chars;
        self.paragraphs.push(line.to_owned());
        Ok(())
    }

    fn flush<E>(&mut self, emit: &mut Emit<'_, E>) -> Result<(), E> {
        let title = match &self.heading {
            Some(title) if self.part == 1 => title.clone(),
            Some(title) => format!("{title}（{}）", self.part),
            None if self.paragraphs.is_empty() => return Ok(()),
            None => format!("第{}部分", self.part),
        };
        self.part += 1;
        self.chars = 0;
        emit(ImportedChapter {
            title,
            paragraphs: std::mem::take(&mut self.paragraphs),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_txt_detailed;
    use std::io::Cursor;

    fn large_reader(input: &[u8]) -> TxtReader<Cursor<Vec<u8>>> {
        let mut reader = TxtReader::new(
            Cursor::new(input.to_owned()),
            input.len() as u64,
            "test.txt",
            |_| {},
        )
        .unwrap();
        // Exercise the >64 MiB policy without allocating a book-sized fixture.
        reader.probe.bytes = LEGACY_BYTES + 1;
        reader
    }

    #[test]
    fn numbered_bodies_match_chapter_titles_boundaries_and_paragraphs() {
        let mut input = "0123456789abcde\n".repeat(BLOCK / 16 - 1);
        input.push_str("0123456789abcd🌿\r\n");
        input.push_str(&"月".repeat(PART_CHARS));
        input.push_str("\n \u{1c}\r\n  风\u{200b}雨  \r落叶\n");
        input.push_str(&"🌿".repeat(PART_CHARS - 1));
        input.push_str("\r\n竹\n  结尾\t");
        let utf16: Vec<_> = std::iter::once(0xfeff)
            .chain(input.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut reference = None;
        for bytes in [input.as_bytes(), utf16.as_slice()] {
            let mut reader = large_reader(bytes);
            let mut parts = Vec::new();
            reader
                .numbered_bodies(
                    |_| {},
                    |body, paragraphs| {
                        parts.push((body, paragraphs));
                        Ok::<_, FormatError>(())
                    },
                )
                .unwrap();
            assert_eq!(reader.numbered_parts(), Some(parts.len() as u32));
            let expected = reader.collect().unwrap().text.chapters;
            assert_eq!(expected.len(), parts.len());
            for (i, (chapter, (body, count))) in expected.iter().zip(&parts).enumerate() {
                assert_eq!(chapter.title, format!("第{}部分", i + 1));
                assert_eq!(chapter.paragraphs.len(), *count);
                assert_eq!(chapter.paragraphs.join("\n"), *body);
            }
            if let Some(previous) = &reference {
                assert_eq!(previous, &parts);
            }
            reference = Some(parts);
        }
    }

    #[test]
    fn numbered_probe_falls_back_before_trimming_oversized_physical_lines() {
        for suffix in ["", "\n", "\n下一行"] {
            let input = format!(" {}{suffix}", "a".repeat(PART_CHARS));
            let reader = large_reader(input.as_bytes());
            assert_eq!(reader.numbered_parts(), None);
            let chapters = reader.collect().unwrap().text.chapters;
            assert_eq!(chapters[0].paragraphs[0].len(), PART_CHARS - 1);
            assert_eq!(chapters[0].paragraphs[1], "a");
        }
        let named = large_reader("第一章 春\n甲\n第二章 秋\n乙".as_bytes());
        assert_eq!(named.numbered_parts(), None);
    }

    #[test]
    fn numbered_replay_detects_changed_bytes_even_when_counts_match() {
        let mut reader = large_reader(b"abc\ndef");
        reader.source.get_mut()[1] = b'x';
        assert!(matches!(
            reader.numbered_bodies(|_| {}, |_, _| Ok::<_, FormatError>(())),
            Err(FormatError::TxtChanged)
        ));
    }

    #[test]
    fn normalizes_crlf_and_carries_split_utf8_and_utf16_scalars() {
        for n in 1..=4 {
            let text = format!("{}🌿\r\n\u{200b}春", "a".repeat(BLOCK - n));
            let parsed = parse_txt_detailed(text.as_bytes(), "edge.txt").unwrap();
            assert_eq!(parsed.text.encoding, TxtEncoding::Utf8);
            assert_eq!(parsed.total_chars, BLOCK - n + 3);
            assert!(parsed
                .text
                .chapters
                .last()
                .unwrap()
                .paragraphs
                .last()
                .unwrap()
                .ends_with('春'));
        }
        for big in [false, true] {
            let raw = format!("\u{feff}{}🌿\r\n\u{200b}春", "x".repeat(BLOCK / 2 - 2));
            let bytes: Vec<u8> = raw
                .encode_utf16()
                .flat_map(|n| {
                    if big {
                        n.to_be_bytes()
                    } else {
                        n.to_le_bytes()
                    }
                })
                .collect();
            let parsed = parse_txt_detailed(&bytes, "edge.txt").unwrap();
            assert_eq!(
                parsed.text.encoding,
                if big {
                    TxtEncoding::Utf16Be
                } else {
                    TxtEncoding::Utf16Le
                }
            );
            assert_eq!(parsed.total_chars, BLOCK / 2 + 1);
            assert!(!parsed.encoding_degraded);
        }
        let raw = format!("{}\r\n书", "a".repeat(BLOCK - 1));
        assert_eq!(
            parse_txt_detailed(raw.as_bytes(), "test.txt")
                .unwrap()
                .total_chars,
            BLOCK + 1
        );
    }

    #[test]
    fn whole_file_encoding_decision_preserves_legacy_pairs_and_lossy_tail() {
        for (bytes, end, degraded) in [
            (
                &[0x81, 0x35, 0xf4, 0x37, 0xa8, 0xbc][..],
                "\u{1e3f}\u{e7c7}",
                false,
            ),
            (&[0xe5, 0x8c, 0x97, 0xff], "北�", true),
        ] {
            let mut input = vec![b'a'; BLOCK - 1];
            input.extend_from_slice(bytes);
            let parsed = parse_txt_detailed(&input, "legacy.txt").unwrap();
            assert_eq!(parsed.encoding_degraded, degraded);
            assert!(parsed
                .text
                .chapters
                .last()
                .unwrap()
                .paragraphs
                .last()
                .unwrap()
                .ends_with(end));
        }
    }

    #[test]
    fn bounded_named_chapters_and_preserved_fallback_offsets() {
        let plain = format!("{}\n{}", "一".repeat(2100), "二".repeat(3000));
        let parsed = parse_txt_detailed(plain.as_bytes(), "example - author.txt").unwrap();
        assert_eq!(parsed.text.chapters.len(), 3);
        assert_eq!(parsed.text.chapters[1].paragraphs[0].chars().count(), 2999);
        assert_eq!(parsed.author.as_deref(), Some("author"));
        let book = format!(
            "书名：湖畔\n作者：小禾\n第一章 初春\n{}\n第二章 归途\n雨停了",
            "桥".repeat(300_000)
        );
        let parsed = parse_txt_detailed(book.as_bytes(), "test.txt").unwrap();
        assert_eq!(parsed.text.title, "湖畔");
        assert_eq!(parsed.author.as_deref(), Some("小禾"));
        assert_eq!(parsed.text.chapters[1].title, "第一章 初春（2）");
        assert!(parsed.text.chapters.iter().all(|c| c
            .paragraphs
            .iter()
            .map(|s| s.chars().count())
            .sum::<usize>()
            <= CHAPTER_CHARS));
        assert_eq!(
            parsed
                .text
                .chapters
                .iter()
                .flat_map(|c| c.paragraphs.iter())
                .map(|p| p.chars().count())
                .sum::<usize>(),
            300_003
        );
    }

    #[test]
    fn changed_input_aborts_replay_and_huge_lines_remain_bounded() {
        let input = "【保留】\n一\n二\n";
        let mut reader = TxtReader::new(
            Cursor::new(input.as_bytes().to_owned()),
            input.len() as u64,
            "test.txt",
            |_| {},
        )
        .unwrap();
        reader.source.get_mut()[0] = b'a';
        assert!(matches!(
            reader.chapters(|_| {}, |_| Ok::<_, FormatError>(())),
            Err(FormatError::TxtChanged)
        ));
        let mut lines = Lines::default();
        let mut acc = String::new();
        let raw = format!("【保留】\n{}\n", "长".repeat(PART_CHARS * 4));
        for block in raw.split_inclusive('\n') {
            lines
                .feed(block, false, PART_CHARS, |fragment, _| {
                    assert!(fragment.chars().count() <= PART_CHARS);
                    acc.push_str(fragment);
                    Ok::<_, FormatError>(())
                })
                .unwrap();
        }
        assert_eq!(acc, raw.replace('\n', ""));
        assert!(matches!(
            parse_txt_detailed(" \n\u{feff}\r".as_bytes(), "e.txt"),
            Err(FormatError::Empty)
        ));
    }
}
