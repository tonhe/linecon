//! The fixed-width fonts installed on this computer, for the terminal font setting (#310).
//!
//! Looking through the system's font folders takes a moment, so the app does it once, on a
//! thread of its own, and only when it needs to: when a font has been chosen, or when the
//! settings show the list.

use fontdb::{Database, FaceInfo, Style};
use skrifa::MetadataProvider;

/// One face of a font, ready to hand to egui.
#[derive(Clone, PartialEq, Eq)]
pub struct Face {
    pub bytes: Vec<u8>,
    /// Which face in a collection file (`.ttc`).
    pub index: u32,
    /// The weight to draw a variable font at. `None` for a font with one weight.
    pub weight: Option<u16>,
}

/// The four faces the terminal draws with. A family with no bold or italic face of its own
/// uses the nearest face it does have.
#[derive(Clone, PartialEq, Eq)]
pub struct TermFaces {
    pub family: String,
    pub regular: Face,
    pub bold: Face,
    pub italic: Face,
    pub bold_italic: Face,
}

pub struct SystemFonts {
    db: Database,
    families: Vec<String>,
}

impl SystemFonts {
    /// Reads the fonts installed on this computer. Tests never look at the real system.
    pub fn scan() -> Self {
        let mut db = Database::new();
        if cfg!(not(test)) {
            db.load_system_fonts();
        }
        Self::from_database(db)
    }

    pub fn from_database(db: Database) -> Self {
        let mut families: Vec<String> = db
            .faces()
            .filter(|f| f.monospaced)
            .filter_map(|f| f.families.first().map(|(name, _)| name.clone()))
            .collect();
        families.sort_by_key(|name| name.to_lowercase());
        families.dedup();
        Self { db, families }
    }

    /// The fixed-width families, sorted by name.
    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// The faces of a family, or `None` when it is not installed here.
    pub fn load(&self, family: &str) -> Option<TermFaces> {
        let faces: Vec<&FaceInfo> = self
            .db
            .faces()
            .filter(|f| f.families.iter().any(|(name, _)| name == family))
            .collect();
        let pick = |italic: bool, bold: bool| -> Option<&FaceInfo> {
            faces
                .iter()
                .copied()
                .filter(|f| (f.style != Style::Normal) == italic && (f.weight.0 >= 600) == bold)
                .min_by_key(|f| {
                    let want: i32 = if bold { 700 } else { 400 };
                    // Italic before oblique, then the weight nearest the one wanted.
                    (
                        f.style == Style::Oblique,
                        (i32::from(f.weight.0) - want).abs(),
                    )
                })
        };
        let regular = pick(false, false).or_else(|| {
            faces.iter().copied().min_by_key(|f| {
                (
                    f.style != Style::Normal,
                    (i32::from(f.weight.0) - 400).abs(),
                )
            })
        })?;
        let bold = pick(false, true).unwrap_or(regular);
        let italic = pick(true, false).unwrap_or(regular);
        let bold_italic = pick(true, true)
            .or(pick(false, true))
            .or(pick(true, false))
            .unwrap_or(regular);
        // A variable font holds every weight in one file, so plain and bold text often come
        // from the same face, told apart only by the weight asked for.
        let face = |info: &FaceInfo, weight: u16| {
            self.db.with_face_data(info.id, |data, index| Face {
                bytes: data.to_vec(),
                index,
                weight: weight_within(data, index, weight),
            })
        };
        Some(TermFaces {
            family: family.to_string(),
            regular: face(regular, 400)?,
            bold: face(bold, 700)?,
            italic: face(italic, 400)?,
            bold_italic: face(bold_italic, 700)?,
        })
    }
}

/// The nearest the font's weight axis comes to `wanted`, or `None` when it has no such axis.
fn weight_within(data: &[u8], index: u32, wanted: u16) -> Option<u16> {
    let font = skrifa::FontRef::from_index(data, index).ok()?;
    let axis = font
        .axes()
        .iter()
        .find(|a| a.tag() == skrifa::Tag::new(b"wght"))?;
    // Both ends come from the file unchecked, and clamp panics when they are the wrong way round.
    (axis.min_value() <= axis.max_value())
        .then(|| f32::from(wanted).clamp(axis.min_value(), axis.max_value()) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGULAR: &[u8] = include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Regular.ttf");
    const BOLD: &[u8] = include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Bold.ttf");
    const ITALIC: &[u8] = include_bytes!("../assets/fonts/JetBrainsMonoNerdFontMono-Italic.ttf");
    const PROPORTIONAL: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.otf");

    fn fonts(files: &[&[u8]]) -> SystemFonts {
        let mut db = Database::new();
        for bytes in files {
            db.load_font_data(bytes.to_vec());
        }
        SystemFonts::from_database(db)
    }

    #[test]
    fn only_fixed_width_families_are_offered_once_each() {
        let fonts = fonts(&[REGULAR, BOLD, PROPORTIONAL]);
        assert_eq!(
            fonts.families(),
            ["JetBrainsMono Nerd Font Mono".to_string()]
        );
    }

    #[test]
    fn a_family_loads_each_of_its_faces() {
        let faces = fonts(&[ITALIC, BOLD, REGULAR])
            .load("JetBrainsMono Nerd Font Mono")
            .unwrap();
        assert_eq!(faces.regular.bytes, REGULAR);
        assert_eq!(faces.bold.bytes, BOLD);
        assert_eq!(faces.italic.bytes, ITALIC);
        // No bold italic here, so the bold face stands in.
        assert_eq!(faces.bold_italic.bytes, BOLD);
    }

    #[test]
    fn a_family_with_one_face_uses_it_for_every_style() {
        let faces = fonts(&[REGULAR])
            .load("JetBrainsMono Nerd Font Mono")
            .unwrap();
        for face in [&faces.bold, &faces.italic, &faces.bold_italic] {
            assert_eq!(face.bytes, REGULAR);
        }
    }

    #[test]
    fn a_family_that_is_not_installed_loads_nothing() {
        assert!(fonts(&[REGULAR]).load("Missing Mono").is_none());
        assert!(SystemFonts::scan()
            .load("JetBrainsMono Nerd Font Mono")
            .is_none());
    }

    /// The font with a weight axis added, which is what makes a file a variable font.
    fn with_weight_axis(font: &[u8], min: i32, default: i32, max: i32) -> Vec<u8> {
        let word = |at: usize| u32::from_be_bytes(font[at..at + 4].try_into().unwrap());
        let count = usize::from(u16::from_be_bytes([font[4], font[5]]));
        let mut fvar = Vec::new();
        for n in [1u16, 0, 16, 2, 1, 20, 0, 8] {
            fvar.extend(n.to_be_bytes());
        }
        fvar.extend(b"wght");
        for value in [min, default, max] {
            fvar.extend((value << 16).to_be_bytes());
        }
        fvar.extend([0, 0, 1, 0]); // flags, name id

        // One more record in the table directory moves every table along by its size.
        let mut records: Vec<([u8; 4], u32, u32, u32)> = (0..count)
            .map(|i| {
                let at = 12 + 16 * i;
                let tag = font[at..at + 4].try_into().unwrap();
                (tag, word(at + 4), word(at + 8) + 16, word(at + 12))
            })
            .collect();
        let end = (font.len() + 16).next_multiple_of(4);
        records.push((*b"fvar", 0, end as u32, fvar.len() as u32));
        records.sort();

        let mut out = font[..12].to_vec();
        out[4..6].copy_from_slice(&(count as u16 + 1).to_be_bytes());
        for (tag, sum, offset, length) in records {
            out.extend(tag);
            for n in [sum, offset, length] {
                out.extend(n.to_be_bytes());
            }
        }
        out.extend(&font[12 + 16 * count..]);
        out.resize(end, 0);
        out.extend(fvar);
        out
    }

    /// The weight each terminal face is drawn at, as egui was told it.
    fn drawn_weights(faces: &TermFaces) -> Vec<egui::epaint::text::VariationCoords> {
        let ctx = egui::Context::default();
        crate::style::install_fonts(&ctx, Some(faces));
        let mut output = ctx.run_ui(Default::default(), |_| {});
        output.textures_delta.clear();
        let definitions = ctx.fonts(|f| f.definitions().clone());
        ["regular", "bold", "italic", "bold-italic"]
            .map(|style| {
                definitions.font_data[&format!("term-mono-{style}")]
                    .tweak
                    .coords
                    .clone()
            })
            .to_vec()
    }

    #[test]
    fn a_variable_font_is_drawn_bold_where_the_text_is_bold() {
        let weight = |w: f32| egui::epaint::text::VariationCoords::new([(b"wght", w)]);
        let load = |font: Vec<u8>| {
            fonts(&[&font])
                .load("JetBrainsMono Nerd Font Mono")
                .unwrap()
        };
        let faces = load(with_weight_axis(REGULAR, 200, 400, 800));
        assert_eq!(
            drawn_weights(&faces),
            [400.0, 700.0, 400.0, 700.0].map(weight)
        );
        // A font whose own starting weight is light still draws plain text as regular.
        let faces = load(with_weight_axis(REGULAR, 100, 200, 600));
        assert_eq!(
            drawn_weights(&faces),
            [400.0, 600.0, 400.0, 600.0].map(weight)
        );
    }

    /// A damaged file can give an axis whose lowest weight is above its highest.
    #[test]
    fn a_font_with_a_reversed_weight_axis_is_left_as_it_is() {
        let font = with_weight_axis(REGULAR, 800, 400, 200);
        let faces = fonts(&[&font])
            .load("JetBrainsMono Nerd Font Mono")
            .unwrap();
        assert_eq!(drawn_weights(&faces), vec![Default::default(); 4]);
        // egui draws with it too.
        let ctx = egui::Context::default();
        crate::style::install_fonts(&ctx, Some(&faces));
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for family in [
                crate::style::MONO_REGULAR,
                crate::style::MONO_BOLD,
                crate::style::MONO_ITALIC,
                crate::style::MONO_BOLD_ITALIC,
            ] {
                let family = egui::FontFamily::Name(family.into());
                ui.label(egui::RichText::new("show version").family(family));
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn a_font_with_no_weight_axis_is_left_as_it_is() {
        let faces = fonts(&[REGULAR, BOLD])
            .load("JetBrainsMono Nerd Font Mono")
            .unwrap();
        assert_eq!(drawn_weights(&faces), vec![Default::default(); 4]);
    }
}
