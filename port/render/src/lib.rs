//! reGranwich native hosts (in boot order: loadio, window, GL, input, sound). Hand-written glue; each
//! module names its decisions.
/// Is the environment variable set? Read once per place and kept (the hooks ask on every function call of the game; the environment does not
/// change while it runs). Profile 2026-12-25: 17 % of the game thread's time went into these look-ups.
#[macro_export]
macro_rules! env_set { ($n:literal) => {{ static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *V.get_or_init(|| std::env::var_os($n).is_some()) }} }
/// The variable's text as `std::env::var` gives it, read once per place and kept.
#[macro_export]
macro_rules! env_once { ($n:literal) => {{ static V: std::sync::OnceLock<Result<String, std::env::VarError>> = std::sync::OnceLock::new(); V.get_or_init(|| std::env::var($n)).clone() }} }
pub mod fasthash;
pub mod blendcore;
pub mod farobj;
pub mod fullset;
pub mod camlead;
pub mod nearcut;
pub mod nodeturn;
pub mod playtimes;
pub mod playrec;
pub mod nodecensus;
pub mod ps1look;
pub mod timcensus;
pub mod trouble;
pub mod pad2;
pub mod padset;
pub mod evenhud;
pub mod fadein;
pub mod voicetable;
pub mod worldcensus;
pub mod glyphs;
pub mod hires;
pub mod settings;
pub mod menu;
pub mod levelcol;
pub mod ps1light;
pub mod hfrblend;
pub mod cuthint;
pub mod heap;
pub mod calllog;
pub mod loadio;
pub mod native;
mod native_gen;
pub mod win32;
pub mod strings;
pub mod image;
pub mod registry;
pub mod cfmt;
pub mod messages;
pub mod msgreplay;
pub mod sysdir;
pub mod modules;
pub mod gl;
pub mod keynames;
pub mod livekeys;
pub mod liveinput;
pub mod sdlwin;
pub mod screen;
pub mod liveaudio;
pub use a2m_gdi::{gdi, text};   // the software GDI and its text layer live in a2m
pub mod glrender;
pub mod widescreen;
pub mod dinput;
pub mod livejoy;
pub mod renderthread;
pub mod rumble;
pub mod jumpbuf;
pub mod framehash;
pub mod hfrcensus;
pub mod localtime;
pub mod cputime;
pub mod stall;
pub mod rooms;
pub mod dsound;
