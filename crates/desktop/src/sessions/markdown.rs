//! Local-only rich text. Preserve the top visible block across width changes.
mod render;
use super::*;
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd,
};

#[derive(Default, Clone, Copy)]
struct Inline {
    strong: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
    matched: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaker {
    Agent(usize, usize),
    User,
    Invalid,
}

const REPLY: &str = "<send_user_message_question_reply>";
const END_REPLY: &str = "</send_user_message_question_reply>";

pub(super) fn is_reply(t: &TranscriptTurn) -> bool {
    t.role == "user" && t.text.trim_start().starts_with(REPLY)
}

fn split_reply(text: &str) -> (Option<serde_json::Value>, &str) {
    let payload = text.trim().strip_prefix(REPLY).unwrap_or(text);
    let (json, tail) = payload.rsplit_once(END_REPLY).unwrap_or((payload, ""));
    (serde_json::from_str(json).ok(), tail)
}

pub(super) fn caption(text: &str) -> String {
    let line = text.trim_start().lines().next().unwrap_or_default();
    let input = short(line, 320);
    let plain: String = Parser::new_ext(
        &input,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS,
    )
    .filter_map(|event| match event {
        Event::Text(s) | Event::Code(s) => Some(s.into_string()),
        _ => None,
    })
    .collect();
    short(
        if plain.trim().is_empty() {
            line
        } else {
            plain.trim()
        },
        160,
    )
}

pub(super) fn question_caption(text: &str) -> String {
    let (parsed, _) = split_reply(text);
    let Some(value) = parsed else {
        return String::new();
    };
    let first = value.get(0).unwrap_or(&value);
    first["question"].as_str().map(caption).unwrap_or_default()
}

#[derive(Default)]
struct Block {
    spans: Vec<(String, Inline)>,
    heading: u8,
    depth: usize,
    marker: String,
    quoted: bool,
    alert: Option<BlockQuoteKind>,
    links: Vec<String>,
    code: Option<String>,
    literal: bool,
    chunks: Option<Box<Document>>,
    dialogue: Option<Speaker>,
    rule: bool,
    table: Option<Box<Table>>,
    height: f32,
}

#[derive(Default)]
struct Table {
    widths: Vec<f32>,
    offsets: Vec<f32>,
    layout: (f32, f32),
    matched: Option<usize>,
    align: Vec<Alignment>,
    rows: Vec<Vec<Block>>,
}

#[derive(Default)]
pub struct Document {
    blocks: Vec<Block>,
    layout: (f32, f32),
    first_match: Option<usize>,
    jump: bool,
    anchor: Option<(usize, f32)>,
}

impl Document {
    pub fn literal(input: &str, output: Option<&str>, l: Lang) -> Self {
        let mut doc = Self::default();
        for (name, text) in [
            (l.t("输入", "Input"), input),
            (l.t("输出", "Output"), output.unwrap_or_default()),
        ] {
            if text.is_empty() {
                continue;
            }
            doc.blocks.push(Block {
                spans: vec![(
                    name.into(),
                    Inline {
                        strong: true,
                        ..Default::default()
                    },
                )],
                ..Default::default()
            });
            doc.append_literal(text);
        }
        doc
    }
    fn append_literal(&mut self, text: &str) {
        // Keep long terminal logs out of the Markdown parser and bound galley size.
        let mut remaining = text;
        while !remaining.is_empty() {
            let at = remaining.floor_char_boundary(4096.min(remaining.len()));
            let end = if at == remaining.len() {
                at
            } else {
                remaining[..at].rfind('\n').map_or(at, |i| i + 1)
            };
            let (chunk, tail) = remaining.split_at(end);
            self.blocks.push(Block {
                spans: vec![(chunk.into(), Inline::default())],
                literal: true,
                ..Default::default()
            });
            remaining = tail;
        }
    }
    pub(super) fn message(text: &str, reply: bool) -> Self {
        if !reply {
            return Self::parse(text);
        }
        let (parsed, tail) = split_reply(text);
        let items = match parsed.as_ref() {
            Some(serde_json::Value::Array(items)) => items.as_slice(),
            Some(item) if item.is_object() => std::slice::from_ref(item),
            _ => &[],
        };
        let mut doc = Self::default();
        let mut push = |speaker, value: &str| {
            doc.blocks.push(Block {
                dialogue: Some(speaker),
                chunks: Some(Box::new(Self::parse(value))),
                ..Default::default()
            });
        };
        if items.is_empty() {
            push(Speaker::Invalid, "");
        }
        for (i, pair) in items.iter().enumerate() {
            let field = |key: &str| pair[key].as_str().filter(|v| !v.trim().is_empty());
            match (field("question"), field("answer")) {
                (None, None) => push(Speaker::Invalid, ""),
                (q, a) => {
                    push(Speaker::Agent(i + 1, items.len()), q.unwrap_or_default());
                    push(Speaker::User, a.unwrap_or_default());
                }
            }
        }
        doc.blocks.extend(Self::parse(tail.trim_start()).blocks);
        doc
    }

    pub(super) fn is_dialogue(&self) -> bool {
        self.blocks.first().is_some_and(|b| b.dialogue.is_some())
    }

    // Align the column, never the list markers, code lines or table cells.
    pub(super) fn user_width(&self, ui: &Ui) -> f32 {
        let max = ui.available_width();
        if self.blocks.len() > 32 {
            return max;
        }
        let mut width = 0_f32;
        for b in &self.blocks {
            if b.code.is_some()
                || b.table.is_some()
                || b.rule
                || b.alert.is_some()
                || b.spans.iter().map(|(s, _)| s.len()).sum::<usize>() > 2048
            {
                return max;
            }
            let natural = ui.painter().layout_job(b.job(ui)).size().x;
            width = width.max(natural.ceil() + f32::from(b.indent()) + 1.);
            if width >= max {
                return max;
            }
        }
        width.min(max)
    }

    pub fn parse(markdown: &str) -> Self {
        let mut doc = Self::default();
        let mut table: Option<Table> = None;
        let mut lists = Vec::new();
        let mut quote = 0usize;
        let mut style = Inline::default();
        let mut links = Vec::new();
        let mut block = Block::default();
        let flush = |doc: &mut Self, block: &mut Block| {
            if !block.spans.is_empty()
                || block.alert.is_some()
                || block.table.is_some()
                || block.rule
                || block.code.is_some()
            {
                let next = Block {
                    depth: block.depth,
                    quoted: block.quoted,
                    ..Default::default()
                };
                if block.code.is_some()
                    && block.spans.iter().map(|(s, _)| s.len()).sum::<usize>() > 4096
                {
                    let code = std::mem::take(&mut block.spans)
                        .into_iter()
                        .map(|(s, _)| s)
                        .collect::<String>();
                    let mut chunks = Document::default();
                    chunks.append_literal(&code);
                    block.chunks = Some(Box::new(chunks));
                }
                doc.blocks.push(std::mem::replace(block, next));
            }
        };
        for event in Parser::new_ext(
            markdown,
            Options::ENABLE_TABLES
                | Options::ENABLE_GFM
                | Options::ENABLE_STRIKETHROUGH
                | Options::ENABLE_TASKLISTS,
        ) {
            match event {
                Event::Start(tag) => match tag {
                    Tag::Table(align) => {
                        flush(&mut doc, &mut block);
                        table = Some(Table {
                            align,
                            ..Table::default()
                        });
                    }
                    Tag::TableHead | Tag::TableRow => {
                        if let Some(t) = &mut table {
                            t.rows.push(Vec::new());
                        }
                    }
                    Tag::Heading { level, .. } => block.heading = level as u8,
                    Tag::List(start) => {
                        flush(&mut doc, &mut block);
                        lists.push(start);
                        block.depth = lists.len();
                    }
                    Tag::Item => {
                        flush(&mut doc, &mut block);
                        block.marker = if let Some(Some(n)) = lists.last_mut() {
                            let val = format!("{n}.");
                            *n = n.saturating_add(1);
                            val
                        } else {
                            "•".into()
                        };
                    }
                    Tag::BlockQuote(kind) => {
                        flush(&mut doc, &mut block);
                        quote += 1;
                        block.quoted = true;
                        if let Some(kind) = kind {
                            block.alert = Some(kind);
                            flush(&mut doc, &mut block);
                        }
                    }
                    Tag::CodeBlock(kind) => {
                        flush(&mut doc, &mut block);
                        block.code = Some(match kind {
                            CodeBlockKind::Indented => String::new(),
                            CodeBlockKind::Fenced(tag) => {
                                tag.split_whitespace().next().unwrap_or_default().into()
                            }
                        });
                    }
                    Tag::Strong => style.strong = true,
                    Tag::Emphasis => style.italic = true,
                    Tag::Strikethrough => style.strike = true,
                    Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                        links.push((block.spans.len(), dest_url.into_string()));
                        style.link = true;
                    }
                    _ => {}
                },
                Event::End(tag) => match tag {
                    TagEnd::TableCell => {
                        if let Some(t) = &mut table {
                            let head = t.rows.len() == 1;
                            if let Some(row) = t.rows.last_mut() {
                                let mut spans = std::mem::take(&mut block.spans);
                                if head {
                                    for (_, style) in &mut spans {
                                        style.strong = true;
                                    }
                                }
                                row.push(Block {
                                    spans,
                                    links: std::mem::take(&mut block.links),
                                    ..Default::default()
                                });
                            }
                        }
                    }
                    TagEnd::TableHead | TagEnd::TableRow => {}
                    TagEnd::Table => {
                        block.table = table.take().map(|mut table| {
                            table.prepare();
                            Box::new(table)
                        });
                        flush(&mut doc, &mut block);
                    }
                    TagEnd::Strong => style.strong = false,
                    TagEnd::Emphasis => style.italic = false,
                    TagEnd::Strikethrough => style.strike = false,
                    TagEnd::Link | TagEnd::Image => {
                        if let Some((start, url)) = links.pop() {
                            if block.spans.len() == start {
                                let fallback =
                                    url.rsplit('/').find(|s| !s.is_empty()).unwrap_or("image");
                                block.spans.push((fallback.into(), style));
                            }
                            if !url.is_empty() {
                                block.links.push(url);
                            }
                        }
                        style.link = !links.is_empty();
                    }
                    TagEnd::List(_) => {
                        flush(&mut doc, &mut block);
                        lists.pop();
                        block.depth = lists.len();
                    }
                    TagEnd::BlockQuote(_) => {
                        flush(&mut doc, &mut block);
                        quote -= 1;
                        block.quoted = quote > 0;
                    }
                    _ => flush(&mut doc, &mut block),
                },
                Event::InlineHtml(ref t)
                    if matches!(t.to_ascii_lowercase().as_str(), "<br>" | "<br/>" | "<br />") =>
                {
                    block.spans.push(("\n".into(), style))
                }
                Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) => {
                    block.spans.push((t.into_string(), style))
                }
                Event::Code(t) => block.spans.push((
                    t.into_string(),
                    Inline {
                        code: true,
                        ..style
                    },
                )),
                Event::HardBreak | Event::SoftBreak => block.spans.push(("\n".into(), style)),
                Event::TaskListMarker(done) => block.marker = if done { "✓" } else { "○" }.into(),
                Event::Rule => {
                    flush(&mut doc, &mut block);
                    block.rule = true;
                    flush(&mut doc, &mut block);
                }
                _ => {}
            }
        }
        flush(&mut doc, &mut block);
        doc
    }

    pub fn highlight(&mut self, re: &regex::Regex) {
        for (index, block) in self.blocks.iter_mut().enumerate() {
            if let Some(chunks) = &mut block.chunks {
                chunks.highlight(re);
                if chunks.has_match() {
                    self.first_match.get_or_insert(index);
                }
            }
            if let Some(table) = &mut block.table {
                table.matched = table.rows.iter().position(|row| {
                    row.iter()
                        .any(|cell| cell.spans.iter().any(|(s, _)| re.is_match(s)))
                });
            }
            let cells = block
                .table
                .iter_mut()
                .flat_map(|table| table.rows.iter_mut().flatten());
            for source in std::iter::once(&mut block.spans).chain(cells.map(|cell| &mut cell.spans))
            {
                let mut spans = Vec::new();
                for (s, style) in source.drain(..) {
                    let mut offset = 0;
                    for m in re.find_iter(&s) {
                        self.first_match.get_or_insert(index);
                        if m.start() > offset {
                            spans.push((s[offset..m.start()].to_owned(), style));
                        }
                        spans.push((
                            m.as_str().to_owned(),
                            Inline {
                                matched: true,
                                ..style
                            },
                        ));
                        offset = m.end();
                    }
                    if offset == 0 {
                        spans.push((s, style));
                    } else if offset < s.len() {
                        spans.push((s[offset..].to_owned(), style));
                    }
                }
                *source = spans;
            }
        }
    }
    pub fn has_match(&self) -> bool {
        self.first_match.is_some()
    }
    pub fn jump_to_match(&mut self) {
        self.jump = true;
    }
    pub(super) fn show_user(&mut self, ui: &mut Ui, l: Lang) {
        let width = self.user_width(ui);
        ui.with_layout(Layout::top_down(Align::RIGHT), |ui| {
            ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(width);
                self.show(ui, l);
            });
        });
    }

    pub fn show(&mut self, ui: &mut Ui, l: Lang) {
        let jump = std::mem::take(&mut self.jump);
        let layout = (ui.available_width(), ui.ctx().pixels_per_point());
        let reflow = self.layout != layout;
        self.layout = layout;
        let restore = if reflow && !jump { self.anchor } else { None };
        self.anchor = None;
        let top = ui.clip_rect().top();
        for (index, block) in self.blocks.iter_mut().enumerate() {
            if reflow && block.literal {
                let joined;
                let text = if let [(s, _)] = block.spans.as_slice() {
                    s.as_str()
                } else {
                    joined = block
                        .spans
                        .iter()
                        .map(|(text, _)| text.as_str())
                        .collect::<String>();
                    &joined
                };
                let lines: usize = text
                    .lines()
                    .map(|s| (s.len() as f32 * 8.5 / layout.0.max(1.)).ceil().max(1.) as usize)
                    .sum();
                block.height = lines as f32 * 21.;
            }
            let rect = Rect::from_min_size(ui.next_widget_position(), vec2(layout.0, block.height));
            let selected = jump && self.first_match == Some(index);
            let previous = restore.filter(|(n, _)| *n == index);
            if !selected
                && previous.is_none()
                && (!reflow || block.literal)
                && block.height > 0.
                && !ui.is_rect_visible(rect)
            {
                ui.allocate_space(rect.size());
                continue;
            }
            let row = ui.push_id(index, |ui| block.show(ui, l, selected));
            block.height = row.response.rect.height();
            if row.response.rect.top() <= top && row.response.rect.bottom() > top {
                self.anchor = Some((
                    index,
                    (top - row.response.rect.top()) / block.height.max(1.),
                ));
            }
            if let Some((_, ratio)) = previous {
                ui.scroll_with_delta(vec2(
                    0.,
                    top - row.response.rect.top() - ratio * block.height,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captions_remove_markup_and_preserve_filenames() {
        assert_eq!(
            caption("## **Review** `some_file.rs`\nrest"),
            "Review some_file.rs"
        );
        assert_eq!(caption("请**检查**工具"), "请检查工具");
    }

    #[test]
    fn user_gfm_and_exchange_parts_share_layout_and_search() {
        let md = "# Plan\n- [x] **work**\n\n> note\n\n| step | result |\n|---|---|\n| a | `ok` |\n\n```rs\nlet x = 1;\n```";
        let user = Document::message(md, false);
        assert_eq!(user.blocks[0].heading, 1);
        assert_eq!(user.blocks[1].marker, "✓");
        assert!(user.blocks[2].quoted);
        assert!(user.blocks[3].table.is_some());
        assert_eq!(user.blocks[4].code.as_deref(), Some("rs"));
        let payload = serde_json::json!([
            {"questionItemId":"[\"request_user_input_async\",\"call_1\",0]", "question":"**Apply?**", "answer":"使用 `main`"},
            {"question":"Why?", "answer":md}
        ]);
        let mut doc = Document::message(&format!("{REPLY}\n{payload}\n{END_REPLY}"), true);
        assert_eq!(doc.blocks.len(), 4);
        assert_eq!(doc.blocks[0].dialogue, Some(Speaker::Agent(1, 2)));
        assert_eq!(doc.blocks[1].dialogue, Some(Speaker::User));
        assert_eq!(doc.blocks[2].dialogue, Some(Speaker::Agent(2, 2)));
        assert!(doc.blocks[3].chunks.as_ref().unwrap().blocks[3]
            .table
            .is_some());
        doc.highlight(&regex::Regex::new("main").unwrap());
        assert_eq!(doc.first_match, Some(1));
        assert!(
            doc.blocks[1].chunks.as_ref().unwrap().blocks[0].spans[1]
                .1
                .code
        );
    }

    #[test]
    fn malformed_exchanges_retain_partial_fields_and_followup() {
        for invalid in ["[", "{}", "[]", "[null]", "[{\"answer\":7}]"] {
            let doc = Document::message(&format!("{REPLY}{invalid}{END_REPLY}\nNext"), true);
            assert_eq!(doc.blocks[0].dialogue, Some(Speaker::Invalid));
            assert_eq!(doc.blocks[1].spans[0].0, "Next");
        }
        let doc = Document::message(&format!(r#"{REPLY}[{{"question":"continue?"}}]"#), true);
        assert_eq!(
            doc.blocks[0].chunks.as_ref().unwrap().blocks[0].spans[0].0,
            "continue?"
        );
        assert!(doc.blocks[1].chunks.as_ref().unwrap().blocks.is_empty());
    }

    #[test]
    fn very_long_fence_and_table_only_paint_visible_content() {
        let code = "let value = 123;\n".repeat(10000);
        let md = format!(
            "\x60\x60\x60rust\n{code}\x60\x60\x60\n\n| name | value |\n|---|---:|\n{}",
            "| value | 123 |\n".repeat(10000)
        );
        let mut doc = Document::parse(&md);
        let parts = doc.blocks[0].chunks.as_ref().unwrap();
        assert!(parts.blocks.len() > 30);
        assert_eq!(
            parts
                .blocks
                .iter()
                .flat_map(|b| &b.spans)
                .map(|(s, _)| s.as_str())
                .collect::<String>(),
            code
        );
        assert_eq!(doc.blocks[1].table.as_ref().unwrap().rows.len(), 10001);
        doc.highlight(&regex::Regex::new("let").unwrap());
        assert!(doc.blocks[0].chunks.as_ref().unwrap().blocks[0].spans.len() > 1);
        let ctx = Context::default();
        setup(&ctx, None);
        for y in [0., 105000., 220000., 450000.] {
            let mut height = 0.;
            let frame = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 400.))),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let scroll = ScrollArea::vertical()
                            .vertical_scroll_offset(y)
                            .show(ui, |ui| doc.show(ui, Lang(false)));
                        height = scroll.content_size.y;
                    });
                },
            );
            assert!(height > 550000., "scroll height {height}");
            assert!(frame.shapes.len() < 500, "{} shapes", frame.shapes.len());
        }
    }

    #[test]
    fn wide_table_does_not_expand_its_parent() {
        let mut doc = Document::parse(
            "| A | B | C | D | E | F |\n|---|---|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 | 6 |",
        );
        let ctx = Context::default();
        setup(&ctx, None);
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(360., 400.))),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let before = ui.available_width();
                    doc.show(ui, Lang(false));
                    assert!(ui.min_rect().width() <= before + 1.);
                    assert!(
                        doc.blocks[0]
                            .table
                            .as_ref()
                            .unwrap()
                            .widths
                            .iter()
                            .sum::<f32>()
                            > before
                    );
                });
            },
        );
    }

    #[test]
    fn gfm_blocks_without_blank_lines_preserve_alignment_formatting_and_search() {
        let mut doc=Document::parse("## 汇总\n正文\n| 区域 | 结果 | 次数 |\n|:---|:---:|---:|\n| **界面** | ~~旧~~<br>新 | \x6012\x60 |\n- [x] 完成\n  - [ ] 复核\n\n---\n> 引用");
        assert_eq!(doc.blocks[0].heading, 2);
        assert_eq!(doc.blocks[1].spans[0].0, "正文");
        let table = doc.blocks[2].table.as_ref().unwrap();
        assert_eq!(
            table.align,
            [Alignment::Left, Alignment::Center, Alignment::Right]
        );
        assert_eq!(table.rows.len(), 2);
        assert!(table.rows[0][0].spans[0].1.strong);
        assert!(table.rows[1][1].spans[0].1.strike);
        assert!(table.rows[1][2].spans[0].1.code);
        assert_eq!(doc.blocks[3].marker, "✓");
        assert_eq!(doc.blocks[4].marker, "○");
        assert_eq!(doc.blocks[4].depth, 2);
        assert!(doc.blocks[5].rule && doc.blocks[6].quoted);
        doc.highlight(&regex::Regex::new("界面").unwrap());
        assert_eq!(doc.first_match, Some(2));
    }

    #[test]
    fn offline_destinations_empty_images_and_warning_severity_survive() {
        let doc = Document::parse(
            "> [!WARNING]\n> See [docs](https://example.com) and ![](assets/icon.png)",
        );
        assert_eq!(doc.blocks[0].alert, Some(BlockQuoteKind::Warning));
        assert_eq!(
            doc.blocks[1].links,
            ["https://example.com", "assets/icon.png"]
        );
        assert_eq!(doc.blocks[1].spans.last().unwrap().0, "icon.png");
    }

    #[test]
    fn retains_structure_and_code_without_loading_remote_content() {
        let doc=Document::parse("# Title\n\n> **重点** and `let`\n\n3. three\n   - nested\n4. four\n\n```rust\n  fn main() {}\n```\n\n![alt](https://example.com/img)");
        let b = &doc.blocks;
        assert_eq!(b[0].heading, 1);
        assert!(b[1].quoted && b[1].spans[0].1.strong && b[1].spans.last().unwrap().1.code);
        assert_eq!(b[2].marker, "3.");
        assert_eq!(b[3].depth, 2);
        assert_eq!(b[4].marker, "4.");
        assert_eq!(b[5].code.as_deref(), Some("rust"));
        assert_eq!(b[5].spans[0].0, "  fn main() {}\n");
        assert_eq!(b[6].spans[0].0, "alt");
    }

    #[test]
    fn search_preserves_unicode_and_inline_styles() {
        let mut doc = Document::parse(
            "Intro

**前缀Cargo及中文**",
        );
        doc.highlight(&regex::Regex::new("(?i)cargo|中文").unwrap());
        assert_eq!(doc.first_match, Some(1));
        let spans = &doc.blocks[1].spans;
        assert_eq!(
            spans.iter().map(|(s, _)| s.as_str()).collect::<String>(),
            "前缀Cargo及中文"
        );
        assert_eq!(
            spans
                .iter()
                .filter(|(_, style)| style.matched && style.strong)
                .count(),
            2
        );
    }

    #[test]
    fn offscreen_blocks_keep_scroll_extent_after_reflow() {
        let ctx = Context::default();
        setup(&ctx, None);
        let mut doc =
            Document::parse(&"**Line**\n\n> long body\n\n```rs\ncode\n```\n\n".repeat(30));
        let mut frame = |w| {
            let mut size = Vec2::ZERO;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, 300.))),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        size = ScrollArea::vertical()
                            .show(ui, |ui| doc.show(ui, Lang(false)))
                            .content_size;
                    });
                },
            );
            size
        };
        for width in [600., 340.] {
            let size = frame(width);
            assert!(size.y > 3000. && size.x <= width);
            assert_eq!(size, frame(width));
        }
    }
}
