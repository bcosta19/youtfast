//! The interface's faces: the bundled Inter, the desktop's own or a chosen
//! installed family, the tabular figures, and the font thread that finds
//! them.

use crate::desktop_font;

/// The interface face at a weight, as the siblings name them.
pub fn regular(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::Regular.font_id(size)
}

pub fn medium(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::Medium.font_id(size)
}

pub fn semibold(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::SemiBold.font_id(size)
}

pub fn bold(size: f32) -> egui::FontId {
    fastframe_fonts::Weight::Bold.font_id(size)
}

/// How the desktop renders text, read once per process. Tests take the
/// platform's default instead of asking the desktop.
static TEXT_RENDERING: std::sync::LazyLock<fastframe_text::TextRendering> =
    std::sync::LazyLock::new(|| {
        if cfg!(test) {
            fastframe_text::TextRendering::platform_default()
        } else {
            fastframe_text::detect()
        }
    });

pub(super) fn text_rendering() -> fastframe_text::TextRendering {
    *TEXT_RENDERING
}

/// Which face draws the interface. The settings keep the choice.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InterfaceFont {
    /// The face the desktop draws its own interface with, falling back to
    /// Inter when it cannot be found or read.
    #[default]
    System,
    /// The bundled Inter, the same on every machine.
    Inter,
    /// An installed family, by name ([`installed_families`]), falling back
    /// to Inter when it is not installed any more.
    Family(String),
}

impl<'de> serde::Deserialize<'de> for InterfaceFont {
    /// A value this version does not know (a later one's) is the system's
    /// face instead of an error that would set the whole file aside.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum Known {
            System,
            Inter,
            Family(String),
        }
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Known(Known),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Saved::deserialize(deserializer)? {
            Saved::Known(Known::Inter) => Self::Inter,
            Saved::Known(Known::Family(family)) if !family.trim().is_empty() => {
                Self::Family(family)
            }
            Saved::Known(Known::System | Known::Family(_)) | Saved::Other(_) => Self::System,
        })
    }
}

/// Counts font swaps: text laid out before one is drawn from an atlas that
/// no longer exists, so anything that keeps galleys must forget them.
static FONTS_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Changes whenever the fonts do.
pub fn fonts_epoch() -> u64 {
    FONTS_EPOCH.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_fonts(ctx: &egui::Context, fonts: egui::FontDefinitions) {
    FONTS_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    ctx.set_fonts(fonts);
}

impl InterfaceFont {
    /// The choices every machine has; the installed families follow them.
    pub const ALL: [Self; 2] = [Self::System, Self::Inter];
}

/// The installed families the settings offer, once the font thread has
/// listed them; empty until then, and where there is no list (outside
/// Linux).
pub fn installed_families() -> &'static [String] {
    INSTALLED_FAMILIES.get().map_or(&[], Vec::as_slice)
}

static INSTALLED_FAMILIES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// The family of figures that keep their width while they count: Inter's
/// tabular digits, whichever face draws the rest of the interface.
pub(super) const TABULAR: &str = "inter-tabular";

/// Text whose digits change every second (the player's position), set so
/// the label does not jitter. The system's faces have proportional digits;
/// Inter's are tabular.
pub fn tabular(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name(TABULAR.into()))
}

/// Whether the face drawing the interface is the bundled Inter: the
/// regular weight's bytes are Inter's.
pub(super) fn draws_with_inter(fonts: &egui::FontDefinitions) -> bool {
    fonts
        .font_data
        .get(fastframe_fonts::INTER_REGULAR)
        .is_some_and(|data| same_font(data.font.as_ref().as_ref(), fastframe_fonts::INTER))
}

pub(super) fn same_font(font: &[u8], inter: &[u8]) -> bool {
    font.len() == inter.len() && (std::ptr::eq(font.as_ptr(), inter.as_ptr()) || font == inter)
}

/// Whether the last complete lookup of the system's face, or of a chosen
/// family, ended with Inter drawing instead.
static FACE_MISSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the face asked for (the system's, or a chosen family) could not
/// be used, so Inter draws instead. False until such a lookup ends.
pub fn face_missing() -> bool {
    FACE_MISSING.load(std::sync::atomic::Ordering::Relaxed)
}

/// The interface face at its four weights, the bundled emoji face, the
/// installed faces behind it for other scripts and the bundled fallback
/// last ([`crate::coverage`]), drawn the way the desktop renders text. Always
/// Inter and not the system's face: the same on every machine, for tests
/// and the demo.
pub fn install_fonts(ctx: &egui::Context) {
    set_fonts(ctx, font_definitions(&InterfaceFont::Inter, true));
}

/// The fonts for `choice`. With `system_fallbacks` this also looks for the
/// system's faces, running tools that can take a second, so it belongs on
/// the font thread; without it nothing is looked for, and a system face not
/// found yet is Inter until the search ends.
///
/// The system face is, in order: the desktop's configured font (Linux),
/// the platform's interface face (`Primary::System`: San Francisco, Segoe
/// UI, fontconfig's `system-ui`), then Inter.
pub(super) fn font_definitions(
    choice: &InterfaceFont,
    system_fallbacks: bool,
) -> egui::FontDefinitions {
    let (fonts, missing) = looked_up(choice, system_fallbacks);
    // Inter asks for no face, so it leaves the last answer as it is: the
    // tests and the demo install it without touching what the app found.
    if let Some(missing) = missing.filter(|_| *choice != InterfaceFont::Inter) {
        FACE_MISSING.store(missing, std::sync::atomic::Ordering::Relaxed);
    }
    fonts
}

/// [`font_definitions`], and whether the face asked for was missing so
/// Inter draws instead; `None` when nothing was looked for.
pub(super) fn looked_up(
    choice: &InterfaceFont,
    system_fallbacks: bool,
) -> (egui::FontDefinitions, Option<bool>) {
    use fastframe_fonts::Primary;
    // The face that replaces the library's, and the library's own choice
    // under it. Without `system_fallbacks` only what is already known is
    // used, and Inter draws until the search ends.
    let (replacement, primary) = match choice {
        InterfaceFont::Inter => (Replacement::None, Primary::Inter),
        InterfaceFont::System => {
            let desktop = if system_fallbacks {
                desktop_font::interface()
            } else {
                desktop_font::cached()
            };
            match desktop {
                Some(desktop) => (Replacement::Desktop(desktop), Primary::Inter),
                None if system_fallbacks => (Replacement::None, Primary::System),
                None => (Replacement::None, Primary::Inter),
            }
        }
        InterfaceFont::Family(name) => {
            let family = if system_fallbacks {
                desktop_font::family(name)
            } else {
                desktop_font::cached_family(name).flatten()
            };
            (
                family.map_or(Replacement::None, Replacement::Family),
                Primary::Inter,
            )
        }
    };
    let mut fonts = crate::coverage::register(fastframe_fonts::FontSetup::default())
        .primary(primary)
        .system_fallbacks(system_fallbacks)
        .definitions();
    match &replacement {
        Replacement::None => {}
        Replacement::Desktop(face) => face.apply(&mut fonts),
        Replacement::Family(face) => face.apply(&mut fonts),
    }
    let missing = system_fallbacks.then(|| {
        *choice != InterfaceFont::Inter
            && matches!(replacement, Replacement::None)
            && draws_with_inter(&fonts)
    });
    crate::coverage::append_fallback(&mut fonts);
    add_tabular(&mut fonts);
    text_rendering().apply_to(&mut fonts);
    (fonts, missing)
}

/// The face put where the library's interface face is.
enum Replacement {
    None,
    Desktop(&'static desktop_font::Interface),
    Family(std::sync::Arc<desktop_font::Interface>),
}

/// Registers the [`tabular`] family: Inter's digits ahead of whatever the
/// proportional family holds. With Inter drawing the interface, its
/// regular weight already is that.
pub(super) fn add_tabular(fonts: &mut egui::FontDefinitions) {
    let mut family = fonts.families[&egui::FontFamily::Proportional].clone();
    if !draws_with_inter(fonts) {
        // The variable font's default instance is the regular weight.
        let data = egui::FontData::from_static(fastframe_fonts::INTER);
        fonts
            .font_data
            .insert(TABULAR.to_owned(), std::sync::Arc::new(data));
        family.insert(0, TABULAR.to_owned());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name(TABULAR.into()), family);
}

/// The installed faces for the scripts Inter does not draw, looked for on
/// a thread of their own. Finding them probes every installed font, which
/// takes a second or more when the files are not in memory, so the window
/// opens with the rest of [`install_fonts`]'s setup and they follow.
pub struct SystemFonts {
    choice: InterfaceFont,
    found: std::sync::mpsc::Receiver<egui::FontDefinitions>,
    /// Woken when the search ends after the window opened.
    waker: std::sync::Arc<std::sync::OnceLock<egui::Context>>,
}

impl SystemFonts {
    /// Starts looking; called before the window is made, so the search
    /// overlaps its setup.
    pub fn find(choice: InterfaceFont) -> Self {
        let searched = choice.clone();
        let (sender, fonts) = Self::channel(choice);
        let wake = std::sync::Arc::clone(&fonts.waker);
        // A thread that cannot start leaves the channel disconnected, and
        // `poll` then searches on the caller's thread.
        let _ = std::thread::Builder::new()
            .name("youtfast-fonts".into())
            .spawn(move || {
                let sent = sender.send(font_definitions(&searched, true)).is_ok();
                // After the faces: the menu can wait, the text cannot.
                INSTALLED_FAMILIES.get_or_init(desktop_font::installed_families);
                if sent && let Some(ctx) = wake.get() {
                    ctx.request_repaint();
                }
            });
        fonts
    }

    pub(super) fn channel(
        choice: InterfaceFont,
    ) -> (std::sync::mpsc::SyncSender<egui::FontDefinitions>, Self) {
        let (sender, found) = std::sync::mpsc::sync_channel(1);
        let fonts = Self {
            choice,
            found,
            waker: std::sync::Arc::default(),
        };
        (sender, fonts)
    }

    /// Gives `ctx` every font if the search is over, else everything but
    /// the installed faces. Returns whether the fonts are complete.
    pub fn install(&self, ctx: &egui::Context) -> bool {
        // Known before looking, so a search ending in between still wakes
        // the window.
        let _ = self.waker.set(ctx.clone());
        if self.poll(ctx) {
            return true;
        }
        set_fonts(ctx, font_definitions(&self.choice, false));
        false
    }

    /// Swaps in the complete fonts once found; true when they are in.
    pub fn poll(&self, ctx: &egui::Context) -> bool {
        match self.found.try_recv() {
            Ok(fonts) => set_fonts(ctx, fonts),
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                set_fonts(ctx, font_definitions(&self.choice, true));
            }
        }
        // New fonts take effect from the next pass.
        ctx.request_repaint();
        true
    }
}
