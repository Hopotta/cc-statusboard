use super::*;
use std::collections::{HashMap, HashSet};

fn is_instruction(t: &TranscriptTurn) -> bool {
    if t.role != "user" {
        return false;
    }
    let first = t
        .text
        .trim_start_matches(['\u{feff}', '\n', '\r', ' ', '#', '\t']);
    let line = short(first.lines().next().unwrap_or_default(), 128)
        .trim()
        .to_ascii_lowercase();
    [
        "<instructions>",
        "<environment_context>",
        "<system-reminder>",
        "<project_instructions>",
        "<user_instructions>",
    ]
    .iter()
    .any(|tag| line.starts_with(tag))
        || ["agents.md", "claude.md", "gemini.md"].iter().any(|file| {
            line == *file
                || line.starts_with(&format!("{file} instructions"))
                || line.starts_with(&format!("instructions from {file}"))
                || line.starts_with(&format!("contents of {file}"))
        })
}

/// Only the index folds. Source turn numbers and the reader's scroll offsets stay stable.
#[derive(Default)]
pub(super) struct Outline {
    pub intro: usize,
    pub show_intro: bool,
    pub visible: Vec<usize>,
    pub parent: HashMap<usize, usize>,
    pub counts: HashMap<usize, usize>,
    pub questions: HashMap<usize, String>,
    pub open: HashSet<usize>,
    pub current: Option<usize>,
}

impl Outline {
    pub fn new(view: &Conversation) -> Self {
        let mut index = Self::default();
        if !view.activity {
            index.intro = view
                .rows
                .iter()
                .take_while(|&&row| is_instruction(&view.data.turns[view.source(row)]))
                .count();
            let mut request = None;
            for (i, &row) in view.rows.iter().enumerate().skip(index.intro) {
                let t = &view.data.turns[view.source(row)];
                if markdown::is_reply(t) {
                    index
                        .questions
                        .insert(i, markdown::question_caption(&t.text));
                    if let Some(owner) = request {
                        index.parent.insert(i, owner);
                        *index.counts.entry(owner).or_default() += 1;
                    }
                } else if t.role == "user" {
                    request = Some(i);
                }
            }
        }
        index.rebuild(view.rows.len());
        index
    }

    pub fn rebuild(&mut self, len: usize) {
        self.current = None;
        self.visible.clear();
        let start = if self.show_intro { 0 } else { self.intro };
        self.visible.extend(
            (start..len).filter(|i| self.parent.get(i).is_none_or(|p| self.open.contains(p))),
        );
        if !self.open.is_empty() {
            let parent = &self.parent;
            self.visible
                .sort_unstable_by_key(|&i| (parent.get(&i).copied().unwrap_or(i), i));
        }
    }

    pub fn selected(&self, view: &Conversation, current: usize) -> Option<usize> {
        let i = view
            .rows
            .partition_point(|&row| view.source(row) < current)
            .saturating_sub(1);
        let row = self
            .parent
            .get(&i)
            .filter(|p| !self.open.contains(p))
            .copied()
            .unwrap_or(i);
        let key = |i| (self.parent.get(&i).copied().unwrap_or(i), i);
        self.visible
            .binary_search_by_key(&key(row), |&i| key(i))
            .ok()
    }
}

pub(super) struct Item<'a> {
    pub text: &'a str,
    pub icon: Icon,
    pub right: bool,
    pub selected: bool,
    pub matched: bool,
    pub nested: bool,
}

impl Widget for Item<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let (rect, r) =
            ui.allocate_exact_size(vec2(ui.available_width().max(1.), 35.), Sense::click());
        r.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Button,
                ui.is_enabled(),
                self.selected,
                self.text,
            )
        });
        let p = ui.painter();
        if self.selected || r.hovered() || r.has_focus() {
            p.rect_filled(
                rect,
                6,
                if self.selected {
                    ui.visuals().selection.bg_fill
                } else {
                    ui.visuals().widgets.hovered.weak_bg_fill
                },
            );
        }
        let ink = if self.selected {
            accent(ui)
        } else if self.nested {
            dim(ui)
        } else {
            ui.visuals().text_color()
        };
        let center = if self.right {
            rect.right_center() - vec2(15., 0.)
        } else {
            rect.left_center() + vec2(15., 0.)
        };
        self.icon
            .paint(p, center, 16., if self.right { accent(ui) } else { ink });
        let mut job = text::LayoutJob::simple_singleline(
            self.text.into(),
            if self.selected {
                weight(14.)
            } else {
                FontId::proportional(14.)
            },
            ink,
        );
        job.wrap = text::TextWrapping::truncate_at_width((rect.width() - 40.).max(1.));
        let galley = p.layout_job(job);
        let x = if self.right {
            rect.right() - 29. - galley.size().x
        } else {
            rect.left() + 29.
        };
        p.galley(pos2(x, center.y - galley.size().y / 2.), galley, ink);
        if self.matched {
            let point = if self.right {
                rect.left_center() + vec2(4., 0.)
            } else {
                rect.right_center() - vec2(4., 0.)
            };
            p.circle_filled(point, 2.5, AMBER);
        }
        r.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_preview_for_short_and_clipped_items_on_both_sides() {
        let ctx = Context::default();
        setup(&ctx, None);
        ctx.all_styles_mut(|s| s.interaction.tooltip_delay = 0.);
        for (n, text) in ["A", "long title ".repeat(15).as_str()]
            .into_iter()
            .enumerate()
        {
            let mut pointer = Pos2::ZERO;
            for frame in 0..5 {
                let out = ctx.run(
                    RawInput {
                        time: Some((10 * n + frame) as f64),
                        events: vec![Event::PointerMoved(pointer)],
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(150.);
                            let r = ui.add(Item {
                                text,
                                right: n == 1,
                                selected: false,
                                matched: true,
                                nested: false,
                                icon: Icon::Person,
                            });
                            pointer = r.rect.center();
                        });
                    },
                );
                if frame == 4 {
                    let copies = out.shapes.iter().filter(|s| matches!(&s.shape, epaint::Shape::Text(t) if t.galley.text() == text)).count();
                    assert_eq!(copies, 2, "one label plus one tooltip");
                }
            }
        }
    }
}
