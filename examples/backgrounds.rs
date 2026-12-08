//! Builds the launcher's home backgrounds from three cover images supplied by the maintainers (they are not part of this repository):
//! `cargo run --example backgrounds -- <faction-usa.webp> <faction-china.webp> <faction-gla.webp>`.
//!
//! Each image is scaled down to the home's size, turned into a two color tone (a dark shadow and
//! a brighter highlight) in blue for Zero Hour and in orange for Generals, and saved as a small
//! JPEG in `ui/assets/backgrounds/`: `zero-hour-<n>.jpg` and `generals-<n>.jpg`, n = 0 to 2.

use image::{ImageReader, Rgb, RgbImage, imageops::FilterType};
use std::{error::Error, fs, path::Path};

const WIDTH: u32 = 1120;
const HEIGHT: u32 = 700;
const QUALITY: u8 = 66;

/// The shadow and highlight of a tone, kept well below white because the home darkens the picture under its own gradients.
struct Tone {
    name: &'static str,
    shadow: [f32; 3],
    highlight: [f32; 3],
}

const TONES: [Tone; 2] = [
    Tone {
        name: "zero-hour",
        shadow: [6.0, 14.0, 28.0],
        highlight: [118.0, 170.0, 235.0],
    },
    Tone {
        name: "generals",
        shadow: [26.0, 12.0, 4.0],
        highlight: [240.0, 150.0, 70.0],
    },
];

fn tinted(source: &RgbImage, tone: &Tone) -> RgbImage {
    let mut out = RgbImage::new(source.width(), source.height());
    for (x, y, pixel) in source.enumerate_pixels() {
        let [r, g, b] = pixel.0;
        let luma = (0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)) / 255.0;
        // A little contrast so the scene reads under the tone.
        let t = (luma * 1.1 - 0.04).clamp(0.0, 1.0).powf(0.9);
        let mut mixed = [0u8; 3];
        for (i, slot) in mixed.iter_mut().enumerate() {
            let value = tone.shadow[i] + (tone.highlight[i] - tone.shadow[i]) * t;
            *slot = value.round().clamp(0.0, 255.0) as u8;
        }
        out.put_pixel(x, y, Rgb(mixed));
    }
    out
}

fn main() -> Result<(), Box<dyn Error>> {
    let inputs: Vec<String> = std::env::args().skip(1).collect();
    if inputs.len() != 3 {
        return Err("Supply the three cover images (webp or png)".into());
    }
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/assets/backgrounds");
    fs::create_dir_all(&out_dir)?;
    for (n, path) in inputs.iter().enumerate() {
        let image = ImageReader::open(path)?.with_guessed_format()?.decode()?;
        // Cover the home size, cropped around the centre.
        let scaled = image
            .resize_to_fill(WIDTH, HEIGHT, FilterType::Lanczos3)
            .to_rgb8();
        for tone in &TONES {
            let file = out_dir.join(format!("{}-{n}.jpg", tone.name));
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, QUALITY)
                .encode_image(&tinted(&scaled, tone))?;
            fs::write(&file, &bytes)?;
            println!("{} ({} KiB)", file.display(), bytes.len() / 1024);
        }
    }
    Ok(())
}
