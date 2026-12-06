//! The fixed-width fonts installed on this computer, for the terminal font setting (#310).
//!
//! Looking through the system's font folders takes a moment, so the app does it once, on a
//! thread of its own, and only when it needs to: when a font has been chosen, or when the
//! settings show the list.

use fontdb::{Database, FaceInfo, Style};

/// One face of a font, ready to hand to egui.
#[derive(Clone, PartialEq, Eq)]
pub struct Face {
    pub bytes: Vec<u8>,
    /// Which face in a collection file (`.ttc`).
    pub index: u32,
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
        let face = |info: &FaceInfo| {
            self.db.with_face_data(info.id, |data, index| Face {
                bytes: data.to_vec(),
                index,
            })
        };
        Some(TermFaces {
            family: family.to_string(),
            regular: face(regular)?,
            bold: face(bold)?,
            italic: face(italic)?,
            bold_italic: face(bold_italic)?,
        })
    }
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
}
