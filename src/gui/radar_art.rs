//! The radar's SVG art, rasterised once per scale factor. The software renderer rasterises an SVG
//! image again on every frame that repaints any part of it, and the sweep repaints the radar 30
//! times a second, so the radar draws these pixel copies instead (`RadarArt` in `radar.slint`).

use genonline_launcher::ui::{App, RadarArt};
use slint::{ComponentHandle, Image};

const DOTS: &str = include_str!("../../ui/assets/world-dots.svg");
const MARK: &str = include_str!("../../ui/assets/generals-online-mark.svg");
/// Sets the art for `scale`. Another size still draws, only scaled every frame.
pub fn apply(ui: &App, scale: f32) {
    let art = ui.global::<RadarArt>();
    // The map fills the radar's width at 134/360 of it, and the van fits 140/560 by 824/760.5 of that.
    let width = art.get_width() * scale;
    art.set_dots(rasterize(DOTS, width, width * 134.0 / 360.0, true).unwrap_or_default());
    let width = width * 140.0 / 560.0;
    art.set_mark(rasterize(MARK, width, width * 824.0 / 760.5, false).unwrap_or_default());
}

/// The SVG rasterised for an image `width` x `height` physical px that it fills (else contains),
/// at the size the software renderer rasterises it for that (`draw_image_impl`, then tiny-skia's
/// `IntSize::scale_to`), so the pixels are the same.
fn rasterize(svg: &str, width: f32, height: f32, fill: bool) -> Option<Image> {
    let size = Image::load_from_svg_data(svg.as_bytes()).ok()?.size();
    let (w, h) = (size.width as f32, size.height as f32);
    let (x, y) = if fill {
        (width / w, height / h)
    } else {
        let ratio = (width / w).min(height / h);
        (ratio, ratio)
    };
    let (target_w, target_h) = ((w * x).round(), (h * y).round());
    let scaled_w = (target_h * w / h).ceil();
    let (out_w, out_h) = if scaled_w >= target_w {
        (target_w, (target_w * h / w).ceil())
    } else {
        (scaled_w, target_h)
    };
    // The original sits in a stretching outer root, which scales it like the renderer does.
    let outer = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{out_w}" height="{out_h}" viewBox="0 0 {w} {h}" preserveAspectRatio="none">{}</svg>"#,
        &svg[svg.find("<svg")?..]
    );
    let pixels = Image::load_from_svg_data(outer.as_bytes())
        .ok()?
        .to_rgba8_premultiplied()?;
    Some(Image::from_rgba8_premultiplied(pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_art_rasterises_at_the_drawn_size() {
        // 1.5 x: the map 750 x 279.17 px and the van 187.5 x 203.15 px.
        let dots = rasterize(DOTS, 750.0, 750.0 * 134.0 / 360.0, true).expect("dots");
        assert_eq!((dots.size().width, dots.size().height), (750, 280));
        let mark = rasterize(MARK, 187.5, 187.5 * 824.0 / 760.5, false).expect("mark");
        assert_eq!((mark.size().width, mark.size().height), (187, 203));
    }
}
