use crate::{Directory, Edit, Media, Project, Result, project::Originals, run};
use ab_glyph::{Font, FontRef, OutlinedGlyph, ScaleFont, point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs::File, io::Write, process::Stdio};

/// A full-canvas still with a center-cropped background and layers in paint order.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub background: String,
    #[serde(default)]
    pub blur: u8,
    #[serde(default)]
    pub dim_pct: u8,
    pub layers: Vec<CardLayer>,
}

/// Coordinates are canvas pixels from the top left. Images fit inside [x,y,width,height].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum CardLayer {
    Image {
        source: String,
        rect: [u32; 4],
    },
    Text {
        text: String,
        at: [u32; 2],
        px: u32,
        color: [u8; 3],
        #[serde(default)]
        font: Option<String>,
    },
}

impl Card {
    pub(crate) fn assets(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.background.as_str()).chain(self.layers.iter().filter_map(|layer| {
            match layer {
                CardLayer::Image { source, .. } => Some(source.as_str()),
                _ => None,
            }
        }))
    }

    pub(crate) fn fallbacks(&self) -> impl Iterator<Item = &str> {
        self.layers.iter().filter_map(|layer| match layer {
            CardLayer::Text {
                font: Some(name), ..
            } if !matches!(name.as_str(), "Roboto" | "Roboto Bold") => Some(name.as_str()),
            _ => None,
        })
    }

    pub(crate) fn validate(&self, edit: &Edit) -> Result<()> {
        if self.dim_pct > 100 || self.blur > 100 {
            return Err("use blur and dim_pct in 0..100".into());
        }
        for key in self.assets() {
            if !edit.sources.get(key).is_some_and(|s| s.still) {
                return Err(format!("register {key} as a still source").into());
            }
        }
        let [w, h] = edit.size;
        for layer in &self.layers {
            match layer {
                CardLayer::Image {
                    rect: [x, y, width, height],
                    ..
                } => {
                    if *width == 0
                        || *height == 0
                        || *width > w.saturating_sub(*x)
                        || *height > h.saturating_sub(*y)
                    {
                        return Err("fit each image rectangle inside the canvas".into());
                    }
                }
                CardLayer::Text { .. } => layer.layout(edit.size, |_| {})?,
            }
        }
        Ok(())
    }
}

impl CardLayer {
    fn layout(&self, [w, h]: [u32; 2], mut paint: impl FnMut(OutlinedGlyph)) -> Result<()> {
        let Self::Text {
            text,
            at: [x, y],
            px,
            font,
            ..
        } = self
        else {
            unreachable!()
        };
        if text.trim().is_empty()
            || text.chars().any(char::is_control)
            || !(8..=h.saturating_sub(*y)).contains(px)
            || *x >= w
        {
            return Err("place one nonempty line of at least 8 px inside the canvas".into());
        }
        let bytes: &[u8] = match font.as_deref() {
            Some("Roboto Bold") => include_bytes!("../fonts/Roboto-Bold.ttf"),
            _ => include_bytes!("../fonts/Roboto-Regular.ttf"),
        };
        let face = FontRef::try_from_slice(bytes)?.into_scaled(*px as f32);
        let mut pen = point(*x as f32, *y as f32 + face.ascent());
        for ch in text.chars() {
            let mut glyph = face.scaled_glyph(ch);
            if glyph.id.0 == 0 {
                return Err(format!("unsupported card character {ch:?}").into());
            }
            glyph.position = pen;
            pen.x += face.h_advance(glyph.id);
            if let Some(outline) = face.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                if bounds.min.x < 0.
                    || bounds.min.y < 0.
                    || bounds.max.x > w as f32
                    || bounds.max.y > h as f32
                {
                    return Err("text exceeds canvas, move it or reduce px".into());
                }
                paint(outline);
            }
        }
        Ok(())
    }
}

fn blend(canvas: &mut [u8], index: u32, color: [u8; 3], alpha: f32) {
    let start = index as usize * 3;
    for (dest, src) in canvas[start..start + 3].iter_mut().zip(color) {
        let base = f32::from(*dest);
        *dest = (base + (f32::from(src) - base) * alpha).round() as u8;
    }
}

impl Media {
    fn compose(&self, inputs: &Originals, card: &Card) -> Result<Vec<u8>> {
        let [w, h] = inputs.edit().size;
        let decode = |id: &str, filters: &str| {
            run(self.decode(inputs.open(id)?, 0).args([
                "-an",
                "-frames:v",
                "1",
                "-vf",
                filters,
                "-f",
                "rawvideo",
                "pipe:1",
            ]))
        };
        let premultiply = "format=gbrap16le,premultiply=inplace=1";
        let mut filters = format!(
            "{premultiply},crop='max(1,min(iw,ih*{w}/{h}))':'max(1,min(ih,iw*{h}/{w}))',scale={w}:{h}"
        );
        if card.blur > 0 {
            filters.push_str(&format!(",format=gbrp,gblur=sigma={}:steps=3", card.blur));
        }
        filters.push_str(",format=rgb24");
        let mut canvas = decode(&card.background, &filters)?;
        if canvas.len() != (w * h * 3) as usize {
            return Err("could not decode card background".into());
        }
        if card.dim_pct > 0 {
            for channel in &mut canvas {
                *channel = (u16::from(*channel) * u16::from(100 - card.dim_pct) / 100) as u8;
            }
        }
        for layer in &card.layers {
            match layer {
                CardLayer::Image {
                    source,
                    rect: [x, y, width, height],
                } => {
                    let pixels = decode(
                        source,
                        &format!(
                            "{premultiply},\
                             scale='max(1,min({width},round({height}*a)))':'max(1,min({height},round({width}/a)))':flags=bilinear,\
                             format=gbrap16le,unpremultiply=inplace=1,format=rgba,\
                             pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black@0"
                        ),
                    )?;
                    if pixels.len() != (width * height * 4) as usize {
                        return Err(format!("could not decode card image {source}").into());
                    }
                    for (i, &[r, g, b, a]) in pixels.as_chunks::<4>().0.iter().enumerate() {
                        let i = i as u32;
                        blend(
                            &mut canvas,
                            (y + i / width) * w + x + i % width,
                            [r, g, b],
                            f32::from(a) / 255.,
                        );
                    }
                }
                CardLayer::Text { color, .. } => layer.layout([w, h], |outline| {
                    let origin = outline.px_bounds().min;
                    outline.draw(|x, y, coverage| {
                        blend(
                            &mut canvas,
                            (origin.y as u32 + y) * w + origin.x as u32 + x,
                            *color,
                            coverage.min(1.),
                        );
                    });
                })?,
            }
        }
        Ok(canvas)
    }

    fn encode_card(&self, inputs: &Originals, card: &Card, args: &[&str]) -> Result<Vec<u8>> {
        let pixels = self.compose(inputs, card)?;
        let [w, h] = inputs.edit().size;
        let mut child = self
            .encode_command()
            .args([
                "-f",
                "rawvideo",
                "-pixel_format",
                "rgb24",
                "-video_size",
                &format!("{w}x{h}"),
                "-i",
                "pipe:0",
            ])
            .args(args)
            .arg("pipe:1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        let output = std::thread::scope(|scope| -> Result<_> {
            let writer = scope.spawn(move || pipe.write_all(&pixels));
            let result = child.wait_with_output()?;
            if !result.status.success() || result.stdout.is_empty() {
                return Err(format!(
                    "card conversion failed: {}",
                    String::from_utf8_lossy(&result.stderr)
                )
                .into());
            }
            writer.join().map_err(|_| "card writer failed")??;
            Ok(result.stdout)
        })?;
        Ok(output)
    }

    pub(crate) fn card_frame(&self, inputs: &Originals, card: &Card) -> Result<Vec<u8>> {
        let pixels = self.encode_card(
            inputs,
            card,
            &[
                "-vf",
                "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
                "-f",
                "rawvideo",
            ],
        )?;
        let [w, h] = inputs.edit().size;
        if pixels.len() != (w * h * 3 / 2) as usize {
            return Err("unexpected card frame length".into());
        }
        Ok(pixels)
    }

    /// Export a named project card at canvas resolution without timeline effects.
    pub fn card(
        &self,
        project: &Project,
        src: &Directory,
        key: &str,
        mut output: File,
    ) -> Result<Value> {
        self.doctor()?;
        project.edit().frames()?;
        let card = project.edit().cards.get(key).ok_or("unknown card")?;
        let inputs = project.originals(src, false);
        let png = self.encode_card(&inputs, card, &["-c:v", "png", "-f", "image2pipe"])?;
        output.write_all(&png)?;
        Ok(
            json!({"revision":project.revision,"card":key,"size":project.edit().size,
            "font_fallbacks":card.fallbacks().collect::<BTreeSet<_>>() }),
        )
    }
}
