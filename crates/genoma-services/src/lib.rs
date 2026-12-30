//! Genoma's services (PRD §9): one object per system domain, each a set of
//! signals, shared by every reader.
//!
//! A service never owns a thread or a timer of its own. It says what it needs
//! (a socket to read, an interval to sample at) and the runtime's event loop
//! drives it, so everything the shell does runs on one loop that sleeps when
//! nothing happens. D-Bus is the exception the PRD allows (§4): its
//! connections live on one bus thread, which posts into the loop. DDC/CI
//! is the other: `ddcutil` blocks for seconds, so brightness talks to
//! external monitors from a thread of its own, which posts the same way.

pub mod accounts;
pub mod apps;
pub mod audio;
pub mod bluetooth;
pub mod brightness;
pub mod bus;
pub mod capture;
pub mod clipboard;
pub mod clock;
pub mod compositor;
pub mod directory;
pub mod displays;
pub mod drives;
pub mod archive;
pub mod files;
pub mod gamepad;
pub mod gamma;
/// In genoma-core, so a program without the services (Stroma) finds them.
pub use genoma_core::icons;
pub mod idle;
pub mod localsend;
pub mod lock;
pub mod media;
pub mod mime;
pub mod network;
pub mod notifications;
pub mod niri;
pub mod pam;
pub mod polkit;
pub mod portal;
pub mod power;
pub mod processes;
pub mod session;
pub mod shares;
pub mod spectrum;
pub mod thumbnails;
pub mod toplevels;
pub mod trash;
pub mod tray;
pub mod typing;
pub mod vitals;
