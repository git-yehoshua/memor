//! Heading-aware Markdown parsing and chunking.
//!
//! Policy (v1): keep headings attached to content, never split code blocks
//! or tables in the middle, bounded chunk sizes for BGE-small.

use crate::model::Chunk;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct Section {
    pub heading_path: Vec<String>,
    pub level: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub start_byte: usize,
    pub end_byte: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct ParsedNote {
    pub title: String,
    pub sections: Vec<Section>,
}

/// Parse Markdown into heading-delimited sections, preserving line numbers.
///
/// Line numbers are 1-based and computed from byte offsets so citations
/// (`file + heading path + line range`) are exact.
pub fn parse_note(text: &str) -> ParsedNote {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    // Precompute line-start offsets for offset -> line mapping.
    let mut line_starts: Vec<usize> = vec![0];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let offset_to_line = |off: usize| -> u32 {
        match line_starts.binary_search(&off) {
            Ok(idx) => (idx as u32) + 1,
            Err(idx) => idx as u32,
        }
    };

    let parser = Parser::new_ext(text, options);
    // (level, title, content_start_byte)
    let mut stack: Vec<(u32, String, usize)> = Vec::new();
    let mut finished: Vec<Section> = Vec::new();
    let mut in_heading = false;
    let mut heading_level = 0u32;
    let mut heading_text = String::new();

    // Byte ranges are not directly exposed by pulldown-cmark 0.12 without the
    // offset iterator; we track section boundaries via event offsets using
    // `into_offset_iter` for precision.
    let parser = parser.into_offset_iter();

    for (event, range) in parser {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                in_heading = true;
                heading_level = level as u32;
                heading_text.clear();
                // Close any open section at same-or-deeper level: its content
                // ends where this heading begins.
                let _ = range.start;
            }
            Event::End(TagEnd::Heading(_)) => {
                in_heading = false;
                // Pop to parent level, flushing completed sections.
                while let Some((lvl, _, _)) = stack.last() {
                    if *lvl >= heading_level {
                        let (lvl, title, start) = stack.pop().unwrap();
                        let path: Vec<String> = stack
                            .iter()
                            .map(|(_, t, _)| t.clone())
                            .chain(std::iter::once(title.clone()))
                            .collect();
                        finished.push(Section {
                            heading_path: path,
                            level: lvl,
                            start_line: offset_to_line(start),
                            end_line: offset_to_line(range.end).saturating_sub(1).max(1),
                            start_byte: start,
                            end_byte: range.end,
                            text: title.clone(),
                        });
                    } else {
                        break;
                    }
                }
                stack.push((heading_level, heading_text.trim().to_string(), range.start));
            }
            Event::Text(t) | Event::Code(t) if in_heading => {
                heading_text.push_str(&t);
            }
            _ => {}
        }
    }

    // Flush remaining open headings; content without headings becomes one root section.
    while let Some((lvl, title, start)) = stack.pop() {
        let path: Vec<String> = stack
            .iter()
            .map(|(_, t, _)| t.clone())
            .chain(std::iter::once(title.clone()))
            .collect();
        finished.push(Section {
            heading_path: path,
            level: lvl,
            start_line: offset_to_line(start),
            end_line: offset_to_line(text.len()),
            start_byte: start,
            end_byte: text.len(),
            text: title.clone(),
        });
    }

    if finished.is_empty() {
        finished.push(Section {
            heading_path: vec![],
            level: 0,
            start_line: 1,
            end_line: offset_to_line(text.len()),
            start_byte: 0,
            end_byte: text.len(),
            text: text.to_string(),
        });
    }

    // Attach real section bodies: slice text between heading starts.
    // Sort by start_byte, then assign bodies as [start, next_start).
    finished.sort_by_key(|s| s.start_byte);
    let title = finished
        .iter()
        .find(|s| s.level == 1)
        .map(|s| s.text.clone())
        .or_else(|| finished.first().map(|s| s.text.clone()))
        .unwrap_or_default();

    // Re-slice bodies from source so citations cover content, not just titles.
    let mut sections = Vec::with_capacity(finished.len());
    for (i, sec) in finished.iter().enumerate() {
        let end = if i + 1 < finished.len() {
            finished[i + 1].start_byte
        } else {
            text.len()
        };
        let body = text.get(sec.start_byte..end).unwrap_or("").to_string();
        let end_line = offset_to_line(end.saturating_sub(1).max(sec.start_byte));
        sections.push(Section {
            heading_path: sec.heading_path.clone(),
            level: sec.level,
            start_line: sec.start_line,
            end_line: end_line.max(sec.start_line),
            start_byte: sec.start_byte,
            end_byte: end,
            text: body,
        });
    }

    ParsedNote { title, sections }
}

/// Split sections into bounded chunks (default ~1200 chars, hard cap 2000).
///
/// Never splits inside fenced code blocks: if a section exceeds the cap and
/// contains fences, the whole section becomes one chunk (retrieval can use
/// neighbor expansion instead of mid-block splits).
pub fn chunk_note(note_id: Uuid, revision_id: Uuid, text: &str, max_chars: usize) -> Vec<Chunk> {
    let parsed = parse_note(text);
    let mut chunks = Vec::new();

    for sec in parsed.sections {
        let body = sec.text.trim();
        if body.is_empty() {
            continue;
        }
        if body.len() <= max_chars || body.contains("```") {
            chunks.push(Chunk {
                id: Uuid::new_v4(),
                note_id,
                revision_id,
                heading_path: sec.heading_path.clone(),
                start_line: sec.start_line,
                end_line: sec.end_line,
                start_byte: sec.start_byte,
                end_byte: sec.end_byte,
                text: body.to_string(),
                token_count: body.len() / 4,
                embedding_model: None,
            });
            continue;
        }
        // Split long prose sections on blank lines, keeping heading path.
        let mut buf = String::new();
        for para in body.split("\n\n") {
            if buf.len() + para.len() + 2 > max_chars && !buf.is_empty() {
                let token_count = buf.len() / 4;
                chunks.push(Chunk {
                    id: Uuid::new_v4(),
                    note_id,
                    revision_id,
                    heading_path: sec.heading_path.clone(),
                    start_line: sec.start_line,
                    end_line: sec.end_line,
                    start_byte: sec.start_byte,
                    end_byte: sec.end_byte,
                    text: buf.clone(),
                    token_count,
                    embedding_model: None,
                });
                buf.clear();
            }
            if !buf.is_empty() {
                buf.push_str("\n\n");
            }
            buf.push_str(para);
        }
        if !buf.trim().is_empty() {
            let token_count = buf.len() / 4;
            chunks.push(Chunk {
                id: Uuid::new_v4(),
                note_id,
                revision_id,
                heading_path: sec.heading_path.clone(),
                start_line: sec.start_line,
                end_line: sec.end_line,
                start_byte: sec.start_byte,
                end_byte: sec.end_byte,
                text: buf,
                token_count,
                embedding_model: None,
            });
        }
    }

    chunks
}

/// Extract vault-internal Markdown link targets for the backlinks index.
///
/// Handles standard `[text](target.md)` links (via pulldown-cmark) and
/// `[[target]]` wiki-style links. Returns paths normalized to vault-relative
/// posix form, resolved against `note_dir` (the containing directory, "" for root).
pub fn extract_links(note_dir: &str, text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let parser = Parser::new_ext(text, options);
    for event in parser {
        if let Event::Start(Tag::Link { dest_url, .. }) = event {
            if let Some(p) = normalize_link_target(note_dir, &dest_url) {
                out.push(p);
            }
        }
    }

    // [[target]] wiki links (may carry #fragment or |alias).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'[' && bytes[i + 1] == b'[' {
            if let Some(end) = text[i + 2..].find("]]") {
                let inner = text[i + 2..i + 2 + end].trim();
                let target = inner.split('|').next().unwrap_or("").trim();
                if let Some(p) = normalize_link_target(note_dir, target) {
                    out.push(p);
                }
                i += 2 + end + 2;
                continue;
            }
            break;
        }
        i += 1;
    }

    out.sort();
    out.dedup();
    out
}

fn normalize_link_target(note_dir: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    // Skip external URLs.
    if raw.contains("://") || raw.starts_with("mailto:") {
        return None;
    }
    let no_frag = raw
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let no_frag = no_frag.trim();
    if !no_frag.to_ascii_lowercase().ends_with(".md") {
        return None;
    }
    // Vault-root-absolute ("/notes/x.md") vs note-relative.
    let joined = if let Some(stripped) = no_frag.strip_prefix('/') {
        stripped.to_string()
    } else if note_dir.is_empty() {
        no_frag.to_string()
    } else {
        format!("{note_dir}/{no_frag}")
    };
    let joined = joined.replace('\\', "/");
    // Lexical normalization (no fs access): drop "." and resolve ".." without escaping root.
    let mut parts: Vec<&str> = Vec::new();
    for comp in joined.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(comp),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Obsidian-compatible YAML front-matter subset: `tags:` / `aliases:`.
///
/// Only these two keys are read; everything else is ignored. Accepted shapes:
///
/// ```text
/// ---
/// tags: [rust, second-brain]
/// aliases: ["Memory", "Notes"]
/// ---
/// ```
///
/// and block lists (`tags:` followed by `- item` lines), plus singular
/// `tag:` / `alias:` forms. Values are trimmed, `#`-prefixes stripped,
/// deduplicated. Returns empty when no (well-formed) front matter exists.
/// Chunking intentionally ignores front matter: it stays ordinary text.
#[derive(Debug, Clone, Default)]
pub struct FrontMatter {
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
}

pub fn parse_front_matter(text: &str) -> FrontMatter {
    let mut out = FrontMatter::default();
    let mut lines = text.lines();
    if lines.next().map(|l| l.trim()) != Some("---") {
        return out;
    }
    let mut body: Vec<&str> = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        body.push(line);
    }
    if !closed {
        return FrontMatter::default();
    }

    let mut i = 0;
    while i < body.len() {
        let line = body[i];
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            if key == "tags" || key == "tag" {
                out.tags = parse_string_list(value, &mut i, &body);
            } else if key == "aliases" || key == "alias" {
                out.aliases = parse_string_list(value, &mut i, &body);
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    for list in [&mut out.tags, &mut out.aliases] {
        list.sort();
        list.dedup();
    }
    out
}

/// Parse `value` as a flow list (`[a, b]`), a single scalar, or — when empty —
/// consume following `- item` block lines, advancing `i` past them.
fn parse_string_list(value: &str, i: &mut usize, body: &[&str]) -> Vec<String> {
    let mut items = Vec::new();
    if let Some(inner) = value.strip_prefix('[') {
        let inner = inner.strip_suffix(']').unwrap_or(inner);
        for part in inner.split(',') {
            let item = clean_scalar(part);
            if !item.is_empty() {
                items.push(item);
            }
        }
        *i += 1;
        return items;
    }
    if !value.is_empty() {
        let item = clean_scalar(value);
        if !item.is_empty() {
            items.push(item);
        }
        *i += 1;
        return items;
    }
    // Block list on following lines.
    *i += 1;
    while *i < body.len() {
        let line = body[*i].trim();
        if let Some(rest) = line.strip_prefix("- ") {
            let item = clean_scalar(rest);
            if !item.is_empty() {
                items.push(item);
            }
            *i += 1;
        } else if line.starts_with('-') && line.len() > 1 {
            let item = clean_scalar(&line[1..]);
            if !item.is_empty() {
                items.push(item);
            }
            *i += 1;
        } else {
            break;
        }
    }
    items
}

fn clean_scalar(s: &str) -> String {
    let s = s.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    let s = s.strip_prefix('#').unwrap_or(s).trim();
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_with_lines() {
        let text = "# Title\n\nBody one.\n\n## Sub\n\nBody two.\n";
        let parsed = parse_note(text);
        assert!(!parsed.sections.is_empty());
        assert_eq!(parsed.title, "Title");
    }

    #[test]
    fn does_not_split_code_blocks() {
        let code = format!("# T\n\n```rust\n{}\n```\n", "x\n".repeat(500));
        let chunks = chunk_note(Uuid::new_v4(), Uuid::new_v4(), &code, 1200);
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn extracts_internal_links() {
        let text = "# A\n\nSee [B](b.md) and [[sub/c.md]] and [ext](https://x.example/y) and [img](i.png).\n";
        let links = extract_links("", text);
        assert_eq!(links, vec!["b.md".to_string(), "sub/c.md".to_string()]);
    }

    #[test]
    fn resolves_relative_links() {
        let text = "[up](../top.md) [frag](sib.md#sec) [root](/abs/path.md)";
        let links = extract_links("notes/sub", text);
        assert_eq!(
            links,
            vec![
                "abs/path.md".to_string(),
                "notes/sub/sib.md".to_string(),
                "notes/top.md".to_string(),
            ]
        );
    }

    #[test]
    fn parses_flow_front_matter() {
        let text = "---\ntags: [rust, second-brain]\naliases: [\"Memory\", Notes]\n---\n\n# T\n";
        let fm = parse_front_matter(text);
        assert_eq!(
            fm.tags,
            vec!["rust".to_string(), "second-brain".to_string()]
        );
        assert_eq!(fm.aliases, vec!["Memory".to_string(), "Notes".to_string()]);
    }

    #[test]
    fn parses_block_front_matter() {
        let text = "---\ntags:\n  - rust\n  - '#quoted'\nalias: Solo\n---\n\n# T\n";
        let fm = parse_front_matter(text);
        assert_eq!(fm.tags, vec!["quoted".to_string(), "rust".to_string()]);
        assert_eq!(fm.aliases, vec!["Solo".to_string()]);
    }

    #[test]
    fn rejects_missing_fences() {
        assert!(parse_front_matter("# T\n\nno fence\n").tags.is_empty());
        assert!(
            parse_front_matter("---\ntags: [a]\n# unclosed\n")
                .tags
                .is_empty()
        );
        assert!(
            parse_front_matter("---\ntitle: only\n---\n")
                .aliases
                .is_empty()
        );
    }
}
