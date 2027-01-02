//! Optical 24-unit grid. Geometry stays in logical points at every Windows scale.
use eframe::egui::*;

#[derive(Clone, Copy)]
pub enum Icon {
    Agent(statusboard_domain::AgentId),
    Overview,
    Trends,
    Models,
    Sessions,
    Insights,
    Search,
    Refresh,
    Settings,
    Calendar,
    Export,
    Sources,
    Folder,
    Check,
    Close,
    Left,
    Right,
    Up,
    Down,
    Pin,
    Editor,
    Terminal,
    File,
    Copy,
    Play,
    Peek,
    Clock,
    Spend,
    Tasks,
    Chart,
    Alert,
    Bell,
    Person,
    Tool,
    Display,
    Activity,
    Filter,
}

impl Icon {
    pub fn paint(self, p: &Painter, center: Pos2, size: f32, color: Color32) {
        let k = size / 24.;
        let pt = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * k;
        let s = Stroke::new((1.95 * k).max(1.2), color);
        let path = |xy: &[(f32, f32)]| {
            p.add(Shape::line(xy.iter().map(|&(x, y)| pt(x, y)).collect(), s));
        };
        let rect = |x, y, w, h| {
            p.rect_stroke(
                Rect::from_min_size(pt(x, y), vec2(w, h) * k),
                (k * 1.8).round() as u8,
                s,
                StrokeKind::Middle,
            );
        };
        let circle = |x, y, r: f32| {
            p.circle_stroke(pt(x, y), r * k, s);
        };
        let dot = |x, y| {
            p.circle_filled(pt(x, y), k * 1.35, color);
        };
        let arc = |start: f32| {
            path(
                &(0..=12)
                    .map(|n| {
                        let a = (start + n as f32 * 12.).to_radians();
                        (12. + 8.6 * a.cos(), 12. + 8.6 * a.sin())
                    })
                    .collect::<Vec<_>>(),
            );
        };
        use Icon::*;
        match self {
            Agent(id) => super::brands::paint(p, id, center, size),
            Overview => {
                rect(3., 3., 7., 10.);
                rect(14., 3., 7., 6.);
                rect(3., 17., 7., 4.);
                rect(14., 13., 7., 8.);
            }
            Trends => {
                path(&[(2., 18.), (9., 11.), (13., 15.), (22., 6.)]);
                path(&[(15., 6.), (22., 6.), (22., 13.)]);
            }
            Models => {
                path(&[(2., 7.), (12., 2.), (22., 7.), (12., 12.), (2., 7.)]);
                for y in [12., 17.] {
                    path(&[(2., y), (12., y + 5.), (22., y)]);
                }
            }
            Sessions => {
                path(&[
                    (6., 17.),
                    (3., 20.),
                    (3., 6.),
                    (5., 4.),
                    (19., 4.),
                    (21., 6.),
                    (21., 15.),
                    (19., 17.),
                    (6., 17.),
                ]);
                for x in [8., 12., 16.] {
                    dot(x, 10.5);
                }
            }
            Insights => {
                path(&[
                    (10., 3.),
                    (12.5, 9.5),
                    (19., 12.),
                    (12.5, 14.5),
                    (10., 21.),
                    (7.5, 14.5),
                    (1., 12.),
                    (7.5, 9.5),
                    (10., 3.),
                ]);
                path(&[(19., 1.), (19., 7.)]);
                path(&[(16., 4.), (22., 4.)]);
            }
            Search => {
                circle(10.5, 10.5, 7.2);
                path(&[(16., 16.), (21.5, 21.5)]);
            }
            Refresh => {
                arc(200.);
                arc(20.);
                path(&[(20., 3.), (20., 9.), (14., 9.)]);
                path(&[(4., 21.), (4., 15.), (10., 15.)]);
            }
            Settings => {
                circle(12., 12., 3.3);
                p.add(Shape::closed_line(
                    (0..32)
                        .map(|i| {
                            let a = std::f32::consts::TAU * (i as f32 + 0.5) / 32.;
                            let r = if matches!(i % 4, 0 | 3) { 10. } else { 8.2 };
                            pt(12. + r * a.cos(), 12. + r * a.sin())
                        })
                        .collect(),
                    s,
                ));
            }
            Calendar => {
                rect(3., 5., 18., 16.);
                path(&[(3., 10.), (21., 10.)]);
                for x in [8., 16.] {
                    path(&[(x, 2.), (x, 7.)]);
                }
                dot(8., 15.);
                dot(12., 15.);
            }
            Export => {
                path(&[(12., 2.), (12., 15.)]);
                path(&[(7., 10.), (12., 15.), (17., 10.)]);
                path(&[(3., 14.), (3., 20.), (21., 20.), (21., 14.)]);
            }
            Sources => {
                circle(5., 12., 2.7);
                circle(19., 5., 2.7);
                circle(19., 19., 2.7);
                path(&[(16., 5.), (12., 5.), (12., 19.), (16., 19.)]);
                path(&[(8., 12.), (12., 12.)]);
            }
            Folder => {
                path(&[
                    (2., 19.),
                    (2., 5.),
                    (9., 5.),
                    (12., 8.),
                    (22., 8.),
                    (22., 19.),
                    (2., 19.),
                ]);
            }
            Check => path(&[(4., 12.), (10., 18.), (21., 6.)]),
            Close => {
                path(&[(5., 5.), (19., 19.)]);
                path(&[(5., 19.), (19., 5.)]);
            }
            Left => path(&[(15., 5.), (8., 12.), (15., 19.)]),
            Right => path(&[(9., 5.), (16., 12.), (9., 19.)]),
            Up => path(&[(5., 15.), (12., 8.), (19., 15.)]),
            Down => path(&[(5., 9.), (12., 16.), (19., 9.)]),
            Pin => {
                path(&[(5., 3.), (19., 3.)]);
                path(&[
                    (8., 3.),
                    (7., 11.),
                    (4., 15.),
                    (20., 15.),
                    (17., 11.),
                    (16., 3.),
                ]);
                path(&[(12., 15.), (12., 22.)]);
            }
            Editor => {
                path(&[(7., 6.), (1., 12.), (7., 18.)]);
                path(&[(17., 6.), (23., 12.), (17., 18.)]);
                path(&[(14., 3.), (10., 21.)]);
            }
            Terminal => {
                rect(2., 4., 20., 16.);
                path(&[(6., 8.), (10., 12.), (6., 16.)]);
                path(&[(12., 16.), (18., 16.)]);
            }
            File => {
                path(&[
                    (5., 2.),
                    (14., 2.),
                    (19., 7.),
                    (19., 22.),
                    (5., 22.),
                    (5., 2.),
                ]);
                for y in [11., 15.] {
                    path(&[(8., y), (16., y)]);
                }
            }
            Copy => {
                rect(8., 8., 13., 13.);
                path(&[(5., 16.), (3., 16.), (3., 3.), (16., 3.), (16., 5.)]);
            }
            Play => {
                p.add(Shape::convex_polygon(
                    vec![pt(6., 3.), pt(21., 12.), pt(6., 21.)],
                    color,
                    Stroke::NONE,
                ));
            }
            Peek => {
                rect(2., 4., 20., 16.);
                p.rect_filled(Rect::from_min_max(pt(11., 11.), pt(19., 17.)), 1, color);
            }
            Clock => {
                circle(12., 12., 9.4);
                path(&[(12., 6.), (12., 12.), (16., 14.)]);
            }
            Spend => {
                rect(2., 5., 20., 14.);
                circle(12., 12., 3.);
                dot(5.5, 12.);
                dot(18.5, 12.);
            }
            Tasks => {
                rect(3., 3., 18., 18.);
                path(&[(7., 12.), (11., 16.), (17., 9.)]);
            }
            Chart => {
                for (x, y) in [(5., 13.), (12., 4.), (19., 9.)] {
                    p.line_segment([pt(x, y), pt(x, 21.)], Stroke::new(3.6 * k, color));
                }
            }
            Alert => {
                circle(12., 12., 9.4);
                path(&[(12., 11.), (12., 17.)]);
                dot(12., 7.5);
            }
            Bell => {
                path(&[
                    (4., 17.),
                    (6., 13.),
                    (6., 8.),
                    (8., 4.),
                    (12., 3.),
                    (16., 4.),
                    (18., 8.),
                    (18., 13.),
                    (20., 17.),
                    (4., 17.),
                ]);
                path(&[(10., 20.), (14., 20.)]);
            }
            Person => {
                circle(12., 7., 4.);
                path(&[
                    (4., 21.),
                    (5., 17.),
                    (8., 15.),
                    (16., 15.),
                    (19., 17.),
                    (20., 21.),
                ]);
            }
            Tool => {
                path(&[
                    (14., 3.),
                    (14., 9.),
                    (20., 9.),
                    (22., 7.),
                    (21., 13.),
                    (17., 15.),
                    (14., 14.),
                    (6., 22.),
                    (2., 18.),
                    (10., 10.),
                    (9., 7.),
                    (11., 4.),
                    (14., 3.),
                ]);
            }
            Display => {
                rect(2., 3., 20., 14.);
                path(&[(12., 17.), (12., 21.)]);
                path(&[(7., 21.), (17., 21.)]);
            }
            Activity => path(&[
                (1., 12.),
                (6., 12.),
                (10., 3.),
                (14., 21.),
                (18., 12.),
                (23., 12.),
            ]),
            Filter => {
                for (y, w) in [(5., 10.), (12., 7.), (19., 3.)] {
                    path(&[(12. - w, y), (12. + w, y)]);
                }
            }
        }
    }
}
