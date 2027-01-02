//! Resolve installed faces through Windows' font registrations. Keep only family
//! names and file basenames in settings; never load an arbitrary configured path.
use super::*;
use statusboard_domain::settings::SystemFont;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use ttf_parser::{name_id, Face};
use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

type Files = BTreeMap<String, PathBuf>;

fn installed() -> Files {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    let mut files = Files::new();
    let system = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into()))
        .join("Fonts");
    let local = dirs::data_local_dir()
        .unwrap_or_default()
        .join(r"Microsoft\Windows\Fonts");
    for (root, dir) in [(LOCAL_MACHINE, system), (CURRENT_USER, local)] {
        let mut register = |path: PathBuf| {
            if let Some(name) = path.file_name().and_then(|v| v.to_str()) {
                let lower = name.to_lowercase();
                if [".ttf", ".ttc", ".otf", ".otc"]
                    .iter()
                    .any(|s| lower.ends_with(s))
                    && files.get(&lower) != Some(&path)
                    && path.is_file()
                {
                    files.insert(lower, path);
                }
            }
        };
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            register(entry.path());
        }
        if let Ok(key) = root.open(KEY) {
            // MSIX fonts such as Windows Terminal's Cascadia live in package subkeys.
            let packages = key
                .keys()
                .into_iter()
                .flatten()
                .filter_map(|id| key.open(id).ok());
            let subkeys: Vec<_> = packages.collect();
            for k in std::iter::once(&key).chain(&subkeys) {
                for (_, value) in k.values().into_iter().flatten() {
                    if let Ok(file) = String::try_from(value) {
                        register(dir.join(file));
                    }
                }
            }
        }
    }
    files
}

fn faces(bytes: &[u8]) -> impl Iterator<Item = (u32, Face<'_>)> {
    (0..ttf_parser::fonts_in_collection(bytes).unwrap_or(1)).filter_map(|i| {
        let face = Face::parse(bytes, i).ok()?;
        let tables = face.tables();
        (face.height() > 0
            && (tables.glyf.is_some() || tables.cff.is_some() || tables.cff2.is_some()))
        .then_some((i, face))
    })
}

fn names(face: &Face<'_>) -> Option<(String, BTreeSet<String>)> {
    family_names(face.names())
}

fn family_names(names: ttf_parser::name::Names<'_>) -> Option<(String, BTreeSet<String>)> {
    let mut aliases = BTreeSet::new();
    let mut preferred = None;
    for name in names {
        if !matches!(name.name_id, name_id::TYPOGRAPHIC_FAMILY | name_id::FAMILY) {
            continue;
        }
        if let Some(s) = name.to_string().filter(|s| !s.trim().is_empty()) {
            let priority = (
                name.name_id == name_id::TYPOGRAPHIC_FAMILY,
                name.language_id == 0x409,
            );
            if preferred.as_ref().is_none_or(|(rank, _)| priority > *rank) {
                preferred = Some((priority, s.clone()));
            }
            aliases.insert(s);
        }
    }
    Some((preferred?.1, aliases))
}

struct Family {
    font: SystemFont,
    title: String,
    keywords: String,
}

// Read only the SFNT directory, family names and weight/style metadata.
// The much larger outlines and bitmaps are loaded only for selected faces.
fn metadata(
    path: &Path,
    mut add: impl FnMut(String, BTreeSet<String>, bool, u16),
) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    use ttf_parser::{name, os2};
    let mut file = fs::File::open(path)?;
    let mut read = |offset: u64, size: usize| -> std::io::Result<Vec<u8>> {
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; size];
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    };
    let number = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let header = read(0, 12)?;
    let offsets = if header.starts_with(b"ttcf") {
        let count = number(&header[8..]).min(1024) as usize;
        read(12, count * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_be_bytes(*b))
            .collect()
    } else {
        vec![0]
    };
    for offset in offsets {
        let face = read(offset.into(), 12)?;
        let count = u16::from_be_bytes([face[4], face[5]]) as usize;
        let directory = read(offset as u64 + 12, count * 16)?;
        let mut names = None;
        let mut italic = false;
        let mut weight = 400;
        let mut outlines = false;
        for record in directory.as_chunks::<16>().0 {
            let start = number(&record[8..]) as u64;
            let len = number(&record[12..]) as usize;
            match &record[..4] {
                b"glyf" | b"CFF " | b"CFF2" => outlines = true,
                b"name" if len <= 1024 * 1024 => {
                    names =
                        name::Table::parse(&read(start, len)?).and_then(|t| family_names(t.names));
                }
                b"OS/2" => {
                    if let Some(table) = os2::Table::parse(&read(start, len.min(128))?) {
                        italic = table.style() != os2::Style::Normal;
                        weight = table.weight().to_number();
                    }
                }
                _ => {}
            }
        }
        if let Some((name, aliases)) = names.filter(|_| outlines) {
            add(name, aliases, italic, weight);
        }
    }
    Ok(())
}

fn scan(files: &Files) -> Vec<Family> {
    #[derive(Default)]
    struct Variants<'a> {
        aliases: BTreeSet<String>,
        faces: Vec<(bool, u16, &'a str)>,
    }
    let mut families = BTreeMap::<String, Variants>::new();
    for (file, path) in files {
        let _ = metadata(path, |name, aliases, italic, weight| {
            let group = families.entry(name).or_default();
            group.aliases.extend(aliases);
            group.faces.push((italic, weight, file));
        });
    }
    let mut result = Vec::new();
    for (family, variants) in families {
        let best = |weight| {
            variants
                .faces
                .iter()
                .min_by_key(|(italic, w, _)| (*italic, w.abs_diff(weight)))
                .unwrap()
        };
        let regular = best(400);
        let bold = best(600);
        let title = variants
            .aliases
            .iter()
            .find(|n| n.chars().any(|c| ('一'..='鿿').contains(&c)) && n.as_str() != family)
            .map_or_else(|| family.clone(), |local| format!("{family}   ·   {local}"));
        let keywords = variants
            .aliases
            .into_iter()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        result.push(Family {
            font: SystemFont {
                family,
                regular: regular.2.into(),
                emphasis: (bold != regular).then(|| bold.2.into()),
            },
            title,
            keywords,
        });
    }
    result.sort_by_cached_key(|v| v.title.to_lowercase());
    result
}

fn load(path: &Path, family: &str, target: u16) -> Option<FontData> {
    let bytes = fs::read(path).ok()?;
    let index = faces(&bytes)
        .filter(|(_, f)| names(f).is_some_and(|(n, _)| n == family))
        .min_by_key(|(_, f)| (f.is_italic(), f.weight().to_number().abs_diff(target)))?
        .0;
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    Some(data)
}

fn mono(files: &Files) -> Option<FontData> {
    for (name, family) in [
        ("cascadiamono", "Cascadia Mono"),
        ("consola", "Consolas"),
        ("cour", "Courier New"),
    ] {
        if let Some(data) = files
            .iter()
            .filter(|(file, _)| file.starts_with(name) && !file.contains("italic"))
            .find_map(|(_, path)| load(path, family, 400))
        {
            return Some(data);
        }
    }
    None
}

pub(super) fn initialize(
    defs: &mut FontDefinitions,
    selected: Option<&SystemFont>,
) -> (bool, bool) {
    let files = installed();
    if let Some(data) = mono(&files) {
        defs.font_data.insert("System mono".into(), data.into());
        defs.families
            .get_mut(&FontFamily::Monospace)
            .unwrap()
            .insert(0, "System mono".into());
    }
    let ok = replace(defs, selected, &files);
    (
        defs.font_data.contains_key("CJK")
            || defs.families[&FontFamily::Monospace]
                .iter()
                .any(|name| name == "Main"),
        ok,
    )
}

fn replace(defs: &mut FontDefinitions, selected: Option<&SystemFont>, files: &Files) -> bool {
    let ok = select_main(defs, selected, files);
    // Share a selected Chinese face with the monospace fallback. Keep one
    // system CJK fallback when the selected family lacks Chinese glyphs.
    let coverage = defs.font_data.get("Main").is_some_and(|font| {
        Face::parse(&font.font, font.index).is_ok_and(|face| {
            "中文字体设置会话"
                .chars()
                .all(|ch| face.glyph_index(ch).is_some())
        })
    });
    for names in defs.families.values_mut() {
        names.retain(|name| name != "CJK");
    }
    if coverage {
        defs.font_data.remove("CJK");
        defs.families
            .get_mut(&FontFamily::Monospace)
            .unwrap()
            .push("Main".into());
        let bold = defs.families.get_mut(&weight(14.).family).unwrap();
        if !bold.iter().any(|s| s == "Main") {
            bold.push("Main".into());
        }
    } else {
        if !defs.font_data.contains_key("CJK") {
            for file in [
                "msyh.ttc",
                "simhei.ttf",
                "msjh.ttc",
                "simsun.ttc",
                "yugothm.ttc",
            ] {
                if let Some(bytes) = files.get(file).and_then(|path| fs::read(path).ok()) {
                    defs.font_data
                        .insert("CJK".into(), FontData::from_owned(bytes).into());
                    break;
                }
            }
        }
        if defs.font_data.contains_key("CJK") {
            for family in [
                FontFamily::Proportional,
                FontFamily::Monospace,
                weight(14.).family,
            ] {
                defs.families.get_mut(&family).unwrap().push("CJK".into());
            }
        }
    }
    ok
}

fn select_main(defs: &mut FontDefinitions, selected: Option<&SystemFont>, files: &Files) -> bool {
    let load_file = |file: &str, family: &str, target| load(files.get(file)?, family, target);
    let mut emphasis = "Main";
    for family in [
        FontFamily::Proportional,
        FontFamily::Monospace,
        weight(14.).family,
    ] {
        defs.families
            .get_mut(&family)
            .unwrap()
            .retain(|k| k != "Main" && k != "Main Bold");
    }
    defs.font_data.remove("Main");
    defs.font_data.remove("Main Bold");
    let Some(font) = selected else { return true };
    let Some(main) = load_file(&font.regular, &font.family, 400) else {
        return false;
    };
    let main_index = main.index;
    defs.font_data.insert("Main".into(), main.into());
    if let Some(data) = font.emphasis.as_ref().and_then(|f| {
        load_file(f, &font.family, 600).filter(|d| f != &font.regular || d.index != main_index)
    }) {
        emphasis = "Main Bold";
        defs.font_data.insert(emphasis.into(), data.into());
    }
    defs.families
        .get_mut(&FontFamily::Proportional)
        .unwrap()
        .insert(0, "Main".into());
    defs.families
        .get_mut(&weight(14.).family)
        .unwrap()
        .insert(0, emphasis.into());
    true
}

pub fn changed(ctx: &Context, choice: Option<&SystemFont>) -> Option<FontDefinitions> {
    let mut defs = ctx.fonts(|fonts| fonts.definitions().clone());
    replace(&mut defs, choice, &installed()).then_some(defs)
}

#[derive(Default)]
pub struct Picker {
    query: String,
    pending: Option<std::sync::mpsc::Receiver<Vec<Family>>>,
    families: Option<Vec<Family>>,
}

impl Picker {
    fn results(&mut self, ui: &mut Ui, selected: &mut Option<Box<SystemFont>>, l: Lang) {
        if self.pending.is_none() && self.families.is_none() {
            let ctx = ui.ctx().clone();
            let (tx, rx) = std::sync::mpsc::channel();
            self.pending = Some(rx);
            std::thread::spawn(move || {
                if tx.send(scan(&installed())).is_ok() {
                    ctx.request_repaint();
                }
            });
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(values) => self.families = Some(values),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.families = Some(vec![]),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        label(ui, l.t("正在读取本机字体", "Reading installed fonts"));
                    });
                    return;
                }
            }
            self.pending = None;
        }
        let needle = self.query.trim().to_lowercase();
        let matches: Vec<_> = self
            .families
            .iter()
            .flatten()
            .filter(|v| v.keywords.contains(&needle))
            .collect();
        if matches.is_empty() {
            label(ui, l.t("没有匹配的可用字体", "No available fonts match"));
            return;
        }
        ScrollArea::vertical()
            .id_salt(&needle)
            .min_scrolled_height(198.)
            .max_height(198.)
            .show_rows(ui, 30., matches.len(), |ui, rows| {
                for i in rows {
                    let f = matches[i];
                    let active = selected.as_deref() == Some(&f.font);
                    let text = if active {
                        RichText::new(&f.title).font(weight(14.)).color(accent(ui))
                    } else {
                        RichText::new(&f.title)
                    };
                    if ui
                        .add_sized(
                            [ui.available_width() - 6., 30.],
                            Button::selectable(active, text)
                                .truncate()
                                .right_text(if active { "✓" } else { "" }),
                        )
                        .clicked()
                    {
                        *selected = Some(Box::new(f.font.clone()));
                        ui.close();
                    }
                }
            });
    }

    pub fn show(&mut self, ui: &mut Ui, selected: &mut Option<Box<SystemFont>>, l: Lang) {
        ui.horizontal(|ui| {
            ui.add_sized(
                [88., 28.],
                Label::new(l.t("系统主字体", "Main font")).halign(Align::LEFT),
            );
            let title = selected
                .as_ref()
                .map_or(l.t("系统默认", "System default"), |v| v.family.as_str());
            let field = ui.add(
                Control::new(title)
                    .kind(Kind::Field)
                    .end(Icon::Down)
                    .width(322.),
            );
            if field.clicked() {
                self.query.clear();
            }
            Popup::from_toggle_button_response(&field)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .width(340.)
                .layout(Layout::top_down(Align::Min))
                .show(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.;
                    let edit = ui.add(
                        TextEdit::singleline(&mut self.query)
                            .hint_text(l.t("按中英文名称搜索字体", "Search installed fonts"))
                            .margin(Margin::symmetric(9, 6))
                            .desired_width(f32::INFINITY),
                    );
                    if field.clicked() {
                        edit.request_focus();
                    }
                    self.results(ui, selected, l);
                });
            if ui
                .add_enabled(
                    selected.is_some(),
                    Control::new(l.t("恢复默认", "Reset")).icon(Icon::Refresh),
                )
                .clicked()
            {
                *selected = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::AppSettings;

    #[test]
    fn popup_accepts_search_and_selection_without_closing_settings() {
        let ctx = Context::default();
        let mut defs = FontDefinitions::default();
        defs.families.insert(
            weight(14.).family,
            defs.families[&FontFamily::Proportional].clone(),
        );
        ctx.set_fonts(defs);
        let mut picker = Picker {
            families: Some(
                ["Alpha", "Beta", "Gamma"]
                    .map(|name| Family {
                        font: SystemFont {
                            family: name.into(),
                            regular: format!("{name}.ttf"),
                            emphasis: None,
                        },
                        title: name.into(),
                        keywords: name.to_lowercase(),
                    })
                    .into(),
            ),
            ..Default::default()
        };
        let mut draft = None;
        let mut frame = |events| {
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960., 640.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let modal = Modal::new(Id::new("test-settings")).show(ctx, |ui| {
                        ui.set_width(750.);
                        picker.show(ui, &mut draft, Lang(false));
                        ui.add_space(320.);
                    });
                    assert!(!modal.should_close());
                },
            );
            let texts = output
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    if let epaint::Shape::Text(t) = shape.shape {
                        Some((t.galley.text().to_owned(), t.pos + vec2(4., 6.)))
                    } else {
                        None
                    }
                })
                .collect::<BTreeMap<_, _>>();
            (texts, draft.as_ref().map(|f| f.family.clone()))
        };
        let click = |pos, pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        frame(vec![]);
        frame(vec![]);
        let start = frame(vec![]).0["System default"];
        frame(click(start, true));
        frame(click(start, false));
        frame(vec![]);
        let (list, _) = frame(vec![Event::Text("beTA".into())]);
        assert!(!list.contains_key("Alpha"), "{list:?}");
        let pos = list["Beta"];
        frame(click(pos, true));
        let (_, chosen) = frame(click(pos, false));
        assert_eq!(chosen.as_deref(), Some("Beta"));
        let reset = frame(vec![]).0["Reset"];
        frame(click(reset, true));
        assert!(frame(click(reset, false)).1.is_none());
    }

    #[test]
    fn scan_switch_restore_and_restart_use_a_private_font_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let mut defs = FontDefinitions::default();
        defs.families.insert(
            weight(14.).family,
            defs.families[&FontFamily::Proportional].clone(),
        );
        let path = dir.path().join("fixture.ttf");
        let face = &defs.font_data[&defs.families[&FontFamily::Monospace][0]];
        fs::write(&path, &face.font).unwrap();
        let files = Files::from([("fixture.ttf".into(), path)]);
        let families = scan(&files);
        let chosen = &families.first().unwrap().font;
        let settings = AppSettings {
            main_font: Some(Box::new(chosen.clone())),
            ..Default::default()
        };
        let saved = serde_json::to_string(&settings).unwrap();
        let reloaded: AppSettings = serde_json::from_str(&saved).unwrap();
        assert_eq!(settings.main_font, reloaded.main_font);
        let mono = defs.families[&FontFamily::Monospace].clone();
        assert!(replace(&mut defs, reloaded.main_font.as_deref(), &files));
        assert_eq!(defs.families[&FontFamily::Proportional][0], "Main");
        assert_eq!(defs.families[&FontFamily::Monospace], mono);
        assert!(replace(&mut defs, None, &files));
        assert!(!defs.font_data.contains_key("Main"));
        assert!(!replace(&mut defs, Some(chosen), &Files::new()));
    }
}
