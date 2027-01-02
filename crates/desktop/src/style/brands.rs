use super::*;

// Use the product artwork at its natural aspect ratio, independent of chart colors.
fn asset(id: AgentId, dark: bool) -> (&'static [u8], f32) {
    use AgentId::*;
    match id {
        ClaudeCode => (include_bytes!("../../icons/agents/claude.png"), 1.),
        Codex if dark => (include_bytes!("../../icons/agents/codex-dark.png"), 0.96),
        Codex => (include_bytes!("../../icons/agents/codex.png"), 0.96),
        GeminiCli => (include_bytes!("../../icons/agents/gemini.png"), 0.91),
        Cursor => (include_bytes!("../../icons/agents/cursor.png"), 1.),
        OpenCode if dark => (include_bytes!("../../icons/agents/opencode-dark.png"), 0.87),
        OpenCode => (include_bytes!("../../icons/agents/opencode.png"), 0.87),
        DeepSeekHarness => (include_bytes!("../../icons/agents/deepseek.png"), 1.08),
        Antigravity => (include_bytes!("../../icons/agents/ag.png"), 1.),
    }
}

pub fn paint(p: &Painter, id: AgentId, center: Pos2, size: f32) {
    let ctx = p.ctx();
    let dark = ctx.style().visuals.dark_mode;
    let (bytes, scale) = asset(id, dark);
    let dpi = ctx.pixels_per_point();
    let edge = (size * scale * dpi).round().clamp(1., 144.) as u32;
    let key = Id::new(("brand", id, dark, edge));
    let texture = ctx
        .data_mut(|d| d.get_temp::<TextureHandle>(key))
        .unwrap_or_else(|| {
            let rgba = image::load_from_memory(bytes)
                .expect("embedded agent artwork")
                .resize(edge, edge, image::imageops::FilterType::Lanczos3)
                .to_rgba8();
            let pixels = ColorImage::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize],
                &rgba,
            );
            let handle = ctx.load_texture(id.as_str(), pixels, TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
            handle
        });
    let extent = texture.size_vec2();
    let origin = (center.to_vec2() * dpi - extent * 0.5).round() / dpi;
    p.image(
        texture.id(),
        Rect::from_min_size(origin.to_pos2(), extent / dpi),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_marks_have_high_density_alpha_and_theme_variants() {
        use AgentId::*;
        for id in [
            ClaudeCode,
            Codex,
            GeminiCli,
            Cursor,
            OpenCode,
            DeepSeekHarness,
            Antigravity,
        ] {
            for dark in [true, false] {
                let img = image::load_from_memory(asset(id, dark).0)
                    .unwrap()
                    .to_rgba8();
                assert!(img.width().min(img.height()) >= 100);
                assert!(img.pixels().any(|p| p[3] > 200));
            }
        }
        for id in [OpenCode, Codex] {
            assert_ne!(asset(id, true).0, asset(id, false).0);
        }
    }
}
